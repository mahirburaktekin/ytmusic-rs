//! Fast stream resolution: the InnerTube `/player` endpoint called directly,
//! with clients that return plain (unsigned) googlevideo urls. One HTTP
//! request (~0.3 s) instead of a yt-dlp run (several seconds).

use std::cmp::Reverse;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::{json, Value};
use ytm_core::{StreamInfo, StreamQuality};

use crate::client::{unix_now, Http};
use crate::error::ApiError;
use crate::stream::{expire_param, Lane};

pub(crate) const PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";

/// Index into [`CLIENTS`] of the last client that succeeded.
static PREFERRED_CLIENT: AtomicUsize = AtomicUsize::new(0);
/// Preferred stream quality: `0 = Low`, `1 = Normal`, `2 = High`.
static STREAM_QUALITY: AtomicU8 = AtomicU8::new(2);

pub(crate) fn set_quality(q: StreamQuality) {
    let v = match q {
        StreamQuality::Low => 0,
        StreamQuality::Normal => 1,
        StreamQuality::High => 2,
    };
    STREAM_QUALITY.store(v, Ordering::Relaxed);
}

pub(crate) fn current_quality() -> StreamQuality {
    match STREAM_QUALITY.load(Ordering::Relaxed) {
        0 => StreamQuality::Low,
        1 => StreamQuality::Normal,
        _ => StreamQuality::High,
    }
}

/// An InnerTube client identity for `/player`.
pub(crate) struct PlayerClient {
    pub name: &'static str,
    /// `X-YouTube-Client-Name`
    pub id: &'static str,
    pub version: &'static str,
    pub user_agent: &'static str,
    /// Extra `context.client` fields.
    pub extra: &'static [(&'static str, &'static str)],
}

/// Tried in order. Most reliable & fastest direct-URL clients first.
pub(crate) const CLIENTS: &[PlayerClient] = &[
    PlayerClient {
        name: "ANDROID",
        id: "3",
        version: "20.10.38",
        user_agent: "com.google.android.youtube/20.10.38 (Linux; U; Android 14) gzip",
        extra: &[
            ("osName", "Android"),
            ("osVersion", "14"),
            ("androidSdkVersion", "34"),
        ],
    },
    PlayerClient {
        name: "IOS",
        id: "5",
        version: "20.10.4",
        user_agent: "com.google.ios.youtube/20.10.4 (iPhone16,2; U; CPU iOS 18_3_2 like Mac OS X;)",
        extra: &[
            ("deviceMake", "Apple"),
            ("deviceModel", "iPhone16,2"),
            ("osName", "iPhone"),
            ("osVersion", "18.3.2.22D82"),
        ],
    },
    PlayerClient {
        name: "ANDROID_VR",
        id: "28",
        version: "1.65.10",
        user_agent: "com.google.android.apps.youtube.vr.oculus/1.65.10 (Linux; U; Android 12L; eureka-user Build/SQ3A.220605.009.A1) gzip",
        extra: &[
            ("deviceMake", "Oculus"),
            ("deviceModel", "Quest 3"),
            ("osName", "Android"),
            ("osVersion", "12L"),
            ("androidSdkVersion", "32"),
        ],
    },
];

fn player_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_connect(Some(Duration::from_secs(4)))
            .timeout_global(Some(Duration::from_secs(7)))
            .build()
            .into()
    })
}

fn probe_agent() -> &'static ureq::Agent {
    static AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    AGENT.get_or_init(|| {
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_connect(Some(Duration::from_secs(4)))
            .timeout_global(Some(Duration::from_secs(4)))
            .build()
            .into()
    })
}

