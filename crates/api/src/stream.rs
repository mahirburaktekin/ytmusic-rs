//! Audio stream resolution through `yt-dlp` (no signature deciphering here),
//! with an in-memory cache of not-yet-expired urls.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;
use ytm_core::{StreamInfo, StreamQuality};

use crate::client::unix_now;
use crate::error::ApiError;

/// Format selector: direct HTTP(S) AAC-LC in M4A, preferring 256 kbps Premium AAC (`itag 141`) when available.
pub const FORMAT: &str = "bestaudio[abr>=200][ext=m4a][protocol^=http][protocol!=m3u8_native][protocol!=m3u8]/bestaudio[ext=m4a][protocol^=http][protocol!=m3u8_native][protocol!=m3u8]/bestaudio[acodec^=mp4a.40.2][protocol^=http][protocol!=m3u8_native][protocol!=m3u8]/bestaudio[ext=m4a]";

/// `yt-dlp` format selector for a given [`StreamQuality`] tier.
pub fn format_for_quality(q: StreamQuality) -> &'static str {
    match q {
        StreamQuality::Low => "bestaudio[abr<=80][ext=m4a]/bestaudio[ext=m4a]",
        StreamQuality::Normal => "bestaudio[abr<=140][ext=m4a]/bestaudio[ext=m4a]",
        StreamQuality::High => FORMAT,
    }
}

/// Bitrate at or above which a format counts as the 256 kbps Premium tier.
const PREMIUM_MIN_BITRATE: u32 = 200_000;

/// The `itag` query parameter of a googlevideo stream url (`140` = 128 kbps
/// AAC, `141` = 256 kbps Premium AAC), for logging the downloaded quality.
pub(crate) fn url_itag(url: &str) -> Option<&str> {
    let q = url.split_once('?')?.1;
    q.split('&').find_map(|kv| kv.strip_prefix("itag=")).filter(|v| !v.is_empty())
}
/// yt-dlp selector for the Premium AAC format only.
const PREMIUM_FORMAT: &str = "bestaudio[abr>=200][ext=m4a][protocol^=http][protocol!=m3u8_native][protocol!=m3u8]";

/// Turn a raw `Cookie` header (`a=1; b=2`) into a Netscape cookies.txt for
/// yt-dlp. Input that already is a Netscape jar is passed through.
pub(crate) fn netscape_cookies(cookie: &str) -> String {
    if cookie.contains('\t') {
        return cookie.to_string();
    }
    let expires = crate::client::unix_now() + 3600;
    let mut out = String::from("# Netscape HTTP Cookie File\n");
    for part in cookie.trim().trim_start_matches("Cookie:").split(';') {
        let Some((k, v)) = part.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if k.is_empty() {
            continue;
        }
        let secure = if k.starts_with("__Secure-") || k.starts_with("__Host-") { "TRUE" } else { "FALSE" };
        out.push_str(&format!(".youtube.com\tTRUE\t/\t{secure}\t{expires}\t{k}\t{v}\n"));
    }
    out
}

fn validate_video_id(video_id: &str) -> Result<(), ApiError> {
    if video_id.is_empty()
        || !video_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(ApiError::InvalidArgument(format!("bad video id {video_id:?}")));
    }
    Ok(())
}

/// Urls are dropped from the cache this many seconds before they expire.
const EXPIRY_MARGIN: u64 = 120;
/// `--extractor-args` for every yt-dlp run (CLI and warm worker alike).
const YT_DLP_EXTRACTOR_ARGS: &str = "youtube:skip=hls,dash,translated_subs";
/// Hard timeout for a single `yt-dlp` fallback invocation.
const YT_DLP_TIMEOUT: Duration = Duration::from_secs(20);

/// Locate the yt-dlp executable: configured path, else next to our own
/// executable (the Windows zip ships it there), else `PATH`.
pub fn find_yt_dlp(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured {
        return p.is_file().then(|| p.to_path_buf());
    }
    let names: &[&str] = if cfg!(windows) {
        &["yt-dlp.exe", "yt-dlp"]
    } else {
        &["yt-dlp"]
    };
    let own_dir = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(Path::to_path_buf));
    let path_dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    own_dir
        .into_iter()
        .chain(path_dirs)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())
}

/// Parse the `-J` output of yt-dlp for a single selected format.
pub fn parse_yt_dlp_json(v: &Value) -> Result<StreamInfo, ApiError> {
    // With a merged selection yt-dlp puts formats in `requested_formats`; with a
    // single audio format its fields are copied to the top level.
    let fmt = v
        .get("requested_formats")
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter()
                .find(|f| f.get("acodec").and_then(Value::as_str) != Some("none"))
        })
        .unwrap_or(v);
    let url = fmt
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::YtDlp("no url in yt-dlp output".into()))?
        .to_string();
    let ext = fmt.get("ext").and_then(Value::as_str).unwrap_or("");
    let acodec = fmt.get("acodec").and_then(Value::as_str).unwrap_or("");
    let container = match ext {
        "m4a" | "mp4" => "audio/mp4",
        "webm" => "audio/webm",
        "mp3" => "audio/mpeg",
        "" => "audio/unknown",
        other => return Ok(finish(v, fmt, url, format!("audio/{other}"))),
    };
    let mime = if acodec.is_empty() || acodec == "none" {
        container.to_string()
    } else {
        format!("{container}; codecs=\"{acodec}\"")
    };
    Ok(finish(v, fmt, url, mime))
}

