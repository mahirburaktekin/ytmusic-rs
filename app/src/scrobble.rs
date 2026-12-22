//! ListenBrainz + Last.fm scrobbler (pure `ureq` + `serde_json` + RFC 1321 MD5).
//!
//! Runs all HTTP submissions on a single background worker thread so playback
//! and the UI are never blocked. Supports both ListenBrainz (`/1/submit-listens`)
//! and Last.fm (`track.updateNowPlaying` / `track.scrobble`) simultaneously.

use std::time::Duration;

use crossbeam_channel::{unbounded, Receiver, Sender};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// Default ListenBrainz API root URL.
pub const DEFAULT_LB_SERVER: &str = "https://api.listenbrainz.org";
const LASTFM_ENDPOINT: &str = "https://ws.audioscrobbler.com/2.0/";
const USER_AGENT: &str = concat!("ytmusic-rs/", env!("CARGO_PKG_VERSION"));

/// Configuration for ListenBrainz and Last.fm scrobbling.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScrobbleConfig {
    pub lb_enabled: bool,
    pub lb_token: String,
    pub lb_server: String,
    pub lastfm_enabled: bool,
    pub lastfm_api_key: String,
    pub lastfm_api_secret: String,
    pub lastfm_session_key: String,
}

impl Default for ScrobbleConfig {
    fn default() -> Self {
        Self {
            lb_enabled: false,
            lb_token: String::new(),
            lb_server: DEFAULT_LB_SERVER.to_owned(),
            lastfm_enabled: false,
            lastfm_api_key: String::new(),
            lastfm_api_secret: String::new(),
            lastfm_session_key: String::new(),
        }
    }
}

/// Track metadata submitted for Now Playing or Scrobble events.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScrobbleTrack {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: Option<u32>,
    pub started_unix: u64,
}

enum Cmd {
    SetConfig(ScrobbleConfig),
    NowPlaying(ScrobbleTrack),
    Scrobble(ScrobbleTrack),
    Shutdown,
}

/// Non-blocking scrobble worker bridge for ListenBrainz and Last.fm.
pub struct ScrobbleBridge {
    tx: Sender<Cmd>,
}

impl ScrobbleBridge {
    /// Spawn the background scrobbler worker with the given configuration.
    pub fn new(cfg: ScrobbleConfig) -> Self {
        let (tx, rx) = unbounded::<Cmd>();
        let spawned = std::thread::Builder::new()
            .name("ytm-scrobble".into())
            .spawn(move || worker(rx, cfg));
        if let Err(e) = spawned {
            log::error!("failed to spawn scrobble thread: {e}");
        }
        Self { tx }
    }

    /// Replace the active scrobbler configuration.
    pub fn set_config(&self, cfg: ScrobbleConfig) {
        let _ = self.tx.send(Cmd::SetConfig(cfg));
    }

    /// Submit a "now playing" notification to all enabled services.
    pub fn now_playing(&self, track: ScrobbleTrack) {
        let _ = self.tx.send(Cmd::NowPlaying(track));
    }

    /// Submit a completed listen / scrobble to all enabled services.
    pub fn scrobble(&self, track: ScrobbleTrack) {
        let _ = self.tx.send(Cmd::Scrobble(track));
    }
}

impl Drop for ScrobbleBridge {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
    }
}

/// Standard scrobble eligibility check:
/// - Tracks with a known duration must be at least 30 seconds long, and the
///   user must have listened for at least `min(240, duration / 2)` seconds.
/// - Tracks without a known duration are eligible after 240 seconds.
pub fn should_scrobble(listened_secs: u64, duration_secs: Option<u64>) -> bool {
    match duration_secs {
        Some(dur) => dur >= 30 && listened_secs >= (dur / 2).min(240),
        None => listened_secs >= 240,
    }
}

// ------------------------------------------------------------------ payloads

