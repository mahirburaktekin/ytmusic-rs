//! HTTP transport: InnerTube context, headers and cookie (SAPISIDHASH) auth.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::error::ApiError;

/// Web origin of YouTube Music.
pub const ORIGIN: &str = "https://music.youtube.com";
/// Base url of the InnerTube API.
pub const API_BASE: &str = "https://music.youtube.com/youtubei/v1/";
/// Web origin of main YouTube (used for comments).
pub const WEB_ORIGIN: &str = "https://www.youtube.com";
/// Base url of the main YouTube InnerTube API.
pub const WEB_API_BASE: &str = "https://www.youtube.com/youtubei/v1/";
/// `WEB_REMIX` client version sent in the request context.
pub const CLIENT_VERSION: &str = "1.20251201.01.00";
/// `WEB` client version sent for main YouTube endpoints (e.g. comments).
pub const WEB_CLIENT_VERSION: &str = "2.20251201.01.00";
/// Android client used only for time-synced lyrics.
pub const ANDROID_CLIENT_VERSION: &str = "7.21.50";

/// Desktop browser user agent matching the host platform.
#[cfg(windows)]
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
/// Desktop browser user agent matching the host platform.
#[cfg(target_os = "macos")]
pub const USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
/// Desktop browser user agent matching the host platform.
#[cfg(not(any(windows, target_os = "macos")))]
pub const USER_AGENT: &str =
    "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Minimum interval between disk writes of rotated cookies.
const COOKIE_SAVE_INTERVAL: Duration = Duration::from_secs(30);

static TMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Client configuration.
#[derive(Clone, Debug)]
pub struct Config {
    /// Interface language (`hl`), e.g. `"tr"`.
    pub language: String,
    /// Content region (`gl`), e.g. `"TR"`.
    pub region: String,
    /// Raw `Cookie` header copied from a signed-in browser session on
    /// music.youtube.com (or a Netscape `cookies.txt` export).
    /// Enables library, rating and playlist editing.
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
    Web,
}

/// Signed-in YouTube cookie store with `Set-Cookie` rotation and multi-hash auth.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CookieJar {
    cookies: BTreeMap<String, String>,
}