fn finish(root: &Value, fmt: &Value, url: String, mime: String) -> StreamInfo {
    let num = |k: &str| fmt.get(k).and_then(Value::as_f64);
    let kbps = num("abr").or_else(|| num("tbr")).unwrap_or(0.0);
    // NEVER fall back to `filesize_approx`: an inaccurate content length causes
    // fatal HTTP 416 Range Not Satisfiable errors during chunked streaming.
    let content_length = fmt
        .get("filesize")
        .and_then(|v| v.as_u64().or_else(|| v.as_f64().filter(|&n| n > 0.0).map(|n| n as u64)));
    let user_agent = fmt
        .pointer("/http_headers/User-Agent")
        .or_else(|| root.pointer("/http_headers/User-Agent"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    StreamInfo {
        expires_at: expire_param(&url),
        bitrate: (kbps * 1000.0).round() as u32,
        content_length,
        loudness_db: None,
        user_agent,
        mime,
        url,
    }
}

/// The `expire=<unix>` query parameter (or `/expire/<unix>/` path segment) of a googlevideo url.
pub fn expire_param(url: &str) -> Option<u64> {
    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("expire="))
        .or_else(|| {
            url.split("/expire/")
                .nth(1)
                .and_then(|r| r.split('/').next())
        })
        .and_then(|s| s.parse().ok())
}

/// Run a `Command` with a hard timeout, draining stdout and stderr on helper
/// threads so OS pipe buffers can never deadlock.
fn run_with_timeout(
    cmd: &mut std::process::Command,
    timeout: Duration,
) -> Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), ApiError> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => ApiError::YtDlpMissing,
        _ => ApiError::YtDlp(e.to_string()),
    })?;

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stdout_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = stderr_pipe {
            let _ = p.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(ApiError::YtDlp(e.to_string()));
            }
        }
    };

    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();

    match status {
        Some(st) => Ok((st, stdout, stderr)),
        None => Err(ApiError::YtDlp(format!(
            "yt-dlp timed out after {}s",
            timeout.as_secs()
        ))),
    }
}

const WARM_YTDLP_SCRIPT: &str = r#"
import sys, json, yt_dlp
opts = {
    'format': sys.argv[1],
    'quiet': True,
    'no_warnings': True,
    'noplaylist': True,
    'skip_download': True,
    'source_address': '0.0.0.0',
    'retries': 1,
    'extractor_retries': 1,
    'socket_timeout': 10,
    'ignoreconfig': True,
    'check_formats': False,
    'extractor_args': {'youtube': {'skip': ['hls', 'dash', 'translated_subs']}},
}
if len(sys.argv) > 2 and sys.argv[2]:
    opts['cachedir'] = sys.argv[2]
ydl = yt_dlp.YoutubeDL(opts)
sys.stdout.write('READY\n')
sys.stdout.flush()
for line in sys.stdin:
    vid = line.strip()
    if not vid:
        continue
    try:
        info = ydl.extract_info('https://www.youtube.com/watch?v=' + vid, download=False)
        # Only the selected audio format crosses the pipe. The complete
        # metadata includes every video format, thumbnails and subtitles.
        keys = ('url','ext','acodec','abr','tbr','filesize','http_headers')
        out = {key: info.get(key) for key in keys}
        if info.get('requested_formats'):
            out['requested_formats'] = [{key: f.get(key) for key in keys}
                                        for f in info['requested_formats']]
        out = ydl.sanitize_info(out)
        sys.stdout.write(json.dumps({'ok': out}, separators=(',', ':')) + '\n')
    except Exception as e:
        sys.stdout.write(json.dumps({'err': str(e)}) + '\n')
    sys.stdout.flush()
"#;

struct WarmProcess {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    /// Lines read from the worker's stdout by a helper thread, so every read
    /// can time out instead of blocking forever on a hung Python process.
    lines: std::sync::mpsc::Receiver<String>,
    /// When the worker last finished starting up or answering a request.
    last_used: Instant,
}

