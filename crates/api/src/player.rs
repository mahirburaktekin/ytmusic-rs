//! Fast stream resolution: the InnerTube `/player` endpoint called directly,
//! with clients that return plain (unsigned) googlevideo urls. One HTTP
//! request (~0.3 s) instead of a yt-dlp run (several seconds).

use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{json, Value};
use ytm_core::StreamInfo;

use crate::client::{unix_now, Http};
use crate::error::ApiError;
use crate::stream::expire_param;

pub(crate) const PLAYER_URL: &str = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";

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

/// Tried in order. Most reliable direct-URL clients first.
pub(crate) const CLIENTS: &[PlayerClient] = &[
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

/// Probe a 1-byte range and optionally return the total size from `Content-Range`.
fn probe_range(url: &str, user_agent: &str, range: &str) -> Result<Option<u64>, String> {
    let resp = probe_agent()
        .get(url)
        .header("User-Agent", user_agent)
        .header("Range", range)
        .call()
        .map_err(|e| e.to_string())?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}"));
    }
    let total = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit_once('/'))
        .and_then(|(_, tot)| tot.trim().parse::<u64>().ok());
    Ok(total)
}

/// Verify both head (`bytes=0-0`) and tail (`bytes=(len-1)-(len-1)`) of a stream
/// url using the resolving client's User-Agent. Catches dead/throttled URLs
/// (e.g. ANDROID_VR returning 206 on byte 0 and 403 on the tail) in ~150 ms.
fn probe_stream(url: &str, user_agent: &str, content_length: Option<u64>) -> bool {
    let head_total = match probe_range(url, user_agent, "bytes=0-0") {
        Ok(total) => total,
        Err(e) => {
            log::warn!("stream head probe failed: {e}");
            return false;
        }
    };
    let len = content_length.or(head_total);
    if let Some(len) = len.filter(|&l| l > 1) {
        let tail = format!("bytes={}-{}", len - 1, len - 1);
        if let Err(e) = probe_range(url, user_agent, &tail) {
            log::warn!("stream tail probe ({tail}) failed: {e}");
            return false;
        }
    }
    true
}

/// Resolve `video_id` with each client in turn; the first answer whose url
/// passes both head and tail range probes with its client UA wins.
pub(crate) fn resolve_direct(http: &Http, video_id: &str) -> Result<StreamInfo, ApiError> {
    let mut last = ApiError::Parse("no player client tried".into());
    for c in CLIENTS {
        let t0 = std::time::Instant::now();
        // Never pass WEB_REMIX visitorData into mobile/VR /player requests.
        let body = request_body(c, video_id, &http.cfg.language, &http.cfg.region, None);
        let res = post_player(&body, c).and_then(|v| parse_player_response(&v));
        match res {
            Ok(mut info) => {
                if !probe_stream(&info.url, c.user_agent, info.content_length) {
                    log::warn!("{} url for {video_id} failed head/tail probe", c.name);
                    last = ApiError::Parse(format!("{} url not downloadable", c.name));
                    continue;
                }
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

/// Pick the best directly playable AAC (mp4a) audio format of a `/player` response.
/// Prefers AAC-LC (`mp4a.40.2`), avoids HLS `.m3u8` URLs, and prefers the
/// default/original audio track over dubbed tracks.
pub fn parse_player_response(v: &Value) -> Result<StreamInfo, ApiError> {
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
    let best = formats
        .iter()
        .filter(|f| {
            let mime = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
            let url = f.get("url").and_then(Value::as_str).unwrap_or("");
            mime.starts_with("audio/mp4")
                && mime.contains("mp4a")
                && !url.is_empty()
                && !is_hls_url(url)
        })
        .max_by_key(|f| {
            let mime = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
            let is_aac_lc = mime.contains("mp4a.40.2");
            let is_default = is_default_audio_track(f);
            let bitrate = f.get("bitrate").and_then(Value::as_u64).unwrap_or(0);
            (is_aac_lc, is_default, bitrate)
        })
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
    fn client_order_and_identity() {
        let names: Vec<&str> = CLIENTS.iter().map(|c| c.name).collect();
        assert_eq!(names, ["IOS", "ANDROID", "ANDROID_VR"]);

        let b_ios = request_body(&CLIENTS[0], "abc", "tr", "TR", None);
        assert_eq!(b_ios["context"]["client"]["clientName"], "IOS");
        assert!(b_ios["context"]["client"].get("visitorData").is_none());
        assert_eq!(b_ios["videoId"], "abc");

        let b_and = request_body(&CLIENTS[1], "abc", "tr", "TR", None);
        assert_eq!(b_and["context"]["client"]["clientName"], "ANDROID");
        assert_eq!(b_and["context"]["client"]["androidSdkVersion"], 34);

        let b_vr = request_body(&CLIENTS[2], "abc", "tr", "TR", Some("vd"));
        assert_eq!(b_vr["context"]["client"]["clientName"], "ANDROID_VR");
        assert_eq!(b_vr["context"]["client"]["androidSdkVersion"], 32);
        assert_eq!(b_vr["context"]["client"]["visitorData"], "vd");
    }
}
