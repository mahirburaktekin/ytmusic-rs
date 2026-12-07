//! Audio stream resolution through `yt-dlp` (no signature deciphering here),
//! with an in-memory cache of not-yet-expired urls.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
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

/// Urls are dropped from the cache this many seconds before they expire.
const EXPIRY_MARGIN: u64 = 120;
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
        out = ydl.sanitize_info(info)
        sys.stdout.write(json.dumps({'ok': out}, separators=(',', ':')) + '\n')
    except Exception as e:
        sys.stdout.write(json.dumps({'err': str(e)}) + '\n')
    sys.stdout.flush()
"#;

struct WarmProcess {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
    stdout: std::io::BufReader<std::process::ChildStdout>,
}

impl Drop for WarmProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum WarmState {
    /// Not yet probed.
    Uninitialized,
    /// Running persistent Python `yt_dlp` worker.
    Ready(WarmProcess),
    /// Python or `yt_dlp` module not installed; use `yt-dlp` binary directly.
    Unavailable,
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
            let Some(stdin) = child.stdin.take() else {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            };
            let Some(stdout) = child.stdout.take() else {
                let _ = child.kill();
                let _ = child.wait();
                continue;
            };
            let mut reader = std::io::BufReader::new(stdout);
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok() && line.trim() == "READY" {
                log::info!("warm python yt_dlp worker ready ({exe})");
                return Some(WarmProcess {
                    child,
                    stdin,
                    stdout: reader,
                });
            }
            let _ = child.kill();
            let _ = child.wait();
        }
        None
    }

    fn resolve(&mut self, video_id: &str) -> Result<Value, ApiError> {
        use std::io::{BufRead, Write};
        writeln!(self.stdin, "{video_id}")
            .and_then(|_| self.stdin.flush())
            .map_err(|e| ApiError::YtDlp(format!("warm yt_dlp write failed: {e}")))?;
        let mut line = String::new();
        let n = self
            .stdout
            .read_line(&mut line)
            .map_err(|e| ApiError::YtDlp(format!("warm yt_dlp read failed: {e}")))?;
        if n == 0 {
            return Err(ApiError::YtDlp("warm yt_dlp exited unexpectedly".into()));
        }
        let v: Value =
            serde_json::from_str(&line).map_err(|e| ApiError::YtDlp(e.to_string()))?;
        if let Some(ok) = v.get("ok") {
            return Ok(ok.clone());
        }
        let err = v
            .get("err")
            .and_then(Value::as_str)
            .unwrap_or("unknown error");
        Err(ApiError::YtDlp(err.to_string()))
    }
}

const WARM_POOL_SIZE: usize = 2;

/// Resolves and caches stream urls.
pub(crate) struct StreamResolver {
    configured: Option<PathBuf>,
    cache: Mutex<HashMap<String, StreamInfo>>,
    /// Where resolved urls are kept between runs (urls live ~6 h).
    disk: Option<PathBuf>,
    /// Pool of persistent warm Python `yt_dlp` processes (avoids 1.5s PyInstaller boot per track
    /// and prevents background prefetches from blocking an interactive Play click).
    warm: [Mutex<WarmState>; WARM_POOL_SIZE],
    warm_rr: AtomicUsize,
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
            warm_rr: AtomicUsize::new(0),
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

    /// Initialize slot 0 of the warm Python `yt_dlp` pool (skipped when a custom `yt-dlp` binary is configured).
    pub(crate) fn prewarm(&self) {
        if self.configured.is_some() {
            return;
        }
        if let Ok(mut guard) = self.warm[0].lock() {
            self.ensure_warm_slot(&mut guard);
        }
    }