impl Drop for WarmProcess {
    fn drop(&mut self) {
        // Killing closes stdout, which ends the reader thread.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum WarmState {
    /// Not yet probed, or the previous worker died / hung and must be respawned.
    Uninitialized,
    /// Running persistent Python `yt_dlp` worker.
    Ready(WarmProcess),
    /// Python or `yt_dlp` module not installed; use `yt-dlp` binary directly.
    Unavailable,
}

/// How long a warm worker may take to import `yt_dlp` and print `READY`.
const WARM_STARTUP_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a single warm resolve may take before the worker is killed and
/// respawned (normally 1-2 s; a hang here used to block the slot forever).
const WARM_RESOLVE_TIMEOUT: Duration = Duration::from_secs(15);

/// Why a warm resolve failed.
enum WarmError {
    /// yt_dlp answered with an error; the worker itself is still healthy.
    Answer(ApiError),
    /// The worker hung, died or spoke garbage: it must be respawned.
    Broken(ApiError),
}

impl WarmProcess {
    fn spawn(cache_dir: Option<&Path>) -> Option<Self> {
        use std::io::BufRead;
        let candidates: &[(&str, &[&str])] = if cfg!(windows) {
            &[("python", &[]), ("py", &["-3"]), ("python3", &[])]
        } else {
            &[("python3", &[]), ("python", &[])]
        };
        let cache_arg = cache_dir
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let fmt = format_for_quality(crate::player::current_quality());
        for (exe, prefix) in candidates {
            let mut cmd = crate::auth::hidden_command(Path::new(exe));
            cmd.args(*prefix)
                .args(["-u", "-c", WARM_YTDLP_SCRIPT, fmt, &cache_arg])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let Ok(mut child) = cmd.spawn() else {
                continue;
            };
            let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            };
            let (tx, rx) = std::sync::mpsc::channel::<String>();
            let reader = std::thread::Builder::new()
                .name("ytm-warm-reader".into())
                .stack_size(64 * 1024)
                .spawn(move || {
                    let mut reader = std::io::BufReader::new(stdout);
                    loop {
                        let mut line = String::new();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                if tx.send(line).is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            if reader.is_err() {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            }
            let proc = WarmProcess {
                child,
                stdin,
                lines: rx,
                last_used: Instant::now(),
            };
            match proc.lines.recv_timeout(WARM_STARTUP_TIMEOUT) {
                Ok(line) if line.trim() == "READY" => {
                    log::info!("warm python yt_dlp worker ready ({exe})");
                    return Some(proc);
                }
                _ => drop(proc),
            }
        }
        None
    }

    fn resolve(&mut self, video_id: &str, timeout: Duration) -> Result<Value, WarmError> {
        use std::io::Write;
        use std::sync::mpsc::RecvTimeoutError;
        self.last_used = Instant::now();
        writeln!(self.stdin, "{video_id}")
            .and_then(|_| self.stdin.flush())
            .map_err(|e| WarmError::Broken(ApiError::YtDlp(format!("warm yt_dlp write failed: {e}"))))?;
        let line = match self.lines.recv_timeout(timeout) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => {
                return Err(WarmError::Broken(ApiError::YtDlp(format!(
                    "warm yt_dlp timed out after {}s",
                    timeout.as_secs()
                ))))
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(WarmError::Broken(ApiError::YtDlp(
                    "warm yt_dlp exited unexpectedly".into(),
                )))
            }
        };
        self.last_used = Instant::now();
        let v: Value = serde_json::from_str(&line)
            .map_err(|e| WarmError::Broken(ApiError::YtDlp(e.to_string())))?;
        if let Some(ok) = v.get("ok") {
            return Ok(ok.clone());
        }
        let err = v
            .get("err")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        Err(WarmError::Answer(ApiError::YtDlp(err.to_string())))
    }
}

/// Which stream request lane a resolve belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lane {
    /// The track the user just asked to play (or a 403 refresh of it).
    Urgent,
    /// Prefetches (hover, page, upcoming queue tracks).
    Background,
}

const WARM_POOL_SIZE: usize = 2;
/// Warm slot reserved for [`Lane::Urgent`]: background prefetches never take it,
/// so a Play click never waits behind them.
const URGENT_SLOT: usize = 0;
/// Warm slot that [`Lane::Background`] prefetches queue on (one at a time).
const BACKGROUND_SLOT: usize = 1;

/// A warm worker idle this long is shut down (each one holds ~40-60 MB of
/// Python + yt_dlp). The urgent slot is kept longer so a Play click after a
/// short pause still finds it running; it is respawned on demand anyway.
const URGENT_IDLE: Duration = Duration::from_secs(10 * 60);
/// Idle limit of the background prefetch slot.
const BACKGROUND_IDLE: Duration = Duration::from_secs(2 * 60);

/// The fast path tried before yt-dlp (InnerTube `/player`).
pub(crate) type DirectResolve<'a> = &'a dyn Fn(&str) -> Result<StreamInfo, ApiError>;

/// Resolves and caches stream urls.
pub(crate) struct StreamResolver {
    configured: Option<PathBuf>,
    cache: Mutex<HashMap<String, StreamInfo>>,
    /// Where resolved urls are kept between runs (urls live ~6 h).
    disk: Option<PathBuf>,
    /// Pool of persistent warm Python `yt_dlp` processes (avoids 1.5s PyInstaller boot per track
    /// and prevents background prefetches from blocking an interactive Play click).
    warm: [Mutex<WarmState>; WARM_POOL_SIZE],
}

impl StreamResolver {
    pub(crate) fn new(configured: Option<PathBuf>) -> Self {
        StreamResolver {
            configured,
            cache: Mutex::new(HashMap::new()),
            disk: None,
            warm: [
                Mutex::new(WarmState::Uninitialized),
                Mutex::new(WarmState::Uninitialized),
            ],
        }
    }