/// Build a ListenBrainz `/1/submit-listens` JSON payload.
pub fn build_listenbrainz_payload(track: &ScrobbleTrack, playing_now: bool) -> Value {
    let mut additional = Map::new();
    additional.insert("media_player".to_owned(), json!("ytmusic-rs"));
    additional.insert("submission_client".to_owned(), json!("ytmusic-rs"));
    additional.insert("submission_client_version".to_owned(), json!(env!("CARGO_PKG_VERSION")));
    if let Some(dur) = track.duration_secs.filter(|&d| d > 0) {
        additional.insert("duration".to_owned(), json!(dur));
    }

    let mut meta = Map::new();
    meta.insert("artist_name".to_owned(), json!(track.artist.trim()));
    meta.insert("track_name".to_owned(), json!(track.title.trim()));
    if !track.album.trim().is_empty() {
        meta.insert("release_name".to_owned(), json!(track.album.trim()));
    }
    meta.insert("additional_info".to_owned(), Value::Object(additional));

    let mut item = Map::new();
    if !playing_now {
        item.insert("listened_at".to_owned(), json!(track.started_unix));
    }
    item.insert("track_metadata".to_owned(), Value::Object(meta));

    json!({
        "listen_type": if playing_now { "playing_now" } else { "single" },
        "payload": [Value::Object(item)],
    })
}

/// Compute a Last.fm Web Services API signature:
/// `md5(concat(sorted_params_excluding_format_and_callback) + api_secret)`.
pub fn lastfm_signature(params: &[(&str, &str)], api_secret: &str) -> String {
    let mut sorted: Vec<(&str, &str)> = params
        .iter()
        .copied()
        .filter(|(k, _)| *k != "format" && *k != "callback")
        .collect();
    sorted.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));

    let mut raw = String::new();
    for (k, v) in sorted {
        raw.push_str(k);
        raw.push_str(v);
    }
    raw.push_str(api_secret);
    md5_hex(raw.as_bytes())
}

/// Build the signed `application/x-www-form-urlencoded` parameter list for Last.fm.
pub fn build_lastfm_form(
    cfg: &ScrobbleConfig,
    track: &ScrobbleTrack,
    playing_now: bool,
) -> Vec<(String, String)> {
    let method = if playing_now { "track.updateNowPlaying" } else { "track.scrobble" };
    let mut params: Vec<(String, String)> = vec![
        ("method".to_owned(), method.to_owned()),
        ("api_key".to_owned(), cfg.lastfm_api_key.trim().to_owned()),
        ("sk".to_owned(), cfg.lastfm_session_key.trim().to_owned()),
        ("artist".to_owned(), track.artist.trim().to_owned()),
        ("track".to_owned(), track.title.trim().to_owned()),
    ];
    if !playing_now {
        params.push(("timestamp".to_owned(), track.started_unix.to_string()));
    }
    if !track.album.trim().is_empty() {
        params.push(("album".to_owned(), track.album.trim().to_owned()));
    }
    if let Some(dur) = track.duration_secs.filter(|&d| d > 0) {
        params.push(("duration".to_owned(), dur.to_string()));
    }

    let sig_refs: Vec<(&str, &str)> =
        params.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let api_sig = lastfm_signature(&sig_refs, cfg.lastfm_api_secret.trim());
    params.push(("api_sig".to_owned(), api_sig));
    params.push(("format".to_owned(), "json".to_owned()));
    params
}

// ------------------------------------------------------------------ worker

fn worker(rx: Receiver<Cmd>, mut cfg: ScrobbleConfig) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(6)))
        .timeout_global(Some(Duration::from_secs(12)))
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .build()
        .into();

    while let Ok(cmd) = rx.recv() {
        match cmd {
            Cmd::Shutdown => break,
            Cmd::SetConfig(new_cfg) => cfg = new_cfg,
            Cmd::NowPlaying(track) => submit_all(&agent, &cfg, &track, true),
            Cmd::Scrobble(track) => submit_all(&agent, &cfg, &track, false),
        }
    }
}

fn submit_all(agent: &ureq::Agent, cfg: &ScrobbleConfig, track: &ScrobbleTrack, playing_now: bool) {
    if track.title.trim().is_empty() || track.artist.trim().is_empty() {
        return;
    }
    if cfg.lb_enabled && !cfg.lb_token.trim().is_empty() {
        if let Err(e) = submit_listenbrainz(agent, cfg, track, playing_now) {
            log::warn!("listenbrainz submit failed: {e}");
        }
    }
    if cfg.lastfm_enabled
        && !cfg.lastfm_api_key.trim().is_empty()
        && !cfg.lastfm_api_secret.trim().is_empty()
        && !cfg.lastfm_session_key.trim().is_empty()
    {
        if let Err(e) = submit_lastfm(agent, cfg, track, playing_now) {
            log::warn!("last.fm submit failed: {e}");
        }
    }
}

fn listenbrainz_endpoint(server: &str) -> String {
    let base = server.trim().trim_end_matches('/');
    let base = if base.is_empty() { DEFAULT_LB_SERVER } else { base };
    format!("{base}/1/submit-listens")
}