    fn acquire_warm_slot(&self) -> Option<std::sync::MutexGuard<'_, WarmState>> {
        let start = self.warm_rr.fetch_add(1, Ordering::Relaxed) % WARM_POOL_SIZE;
        // Prefer an idle worker immediately so a Play click never waits behind a background prefetch.
        for offset in 0..WARM_POOL_SIZE {
            let idx = (start + offset) % WARM_POOL_SIZE;
            if let Ok(guard) = self.warm[idx].try_lock() {
                return Some(guard);
            }
        }
        self.warm[start].lock().ok()
    }

    fn try_warm_yt_dlp(&self, video_id: &str) -> Option<Result<StreamInfo, ApiError>> {
        let mut guard = self.acquire_warm_slot()?;
        self.ensure_warm_slot(&mut guard);
        let WarmState::Ready(proc) = &mut *guard else {
            return None;
        };
        let t0 = Instant::now();
        match proc.resolve(video_id) {
            Ok(v) => {
                let res = parse_yt_dlp_json(&v);
                if res.is_ok() {
                    log::info!(
                        "warm yt_dlp resolved {video_id} in {} ms",
                        t0.elapsed().as_millis()
                    );
                }
                Some(res)
            }
            Err(e) => {
                // If the pipe broke / process died, reset so next call falls back cleanly.
                if proc.child.try_wait().ok().flatten().is_some() {
                    *guard = WarmState::Unavailable;
                }
                Some(Err(e))
            }
        }
    }

    /// Cache, then `direct` (fast InnerTube `/player`), then yt-dlp as the fallback.
    pub(crate) fn resolve(
        &self,
        video_id: &str,
        direct: Option<&dyn Fn(&str) -> Result<StreamInfo, ApiError>>,
    ) -> Result<StreamInfo, ApiError> {
        if video_id.is_empty()
            || !video_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(ApiError::InvalidArgument(format!(
                "bad video id {video_id:?}"
            )));
        }
        if let Some(s) = self.cached(video_id) {
            return Ok(s);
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
        if self.configured.is_none() {
            if let Some(res) = self.try_warm_yt_dlp(video_id) {
                match res {
                    Ok(info) => {
                        self.store(video_id, &info);
                        return Ok(info);
                    }
                    Err(e) => {
                        log::warn!("warm python yt_dlp failed for {video_id}: {e}");
                    }
                }
            }
        }
        let exe = find_yt_dlp(self.configured.as_deref()).ok_or(ApiError::YtDlpMissing)?;
        // www is about twice as fast as music.youtube.com for yt-dlp (no
        // extra music page and clients) and offers the same audio formats.
        let url = format!("https://www.youtube.com/watch?v={video_id}");
        let t0 = Instant::now();
        log::debug!("yt-dlp resolving {video_id}");
        let mut cmd = crate::auth::hidden_command(&exe);
        cmd.args([
            "--ignore-config",
            "--force-ipv4",
            "--no-warnings",
            "--no-playlist",
            "--no-check-formats",
            "--retries",
            "1",
            "--extractor-retries",
            "1",
            "--socket-timeout",
            "10",
            "-J",
            "-f",
            format_for_quality(crate::player::current_quality()),
        ]);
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
        self.store(video_id, &info);
        Ok(info)
    }

    /// Evict any cached url for `video_id` and resolve a fresh one using `direct`,
    /// falling back to `yt-dlp`.
    pub(crate) fn resolve_fresh_with(
        &self,
        video_id: &str,
        direct: Option<&dyn Fn(&str) -> Result<StreamInfo, ApiError>>,
    ) -> Result<StreamInfo, ApiError> {
        self.invalidate(video_id);
        self.resolve(video_id, direct)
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

    #[test]
    fn reads_expire() {
        let u = "https://rr1.googlevideo.com/videoplayback?expire=1765000000&ei=x&itag=140";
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
            r.resolve("dQw4w9WgXcQ", Some(&direct)),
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
            r.resolve("dQw4w9WgXcQ", Some(&ok)).unwrap().url,
            "https://x/?expire=9999999999"
        );
        // now cached: no resolver needed
        assert!(r.resolve("dQw4w9WgXcQ", Some(&direct)).is_ok());
    }

    #[test]
    fn rejects_weird_ids() {
        let r = StreamResolver::new(Some("/nonexistent/yt-dlp".into()));
        assert!(matches!(
            r.resolve("a b", None),
            Err(ApiError::InvalidArgument(_))
        ));
        assert!(matches!(
            r.resolve("dQw4w9WgXcQ", None),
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
            r.resolve("dQw4w9WgXcQ", Some(&first)).unwrap().url,
            "https://x/old?expire=9999999999"
        );
        // Normal resolve returns the cached entry without calling `second`.
        assert_eq!(
            r.resolve("dQw4w9WgXcQ", Some(&second)).unwrap().url,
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
            r.resolve("dQw4w9WgXcQ", Some(&first)).unwrap().url,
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