    /// Keep the cache in `path` too, so songs played in a previous run
    /// start without waiting for yt-dlp again.
    pub(crate) fn with_disk_cache(mut self, path: PathBuf) -> Self {
        let now = unix_now();
        let saved: HashMap<String, StreamInfo> = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if let Ok(mut c) = self.cache.lock() {
            c.extend(
                saved
                    .into_iter()
                    .filter(|(_, s)| s.expires_at.is_some_and(|e| e > now + EXPIRY_MARGIN)),
            );
        }
        self.disk = Some(path);
        self
    }

    /// Evict `video_id` from the in-memory cache and rewrite the disk cache if configured.
    pub(crate) fn invalidate(&self, video_id: &str) {
        let Ok(mut cache) = self.cache.lock() else {
            return;
        };
        let removed = cache.remove(video_id).is_some();
        if removed {
            if let Some(path) = &self.disk {
                if let Ok(bytes) = serde_json::to_vec(&*cache) {
                    let _ = std::fs::write(path, bytes);
                }
            }
        }
    }

    /// Clear all cached stream urls (in-memory & disk) and reset warm yt-dlp workers
    /// so subsequent tracks resolve with the newly selected quality.
    pub(crate) fn clear_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            if !cache.is_empty() {
                cache.clear();
                if let Some(path) = &self.disk {
                    if let Ok(bytes) = serde_json::to_vec(&*cache) {
                        let _ = std::fs::write(path, bytes);
                    }
                }
            }
        }
        for slot in &self.warm {
            if let Ok(mut guard) = slot.lock() {
                if matches!(*guard, WarmState::Ready(_)) {
                    *guard = WarmState::Uninitialized;
                }
            }
        }
    }

    fn cached(&self, video_id: &str) -> Option<StreamInfo> {
        let now = unix_now();
        let cache = self.cache.lock().ok()?;
        cache
            .get(video_id)
            .filter(|s| s.expires_at.is_some_and(|e| e > now + EXPIRY_MARGIN))
            .cloned()
    }

    fn store(&self, video_id: &str, info: &StreamInfo) {
        let Ok(mut cache) = self.cache.lock() else {
            return;
        };
        let now = unix_now();
        cache.retain(|_, s| s.expires_at.is_some_and(|e| e > now + EXPIRY_MARGIN));
        if info.expires_at.is_some() {
            cache.insert(video_id.to_string(), info.clone());
        }
        if let Some(path) = &self.disk {
            if let Ok(bytes) = serde_json::to_vec(&*cache) {
                let _ = std::fs::write(path, bytes);
            }
        }
    }

    fn warm_cache_dir(&self) -> Option<PathBuf> {
        self.disk
            .as_ref()
            .and_then(|p| p.parent())
            .map(|d| d.join("yt-dlp-cache"))
    }

    fn ensure_warm_slot(&self, state: &mut WarmState) {
        if matches!(*state, WarmState::Uninitialized) {
            let cache_dir = self.warm_cache_dir();
            *state = match WarmProcess::spawn(cache_dir.as_deref()) {
                Some(p) => WarmState::Ready(p),
                None => WarmState::Unavailable,
            };
        }
    }

    /// Start the urgent warm Python `yt_dlp` worker so the first track starts
    /// faster (skipped when a custom `yt-dlp` binary is configured).
    pub(crate) fn prewarm(&self) {
        if self.configured.is_some() {
            return;
        }
        if let Ok(mut guard) = self.warm[URGENT_SLOT].lock() {
            self.ensure_warm_slot(&mut guard);
        }
    }

    /// Shut down warm workers idle longer than their limit. Never waits: a
    /// slot that is busy resolving right now is skipped. Returns how many
    /// workers were stopped. The next request respawns a stopped worker.
    pub(crate) fn reap_idle(&self) -> usize {
        self.reap_idle_with([URGENT_IDLE, BACKGROUND_IDLE])
    }

    fn reap_idle_with(&self, limits: [Duration; WARM_POOL_SIZE]) -> usize {
        let mut stopped = 0;
        for (slot, limit) in self.warm.iter().zip(limits) {
            let Ok(mut guard) = slot.try_lock() else {
                continue;
            };
            if let WarmState::Ready(p) = &*guard {
                if p.last_used.elapsed() >= limit {
                    *guard = WarmState::Uninitialized;
                    stopped += 1;
                }
            }
        }
        if stopped > 0 {
            log::info!("stopped {stopped} idle warm yt_dlp worker(s)");
        }
        stopped
    }

    /// Urgent: the reserved slot, else the background one if it is idle and
    /// already running, else wait for the reserved slot (only other urgent
    /// requests ever hold it). Background: always the background slot.
    fn acquire_warm_slot(&self, lane: Lane) -> Option<std::sync::MutexGuard<'_, WarmState>> {
        if lane == Lane::Background {
            return self.warm[BACKGROUND_SLOT].lock().ok();
        }
        if let Ok(guard) = self.warm[URGENT_SLOT].try_lock() {
            return Some(guard);
        }
        if let Ok(guard) = self.warm[BACKGROUND_SLOT].try_lock() {
            if matches!(*guard, WarmState::Ready(_)) {
                return Some(guard);
            }
        }
        self.warm[URGENT_SLOT].lock().ok()
    }

    fn try_warm_yt_dlp(&self, video_id: &str, lane: Lane) -> Option<Result<StreamInfo, ApiError>> {
        let mut guard = self.acquire_warm_slot(lane)?;
        self.ensure_warm_slot(&mut guard);
        let WarmState::Ready(proc) = &mut *guard else {
            return None;
        };
        let t0 = Instant::now();
        match proc.resolve(video_id, WARM_RESOLVE_TIMEOUT) {
            Ok(v) => {
                let res = parse_yt_dlp_json(&v);
                if res.is_ok() {
                    log::info!(
                        "warm yt_dlp resolved {video_id} in {} ms ({lane:?})",
                        t0.elapsed().as_millis()
                    );
                }
                Some(res)
            }
            Err(WarmError::Answer(e)) => Some(Err(e)),
            Err(WarmError::Broken(e)) => {
                // Hung or dead: kill it now (Drop) and respawn on the next request
                // instead of leaving the slot blocked or disabled for good.
                log::warn!("warm yt_dlp worker broken ({e}); restarting it");
                *guard = WarmState::Uninitialized;
                Some(Err(e))
            }
        }
    }

    /// Prefer the ready worker for a click while the direct path is unproven.
    /// Background requests still discover whether the faster direct path works.
    pub(crate) fn resolve(
        &self,
        video_id: &str,
        direct: Option<DirectResolve<'_>>,
        lane: Lane,
    ) -> Result<StreamInfo, ApiError> {
        validate_video_id(video_id)?;
        if let Some(s) = self.cached(video_id) {
            return Ok(s);
        }
        self.resolve_uncached(video_id, direct, lane, false)
    }

    fn resolve_uncached(
        &self,
        video_id: &str,
        direct: Option<DirectResolve<'_>>,
        lane: Lane,
        verify_fallback: bool,
    ) -> Result<StreamInfo, ApiError> {
        let warm_first = !verify_fallback
            && lane == Lane::Urgent
            && !crate::player::direct_verified()
            && self.configured.is_none()
            && self.warm[URGENT_SLOT]
                .try_lock()
                .is_ok_and(|slot| matches!(*slot, WarmState::Ready(_)));
        if warm_first {
            match self.try_warm_yt_dlp(video_id, lane) {
                Some(Ok(info)) => {
                    self.store(video_id, &info);
                    return Ok(info);
                }
                Some(Err(e)) => log::warn!("warm resolve failed for {video_id}: {e}"),
                None => {}
            }
        }
        if let Some(direct) = direct {
            match direct(video_id) {
                Ok(info) => {
                    self.store(video_id, &info);
                    return Ok(info);
                }
                Err(e) => {
                    log::warn!("direct resolve failed for {video_id}, falling back to yt-dlp: {e}")
                }
            }
        }
        let info = self.resolve_fallback(video_id, lane, warm_first)?;
        if verify_fallback {
            crate::player::verify_refresh(&info)?;
        }
        self.store(video_id, &info);
        Ok(info)
    }

    fn resolve_fallback(&self, video_id: &str, lane: Lane, warm_tried: bool) -> Result<StreamInfo, ApiError> {
        if !warm_tried && self.configured.is_none() {
            if let Some(res) = self.try_warm_yt_dlp(video_id, lane) {
                match res {
                    Ok(info) => return Ok(info),
                    Err(e) => {
                        log::warn!("warm python yt_dlp failed for {video_id}: {e}");
                    }
                }
            }
        }
        self.run_yt_dlp(video_id, format_for_quality(crate::player::current_quality()), &[], false)
    }

    /// Download path: best format, never served from or stored in the
    /// playback cache (that one follows the playback quality setting).
    ///
    /// Anonymous clients top out at 128 kbps AAC (`itag 140`); the 256 kbps
    /// Premium format (`itag 141`) is only offered to a signed-in Premium
    /// account, so with a `cookie` yt-dlp is asked for it as well and the
    /// higher bitrate wins.
    pub(crate) fn resolve_best(
        &self,
        video_id: &str,
        direct: &dyn Fn(&str) -> Result<StreamInfo, ApiError>,
        cookie: Option<&str>,
    ) -> Result<StreamInfo, ApiError> {
        validate_video_id(video_id)?;
        let direct_res = direct(video_id);
        if let Err(e) = &direct_res {
            log::warn!("direct best-quality resolve failed for {video_id}: {e}");
        }
        if let Ok(info) = &direct_res {
            if info.bitrate >= PREMIUM_MIN_BITRATE {
                return direct_res;
            }
        }
        if let Some(cookie) = cookie.filter(|c| !c.trim().is_empty()) {
            match self.run_yt_dlp_with_cookie(video_id, cookie) {
                Ok(info) => {
                    let better = direct_res
                        .as_ref()
                        .map_or(true, |d| info.bitrate > d.bitrate);
                    if better {
                        log::info!("download of {video_id}: premium format at {} bps", info.bitrate);
                        return Ok(info);
                    }
                }
                Err(e) => log::info!("no premium format for {video_id}: {e}"),
            }
        }
        match direct_res {
            Ok(info) => Ok(info),
            Err(_) => self.run_yt_dlp(video_id, FORMAT, &[], false),
        }
    }

    /// yt-dlp with the signed-in cookies, asking only for >= 200 kbps AAC.
    /// The cookie file exists only for the duration of the call.
    fn run_yt_dlp_with_cookie(&self, video_id: &str, cookie: &str) -> Result<StreamInfo, ApiError> {
        let dir = self
            .disk
            .as_ref()
            .and_then(|p| p.parent().map(Path::to_path_buf))
            .unwrap_or_else(std::env::temp_dir);
        let path = dir.join(format!("dl-cookies-{}-{video_id}.txt", std::process::id()));
        // Owner-only file, wiped and deleted when `jar` drops (also on panic).
        let jar = crate::auth::TempSecretFile::create(path, netscape_cookies(cookie).as_bytes())
            .map_err(|e| ApiError::YtDlp(format!("cookie file: {e}")))?;
        self.run_yt_dlp(
            video_id,
            PREMIUM_FORMAT,
            &["--cookies".as_ref(), jar.path().as_os_str()],
            true,
        )
    }

    /// One `yt-dlp -J` subprocess run with the given format selector.
    fn run_yt_dlp(
        &self,
        video_id: &str,
        format: &str,
        extra: &[&std::ffi::OsStr],
        music: bool,
    ) -> Result<StreamInfo, ApiError> {
        let exe = find_yt_dlp(self.configured.as_deref()).ok_or(ApiError::YtDlpMissing)?;
        // www is about twice as fast as music.youtube.com for yt-dlp (no
        // extra music page and clients) and offers the same audio formats to
        // anonymous clients. The Premium 256 kbps AAC (`itag 141`) however is
        // only returned by the YouTube Music clients, which yt-dlp adds only
        // for a music.youtube.com url, so the signed-in download path uses it.
        let url = if music {
            format!("https://music.youtube.com/watch?v={video_id}")
        } else {
            format!("https://www.youtube.com/watch?v={video_id}")
        };
        let t0 = Instant::now();
        log::debug!("yt-dlp resolving {video_id}");
        let mut cmd = crate::auth::hidden_command(&exe);
        cmd.args([
            "--ignore-config",
            "--force-ipv4",
            "--no-warnings",
            "--no-playlist",
            "--no-check-formats",
            // Only plain https audio is used: skip the HLS / DASH manifest
            // downloads and translated subtitle lists (one request each).
            "--extractor-args",
            YT_DLP_EXTRACTOR_ARGS,
            "--retries",
            "1",
            "--extractor-retries",
            "1",
            "--socket-timeout",
            "10",
            "-J",
            "-f",
            format,
        ]);
        cmd.args(extra);
        if let Some(cache_dir) = self.disk.as_ref().and_then(|p| p.parent()) {
            cmd.arg("--cache-dir").arg(cache_dir.join("yt-dlp-cache"));
        }
        cmd.arg(&url);
        let (status, stdout, stderr) = run_with_timeout(&mut cmd, YT_DLP_TIMEOUT)?;
        if !status.success() {
            let err = String::from_utf8_lossy(&stderr);
            let line = err
                .lines()
                .find(|l| l.contains("ERROR:"))
                .or_else(|| err.lines().rev().find(|l| !l.trim().is_empty()))
                .unwrap_or("unknown error");
            return Err(ApiError::YtDlp(line.trim().to_string()));
        }
        let v: Value =
            serde_json::from_slice(&stdout).map_err(|e| ApiError::YtDlp(e.to_string()))?;
        let info = parse_yt_dlp_json(&v)?;
        log::info!(
            "yt-dlp resolved {video_id} in {:.1}s",
            t0.elapsed().as_secs_f32()
        );
        Ok(info)
    }

    /// Evict any cached url for `video_id` and resolve a fresh one using `direct`,
    /// falling back to `yt-dlp`.
    pub(crate) fn resolve_fresh_with(
        &self,
        video_id: &str,
        direct: Option<DirectResolve<'_>>,
    ) -> Result<StreamInfo, ApiError> {
        validate_video_id(video_id)?;
        self.invalidate(video_id);
        // A worker may have been created while offline or on a previous network.
        // Drop idle sessions before the single retry. Don't block on prefetches.
        self.reap_idle_with([Duration::ZERO; WARM_POOL_SIZE]);
        self.resolve_uncached(video_id, direct, Lane::Urgent, true)
    }

    /// Evict any cached url for `video_id` and resolve a fresh, verified one
    /// via `player::resolve_direct_verified`, falling back to `yt-dlp`.
    pub(crate) fn resolve_fresh(
        &self,
        http: &crate::client::Http,
        video_id: &str,
    ) -> Result<StreamInfo, ApiError> {
        let direct = |id: &str| crate::player::resolve_direct_verified(http, id);
        self.resolve_fresh_with(video_id, Some(&direct))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn hung_warm_worker_times_out_and_is_reset() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let (_tx, rx) = std::sync::mpsc::channel::<String>();
        let mut proc = WarmProcess { child, stdin, lines: rx, last_used: Instant::now() };
        let t0 = Instant::now();
        let res = proc.resolve("dQw4w9WgXcQ", Duration::from_millis(200));
        assert!(matches!(res, Err(WarmError::Broken(_))));
        assert!(t0.elapsed() < Duration::from_secs(5));

        // A broken worker in a slot is reset to be respawned, not disabled.
        let r = StreamResolver::new(None);
        *r.warm[URGENT_SLOT].lock().unwrap() = WarmState::Ready(proc);
        {
            let mut guard = r.acquire_warm_slot(Lane::Urgent).unwrap();
            if let WarmState::Ready(p) = &mut *guard {
                if let Err(WarmError::Broken(_)) =
                    p.resolve("dQw4w9WgXcQ", Duration::from_millis(50))
                {
                    *guard = WarmState::Uninitialized;
                }
            }
        }
        assert!(matches!(
            *r.warm[URGENT_SLOT].lock().unwrap(),
            WarmState::Uninitialized
        ));
    }

    #[cfg(unix)]
    fn sleeping_worker() -> WarmProcess {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let (_tx, rx) = std::sync::mpsc::channel::<String>();
        WarmProcess { child, stdin, lines: rx, last_used: Instant::now() }
    }

    #[cfg(unix)]
    #[test]
    fn idle_warm_workers_are_stopped_busy_ones_are_not() {
        let r = StreamResolver::new(None);
        *r.warm[URGENT_SLOT].lock().unwrap() = WarmState::Ready(sleeping_worker());
        *r.warm[BACKGROUND_SLOT].lock().unwrap() = WarmState::Ready(sleeping_worker());
        // Fresh workers survive the real limits.
        assert_eq!(r.reap_idle(), 0);
        // A slot in use is skipped even when past its limit.
        {
            let _busy = r.warm[URGENT_SLOT].lock().unwrap();
            assert_eq!(r.reap_idle_with([Duration::ZERO; WARM_POOL_SIZE]), 1);
        }
        assert!(matches!(*r.warm[BACKGROUND_SLOT].lock().unwrap(), WarmState::Uninitialized));
        assert!(matches!(*r.warm[URGENT_SLOT].lock().unwrap(), WarmState::Ready(_)));
        assert_eq!(r.reap_idle_with([Duration::ZERO; WARM_POOL_SIZE]), 1);
        assert!(matches!(*r.warm[URGENT_SLOT].lock().unwrap(), WarmState::Uninitialized));
    }

    #[test]
    fn urgent_lane_never_waits_for_background_slot() {
        let r = StreamResolver::new(None);
        // A background prefetch is busy in its slot...
        let _bg = r.warm[BACKGROUND_SLOT].lock().unwrap();
        // ...an urgent request still gets the reserved slot at once.
        let t0 = Instant::now();
        let g = r.acquire_warm_slot(Lane::Urgent);
        assert!(g.is_some());
        assert!(t0.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn reads_expire() {
        let u = "https://rr1.googlevideo.com/videoplayback?expire=1765000000&ei=x&itag=140";
        assert_eq!(url_itag(u), Some("140"));
        assert_eq!(url_itag("https://x/videoplayback?a=1"), None);
        assert_eq!(expire_param(u), Some(1_765_000_000));
        assert_eq!(
            expire_param("https://x/videoplayback/expire/1700000000/ei/y"),
            Some(1_700_000_000)
        );
        assert_eq!(expire_param("https://x/?a=1"), None);
    }

    #[test]
    fn ignores_filesize_approx_and_extracts_user_agent() {
        let v = serde_json::json!({
            "ext": "m4a",
            "acodec": "mp4a.40.2",
            "abr": 128.0,
            "filesize_approx": 1234567,
            "url": "https://rr1.googlevideo.com/videoplayback?expire=1765000000&itag=140",
            "http_headers": {
                "User-Agent": "Mozilla/5.0 TestUA"
            }
        });
        let s = parse_yt_dlp_json(&v).unwrap();
        assert_eq!(s.content_length, None);
        assert_eq!(s.user_agent.as_deref(), Some("Mozilla/5.0 TestUA"));
    }

    #[test]
    fn falls_back_to_yt_dlp_when_direct_fails() {
        let r = StreamResolver::new(Some("/nonexistent/yt-dlp".into()));
        let direct = |_: &str| -> Result<StreamInfo, ApiError> { Err(ApiError::Status(403)) };
        // the fallback was tried: it fails only because yt-dlp is absent here
        assert!(matches!(
            r.resolve("dQw4w9WgXcQ", Some(&direct), Lane::Urgent),
            Err(ApiError::YtDlpMissing)
        ));
        let ok = |_: &str| -> Result<StreamInfo, ApiError> {
            Ok(StreamInfo {
                url: "https://x/?expire=9999999999".into(),
                expires_at: Some(9_999_999_999),
                ..Default::default()
            })
        };
        assert_eq!(
            r.resolve("dQw4w9WgXcQ", Some(&ok), Lane::Urgent).unwrap().url,
            "https://x/?expire=9999999999"
        );
        // now cached: no resolver needed
        assert!(r.resolve("dQw4w9WgXcQ", Some(&direct), Lane::Urgent).is_ok());
    }

    #[test]
    fn rejects_weird_ids() {
        let r = StreamResolver::new(Some("/nonexistent/yt-dlp".into()));
        assert!(matches!(
            r.resolve("a b", None, Lane::Urgent),
            Err(ApiError::InvalidArgument(_))
        ));
        assert!(matches!(
            r.resolve("dQw4w9WgXcQ", None, Lane::Urgent),
            Err(ApiError::YtDlpMissing)
        ));
    }

    #[test]
    fn caches_until_expiry_and_invalidates_disk() {
        let path = std::env::temp_dir().join(format!(
            "ytm-stream-cache-test-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        let r = StreamResolver::new(None).with_disk_cache(path.clone());
        let fresh = StreamInfo {
            url: "u".into(),
            expires_at: Some(unix_now() + 3600),
            ..Default::default()
        };
        let stale = StreamInfo {
            url: "s".into(),
            expires_at: Some(unix_now() + 10),
            ..Default::default()
        };
        r.store("a", &fresh);
        r.store("b", &stale);
        assert_eq!(r.cached("a").unwrap().url, "u");
        assert!(r.cached("b").is_none());

        // Disk cache has "a"
        let r2 = StreamResolver::new(None).with_disk_cache(path.clone());
        assert_eq!(r2.cached("a").unwrap().url, "u");

        // Invalidate removes from memory AND disk
        r.invalidate("a");
        assert!(r.cached("a").is_none());
        let r3 = StreamResolver::new(None).with_disk_cache(path.clone());
        assert!(r3.cached("a").is_none());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn netscape_cookie_conversion() {
        let n = netscape_cookies("Cookie: SID=a; __Secure-3PSID=b; bad");
        let lines: Vec<&str> = n.lines().collect();
        assert_eq!(lines.len(), 3);
        assert!(lines[1].ends_with("\tSID\ta"));
        assert!(lines[1].starts_with(".youtube.com\tTRUE\t/\tFALSE\t"));
        assert!(lines[2].contains("\tTRUE\t") && lines[2].ends_with("__Secure-3PSID\tb"));
        let jar = "# Netscape\n.youtube.com\tTRUE\t/\tTRUE\t0\tSID\tx\n";
        assert_eq!(netscape_cookies(jar), jar);
    }

    #[test]
    fn resolve_fresh_evicts_cache_and_uses_fresh_resolver() {
        let r = StreamResolver::new(Some("/nonexistent/yt-dlp".into()));
        let first = |_: &str| -> Result<StreamInfo, ApiError> {
            Ok(StreamInfo {
                url: "https://x/old?expire=9999999999".into(),
                expires_at: Some(9_999_999_999),
                ..Default::default()
            })
        };
        let second = |_: &str| -> Result<StreamInfo, ApiError> {
            Ok(StreamInfo {
                url: "https://x/new?expire=9999999999".into(),
                expires_at: Some(9_999_999_999),
                ..Default::default()
            })
        };

        assert_eq!(
            r.resolve("dQw4w9WgXcQ", Some(&first), Lane::Urgent).unwrap().url,
            "https://x/old?expire=9999999999"
        );
        // Normal resolve returns the cached entry without calling `second`.
        assert_eq!(
            r.resolve("dQw4w9WgXcQ", Some(&second), Lane::Urgent).unwrap().url,
            "https://x/old?expire=9999999999"
        );
        // Fresh resolve invalidates cache and returns `second`'s URL.
        assert_eq!(
            r.resolve_fresh_with("dQw4w9WgXcQ", Some(&second))
                .unwrap()
                .url,
            "https://x/new?expire=9999999999"
        );
        // Subsequent resolve sees the newly cached entry.
        assert_eq!(
            r.resolve("dQw4w9WgXcQ", Some(&first), Lane::Urgent).unwrap().url,
            "https://x/new?expire=9999999999"
        );
    }

    #[test]
    fn quality_format_and_clear_cache() {
        assert_eq!(
            format_for_quality(StreamQuality::Low),
            "bestaudio[abr<=80][ext=m4a]/bestaudio[ext=m4a]"
        );
        assert_eq!(
            format_for_quality(StreamQuality::Normal),
            "bestaudio[abr<=140][ext=m4a]/bestaudio[ext=m4a]"
        );
        assert_eq!(format_for_quality(StreamQuality::High), FORMAT);

        let r = StreamResolver::new(None);
        let fresh = StreamInfo {
            url: "https://x/u?expire=9999999999".into(),
            expires_at: Some(unix_now() + 3600),
            ..Default::default()
        };
        r.store("vid1", &fresh);
        assert!(r.cached("vid1").is_some());
        r.clear_cache();
        assert!(r.cached("vid1").is_none());
    }
}