impl CookieJar {
    /// Parse cookies from a raw `Cookie` header (with optional leading `Cookie:`
    /// prefix and/or newlines) or a Netscape `cookies.txt` file.
    pub(crate) fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return CookieJar::default();
        }
        if looks_like_netscape(trimmed) {
            return Self::parse_netscape(trimmed, unix_now());
        }
        Self::parse_header(trimmed)
    }

    fn parse_netscape(jar: &str, now: u64) -> Self {
        // Track whether each entry came from `music.youtube.com` so it wins
        // over broader `.youtube.com` cookies on duplicate names.
        let mut entries: BTreeMap<String, (bool, String)> = BTreeMap::new();
        for line in jar.lines() {
            let line = line.strip_prefix("#HttpOnly_").unwrap_or(line).trim_end_matches('\r');
            if line.starts_with('#') || line.trim().is_empty() {
                continue;
            }
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() < 7 {
                continue;
            }
            let domain = f[0].trim().to_ascii_lowercase();
            let norm = domain.trim_start_matches('.');
            if !is_youtube_domain(norm) {
                continue;
            }
            if let Ok(exp) = f[4].trim().parse::<u64>() {
                if exp > 0 && exp <= now {
                    continue;
                }
            }
            let name = f[5].trim();
            let val = f[6].trim();
            if name.is_empty() || val.is_empty() {
                continue;
            }
            let is_music = norm == "music.youtube.com";
            match entries.get(name) {
                Some((existing_music, _)) if *existing_music && !is_music => {}
                _ => {
                    entries.insert(name.to_string(), (is_music, val.to_string()));
                }
            }
        }
        CookieJar {
            cookies: entries.into_iter().map(|(k, (_, v))| (k, v)).collect(),
        }
    }

    fn parse_header(raw: &str) -> Self {
        let mut cookies = BTreeMap::new();
        for line in raw.lines() {
            let mut line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = strip_cookie_prefix(line) {
                line = rest.trim();
            }
            for part in line.split(';') {
                let part = part.trim();
                let Some((k, v)) = part.split_once('=') else {
                    continue;
                };
                let k = k.trim();
                let v = v.trim();
                if !k.is_empty() && !v.is_empty() {
                    cookies.insert(k.to_string(), v.to_string());
                }
            }
        }
        CookieJar { cookies }
    }

    /// Return the primary SAPISID cookie value if any SAPISID variant exists.
    pub(crate) fn primary_sapisid(&self) -> Option<&str> {
        self.get_clean("__Secure-3PAPISID")
            .or_else(|| self.get_clean("SAPISID"))
            .or_else(|| self.get_clean("__Secure-1PAPISID"))
    }

    fn get_clean(&self, name: &str) -> Option<&str> {
        self.cookies
            .get(name)
            .map(|v| v.trim().trim_matches('"'))
            .filter(|v| !v.is_empty())
    }

    /// Build Chrome-compatible `Authorization` header combining `SAPISIDHASH`,
    /// `SAPISID1PHASH`, and `SAPISID3PHASH` for whichever SAPISID cookies exist.
    pub(crate) fn authorization_header(&self, ts: u64) -> Option<String> {
        let sapisid = self.get_clean("SAPISID");
        let sapisid_1p = self.get_clean("__Secure-1PAPISID");
        let sapisid_3p = self.get_clean("__Secure-3PAPISID");

        let mut parts = Vec::with_capacity(3);
        if let Some(v) = sapisid.or(sapisid_3p).or(sapisid_1p) {
            parts.push(sapisid_hash(v, ts));
        }
        if let Some(v) = sapisid_1p {
            parts.push(sapisid_hash_with_scheme("SAPISID1PHASH", v, ts));
        }
        if let Some(v) = sapisid_3p {
            parts.push(sapisid_hash_with_scheme("SAPISID3PHASH", v, ts));
        }
        if parts.is_empty() {
            None
        } else {
            Some(parts.join(" "))
        }
    }

    /// Serialize all cookies into a single `Cookie` header value.
    pub(crate) fn to_header(&self) -> String {
        self.cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ")
    }

    /// Merge a single `Set-Cookie` header value from a `music.youtube.com`
    /// response into this jar. Returns `true` if the jar changed.
    pub(crate) fn apply_set_cookie(&mut self, header: &str) -> bool {
        let mut parts = header.split(';');
        let Some(first) = parts.next() else {
            return false;
        };
        let Some((raw_name, raw_val)) = first.split_once('=') else {
            return false;
        };
        let name = raw_name.trim();
        let val = raw_val.trim();
        if name.is_empty() {
            return false;
        }

        let mut domain_ok = true;
        let mut path_ok = true;
        let mut delete = false;

        for attr in parts {
            let attr = attr.trim();
            if attr.is_empty() {
                continue;
            }
            if let Some((ak, av)) = attr.split_once('=') {
                let ak_low = ak.trim().to_ascii_lowercase();
                let av = av.trim();
                match ak_low.as_str() {
                    "domain" => {
                        let norm = av.to_ascii_lowercase();
                        let norm = norm.trim_start_matches('.');
                        domain_ok = is_youtube_domain(norm);
                    }
                    "path" => {
                        path_ok = av.is_empty() || av == "/";
                    }
                    "max-age" => {
                        if let Ok(secs) = av.parse::<i64>() {
                            if secs <= 0 {
                                delete = true;
                            }
                        }
                    }
                    "expires"
                        // Standard cookie deletion date (Thu, 01 Jan 1970 ...).
                        if (av.contains("1970") || av.contains("1969")) => {
                            delete = true;
                        }
                    _ => {}
                }
            }
        }

        if !domain_ok || !path_ok {
            return false;
        }

        if val.is_empty() || val.eq_ignore_ascii_case("EXPIRED") {
            delete = true;
        }

        if delete {
            // Never delete core SAPISID cookies via an individual Set-Cookie;
            // only an explicit sign-out clears the session.
            if is_core_sapisid(name) {
                return false;
            }
            return self.cookies.remove(name).is_some();
        }

        match self.cookies.get(name) {
            Some(existing) if existing == val => false,
            _ => {
                self.cookies.insert(name.to_string(), val.to_string());
                true
            }
        }
    }
}

fn is_core_sapisid(name: &str) -> bool {
    matches!(name, "SAPISID" | "__Secure-1PAPISID" | "__Secure-3PAPISID")
}

pub(crate) fn is_youtube_domain(norm_lower: &str) -> bool {
    norm_lower == "youtube.com"
        || norm_lower == "music.youtube.com"
        || norm_lower.ends_with(".youtube.com")
}

fn looks_like_netscape(raw: &str) -> bool {
    if raw.starts_with("# Netscape HTTP Cookie File") || raw.starts_with("#HttpOnly_") {
        return true;
    }
    raw.lines().any(|line| {
        let l = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        !l.starts_with('#') && l.split('\t').count() >= 7
    })
}