fn submit_listenbrainz(
    agent: &ureq::Agent,
    cfg: &ScrobbleConfig,
    track: &ScrobbleTrack,
    playing_now: bool,
) -> Result<(), String> {
    let url = listenbrainz_endpoint(&cfg.lb_server);
    let payload = build_listenbrainz_payload(track, playing_now);
    let body = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    let auth = format!("Token {}", cfg.lb_token.trim());
    let mut resp = agent
        .post(&url)
        .header("Authorization", &auth)
        .header("Content-Type", "application/json")
        .send(&body[..])
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    if (200..300).contains(&status) {
        log::debug!("listenbrainz {} ok ({status})", if playing_now { "playing_now" } else { "single" });
        Ok(())
    } else {
        let snippet = resp
            .body_mut()
            .with_config()
            .limit(4096)
            .read_to_string()
            .unwrap_or_default();
        Err(format!("HTTP {status}: {}", snippet.trim()))
    }
}

fn submit_lastfm(
    agent: &ureq::Agent,
    cfg: &ScrobbleConfig,
    track: &ScrobbleTrack,
    playing_now: bool,
) -> Result<(), String> {
    let form = build_lastfm_form(cfg, track, playing_now);
    let mut resp = agent
        .post(LASTFM_ENDPOINT)
        .send_form(form.iter().map(|(k, v)| (k.as_str(), v.as_str())))
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    let text = resp
        .body_mut()
        .with_config()
        .limit(8192)
        .read_to_string()
        .unwrap_or_default();
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}: {}", text.trim()));
    }
    if let Ok(v) = serde_json::from_str::<Value>(&text) {
        if let Some(code) = v.get("error").and_then(Value::as_u64) {
            let msg = v.get("message").and_then(Value::as_str).unwrap_or("unknown error");
            return Err(format!("API error {code}: {msg}"));
        }
    }
    log::debug!(
        "last.fm {} ok",
        if playing_now { "updateNowPlaying" } else { "scrobble" }
    );
    Ok(())
}

// ------------------------------------------------------------------ RFC 1321 MD5

const MD5_S: [u32; 64] = [
    7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
    5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
    4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
    6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
];

const MD5_K: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

