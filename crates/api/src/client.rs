//! HTTP transport: InnerTube context, headers and cookie (SAPISIDHASH) auth.

use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::error::ApiError;

/// Web origin of YouTube Music.
pub const ORIGIN: &str = "https://music.youtube.com";
/// Base url of the InnerTube API.
pub const API_BASE: &str = "https://music.youtube.com/youtubei/v1/";
/// `WEB_REMIX` client version sent in the request context.
pub const CLIENT_VERSION: &str = "1.20251201.01.00";
/// Android client used only for time-synced lyrics.
pub const ANDROID_CLIENT_VERSION: &str = "7.21.50";
/// Desktop browser user agent.
pub const USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Client configuration.
#[derive(Clone, Debug)]
pub struct Config {
    /// Interface language (`hl`), e.g. `"tr"`.
    pub language: String,
    /// Content region (`gl`), e.g. `"TR"`.
    pub region: String,
    /// Raw `Cookie` header copied from a signed-in browser session on
    /// music.youtube.com. Enables library, rating and playlist editing.
    pub cookie: Option<String>,
    /// Path of the `yt-dlp` executable; looked up on `PATH` when `None`.
    pub yt_dlp_path: Option<PathBuf>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            language: "tr".into(),
            region: "TR".into(),
            cookie: None,
            yt_dlp_path: None,
        }
    }
}

/// Which InnerTube client identity to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClientKind {
    WebRemix,
    AndroidMusic,
}

pub(crate) struct Http {
    agent: ureq::Agent,
    pub(crate) cfg: Config,
    /// (cookie header, SAPISID) when signed in; swappable at runtime.
    auth: RwLock<Option<(String, String)>>,
    visitor_data: Mutex<Option<String>>,
}

impl Http {
    pub(crate) fn new(cfg: Config) -> Result<Self, ApiError> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(25)))
            .user_agent(USER_AGENT)
            .build()
            .into();
        let auth = RwLock::new(parse_auth(cfg.cookie.as_deref())?);
        Ok(Http {
            agent,
            cfg,
            auth,
            visitor_data: Mutex::new(None),
        })
    }

    pub(crate) fn is_authenticated(&self) -> bool {
        self.auth.read().map(|a| a.is_some()).unwrap_or(false)
    }

    /// Replace (or clear, with `None`) the signed-in cookie.
    pub(crate) fn set_cookie(&self, cookie: Option<&str>) -> Result<(), ApiError> {
        let auth = parse_auth(cookie)?;
        if let Ok(mut g) = self.auth.write() {
            *g = auth;
        }
        Ok(())
    }

    pub(crate) fn require_auth(&self) -> Result<(), ApiError> {
        if self.is_authenticated() {
            Ok(())
        } else {
            Err(ApiError::NotAuthenticated)
        }
    }

    fn context(&self, kind: ClientKind) -> Value {
        let (name, version) = match kind {
            ClientKind::WebRemix => ("WEB_REMIX", CLIENT_VERSION),
            ClientKind::AndroidMusic => ("ANDROID_MUSIC", ANDROID_CLIENT_VERSION),
        };
        let mut client = json!({
            "clientName": name,
            "clientVersion": version,
            "hl": self.cfg.language,
            "gl": self.cfg.region,
        });
        // A visitor id belongs to a signed-out session: never mix it with the cookie.
        if !self.is_authenticated() {
            if let Some(v) = self.visitor() {
                client["visitorData"] = Value::String(v);
            }
        }
        json!({ "client": client, "user": {} })
    }

    /// POST `endpoint` (e.g. `"browse"`) with `body` merged into the context.
    /// `query` is appended to the url (e.g. `"&ctoken=..&continuation=.."`).
    pub(crate) fn post(&self, endpoint: &str, body: Value, query: &str) -> Result<Value, ApiError> {
        self.post_as(ClientKind::WebRemix, endpoint, body, query)
    }

    pub(crate) fn post_as(
        &self,
        kind: ClientKind,
        endpoint: &str,
        mut body: Value,
        query: &str,
    ) -> Result<Value, ApiError> {
        if !body.is_object() {
            body = json!({});
        }
        body["context"] = self.context(kind);
        let url = format!("{API_BASE}{endpoint}?prettyPrint=false{query}");
        let payload = serde_json::to_vec(&body)?;
        let mut req = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "*/*")
            .header("Origin", ORIGIN)
            .header("Referer", "https://music.youtube.com/")
            .header("X-Origin", ORIGIN);
        if kind == ClientKind::WebRemix {
            req = req
                .header("X-YouTube-Client-Name", "67")
                .header("X-YouTube-Client-Version", CLIENT_VERSION);
            let auth = self.auth.read().ok().and_then(|g| g.clone());
            if let Some((cookie, sapisid)) = &auth {
                req = req
                    .header("Cookie", cookie)
                    .header("Authorization", sapisid_hash(sapisid, unix_now()))
                    .header("X-Goog-AuthUser", "0");
            } else if let Some(v) = self.visitor_data.lock().ok().and_then(|g| g.clone()) {
                req = req.header("X-Goog-Visitor-Id", v);
            }
        }
        log::debug!("POST {endpoint}{query}");
        let mut resp = req.send(&payload[..])?;
        let status = resp.status().as_u16();
        let text = resp
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| ApiError::Http(e.to_string()))?;
        if !(200..300).contains(&status) {
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| crate::nav_str!(&v, "error", "message"))
                .unwrap_or_default();
            log::warn!("{endpoint}: HTTP {status} {msg}");
            return Err(ApiError::Status(status));
        }
        let v: Value = serde_json::from_str(&text)?;
        if kind == ClientKind::WebRemix && !self.is_authenticated() {
            self.remember_visitor(&v);
        }
        Ok(v)
    }

    pub(crate) fn visitor(&self) -> Option<String> {
        self.visitor_data.lock().ok().and_then(|g| g.clone())
    }

    /// POST a complete JSON body to an absolute url with extra headers
    /// (used for `/player` with non-web clients; no cookies are sent).
    pub(crate) fn post_json(&self, url: &str, body: &Value, headers: &[(&str, &str)]) -> Result<Value, ApiError> {
        let payload = serde_json::to_vec(body)?;
        let mut req = self.agent.post(url).header("Content-Type", "application/json");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let mut resp = req.send(&payload[..])?;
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
        // Do not remember this response's visitorData: it belongs to another
        // client and would break the music session.
        Ok(serde_json::from_str(&text)?)
    }

    /// True when `url` answers a 1-byte range request with `user_agent`
    /// (googlevideo urls of some clients 403 for other user agents).
    pub(crate) fn probe(&self, url: &str, user_agent: &str) -> bool {
        match self
            .agent
            .get(url)
            .header("User-Agent", user_agent)
            .header("Range", "bytes=0-0")
            .call()
        {
            Ok(r) => {
                let s = r.status().as_u16();
                if !(200..300).contains(&s) {
                    log::warn!("stream probe: HTTP {s}");
                }
                (200..300).contains(&s)
            }
            Err(e) => {
                log::warn!("stream probe failed: {e}");
                false
            }
        }
    }

    fn remember_visitor(&self, v: &Value) {
        if let Some(vd) = crate::nav_str!(v, "responseContext", "visitorData") {
            if let Ok(mut g) = self.visitor_data.lock() {
                if g.is_none() {
                    *g = Some(vd);
                }
            }
        }
    }
}