pub(crate) fn request_body(
    c: &PlayerClient,
    video_id: &str,
    hl: &str,
    gl: &str,
    visitor: Option<&str>,
) -> Value {
    let mut client = json!({
        "clientName": c.name,
        "clientVersion": c.version,
        "hl": hl,
        "gl": gl,
    });
    for (k, v) in c.extra {
        // androidSdkVersion is a number in the real clients
        client[*k] = match v.parse::<u32>() {
            Ok(n) if *k == "androidSdkVersion" => json!(n),
            _ => json!(v),
        };
    }
    if let Some(vd) = visitor {
        client["visitorData"] = json!(vd);
    }
    json!({
        "context": { "client": client, "user": { "lockedSafetyMode": false } },
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    })
}

fn post_player(body: &Value, c: &PlayerClient) -> Result<Value, ApiError> {
    let payload = serde_json::to_vec(body)?;
    let mut resp = player_agent()
        .post(PLAYER_URL)
        .header("Content-Type", "application/json")
        .header("User-Agent", c.user_agent)
        .header("X-YouTube-Client-Name", c.id)
        .header("X-YouTube-Client-Version", c.version)
        .header("Origin", "https://www.youtube.com")
        .send(&payload[..])?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| ApiError::Http(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(ApiError::Status(status));
    }
    Ok(serde_json::from_str(&text)?)
}

/// Probe a 1-byte range using the resolving client's User-Agent.
fn probe_range(url: &str, user_agent: &str, range: &str) -> Result<(), ApiError> {
    use std::io::Read;
    let mut resp = probe_agent()
        .get(url)
        .header("User-Agent", user_agent)
        .header("Range", range)
        .call()?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(ApiError::Status(status));
    }
    resp.body_mut().as_reader().read_exact(&mut [0u8; 1])
        .map_err(|e| ApiError::Http(e.to_string()))?;
    Ok(())
}

/// Only on recovery. A valid first packet doesn't guarantee the rest of the song
/// is readable, and a working tail doesn't guarantee that byte zero is served.
pub(crate) fn verify_refresh(info: &StreamInfo) -> Result<(), ApiError> {
    let ua = info.user_agent.as_deref().unwrap_or("Mozilla/5.0");
    probe_range(&info.url, ua, "bytes=0-0")?;
    if info.content_length.is_some_and(|len| len > 1) {
        probe_range(&info.url, ua, &single_probe_range(info.content_length))?;
    }
    Ok(())
}

/// Choose a single-request 1-byte range probe: tail byte when `content_length`
/// is known (> 1), otherwise byte 0.
fn single_probe_range(content_length: Option<u64>) -> String {
    match content_length.filter(|&l| l > 1) {
        Some(len) => format!("bytes={}-{}", len - 1, len - 1),
        None => "bytes=0-0".to_string(),
    }
}

/// Single-request probe to verify a stream URL is downloadable.
fn probe_stream_single(url: &str, user_agent: &str, content_length: Option<u64>) -> bool {
    let range = single_probe_range(content_length);
    match probe_range(url, user_agent, &range) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("stream probe ({range}) failed: {e}");
            false
        }
    }
}

/// Iterate [`CLIENTS`] starting at `start % CLIENTS.len()` and wrapping around.
fn client_order(start: usize) -> impl Iterator<Item = (usize, &'static PlayerClient)> {
    let n = CLIENTS.len();
    let base = start % n;
    (0..n).map(move |offset| {
        let idx = (base + offset) % n;
        (idx, &CLIENTS[idx])
    })
}

/// On the fast path, `IOS` and `ANDROID` skip probing completely to save
/// ~600-1200 ms; only `ANDROID_VR` runs a single tail/head probe.
fn needs_fast_probe(client_name: &str) -> bool {
    client_name == "ANDROID_VR"
}

/// Total time the direct clients may spend on one track before giving up and
/// letting yt-dlp try (without it a bad network could cost 3 x (7 + 4) s).
const DIRECT_BUDGET: Duration = Duration::from_secs(8);