/// Pure-Rust RFC 1321 MD5 digest formatted as 32 lowercase hexadecimal characters.
pub fn md5_hex(data: &[u8]) -> String {
    let mut a0: u32 = 0x6745_2301;
    let mut b0: u32 = 0xefcd_ab89;
    let mut c0: u32 = 0x98ba_dcfe;
    let mut d0: u32 = 0x1032_5476;

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut m = [0u32; 16];
        for (i, w) in chunk.as_chunks::<4>().0.iter().enumerate() {
            m[i] = u32::from_le_bytes(*w);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let tmp = a.wrapping_add(f).wrapping_add(MD5_K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(tmp.rotate_left(MD5_S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut out = String::with_capacity(32);
    for word in [a0, b0, c0, d0] {
        for byte in word.to_le_bytes() {
            use std::fmt::Write;
            let _ = write!(&mut out, "{byte:02x}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_track() -> ScrobbleTrack {
        ScrobbleTrack {
            title: "Bohemian Rhapsody".to_owned(),
            artist: "Queen".to_owned(),
            album: "A Night at the Opera".to_owned(),
            duration_secs: Some(354),
            started_unix: 1_700_000_000,
        }
    }

    #[test]
    fn md5_rfc1321_test_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(md5_hex(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(
            md5_hex(b"abcdefghijklmnopqrstuvwxyz"),
            "c3fcd3d76192e4007dfb496cca67e13b"
        );
        assert_eq!(
            md5_hex(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"),
            "d174ab98d277d9f5a5611c2c9f419d9f"
        );
        assert_eq!(
            md5_hex(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            ),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }

    #[test]
    fn lastfm_signature_sorts_params_and_excludes_format() {
        let params_a = [
            ("track", "Bohemian Rhapsody"),
            ("method", "track.scrobble"),
            ("artist", "Queen"),
            ("api_key", "MYKEY"),
            ("sk", "MYSK"),
            ("timestamp", "1700000000"),
            ("format", "json"),
            ("callback", "cb"),
        ];
        let params_b = [
            ("api_key", "MYKEY"),
            ("artist", "Queen"),
            ("method", "track.scrobble"),
            ("sk", "MYSK"),
            ("timestamp", "1700000000"),
            ("track", "Bohemian Rhapsody"),
        ];
        let sig_a = lastfm_signature(&params_a, "MYSECRET");
        let sig_b = lastfm_signature(&params_b, "MYSECRET");
        assert_eq!(sig_a, sig_b);

        let expected = md5_hex(
            b"api_keyMYKEYartistQueenmethodtrack.scrobbleskMYSKtimestamp1700000000trackBohemian RhapsodyMYSECRET",
        );
        assert_eq!(sig_a, expected);
    }

    #[test]
    fn lastfm_form_contains_signature_and_format() {
        let cfg = ScrobbleConfig {
            lastfm_enabled: true,
            lastfm_api_key: "k1".to_owned(),
            lastfm_api_secret: "s1".to_owned(),
            lastfm_session_key: "sk1".to_owned(),
            ..Default::default()
        };
        let track = sample_track();
        let np = build_lastfm_form(&cfg, &track, true);
        assert!(np.iter().any(|(k, v)| k == "method" && v == "track.updateNowPlaying"));
        assert!(!np.iter().any(|(k, _)| k == "timestamp"));
        assert!(np.iter().any(|(k, v)| k == "format" && v == "json"));
        assert!(np.iter().any(|(k, v)| k == "api_sig" && v.len() == 32));

        let sc = build_lastfm_form(&cfg, &track, false);
        assert!(sc.iter().any(|(k, v)| k == "method" && v == "track.scrobble"));
        assert!(sc.iter().any(|(k, v)| k == "timestamp" && v == "1700000000"));
    }

    #[test]
    fn listenbrainz_payload_formats_playing_now_and_single() {
        let track = sample_track();

        let np = build_listenbrainz_payload(&track, true);
        assert_eq!(np["listen_type"], "playing_now");
        assert!(np["payload"][0].get("listened_at").is_none());
        assert_eq!(np["payload"][0]["track_metadata"]["artist_name"], "Queen");
        assert_eq!(np["payload"][0]["track_metadata"]["track_name"], "Bohemian Rhapsody");
        assert_eq!(np["payload"][0]["track_metadata"]["release_name"], "A Night at the Opera");
        assert_eq!(np["payload"][0]["track_metadata"]["additional_info"]["duration"], 354);

        let single = build_listenbrainz_payload(&track, false);
        assert_eq!(single["listen_type"], "single");
        assert_eq!(single["payload"][0]["listened_at"], 1_700_000_000);

        let minimal = ScrobbleTrack {
            title: "Song".to_owned(),
            artist: "Artist".to_owned(),
            album: "  ".to_owned(),
            duration_secs: None,
            started_unix: 10,
        };
        let min_payload = build_listenbrainz_payload(&minimal, true);
        assert!(min_payload["payload"][0]["track_metadata"].get("release_name").is_none());
        assert!(min_payload["payload"][0]["track_metadata"]["additional_info"]
            .get("duration")
            .is_none());
    }

    #[test]
    fn should_scrobble_boundary_cases() {
        // Under 30 seconds: never scrobble.
        assert!(!should_scrobble(0, Some(0)));
        assert!(!should_scrobble(29, Some(29)));
        assert!(!should_scrobble(100, Some(29)));

        // Exactly 30 seconds: threshold is 15 seconds.
        assert!(!should_scrobble(14, Some(30)));
        assert!(should_scrobble(15, Some(30)));

        // Typical 3m20s track (200s): threshold is 100 seconds.
        assert!(!should_scrobble(99, Some(200)));
        assert!(should_scrobble(100, Some(200)));

        // Long 10m track (600s): capped at 240 seconds (4 minutes).
        assert!(!should_scrobble(239, Some(600)));
        assert!(should_scrobble(240, Some(600)));

        // Unknown duration: scrobble after 240 seconds.
        assert!(!should_scrobble(239, None));
        assert!(should_scrobble(240, None));
    }

    #[test]
    fn endpoint_normalization_and_disabled_bridge_lifecycle() {
        assert_eq!(listenbrainz_endpoint(""), "https://api.listenbrainz.org/1/submit-listens");
        assert_eq!(
            listenbrainz_endpoint("https://lb.example.org/"),
            "https://lb.example.org/1/submit-listens"
        );

        let bridge = ScrobbleBridge::new(ScrobbleConfig::default());
        bridge.now_playing(sample_track());
        bridge.scrobble(sample_track());
        bridge.set_config(ScrobbleConfig::default());
        drop(bridge);
    }
}