fn strip_cookie_prefix(line: &str) -> Option<&str> {
    let prefix = line.get(..7)?;
    if prefix.eq_ignore_ascii_case("cookie:") {
        Some(&line[7..])
    } else {
        None
    }
}

/// Receives the rotated `Cookie` header to persist (rate-limited).
pub type CookieSink = std::sync::Arc<dyn Fn(&str) + Send + Sync>;

pub(crate) struct Http {
    agent: ureq::Agent,
    pub(crate) cfg: Config,
    /// Signed-in cookie jar; swappable and rotatable at runtime.
    auth: RwLock<Option<CookieJar>>,
    visitor_data: Mutex<Option<String>>,
    cookie_sink: Option<CookieSink>,
    last_cookie_save: Mutex<Option<Instant>>,
}

impl Http {
    pub(crate) fn new(cfg: Config) -> Result<Self, ApiError> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_connect(Some(Duration::from_secs(10)))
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
            cookie_sink: None,
            last_cookie_save: Mutex::new(None),
        })
    }

    /// Persist rotated cookies atomically to `path` (rate-limited to 30s).
    pub(crate) fn with_cookie_file(self, path: PathBuf) -> Self {
        self.with_cookie_sink(std::sync::Arc::new(move |header: &str| {
            if let Err(e) = write_secret_atomic(&path, header.as_bytes()) {
                log::warn!("failed to persist rotated cookies to {}: {e}", path.display());
            }
        }))
    }

    /// Hand rotated cookies to `sink` (rate-limited to 30s), e.g. to save
    /// them in the OS credential store.
    pub(crate) fn with_cookie_sink(mut self, sink: CookieSink) -> Self {
        self.cookie_sink = Some(sink);
        self
    }

    pub(crate) fn is_authenticated(&self) -> bool {
        self.auth.read().map(|a| a.is_some()).unwrap_or(false)
    }

    /// Return the current serialized `Cookie` header when signed in.
    pub(crate) fn cookie_header(&self) -> Option<String> {
        self.auth
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(CookieJar::to_header))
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
            ClientKind::Web => ("WEB", WEB_CLIENT_VERSION),
        };
        let mut client = json!({
            "clientName": name,
            "clientVersion": version,
            "hl": self.cfg.language,
            "gl": self.cfg.region,
        });
        // A visitor id belongs to a signed-out session: never mix it with the cookie.
        if kind != ClientKind::Web && !self.is_authenticated() {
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
        let (api_base, origin, referer) = if kind == ClientKind::Web {
            (WEB_API_BASE, WEB_ORIGIN, "https://www.youtube.com/")
        } else {
            (API_BASE, ORIGIN, "https://music.youtube.com/")
        };
        let url = format!("{api_base}{endpoint}?prettyPrint=false{query}");
        let payload = serde_json::to_vec(&body)?;
        let mut req = self
            .agent
            .post(&url)
            .header("Content-Type", "application/json")
            .header("Accept", "*/*")
            .header("Origin", origin)
            .header("Referer", referer)
            .header("X-Origin", origin);
        let mut sent_auth = false;
        if kind == ClientKind::Web {
            req = req
                .header("X-YouTube-Client-Name", "1")
                .header("X-YouTube-Client-Version", WEB_CLIENT_VERSION);
        } else if kind == ClientKind::WebRemix {
            req = req
                .header("X-YouTube-Client-Name", "67")
                .header("X-YouTube-Client-Version", CLIENT_VERSION);
            let auth_headers = self.auth.read().ok().and_then(|g| {
                let jar = g.as_ref()?;
                let auth_val = jar.authorization_header(unix_now())?;
                Some((jar.to_header(), auth_val))
            });
            if let Some((cookie, auth_val)) = auth_headers {
                sent_auth = true;
                req = req
                    .header("Cookie", &cookie)
                    .header("Authorization", &auth_val)
                    .header("X-Goog-AuthUser", "0");
            } else if let Some(v) = self.visitor_data.lock().ok().and_then(|g| g.clone()) {
                req = req.header("X-Goog-Visitor-Id", v);
            }
        }
        log::debug!("POST {endpoint}{query}");
        let mut resp = req.send(&payload[..])?;
        let status = resp.status().as_u16();
        let set_cookies: Vec<String> = if kind == ClientKind::WebRemix && sent_auth {
            resp.headers()
                .get_all("set-cookie")
                .iter()
                .filter_map(|v| v.to_str().ok().map(str::to_string))
                .collect()
        } else {
            Vec::new()
        };
        let text = resp
            .body_mut()
            .with_config()
            .limit(32 * 1024 * 1024)
            .read_to_string()
            .map_err(|e| ApiError::Http(e.to_string()))?;

        if !set_cookies.is_empty() {
            self.merge_set_cookies(&set_cookies);
        }

        if !(200..300).contains(&status) {
            let msg = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|v| crate::nav_str!(&v, "error", "message"))
                .unwrap_or_default();
            if msg.is_empty() {
                log::warn!("{endpoint}: HTTP {status}");
            } else {
                log::warn!("{endpoint}: HTTP {status} ({msg})");
            }
            return Err(ApiError::Status(status));
        }
        let v: Value = serde_json::from_str(&text)?;
        if kind == ClientKind::WebRemix && !self.is_authenticated() {
            self.remember_visitor(&v);
        }
        Ok(v)
    }

    fn merge_set_cookies(&self, headers: &[String]) {
        let updated_header = {
            let Ok(mut guard) = self.auth.write() else {
                return;
            };
            let Some(jar) = guard.as_mut() else {
                return;
            };
            let mut changed = false;
            for sc in headers {
                if jar.apply_set_cookie(sc) {
                    changed = true;
                }
            }
            if changed {
                Some(jar.to_header())
            } else {
                None
            }
        };
        if let Some(header) = updated_header {
            self.maybe_persist_cookies(&header);
        }
    }

    fn maybe_persist_cookies(&self, header: &str) {
        let Some(sink) = &self.cookie_sink else {
            return;
        };
        let should_save = {
            let Ok(mut last) = self.last_cookie_save.lock() else {
                return;
            };
            let now = Instant::now();
            match *last {
                Some(prev) if now.duration_since(prev) < COOKIE_SAVE_INTERVAL => false,
                _ => {
                    *last = Some(now);
                    true
                }
            }
        };
        if should_save {
            sink(header);
        }
    }

    pub(crate) fn visitor(&self) -> Option<String> {
        self.visitor_data.lock().ok().and_then(|g| g.clone())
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

fn write_secret_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let id = TMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("cookie");
    let tmp = path.with_file_name(format!(".{file_name}.tmp.{}.{id}", std::process::id()));

    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    })();

    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Current unix time in seconds.