fn resolve_with_clients(
    http: &Http,
    video_id: &str,
    start: usize,
    always_probe: bool,
    budget: Duration,
    quality: StreamQuality,
) -> Result<StreamInfo, ApiError> {
    let mut last = ApiError::Parse("no player client tried".into());
    let started = std::time::Instant::now();
    for (idx, c) in client_order(start) {
        if started.elapsed() >= budget {
            log::warn!("direct clients out of time for {video_id}; falling back");
            break;
        }
        let t0 = std::time::Instant::now();
        // Never pass WEB_REMIX visitorData into mobile/VR /player requests.
        let body = request_body(c, video_id, &http.cfg.language, &http.cfg.region, None);
        let res = post_player(&body, c).and_then(|v| parse_player_response_with_quality(&v, quality));
        match res {
            Ok(mut info) => {
                if (always_probe || needs_fast_probe(c.name))
                    && !probe_stream_single(&info.url, c.user_agent, info.content_length)
                {
                    log::warn!("{} url for {video_id} failed probe", c.name);
                    last = ApiError::Parse(format!("{} url not downloadable", c.name));
                    continue;
                }
                PREFERRED_CLIENT.store(idx, Ordering::Relaxed);
                info.user_agent = Some(c.user_agent.to_string());
                log::info!(
                    "{} resolved {video_id} in {} ms",
                    c.name,
                    t0.elapsed().as_millis()
                );
                return Ok(info);
            }
            Err(e) => {
                log::warn!("{} could not resolve {video_id}: {e}", c.name);
                last = e;
            }
        }
    }
    Err(last)
}

/// Whether the direct (mobile/VR InnerTube) path works on this network.
///
/// On some networks every direct url is rejected (HTTP 403 on the media,
/// "sign in to confirm you're not a bot"): finding that out costs several
/// seconds, so the verdict is remembered on disk and the track the user is
/// waiting on never pays for a check again. Re-checks happen only on
/// background prefetches, so a network change is picked up without a click
/// ever waiting on it.
pub(crate) struct DirectGate {
    /// A direct client has passed a probe on this network.
    verified_ok: AtomicBool,
    /// Unix time until which the direct path counts as rejected.
    blocked_until: AtomicU64,
    /// Unix time from which a background prefetch may re-check a rejected path.
    bg_retry_at: AtomicU64,
    /// A verification is running (others skip direct meanwhile).
    verifying: AtomicBool,
    /// Where the verdict is kept between runs.
    path: Mutex<Option<PathBuf>>,
}

/// How long a rejection is remembered (also across restarts).
pub(crate) const DIRECT_BLOCK_SECS: u64 = 6 * 3600;
/// How often a background prefetch re-checks a rejected direct path.
pub(crate) const DIRECT_BG_RETRY_SECS: u64 = 15 * 60;
/// Time an unverified direct check may take on the track the user waits on.
const URGENT_VERIFY_BUDGET: Duration = Duration::from_secs(3);

/// What [`DirectGate::decide`] allows for one resolve.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum DirectPlan {
    /// Skip the direct path; go straight to yt-dlp.
    Skip,
    /// Known good: fast path (probe only `ANDROID_VR`).
    Fast,
    /// Unverified: probe every candidate within `budget`; the caller holds
    /// the `verifying` flag and must report via `verified` / `rejected`.
    Verify(Duration),
}

impl DirectGate {
    pub(crate) const fn new() -> Self {
        DirectGate {
            verified_ok: AtomicBool::new(false),
            blocked_until: AtomicU64::new(0),
            bg_retry_at: AtomicU64::new(0),
            verifying: AtomicBool::new(false),
            path: Mutex::new(None),
        }
    }

    /// Load a remembered rejection from `path` and keep saving there.
    pub(crate) fn load(&self, path: PathBuf, now: u64) {
        let saved = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .and_then(|v| v.get("blocked_until").and_then(Value::as_u64))
            .unwrap_or(0);
        if saved > now {
            self.blocked_until.store(saved, Ordering::Relaxed);
            // A background prefetch may re-check right away: the network may
            // have changed since the last run.
            self.bg_retry_at.store(now, Ordering::Relaxed);
            log::info!(
                "direct stream clients were rejected on this network earlier; using yt-dlp for {} more min",
                (saved - now) / 60
            );
        }
        if let Ok(mut p) = self.path.lock() {
            *p = Some(path);
        }
    }