/// Current unix time in seconds.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parse_auth(cookie: Option<&str>) -> Result<Option<(String, String)>, ApiError> {
    let Some(c) = cookie.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    let sapisid = sapisid_from_cookie(c).ok_or_else(|| {
        ApiError::InvalidArgument("cookie has no SAPISID / __Secure-3PAPISID".into())
    })?;
    Ok(Some((c.to_string(), sapisid)))
}

/// Extract the SAPISID value from a raw cookie header.
pub(crate) fn sapisid_from_cookie(cookie: &str) -> Option<String> {
    let mut fallback = None;
    for part in cookie.split(';') {
        let Some((k, v)) = part.trim().split_once('=') else {
            continue;
        };
        let v = v.trim().trim_matches('"');
        match k.trim() {
            "__Secure-3PAPISID" if !v.is_empty() => return Some(v.to_string()),
            "SAPISID" if !v.is_empty() => fallback = Some(v.to_string()),
            _ => {}
        }
    }
    fallback
}

/// `SAPISIDHASH <ts>_<sha1("<ts> <sapisid> <origin>")>`
pub(crate) fn sapisid_hash(sapisid: &str, ts: u64) -> String {
    let digest = sha1_smol::Sha1::from(format!("{ts} {sapisid} {ORIGIN}"))
        .digest()
        .to_string();
    format!("SAPISIDHASH {ts}_{digest}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sapisid() {
        let c = "YSC=abc; SAPISID=plain/xyz; __Secure-3PAPISID=secure/xyz; HSID=1";
        assert_eq!(sapisid_from_cookie(c).as_deref(), Some("secure/xyz"));
        assert_eq!(sapisid_from_cookie("SAPISID=a").as_deref(), Some("a"));
        assert_eq!(sapisid_from_cookie("HSID=1"), None);
    }

    #[test]
    fn hashes_like_ytmusicapi() {
        // sha1("1700000000 abc https://music.youtube.com")
        let h = sapisid_hash("abc", 1_700_000_000);
        assert_eq!(
            h,
            "SAPISIDHASH 1700000000_2f3ec011e870f3fbd0238c090c2062c208cead32"
        );
    }

    #[test]
    fn signed_in_context_has_no_visitor_id() {
        let http = Http::new(Config { cookie: Some("SAPISID=abc; SID=x".into()), ..Default::default() }).unwrap();
        *http.visitor_data.lock().unwrap() = Some("vr-visitor".into());
        assert!(http.context(ClientKind::WebRemix)["client"].get("visitorData").is_none());
        http.set_cookie(None).unwrap();
        assert_eq!(http.context(ClientKind::WebRemix)["client"]["visitorData"], "vr-visitor");
    }

    #[test]
    fn cookie_without_sapisid_is_rejected() {
        let cfg = Config {
            cookie: Some("HSID=1".into()),
            ..Config::default()
        };
        assert!(matches!(Http::new(cfg), Err(ApiError::InvalidArgument(_))));
        let cfg = Config {
            cookie: Some("  ".into()),
            ..Config::default()
        };
        assert!(!Http::new(cfg).unwrap().is_authenticated());
    }
}