pub(crate) fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn parse_auth(cookie: Option<&str>) -> Result<Option<CookieJar>, ApiError> {
    let Some(c) = cookie.map(str::trim).filter(|c| !c.is_empty()) else {
        return Ok(None);
    };
    let jar = CookieJar::parse(c);
    if jar.primary_sapisid().is_none() {
        return Err(ApiError::InvalidArgument(
            "cookie has no SAPISID / __Secure-1PAPISID / __Secure-3PAPISID".into(),
        ));
    }
    Ok(Some(jar))
}

/// Extract the SAPISID value from a raw cookie header (or Netscape jar).
pub(crate) fn sapisid_from_cookie(cookie: &str) -> Option<String> {
    CookieJar::parse(cookie)
        .primary_sapisid()
        .map(str::to_string)
}

fn sapisid_hash_with_scheme(scheme: &str, sapisid: &str, ts: u64) -> String {
    let digest = sha1_smol::Sha1::from(format!("{ts} {sapisid} {ORIGIN}"))
        .digest()
        .to_string();
    format!("{scheme} {ts}_{digest}")
}

/// `SAPISIDHASH <ts>_<sha1("<ts> <sapisid> <origin>")>`
pub(crate) fn sapisid_hash(sapisid: &str, ts: u64) -> String {
    sapisid_hash_with_scheme("SAPISIDHASH", sapisid, ts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_sapisid() {
        let c = "YSC=abc; SAPISID=plain/xyz; __Secure-3PAPISID=secure/xyz; HSID=1";
        assert_eq!(sapisid_from_cookie(c).as_deref(), Some("secure/xyz"));
        assert_eq!(sapisid_from_cookie("SAPISID=a").as_deref(), Some("a"));
        assert_eq!(
            sapisid_from_cookie("__Secure-1PAPISID=one").as_deref(),
            Some("one")
        );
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
    fn multi_hash_authorization_header() {
        let jar = CookieJar::parse(
            "Cookie: SAPISID=abc;\n__Secure-1PAPISID=p1; __Secure-3PAPISID=p3; SID=s",
        );
        let auth = jar.authorization_header(1_700_000_000).unwrap();
        let parts: Vec<&str> = auth.split(' ').collect();
        assert_eq!(parts.len(), 6);
        assert_eq!(parts[0], "SAPISIDHASH");
        assert_eq!(
            parts[1],
            "1700000000_2f3ec011e870f3fbd0238c090c2062c208cead32"
        );
        assert_eq!(parts[2], "SAPISID1PHASH");
        assert_eq!(parts[4], "SAPISID3PHASH");
    }

    #[test]
    fn parses_netscape_and_devtools_formats() {
        let netscape = "# Netscape HTTP Cookie File\n\
            .youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tbase\n\
            music.youtube.com\tFALSE\t/\tTRUE\t0\tSAPISID\tmusic_wins\n\
            .youtube.com\tTRUE\t/\tTRUE\t1000\tEXPIRED_C\told\n\
            .google.com\tTRUE\t/\tTRUE\t0\tNID\tignore\n";
        let jar = CookieJar::parse(netscape);
        assert_eq!(jar.primary_sapisid(), Some("music_wins"));
        assert_eq!(jar.to_header(), "SAPISID=music_wins");

        let multiline = "Cookie: SAPISID=a;\r\n  SID=b\nHSID=c";
        let jar2 = CookieJar::parse(multiline);
        assert_eq!(jar2.to_header(), "HSID=c; SAPISID=a; SID=b");
    }

    #[test]
    fn set_cookie_rotation_and_protection() {
        let mut jar = CookieJar::parse("SAPISID=keep; SID=1; __Secure-1PSIDTS=old; SIDCC=a");
        // Valid rotation on .youtube.com
        assert!(jar.apply_set_cookie(
            "__Secure-1PSIDTS=newts; Domain=.youtube.com; Path=/; Secure; HttpOnly"
        ));
        assert_eq!(jar.cookies.get("__Secure-1PSIDTS").map(String::as_str), Some("newts"));
        // Unchanged value returns false
        assert!(!jar.apply_set_cookie("__Secure-1PSIDTS=newts; Domain=.youtube.com; Path=/"));
        // Wrong domain is ignored
        assert!(!jar.apply_set_cookie("SIDCC=evil; Domain=.google.com; Path=/"));
        assert_eq!(jar.cookies.get("SIDCC").map(String::as_str), Some("a"));
        // Max-Age=0 deletes normal cookies
        assert!(jar.apply_set_cookie("SIDCC=; Domain=.youtube.com; Path=/; Max-Age=0"));
        assert!(!jar.cookies.contains_key("SIDCC"));
        // Max-Age=0 NEVER deletes core SAPISID
        assert!(!jar.apply_set_cookie("SAPISID=; Domain=.youtube.com; Path=/; Max-Age=0"));
        assert_eq!(jar.cookies.get("SAPISID").map(String::as_str), Some("keep"));
    }

    #[test]
    fn persists_rotated_cookies_atomically_with_rate_limit() {
        let dir = std::env::temp_dir().join(format!(
            "ytm-cookie-persist-test-{}",
            std::process::id()
        ));
        let path = dir.join("cookie.txt");
        let _ = std::fs::remove_dir_all(&dir);

        let http = Http::new(Config {
            cookie: Some("SAPISID=abc; SIDCC=v1".into()),
            ..Default::default()
        })
        .unwrap()
        .with_cookie_file(path.clone());

        http.merge_set_cookies(&["SIDCC=v2; Domain=.youtube.com; Path=/".into()]);
        let saved = std::fs::read_to_string(&path).unwrap();
        assert_eq!(saved, "SAPISID=abc; SIDCC=v2");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        // Second immediate rotation updates memory but is rate-limited on disk.
        http.merge_set_cookies(&["SIDCC=v3; Domain=.youtube.com; Path=/".into()]);
        assert_eq!(http.cookie_header().as_deref(), Some("SAPISID=abc; SIDCC=v3"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "SAPISID=abc; SIDCC=v2");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn signed_in_context_has_no_visitor_id() {
        let http = Http::new(Config {
            cookie: Some("SAPISID=abc; SID=x".into()),
            ..Default::default()
        })
        .unwrap();
        *http.visitor_data.lock().unwrap() = Some("vr-visitor".into());
        assert!(http.context(ClientKind::WebRemix)["client"]
            .get("visitorData")
            .is_none());
        http.set_cookie(None).unwrap();
        assert_eq!(
            http.context(ClientKind::WebRemix)["client"]["visitorData"],
            "vr-visitor"
        );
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