    fn save(&self) {
        let Some(path) = self.path.lock().ok().and_then(|p| p.clone()) else {
            return;
        };
        let saved = json!({ "blocked_until": self.blocked_until.load(Ordering::Relaxed) });
        if let Ok(bytes) = serde_json::to_vec(&saved) {
            let _ = std::fs::write(path, bytes);
        }
    }

    pub(crate) fn decide(&self, lane: Lane, now: u64) -> DirectPlan {
        if self.verified_ok.load(Ordering::Relaxed) {
            return DirectPlan::Fast;
        }
        let blocked = now < self.blocked_until.load(Ordering::Relaxed);
        let budget = match lane {
            // The user is waiting: never re-check a rejected path here.
            Lane::Urgent if blocked => return DirectPlan::Skip,
            Lane::Urgent => URGENT_VERIFY_BUDGET,
            Lane::Background if blocked && now < self.bg_retry_at.load(Ordering::Relaxed) => {
                return DirectPlan::Skip
            }
            Lane::Background => DIRECT_BUDGET,
        };
        if self
            .verifying
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_err()
        {
            return DirectPlan::Skip;
        }
        DirectPlan::Verify(budget)
    }

    /// A direct url passed its probe: the path works here.
    pub(crate) fn verified(&self) {
        self.verified_ok.store(true, Ordering::Relaxed);
        self.verifying.store(false, Ordering::Release);
        if self.blocked_until.swap(0, Ordering::Relaxed) != 0 {
            log::info!("direct stream clients work on this network again");
            self.save();
        }
    }

    /// Every direct client was rejected: remember it.
    pub(crate) fn rejected(&self, now: u64) {
        self.verified_ok.store(false, Ordering::Relaxed);
        self.blocked_until.store(now + DIRECT_BLOCK_SECS, Ordering::Relaxed);
        self.bg_retry_at.store(now + DIRECT_BG_RETRY_SECS, Ordering::Relaxed);
        self.verifying.store(false, Ordering::Release);
        log::info!(
            "direct stream clients rejected on this network; using yt-dlp (re-checked in the background every {} min)",
            DIRECT_BG_RETRY_SECS / 60
        );
        self.save();
    }
}

static GATE: DirectGate = DirectGate::new();

pub(crate) fn reset_direct_state() {
    GATE.verified_ok.store(false, Ordering::Relaxed);
    GATE.blocked_until.store(0, Ordering::Relaxed);
    GATE.bg_retry_at.store(0, Ordering::Relaxed);
    GATE.save();
}

pub(crate) fn direct_verified() -> bool {
    GATE.verified_ok.load(Ordering::Relaxed)
}

/// Remember the direct-path verdict in `dir` between runs.
pub(crate) fn load_direct_state(dir: &Path) {
    GATE.load(dir.join("direct-stream-state.json"), unix_now());
}

/// Fast path: resolve `video_id` starting from the last successful client,
/// as far as [`DirectGate`] allows for `lane`.
pub(crate) fn resolve_direct(http: &Http, video_id: &str, lane: Lane) -> Result<StreamInfo, ApiError> {
    let start = PREFERRED_CLIENT.load(Ordering::Relaxed);
    match GATE.decide(lane, unix_now()) {
        DirectPlan::Skip => Err(ApiError::Parse(
            "direct clients rejected on this network".into(),
        )),
        DirectPlan::Fast => resolve_with_clients(http, video_id, start, false, DIRECT_BUDGET, current_quality()),
        DirectPlan::Verify(budget) => {
            match resolve_with_clients(http, video_id, start, true, budget, current_quality()) {
                Ok(info) => {
                    GATE.verified();
                    Ok(info)
                }
                Err(e) => {
                    GATE.rejected(unix_now());
                    Err(e)
                }
            }
        }
    }
}

