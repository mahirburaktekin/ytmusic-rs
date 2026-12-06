//! Fast stream resolution: the InnerTube `/player` endpoint called directly,
//! with clients that return plain (unsigned) googlevideo urls. One HTTP
//! request (~0.3 s) instead of a yt-dlp run (several seconds).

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

/// Tried in order. Both give direct urls without signature deciphering.
pub(crate) const CLIENTS: &[PlayerClient] = &[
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
];

pub(crate) fn request_body(c: &PlayerClient, video_id: &str, hl: &str, gl: &str, visitor: Option<&str>) -> Value {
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

/// User-Agent the audio engine downloads with (ytm-player's default).
pub(crate) const DOWNLOAD_UA: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Resolve `video_id` with each client in turn; the first answer whose url
/// really downloads (checked with a 1-byte request) wins.
pub(crate) fn resolve_direct(http: &Http, video_id: &str) -> Result<StreamInfo, ApiError> {
    let mut last = ApiError::Parse("no player client tried".into());
    for c in CLIENTS {
        let t0 = std::time::Instant::now();
        let body = request_body(c, video_id, &http.cfg.language, &http.cfg.region, http.visitor().as_deref());
        let res = http
            .post_json(PLAYER_URL, &body, &[
                ("User-Agent", c.user_agent),
                ("X-YouTube-Client-Name", c.id),
                ("X-YouTube-Client-Version", c.version),
                ("Origin", "https://www.youtube.com"),
            ])
            .and_then(|v| parse_player_response(&v));
        match res {
            Ok(info) if !http.probe(&info.url, DOWNLOAD_UA) => {
                log::warn!("{} url for {video_id} is not downloadable", c.name);
                last = ApiError::Parse(format!("{} url not downloadable", c.name));
            }
            Ok(info) => {
                log::info!("{} resolved {video_id} in {} ms", c.name, t0.elapsed().as_millis());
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

/// Pick the best directly playable AAC (mp4a) audio format of a `/player` response.
pub fn parse_player_response(v: &Value) -> Result<StreamInfo, ApiError> {
    let status = v.pointer("/playabilityStatus/status").and_then(Value::as_str).unwrap_or("");
    if status != "OK" {
        let reason = v
            .pointer("/playabilityStatus/reason")
            .and_then(Value::as_str)
            .unwrap_or(status);
        return Err(ApiError::Parse(format!("not playable: {reason}")));
    }
    let sd = v.get("streamingData").ok_or_else(|| ApiError::Parse("no streamingData".into()))?;
    let formats = sd.get("adaptiveFormats").and_then(Value::as_array).cloned().unwrap_or_default();
    let best = formats
        .iter()
        .filter(|f| {
            let mime = f.get("mimeType").and_then(Value::as_str).unwrap_or("");
            mime.starts_with("audio/mp4") && mime.contains("mp4a") && f.get("url").and_then(Value::as_str).is_some()
        })
        .max_by_key(|f| f.get("bitrate").and_then(Value::as_u64).unwrap_or(0))
        .ok_or_else(|| ApiError::Parse("no direct AAC audio format".into()))?;
    let url = best["url"].as_str().unwrap_or_default().to_string();
    let expires_at = sd
        .get("expiresInSeconds")
        .and_then(|e| e.as_str().and_then(|s| s.parse::<u64>().ok()).or_else(|| e.as_u64()))
        .map(|s| unix_now() + s)
        .or_else(|| expire_param(&url));
    Ok(StreamInfo {
        mime: best.get("mimeType").and_then(Value::as_str).unwrap_or("audio/mp4").to_string(),
        bitrate: best.get("bitrate").and_then(Value::as_u64).unwrap_or(0) as u32,
        content_length: best
            .get("contentLength")
            .and_then(|c| c.as_str().and_then(|s| s.parse().ok()).or_else(|| c.as_u64())),
        expires_at,
        loudness_db: v
            .pointer("/playerConfig/audioConfig/loudnessDb")
            .and_then(Value::as_f64)
            .map(|l| l as f32),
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
    fn body_has_client_identity() {
        let b = request_body(&CLIENTS[0], "abc", "tr", "TR", Some("vd"));
        assert_eq!(b["context"]["client"]["clientName"], "ANDROID_VR");
        assert_eq!(b["context"]["client"]["androidSdkVersion"], 32);
        assert_eq!(b["context"]["client"]["visitorData"], "vd");
        assert_eq!(b["videoId"], "abc");
    }
}
