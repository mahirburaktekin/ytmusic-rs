//! One-click "Sign in with Google" via an isolated Chromium/Edge/Chrome window
//! controlled over the Chrome DevTools Protocol (CDP) on loopback.
//!
//! Zero extra crate dependencies: uses a small RFC 6455 loopback WebSocket
//! client built directly on `std::net::TcpStream` + `sha1_smol`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::client::{is_youtube_domain, sapisid_from_cookie, unix_now};
use crate::error::ApiError;

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const WS_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_WS_HEADER_BYTES: usize = 16 * 1024;
const MAX_WS_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

const DEVTOOLS_PORT_TIMEOUT: Duration = Duration::from_secs(15);
const DEVTOOLS_PORT_POLL: Duration = Duration::from_millis(150);
const PHASE1_POLL: Duration = Duration::from_millis(150);
const EARLY_EXIT_THRESHOLD: Duration = Duration::from_millis(1500);
const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(300);

static NEXT_PROFILE_ID: AtomicU64 = AtomicU64::new(0);
static WS_NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------- browser discovery

/// Locate a Chromium-based browser executable (Chrome, Edge, Brave, Chromium,
/// Vivaldi) for isolated Google sign-in. Honors `YTM_AUTH_BROWSER` first.
pub fn find_chromium_browser() -> Option<PathBuf> {
    if let Some(env_val) = std::env::var_os("YTM_AUTH_BROWSER") {
        if !env_val.is_empty() {
            let p = PathBuf::from(&env_val);
            if is_executable_file(&p) {
                return Some(p);
            }
            if let Some(name) = env_val.to_str() {
                if let Some(found) = find_in_path(&[name]) {
                    return Some(found);
                }
            }
        }
    }

    #[cfg(windows)]
    {
        let bases: Vec<PathBuf> = ["ProgramFiles(x86)", "ProgramFiles", "LocalAppData"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(PathBuf::from)
            .collect();
        let rels = [
            r"Microsoft\Edge\Application\msedge.exe",
            r"Google\Chrome\Application\chrome.exe",
            r"BraveSoftware\Brave-Browser\Application\brave.exe",
            r"Vivaldi\Application\vivaldi.exe",
            r"Chromium\Application\chrome.exe",
        ];
        for rel in rels {
            for base in &bases {
                let p = base.join(rel);
                if is_executable_file(&p) {
                    return Some(p);
                }
            }
        }
        return find_in_path(&[
            "msedge.exe",
            "chrome.exe",
            "brave.exe",
            "vivaldi.exe",
            "chromium.exe",
        ]);
    }

    #[cfg(target_os = "macos")]
    {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Some(home) = std::env::var_os("HOME") {
            roots.push(PathBuf::from(home).join("Applications"));
        }
        let bundles = [
            "Google Chrome.app/Contents/MacOS/Google Chrome",
            "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "Brave Browser.app/Contents/MacOS/Brave Browser",
            "Chromium.app/Contents/MacOS/Chromium",
            "Vivaldi.app/Contents/MacOS/Vivaldi",
        ];
        for rel in bundles {
            for root in &roots {
                let p = root.join(rel);
                if is_executable_file(&p) {
                    return Some(p);
                }
            }
        }
        return find_in_path(&[
            "google-chrome",
            "chromium",
            "microsoft-edge",
            "brave-browser",
            "vivaldi",
        ]);
    }

    #[cfg(not(any(windows, target_os = "macos")))]
    {
        find_in_path(&[
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
            "microsoft-edge",
            "microsoft-edge-stable",
            "brave-browser",
            "brave",
            "vivaldi",
            "vivaldi-stable",
        ])
    }
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    let dirs: Vec<PathBuf> = std::env::split_paths(&path_var).collect();
    for name in names {
        for dir in &dirs {
            let p = dir.join(name);
            if is_executable_file(&p) {
                return Some(p);
            }
        }
    }
    None
}

fn is_executable_file(p: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(p) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

// ---------------------------------------------------------------- tiny base64

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn next_pseudo_random_bytes<const N: usize>() -> [u8; N] {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9E37_79B9_7F4A_7C15);
    let seq = WS_NONCE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id() as u64;
    let seed = format!("{nanos}:{seq}:{pid}");
    let digest = sha1_smol::Sha1::from(seed).digest().bytes();
    let mut out = [0u8; N];
    for i in 0..N {
        out[i] = digest[i % digest.len()];
    }
    out
}

fn ws_accept_key(sec_key: &str) -> String {
    let mut sha = sha1_smol::Sha1::new();
    sha.update(sec_key.as_bytes());
    sha.update(WS_GUID.as_bytes());
    base64_encode(&sha.digest().bytes())
}

// ---------------------------------------------------------------- RFC 6455 WS client

/// Minimal loopback RFC 6455 WebSocket client for Chrome DevTools Protocol.
pub(crate) struct WsClient {
    stream: TcpStream,
    buf: Vec<u8>,
    pos: usize,
}

impl WsClient {
    pub(crate) fn connect(port: u16, path: &str) -> Result<Self, ApiError> {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&addr, WS_TIMEOUT)
            .map_err(|e| ApiError::Http(format!("cdp ws connect failed: {e}")))?;
        stream
            .set_read_timeout(Some(WS_TIMEOUT))
            .map_err(|e| ApiError::Http(e.to_string()))?;
        stream
            .set_write_timeout(Some(WS_TIMEOUT))
            .map_err(|e| ApiError::Http(e.to_string()))?;
        let _ = stream.set_nodelay(true);

        let nonce: [u8; 16] = next_pseudo_random_bytes();
        let sec_key = base64_encode(&nonce);
        let expected_accept = ws_accept_key(&sec_key);

        // Intentionally omit `Origin` header: Chromium 111+ accepts loopback CDP
        // connections when no `Origin` header is sent.
        let req = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {sec_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .and_then(|_| stream.flush())
            .map_err(|e| ApiError::Http(format!("cdp ws handshake write failed: {e}")))?;

        let mut raw = Vec::with_capacity(512);
        let mut chunk = [0u8; 1024];
        let header_end = loop {
            let n = stream
                .read(&mut chunk)
                .map_err(|e| ApiError::Http(format!("cdp ws handshake read failed: {e}")))?;
            if n == 0 {
                return Err(ApiError::Http("cdp ws closed during handshake".into()));
            }
            raw.extend_from_slice(&chunk[..n]);
            if let Some(idx) = find_header_end(&raw) {
                break idx;
            }
            if raw.len() > MAX_WS_HEADER_BYTES {
                return Err(ApiError::Http("cdp ws handshake headers too large".into()));
            }
        };

        let header_str = std::str::from_utf8(&raw[..header_end])
            .map_err(|_| ApiError::Http("cdp ws handshake not utf-8".into()))?;
        let mut lines = header_str.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        if !status_line.starts_with("HTTP/1.1 101") && !status_line.starts_with("HTTP/1.0 101") {
            return Err(ApiError::Http(format!(
                "cdp ws upgrade rejected: {status_line}"
            )));
        }

        let accept_ok = lines.any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("sec-websocket-accept")
                    && v.trim() == expected_accept
            })
        });
        if !accept_ok {
            return Err(ApiError::Http(
                "cdp ws invalid Sec-WebSocket-Accept header".into(),
            ));
        }

        let leftover = raw[header_end + 4..].to_vec();
        Ok(WsClient {
            stream,
            buf: leftover,
            pos: 0,
        })
    }

    fn read_exact_bytes(&mut self, out: &mut [u8]) -> Result<(), ApiError> {
        let mut filled = 0;
        while filled < out.len() {
            if self.pos < self.buf.len() {
                let avail = self.buf.len() - self.pos;
                let take = avail.min(out.len() - filled);
                out[filled..filled + take].copy_from_slice(&self.buf[self.pos..self.pos + take]);
                self.pos += take;
                filled += take;
                if self.pos == self.buf.len() {
                    self.buf.clear();
                    self.pos = 0;
                }
            } else {
                let n = self
                    .stream
                    .read(&mut out[filled..])
                    .map_err(|e| ApiError::Http(format!("cdp ws read failed: {e}")))?;
                if n == 0 {
                    return Err(ApiError::Http("cdp ws unexpected EOF".into()));
                }
                filled += n;
            }
        }
        Ok(())
    }

    pub(crate) fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), ApiError> {
        let mask: [u8; 4] = next_pseudo_random_bytes();
        let mut frame = Vec::with_capacity(14 + payload.len());
        frame.push(0x80 | (opcode & 0x0F));
        let len = payload.len();
        if len <= 125 {
            frame.push(0x80 | (len as u8));
        } else if len <= 65_535 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            frame.push(b ^ mask[i & 3]);
        }
        self.stream
            .write_all(&frame)
            .and_then(|_| self.stream.flush())
            .map_err(|e| ApiError::Http(format!("cdp ws write failed: {e}")))
    }

    pub(crate) fn send_text(&mut self, text: &str) -> Result<(), ApiError> {
        self.send_frame(0x1, text.as_bytes())
    }

    pub(crate) fn recv_text(&mut self) -> Result<String, ApiError> {
        let mut msg = Vec::new();
        let mut in_msg = false;

        loop {
            let mut hdr = [0u8; 2];
            self.read_exact_bytes(&mut hdr)?;
            let fin = (hdr[0] & 0x80) != 0;
            let opcode = hdr[0] & 0x0F;
            let masked = (hdr[1] & 0x80) != 0;
            let len7 = hdr[1] & 0x7F;

            let payload_len: usize = match len7 {
                0..=125 => len7 as usize,
                126 => {
                    let mut ext = [0u8; 2];
                    self.read_exact_bytes(&mut ext)?;
                    u16::from_be_bytes(ext) as usize
                }
                127 => {
                    let mut ext = [0u8; 8];
                    self.read_exact_bytes(&mut ext)?;
                    let n = u64::from_be_bytes(ext);
                    if n > MAX_WS_MESSAGE_BYTES as u64 {
                        return Err(ApiError::Http("cdp ws frame exceeds limit".into()));
                    }
                    n as usize
                }
                _ => unreachable!(),
            };

            if payload_len > MAX_WS_MESSAGE_BYTES
                || msg.len().saturating_add(payload_len) > MAX_WS_MESSAGE_BYTES
            {
                return Err(ApiError::Http("cdp ws message exceeds limit".into()));
            }

            let mask_key = if masked {
                let mut m = [0u8; 4];
                self.read_exact_bytes(&mut m)?;
                Some(m)
            } else {
                None
            };

            let mut payload = vec![0u8; payload_len];
            if payload_len > 0 {
                self.read_exact_bytes(&mut payload)?;
            }
            if let Some(m) = mask_key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= m[i & 3];
                }
            }

            match opcode {
                // Ping -> reply with Pong carrying identical payload
                0x9 => {
                    self.send_frame(0xA, &payload)?;
                }
                // Pong -> ignore
                0xA => {}
                // Close -> echo Close and stop
                0x8 => {
                    let _ = self.send_frame(0x8, &[]);
                    return Err(ApiError::Http("cdp ws closed by peer".into()));
                }
                // Text or Binary data start
                0x1 | 0x2 => {
                    msg.clear();
                    msg.extend_from_slice(&payload);
                    in_msg = true;
                    if fin {
                        return String::from_utf8(msg)
                            .map_err(|e| ApiError::Parse(format!("cdp ws utf8: {e}")));
                    }
                }
                // Continuation frame
                0x0 => {
                    if !in_msg {
                        return Err(ApiError::Http("unexpected ws continuation frame".into()));
                    }
                    msg.extend_from_slice(&payload);
                    if fin {
                        return String::from_utf8(msg)
                            .map_err(|e| ApiError::Parse(format!("cdp ws utf8: {e}")));
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn cdp_call(&mut self, id: u64, method: &str) -> Result<Value, ApiError> {
        let cmd = json!({ "id": id, "method": method }).to_string();
        self.send_text(&cmd)?;
        for _ in 0..256 {
            let text = self.recv_text()?;
            let v: Value = serde_json::from_str(&text)?;
            if v.get("id").and_then(Value::as_u64) == Some(id) {
                if let Some(err) = v.get("error") {
                    let msg = err
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("CDP command error");
                    return Err(ApiError::Rejected(msg.to_string()));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
        }
        Err(ApiError::Http("cdp response not received".into()))
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

// ---------------------------------------------------------------- RAII browser guard

struct BrowserGuard {
    child: Option<Child>,
    profile_dir: PathBuf,
    ws_endpoint: Option<(u16, String)>,
    closed_gracefully: bool,
}

impl Drop for BrowserGuard {
    fn drop(&mut self) {
        if !self.closed_gracefully {
            if let Some((port, ref path)) = self.ws_endpoint {
                if let Ok(mut ws) = WsClient::connect(port, path) {
                    let _ = ws.send_text(r#"{"id":99,"method":"Browser.close"}"#);
                    self.closed_gracefully = true;
                }
            }
        }

        if let Some(mut child) = self.child.take() {
            if self.closed_gracefully {
                // Give Chromium a brief moment to flush and exit cleanly before killing.
                for _ in 0..10 {
                    match child.try_wait() {
                        Ok(Some(_)) => break,
                        _ => std::thread::sleep(Duration::from_millis(50)),
                    }
                }
            }
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
                let _ = child.wait();
            }
        }

        // Retry removing the isolated temp profile directory (5 attempts x 200 ms).
        for attempt in 0..5 {
            if !self.profile_dir.exists() {
                break;
            }
            if std::fs::remove_dir_all(&self.profile_dir).is_ok() {
                break;
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

// ---------------------------------------------------------------- Google sign-in flow

fn sanitize_lang(lang: &str) -> String {
    let cleaned: String = lang
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(16)
        .collect();
    if cleaned.is_empty() {
        "en".to_string()
    } else {
        cleaned
    }
}

fn read_devtools_active_port(profile_dir: &Path) -> Option<(u16, String)> {
    let text = std::fs::read_to_string(profile_dir.join("DevToolsActivePort")).ok()?;
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let port: u16 = lines.next()?.parse().ok()?;
    let ws_path = lines.next()?;
    if port == 0 || !ws_path.starts_with('/') {
        return None;
    }
    Some((port, ws_path.to_string()))
}

/// Filter CDP `Storage.getCookies` response into a `Cookie` header for
/// `youtube.com`, skipping expired entries and preferring `music.youtube.com`
/// on duplicate names.
pub(crate) fn cookies_from_cdp(cookies: &[Value], now: u64) -> String {
    let mut map: BTreeMap<String, (bool, String)> = BTreeMap::new();
    for c in cookies {
        let Some(domain) = c.get("domain").and_then(Value::as_str) else {
            continue;
        };
        let norm = domain.trim().to_ascii_lowercase();
        let norm = norm.trim_start_matches('.');
        if !is_youtube_domain(norm) {
            continue;
        }
        // CDP reports expires = -1 (or 0) for session cookies, else unix seconds.
        if let Some(exp) = c.get("expires").and_then(Value::as_f64) {
            if exp > 0.0 && exp <= now as f64 {
                continue;
            }
        }
        let name = c.get("name").and_then(Value::as_str).unwrap_or("").trim();
        let val = c.get("value").and_then(Value::as_str).unwrap_or("").trim();
        if name.is_empty() || val.is_empty() {
            continue;
        }
        let is_music = norm == "music.youtube.com";
        match map.get(name) {
            Some((existing_music, _)) if *existing_music && !is_music => {}
            _ => {
                map.insert(name.to_string(), (is_music, val.to_string()));
            }
        }
    }
    map.into_iter()
        .map(|(k, (_, v))| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn has_session_cookie(header: &str) -> bool {
    header.split(';').any(|part| {
        let Some((k, v)) = part.trim().split_once('=') else {
            return false;
        };
        let v = v.trim();
        !v.is_empty() && matches!(k.trim(), "SID" | "__Secure-3PSID" | "LOGIN_INFO")
    })
}

fn phase1_args(profile_dir: &Path, login_url: &str) -> Vec<String> {
    vec![
        format!("--user-data-dir={}", profile_dir.display()),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-background-mode".to_string(),
        "--window-size=920,760".to_string(),
        login_url.to_string(),
    ]
}

fn phase2_args(profile_dir: &Path) -> Vec<String> {
    vec![
        "--headless=new".to_string(),
        "--remote-debugging-port=0".to_string(),
        format!("--user-data-dir={}", profile_dir.display()),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-background-mode".to_string(),
        "about:blank".to_string(),
    ]
}

fn profile_lock_exists(profile_dir: &Path) -> bool {
    // Use symlink_metadata so Chromium's dangling `SingletonLock` symlink on
    // Unix is detected just like Windows' regular `lockfile`.
    ["lockfile", "SingletonLock"]
        .iter()
        .any(|name| std::fs::symlink_metadata(profile_dir.join(name)).is_ok())
}

/// 2-phase Google Sign-In on an isolated browser profile:
/// - Phase 1 launches a normal browser with zero debugging/automation flags so
///   Google does not reject the sign-in flow; waits until the user closes it.
/// - Phase 2 launches the same browser offline (`about:blank`, `--headless=new`,
///   `--remote-debugging-port=0`), reads YouTube cookies via CDP
///   `Storage.getCookies`, verifies with `verify`, and cleans up `profile_dir`.
pub fn sign_in_google(
    auth_dir: Option<&Path>,
    language: &str,
    cancel: &AtomicBool,
    verify: impl Fn(&str) -> bool,
) -> Result<String, ApiError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(ApiError::Rejected("sign-in cancelled".into()));
    }
    let browser = find_chromium_browser().ok_or_else(|| {
        ApiError::Rejected(
            "no Chromium-based browser (Chrome, Edge, Brave, Chromium, Vivaldi) found".into(),
        )
    })?;

    let base = auth_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(std::env::temp_dir);
    let seq = NEXT_PROFILE_ID.fetch_add(1, Ordering::Relaxed);
    let profile_dir = base.join(format!("auth-tmp-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&profile_dir)
        .map_err(|e| ApiError::Http(format!("cannot create auth profile dir: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&profile_dir, std::fs::Permissions::from_mode(0o700));
    }

    let lang = sanitize_lang(language);
    let login_url = format!(
        "https://accounts.google.com/ServiceLogin?service=youtube&uilel=3&passive=true&continue=https%3A%2F%2Fwww.youtube.com%2Fsignin%3Faction_handle_signin%3Dtrue%26app%3Ddesktop%26next%3Dhttps%253A%252F%252Fmusic.youtube.com%252F&hl={lang}"
    );

    // ---------------- Phase 1: normal browser, ZERO debug/automation flags ----------------
    let phase1_started = Instant::now();
    let deadline = phase1_started + SIGN_IN_TIMEOUT;

    let child1 = Command::new(&browser)
        .args(phase1_args(&profile_dir, &login_url))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            let _ = std::fs::remove_dir_all(&profile_dir);
            ApiError::Http(format!("failed to launch browser {}: {e}", browser.display()))
        })?;

    let mut guard = BrowserGuard {
        child: Some(child1),
        profile_dir: profile_dir.clone(),
        ws_endpoint: None,
        closed_gracefully: false,
    };

    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ApiError::Rejected("sign-in cancelled".into()));
        }
        if Instant::now() >= deadline {
            return Err(ApiError::Rejected("sign-in timed out".into()));
        }
        if let Some(child) = guard.child.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) => {
                    guard.child = None;
                    break;
                }
                Ok(None) => {}
                Err(e) => {
                    return Err(ApiError::Http(format!("browser wait failed: {e}")));
                }
            }
        } else {
            break;
        }
        std::thread::sleep(PHASE1_POLL);
    }

    // If the launcher process spawned a detached child and exited early (< 1.5 s)
    // while the profile lock file still exists, wait until the lock is released.
    if phase1_started.elapsed() < EARLY_EXIT_THRESHOLD && profile_lock_exists(&profile_dir) {
        while profile_lock_exists(&profile_dir) {
            if cancel.load(Ordering::Relaxed) {
                return Err(ApiError::Rejected("sign-in cancelled".into()));
            }
            if Instant::now() >= deadline {
                return Err(ApiError::Rejected("sign-in timed out".into()));
            }
            std::thread::sleep(PHASE1_POLL);
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Err(ApiError::Rejected("sign-in cancelled".into()));
    }

    // ---------------- Phase 2: offline headless CDP cookie extraction ----------------
    let _ = std::fs::remove_file(profile_dir.join("DevToolsActivePort"));

    let child2 = Command::new(&browser)
        .args(phase2_args(&profile_dir))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| {
            ApiError::Http(format!(
                "failed to launch headless browser {}: {e}",
                browser.display()
            ))
        })?;
    guard.child = Some(child2);

    let port_deadline = Instant::now() + DEVTOOLS_PORT_TIMEOUT;
    let (port, ws_path) = loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(ApiError::Rejected("sign-in cancelled".into()));
        }
        if let Some(child) = guard.child.as_mut() {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return Err(ApiError::Http(
                    "headless browser exited before exposing DevToolsActivePort".into(),
                ));
            }
        }
        if let Some(ep) = read_devtools_active_port(&profile_dir) {
            break ep;
        }
        if Instant::now() >= port_deadline {
            return Err(ApiError::Http(
                "browser did not expose DevToolsActivePort in time".into(),
            ));
        }
        std::thread::sleep(DEVTOOLS_PORT_POLL);
    };
    guard.ws_endpoint = Some((port, ws_path.clone()));

    let mut ws = WsClient::connect(port, &ws_path)?;
    let result = ws.cdp_call(1, "Storage.getCookies")?;
    let _ = ws.send_text(r#"{"id":2,"method":"Browser.close"}"#);
    guard.closed_gracefully = true;

    let header = result
        .get("cookies")
        .and_then(Value::as_array)
        .map(|arr| cookies_from_cdp(arr, unix_now()))
        .unwrap_or_default();

    if sapisid_from_cookie(&header).is_some()
        && has_session_cookie(&header)
        && verify(&header)
    {
        return Ok(header);
    }

    Err(ApiError::Rejected(
        "Google oturumu tamamlanamadı; giriş yaptıktan sonra pencereyi kapatın.".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn read_ws_frame_from_client(stream: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut hdr = [0u8; 2];
        stream.read_exact(&mut hdr).unwrap();
        let opcode = hdr[0] & 0x0F;
        let masked = (hdr[1] & 0x80) != 0;
        assert!(masked, "RFC 6455 requires client frames to be masked");
        let len7 = hdr[1] & 0x7F;
        let len = match len7 {
            0..=125 => len7 as usize,
            126 => {
                let mut b = [0u8; 2];
                stream.read_exact(&mut b).unwrap();
                u16::from_be_bytes(b) as usize
            }
            127 => {
                let mut b = [0u8; 8];
                stream.read_exact(&mut b).unwrap();
                u64::from_be_bytes(b) as usize
            }
            _ => unreachable!(),
        };
        let mut mask = [0u8; 4];
        stream.read_exact(&mut mask).unwrap();
        let mut data = vec![0u8; len];
        stream.read_exact(&mut data).unwrap();
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
        (opcode, data)
    }

    fn write_server_frame(stream: &mut TcpStream, fin: bool, opcode: u8, payload: &[u8]) {
        let mut frame = Vec::new();
        frame.push((if fin { 0x80 } else { 0 }) | (opcode & 0x0F));
        let len = payload.len();
        if len <= 125 {
            frame.push(len as u8);
        } else if len <= 65_535 {
            frame.push(126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(payload);
        stream.write_all(&frame).unwrap();
        stream.flush().unwrap();
    }

    #[test]
    fn ws_client_handles_handshake_fragmentation_ping_and_large_json() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();

        // Build a >20 KiB JSON response so we exercise 16-bit extended lengths + multi-frame reassembly.
        let big_cookies: Vec<Value> = (0..250)
            .map(|i| {
                json!({
                    "name": format!("COOKIE_{i:03}"),
                    "value": "v".repeat(64),
                    "domain": ".youtube.com",
                    "expires": -1
                })
            })
            .collect();
        let response_json = json!({
            "id": 1,
            "result": { "cookies": big_cookies }
        })
        .to_string();
        assert!(response_json.len() > 20_000);
        let expected_json = response_json.clone();

        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut req_buf = Vec::new();
            let mut tmp = [0u8; 1024];
            let end = loop {
                let n = sock.read(&mut tmp).unwrap();
                req_buf.extend_from_slice(&tmp[..n]);
                if let Some(pos) = find_header_end(&req_buf) {
                    break pos;
                }
            };
            let req_text = std::str::from_utf8(&req_buf[..end]).unwrap();
            assert!(req_text.starts_with("GET /devtools/browser/test HTTP/1.1\r\n"));
            assert!(
                !req_text.to_ascii_lowercase().contains("\r\norigin:"),
                "must NOT send Origin header"
            );
            let key = req_text
                .split("\r\n")
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| v.trim().to_string())
                })
                .unwrap();
            let accept = ws_accept_key(&key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\n\
                 Upgrade: websocket\r\n\
                 Connection: Upgrade\r\n\
                 Sec-WebSocket-Accept: {accept}\r\n\r\n"
            );
            sock.write_all(resp.as_bytes()).unwrap();
            sock.flush().unwrap();

            // Read client CDP command
            let (op, data) = read_ws_frame_from_client(&mut sock);
            assert_eq!(op, 0x1);
            let cmd: Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(cmd["id"], 1);
            assert_eq!(cmd["method"], "Storage.getCookies");

            // First send an unrelated CDP event notification (should be skipped by cdp_call)
            write_server_frame(
                &mut sock,
                true,
                0x1,
                br#"{"method":"Target.targetCreated","params":{}}"#,
            );

            // Now send the >20 KiB response across 3 fragments with an interleaved Ping!
            let bytes = response_json.as_bytes();
            let p1 = &bytes[..4000];
            let p2 = &bytes[4000..15000];
            let p3 = &bytes[15000..];

            write_server_frame(&mut sock, false, 0x1, p1);
            write_server_frame(&mut sock, true, 0x9, b"ping-payload");
            let (pong_op, pong_data) = read_ws_frame_from_client(&mut sock);
            assert_eq!(pong_op, 0xA);
            assert_eq!(pong_data, b"ping-payload");

            write_server_frame(&mut sock, false, 0x0, p2);
            write_server_frame(&mut sock, true, 0x0, p3);

            // Send Close frame and verify client handles it cleanly
            write_server_frame(&mut sock, true, 0x8, &[]);
        });

        let mut ws = WsClient::connect(port, "/devtools/browser/test").unwrap();
        let result = ws.cdp_call(1, "Storage.getCookies").unwrap();
        let expected_val: Value = serde_json::from_str(&expected_json).unwrap();
        assert_eq!(result, expected_val["result"]);

        // Next read sees Close frame and returns error cleanly
        assert!(ws.recv_text().is_err());

        server.join().unwrap();
    }

    #[test]
    fn filters_cdp_cookies_and_prefers_music_host() {
        let arr = vec![
            json!({"name": "SAPISID", "value": "base", "domain": ".youtube.com", "expires": 2000.0}),
            json!({"name": "SAPISID", "value": "music", "domain": "music.youtube.com", "expires": -1}),
            json!({"name": "SID", "value": "ok", "domain": ".youtube.com", "expires": -1}),
            json!({"name": "OLD", "value": "dead", "domain": ".youtube.com", "expires": 500.0}),
            json!({"name": "NID", "value": "google", "domain": ".google.com", "expires": -1}),
        ];
        let header = cookies_from_cdp(&arr, 1000);
        assert_eq!(header, "SAPISID=music; SID=ok");
        assert!(sapisid_from_cookie(&header).is_some());
        assert!(has_session_cookie(&header));
    }

    #[test]
    fn base64_rfc_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
        // RFC 6455 Section 1.3 example key
        assert_eq!(
            ws_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn phase1_args_have_zero_debug_or_automation_flags() {
        let dir = Path::new("/tmp/ytm-profile");
        let url = "https://accounts.google.com/ServiceLogin?hl=tr";
        let args = phase1_args(dir, url);
        assert_eq!(
            args,
            vec![
                "--user-data-dir=/tmp/ytm-profile",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-mode",
                "--window-size=920,760",
                url,
            ]
        );
        for a in &args {
            assert!(!a.starts_with("--remote-debugging"), "unexpected flag: {a}");
            assert!(!a.starts_with("--app="), "unexpected flag: {a}");
            assert!(!a.contains("disable-extensions"), "unexpected flag: {a}");
            assert!(!a.contains("automation"), "unexpected flag: {a}");
        }
    }

    #[test]
    fn phase2_args_are_headless_offline_cdp() {
        let dir = Path::new("/tmp/ytm-profile");
        let args = phase2_args(dir);
        assert_eq!(
            args,
            vec![
                "--headless=new",
                "--remote-debugging-port=0",
                "--user-data-dir=/tmp/ytm-profile",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-mode",
                "about:blank",
            ]
        );
    }

    #[test]
    fn detects_profile_lock_files() {
        let dir = std::env::temp_dir().join(format!(
            "ytm-cdp-lock-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!profile_lock_exists(&dir));

        std::fs::write(dir.join("lockfile"), b"").unwrap();
        assert!(profile_lock_exists(&dir));
        std::fs::remove_file(dir.join("lockfile")).unwrap();
        assert!(!profile_lock_exists(&dir));

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("localhost-999999", dir.join("SingletonLock")).unwrap();
            assert!(profile_lock_exists(&dir));
            std::fs::remove_file(dir.join("SingletonLock")).unwrap();
            assert!(!profile_lock_exists(&dir));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