/// Verified/refresh path (after a 403 mid-stream): rotate starting client by
/// +1 from `PREFERRED_CLIENT` and verify every candidate with a probe.
pub(crate) fn resolve_direct_verified(http: &Http, video_id: &str) -> Result<StreamInfo, ApiError> {
    let now = unix_now();
    if now < GATE.blocked_until.load(Ordering::Relaxed) {
        return Err(ApiError::Parse(
            "direct clients rejected on this network".into(),
        ));
    }
    let start = PREFERRED_CLIENT.load(Ordering::Relaxed).wrapping_add(1);
    match resolve_with_clients(http, video_id, start, true, DIRECT_BUDGET, current_quality()) {
        Ok(info) => {
            GATE.verified();
            Ok(info)
        }
        Err(e) => {
            GATE.rejected(unix_now());
            Err(e)
        }
    }
}

/// Download path: highest quality tier regardless of the playback setting,
/// every candidate verified with a probe (a download must not 403 halfway).
/// Skipped while the direct path is known to be rejected on this network.
pub(crate) fn resolve_direct_best(http: &Http, video_id: &str) -> Result<StreamInfo, ApiError> {
    if unix_now() < GATE.blocked_until.load(Ordering::Relaxed) {
        return Err(ApiError::Parse(
            "direct clients rejected on this network".into(),
        ));
    }
    let start = PREFERRED_CLIENT.load(Ordering::Relaxed);
    resolve_with_clients(http, video_id, start, true, DIRECT_BUDGET, StreamQuality::High)
}

fn is_default_audio_track(fmt: &Value) -> bool {
    match fmt.get("audioTrack") {
        None => true,
        Some(at) => at
            .get("audioIsDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    }
}

fn is_hls_url(url: &str) -> bool {
    url.contains(".m3u8") || url.contains("/manifest/hls")
}

/// Pick the best directly playable AAC (mp4a) audio format of a `/player` response
/// matching [`current_quality`]. Prefers AAC-LC (`mp4a.40.2`), avoids HLS `.m3u8`
/// URLs, and prefers the default/original audio track over dubbed tracks.
pub fn parse_player_response(v: &Value) -> Result<StreamInfo, ApiError> {
    parse_player_response_with_quality(v, current_quality())
}

/// Like [`parse_player_response`] with an explicit [`StreamQuality`] tier.
pub fn parse_player_response_with_quality(
    v: &Value,
    quality: StreamQuality,
) -> Result<StreamInfo, ApiError> {
    let status = v
        .pointer("/playabilityStatus/status")
        .and_then(Value::as_str)
        .unwrap_or("");
    if status != "OK" {
        let reason = v
            .pointer("/playabilityStatus/reason")
            .and_then(Value::as_str)
            .unwrap_or(status);
        return Err(ApiError::Parse(format!("not playable: {reason}")));
    }
    let sd = v
        .get("streamingData")
        .ok_or_else(|| ApiError::Parse("no streamingData".into()))?;
    let formats = sd
        .get("adaptiveFormats")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let candidates = formats.iter().filter(|f| {
        let mime = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
        let url = f.get("url").and_then(Value::as_str).unwrap_or("");
        mime.starts_with("audio/mp4")
            && mime.contains("mp4a")
            && !url.is_empty()
            && !is_hls_url(url)
    });
    let best = match quality {
        StreamQuality::Low => candidates.max_by_key(|f| {
            let mime = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
            let is_aac_lc = mime.contains("mp4a.40.2");
            let is_default = is_default_audio_track(f);
            let bitrate = f.get("bitrate").and_then(Value::as_u64).unwrap_or(u64::MAX);
            (is_default, bitrate <= 80_000, Reverse(bitrate), is_aac_lc)
        }),
        StreamQuality::Normal => candidates.max_by_key(|f| {
            let mime = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
            let is_aac_lc = mime.contains("mp4a.40.2");
            let is_default = is_default_audio_track(f);
            let bitrate = f.get("bitrate").and_then(Value::as_u64).unwrap_or(0);
            let dist = bitrate.abs_diff(128_000);
            (is_aac_lc, is_default, Reverse(dist), bitrate)
        }),
        StreamQuality::High => candidates.max_by_key(|f| {
            let mime = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
            let is_aac_lc = mime.contains("mp4a.40.2");
            let is_default = is_default_audio_track(f);
            let is_itag_141 = f.get("itag").and_then(Value::as_u64) == Some(141);
            let bitrate = f
                .get("bitrate")
                .or_else(|| f.get("averageBitrate"))
                .and_then(Value::as_u64)
                .unwrap_or(0);
            (is_aac_lc, is_default, bitrate, is_itag_141)
        }),
    }
    .ok_or_else(|| ApiError::Parse("no direct AAC audio format".into()))?;
    let url = best["url"].as_str().unwrap_or_default().to_string();
    let expires_at = sd
        .get("expiresInSeconds")
        .and_then(|e| {
            e.as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .or_else(|| e.as_u64())
        })
        .map(|s| unix_now() + s)
        .or_else(|| expire_param(&url));
    Ok(StreamInfo {
        mime: best
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or("audio/mp4")
            .to_string(),
        bitrate: best.get("bitrate").and_then(Value::as_u64).unwrap_or(0) as u32,
        content_length: best.get("contentLength").and_then(|c| {
            c.as_str()
                .and_then(|s| s.parse().ok())
                .or_else(|| c.as_u64())
        }),
        expires_at,
        loudness_db: v
            .pointer("/playerConfig/audioConfig/loudnessDb")
            .and_then(Value::as_f64)
            .map(|l| l as f32),
        user_agent: None,
        url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Value {
        serde_json::from_str(include_str!("../tests/fixtures/player_android_vr.json")).unwrap()
    }

    #[test]
    fn refresh_rejects_a_readable_header_with_a_forbidden_tail() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/test", server.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            for (range, status) in [("0-0", "206 Partial Content"), ("99-99", "403 Forbidden")] {
                let (mut socket, _) = server.accept().unwrap();
                let headers: Vec<_> = BufReader::new(&socket)
                    .lines()
                    .map(|l| l.unwrap().to_lowercase())
                    .take_while(|l| !l.is_empty())
                    .collect();
                assert!(headers.contains(&format!("range: bytes={range}")));
                assert!(headers.contains(&"user-agent: test-player".to_string()));
                write!(socket, "HTTP/1.1 {status}\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx").unwrap();
            }
        });
        let info = StreamInfo {
            url,
            content_length: Some(100),
            user_agent: Some("test-player".into()),
            ..Default::default()
        };
        assert!(matches!(verify_refresh(&info), Err(ApiError::Status(403))));
        worker.join().unwrap();
    }

    #[test]
    fn picks_best_direct_aac() {
        let s = parse_player_response(&fixture()).unwrap();
        assert!(s.url.contains("itag=141"), "{}", s.url);
        assert!(s.mime.starts_with("audio/mp4"));
        assert_eq!(s.content_length, Some(3_812_345));
        assert_eq!(s.bitrate, 260_000);
        assert!(s.expires_at.unwrap() > unix_now() + 20_000);
        assert_eq!(s.loudness_db, Some(-3.5));
        assert!(s.user_agent.is_none());
    }

    #[test]
    fn prefers_aac_lc_default_track_and_skips_hls() {
        let v = json!({
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "expiresInSeconds": "21600",
                "adaptiveFormats": [
                    {
                        "itag": 141,
                        "url": "https://manifest.googlevideo.com/api/manifest/hls_playlist/x.m3u8",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 320000
                    },
                    {
                        "itag": 140,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=140&dub=es",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 256000,
                        "audioTrack": {"displayName": "Spanish", "audioIsDefault": false}
                    },
                    {
                        "itag": 140,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=140&orig=1",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 128000,
                        "audioTrack": {"displayName": "English original", "audioIsDefault": true}
                    },
                    {
                        "itag": 139,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=139",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"",
                        "bitrate": 500000
                    }
                ]
            }
        });
        let s = parse_player_response(&v).unwrap();
        assert!(s.url.contains("orig=1"), "picked {}", s.url);

        // Falls back to non-LC mp4a only when no mp4a.40.2 exists.
        let v_fallback = json!({
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 139,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=139",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"",
                        "bitrate": 48000
                    }
                ]
            }
        });
        let s2 = parse_player_response(&v_fallback).unwrap();
        assert!(s2.url.contains("itag=139"));
    }

    #[test]
    fn rejects_unplayable_and_ciphered() {
        let v = json!({"playabilityStatus": {"status": "LOGIN_REQUIRED", "reason": "Sign in"}});
        assert!(matches!(parse_player_response(&v), Err(ApiError::Parse(m)) if m.contains("Sign in")));
        let v = json!({
            "playabilityStatus": {"status": "OK"},
            "streamingData": {"adaptiveFormats": [
                {"itag": 140, "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "signatureCipher": "s=..&url=.."}
            ]}
        });
        assert!(parse_player_response(&v).is_err());
    }

    #[test]
    fn direct_gate_remembers_rejection_and_spares_the_urgent_lane() {
        let path = std::env::temp_dir().join(format!("ytm-direct-gate-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let now = 1_000_000;

        // Unknown network: the first click verifies, with a short budget, and
        // a concurrent request does not stack a second check.
        let g = DirectGate::new();
        g.load(path.clone(), now);
        assert_eq!(g.decide(Lane::Urgent, now), DirectPlan::Verify(URGENT_VERIFY_BUDGET));
        assert_eq!(g.decide(Lane::Background, now), DirectPlan::Skip);
        g.rejected(now);

        // Rejected: urgent never re-checks; background waits for the retry time.
        assert_eq!(g.decide(Lane::Urgent, now + 1), DirectPlan::Skip);
        assert_eq!(g.decide(Lane::Background, now + 1), DirectPlan::Skip);
        let later = now + DIRECT_BG_RETRY_SECS;
        assert_eq!(g.decide(Lane::Urgent, later), DirectPlan::Skip);
        assert_eq!(g.decide(Lane::Background, later), DirectPlan::Verify(DIRECT_BUDGET));
        g.rejected(later);

        // Next run: remembered from disk, so the first click skips the probes
        // while a background prefetch may re-check at once.
        let g2 = DirectGate::new();
        g2.load(path.clone(), later + 10);
        assert_eq!(g2.decide(Lane::Urgent, later + 10), DirectPlan::Skip);
        assert_eq!(g2.decide(Lane::Background, later + 10), DirectPlan::Verify(DIRECT_BUDGET));
        g2.verified();
        assert_eq!(g2.decide(Lane::Urgent, later + 11), DirectPlan::Fast);

        // Working again: the saved rejection is cleared.
        let g3 = DirectGate::new();
        g3.load(path.clone(), later + 12);
        assert!(matches!(g3.decide(Lane::Urgent, later + 12), DirectPlan::Verify(_)));

        // The rejection expires after DIRECT_BLOCK_SECS.
        let g4 = DirectGate::new();
        g4.rejected(now);
        let g5 = DirectGate::new();
        std::fs::write(&path, br#"{"blocked_until":5}"#).unwrap();
        g5.load(path.clone(), now);
        assert!(matches!(g5.decide(Lane::Urgent, now), DirectPlan::Verify(_)));
        assert_eq!(g4.decide(Lane::Urgent, now + DIRECT_BLOCK_SECS - 1), DirectPlan::Skip);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn client_order_and_identity() {
        let names: Vec<&str> = CLIENTS.iter().map(|c| c.name).collect();
        assert_eq!(names, ["ANDROID", "IOS", "ANDROID_VR"]);

        let b_and = request_body(&CLIENTS[0], "abc", "tr", "TR", None);
        assert_eq!(b_and["context"]["client"]["clientName"], "ANDROID");
        assert_eq!(b_and["context"]["client"]["androidSdkVersion"], 34);
        assert!(b_and["context"]["client"].get("visitorData").is_none());
        assert_eq!(b_and["videoId"], "abc");

        let b_ios = request_body(&CLIENTS[1], "abc", "tr", "TR", None);
        assert_eq!(b_ios["context"]["client"]["clientName"], "IOS");

        let b_vr = request_body(&CLIENTS[2], "abc", "tr", "TR", Some("vd"));
        assert_eq!(b_vr["context"]["client"]["clientName"], "ANDROID_VR");
        assert_eq!(b_vr["context"]["client"]["androidSdkVersion"], 32);
        assert_eq!(b_vr["context"]["client"]["visitorData"], "vd");
    }

    #[test]
    fn client_order_wraps_around() {
        let names = |start| {
            client_order(start)
                .map(|(i, c)| (i, c.name))
                .collect::<Vec<_>>()
        };
        assert_eq!(names(0), vec![(0, "ANDROID"), (1, "IOS"), (2, "ANDROID_VR")]);
        assert_eq!(names(1), vec![(1, "IOS"), (2, "ANDROID_VR"), (0, "ANDROID")]);
        assert_eq!(names(2), vec![(2, "ANDROID_VR"), (0, "ANDROID"), (1, "IOS")]);
        assert_eq!(names(3), vec![(0, "ANDROID"), (1, "IOS"), (2, "ANDROID_VR")]);
    }

    #[test]
    fn fast_probe_policy_and_range() {
        assert!(!needs_fast_probe("IOS"));
        assert!(!needs_fast_probe("ANDROID"));
        assert!(needs_fast_probe("ANDROID_VR"));

        assert_eq!(single_probe_range(Some(1000)), "bytes=999-999");
        assert_eq!(single_probe_range(Some(2)), "bytes=1-1");
        assert_eq!(single_probe_range(Some(1)), "bytes=0-0");
        assert_eq!(single_probe_range(Some(0)), "bytes=0-0");
        assert_eq!(single_probe_range(None), "bytes=0-0");
    }

    #[test]
    fn selects_format_by_stream_quality() {
        let v = json!({
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 139,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=139",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.5\"",
                        "bitrate": 48000
                    },
                    {
                        "itag": 140,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=140",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 129000
                    },
                    {
                        "itag": 141,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=141",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 256000
                    }
                ]
            }
        });
        assert_eq!(
            parse_player_response_with_quality(&v, StreamQuality::Low)
                .unwrap()
                .bitrate,
            48_000
        );
        assert_eq!(
            parse_player_response_with_quality(&v, StreamQuality::Normal)
                .unwrap()
                .bitrate,
            129_000
        );
        assert_eq!(
            parse_player_response_with_quality(&v, StreamQuality::High)
                .unwrap()
                .bitrate,
            256_000
        );

        // Low falls back to lowest available when nothing is <= 80_000 bps.
        let v_no_low = json!({
            "playabilityStatus": {"status": "OK"},
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "itag": 140,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=140",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 128000
                    },
                    {
                        "itag": 141,
                        "url": "https://rr1.googlevideo.com/videoplayback?itag=141",
                        "mimeType": "audio/mp4; codecs=\"mp4a.40.2\"",
                        "bitrate": 256000
                    }
                ]
            }
        });
        assert_eq!(
            parse_player_response_with_quality(&v_no_low, StreamQuality::Low)
                .unwrap()
                .bitrate,
            128_000
        );
    }
}
