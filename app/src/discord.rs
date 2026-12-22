//! Native Discord Rich Presence IPC client (pure `std`, zero external RPC crates).
//!
//! Connects lazily on a background worker thread to Discord's local IPC socket:
//! - Windows: `\\.\pipe\discord-ipc-0` .. `discord-ipc-9`
//! - Unix: `$XDG_RUNTIME_DIR`, `$TMPDIR`, `$TMP`, `$TEMP`, `/tmp`
//!   (including Flatpak `app/com.discordapp.Discord/` and Snap `snap.discord/` paths)
//!
//! Never blocks the UI thread and retries silently every 15 seconds when Discord
//! is not running.

use std::io::{self, Read, Write};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{unbounded, RecvTimeoutError, Sender};
use serde_json::{json, Map, Value};

/// Default Discord Application ID for ytmusic-rs Rich Presence.
pub const DEFAULT_CLIENT_ID: &str = "1316375161378283541";

const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;

const MAX_FRAME_LEN: usize = 1024 * 1024;
const RECONNECT_INTERVAL: Duration = Duration::from_secs(15);
const MAX_FIELD_CHARS: usize = 128;

/// Track state published to Discord Rich Presence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresenceTrack {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub cover_url: Option<String>,
    pub video_id: String,
    pub duration_secs: Option<u64>,
    pub position_secs: u64,
    pub playing: bool,
}

enum Cmd {
    SetEnabled(bool),
    SetClientId(String),
    Update(Option<PresenceTrack>),
    Shutdown,
}

/// Non-blocking bridge to Discord's local Rich Presence IPC socket.
pub struct DiscordBridge {
    tx: Sender<Cmd>,
}

impl DiscordBridge {
    /// Start a Rich Presence worker using [`DEFAULT_CLIENT_ID`].
    pub fn new(enabled: bool) -> Self {
        Self::with_client_id(enabled, DEFAULT_CLIENT_ID)
    }

    /// Start a Rich Presence worker with a custom Discord Application ID
    /// (empty strings fall back to [`DEFAULT_CLIENT_ID`]).
    pub fn with_client_id(enabled: bool, client_id: impl Into<String>) -> Self {
        let client_id = normalize_client_id(&client_id.into());
        let (tx, rx) = unbounded::<Cmd>();
        let spawned = std::thread::Builder::new()
            .name("ytm-discord-rpc".into())
            .spawn(move || worker(rx, enabled, client_id));
        if let Err(e) = spawned {
            log::error!("failed to spawn discord rpc thread: {e}");
        }
        Self { tx }
    }

    /// Enable or disable Rich Presence updates. Disabling clears any active
    /// presence and closes the IPC connection.
    pub fn set_enabled(&self, on: bool) {
        let _ = self.tx.send(Cmd::SetEnabled(on));
    }

    /// Override the Discord Application ID (empty string resets to [`DEFAULT_CLIENT_ID`]).
    #[allow(dead_code)]
    pub fn set_client_id(&self, client_id: impl Into<String>) {
        let _ = self.tx.send(Cmd::SetClientId(client_id.into()));
    }

    /// Publish a track state (`None` clears the activity).
    pub fn update(&self, track: Option<PresenceTrack>) {
        let _ = self.tx.send(Cmd::Update(track));
    }

    /// Clear the current Discord Rich Presence activity.
    pub fn clear(&self) {
        let _ = self.tx.send(Cmd::Update(None));
    }
}

impl Drop for DiscordBridge {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Shutdown);
    }
}

fn normalize_client_id(id: &str) -> String {
    let trimmed = id.trim();
    if trimmed.is_empty() {
        DEFAULT_CLIENT_ID.to_owned()
    } else {
        trimmed.to_owned()
    }
}

// ------------------------------------------------------------------ framing

/// Encode a Discord IPC binary frame: `[opcode: u32 LE][len: u32 LE][UTF-8 JSON]`.
pub fn encode_frame(opcode: u32, payload: &str) -> Vec<u8> {
    let bytes = payload.as_bytes();
    let len = bytes.len() as u32;
    let mut buf = Vec::with_capacity(8 + bytes.len());
    buf.extend_from_slice(&opcode.to_le_bytes());
    buf.extend_from_slice(&len.to_le_bytes());
    buf.extend_from_slice(bytes);
    buf
}

/// Decode a Discord IPC binary frame from `reader`.
pub fn decode_frame<R: Read>(reader: &mut R) -> io::Result<(u32, String)> {
    let mut header = [0u8; 8];
    reader.read_exact(&mut header)?;
    let opcode = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("discord IPC frame too large: {len} bytes"),
        ));
    }
    let mut payload = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut payload)?;
    }
    let text = String::from_utf8(payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok((opcode, text))
}

// ------------------------------------------------------------------ payload

fn is_valid_video_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Format a Discord Rich Presence string field: minimum 2 chars (Discord RPC
/// rejects 1-char strings) and at most 128 Unicode scalar values.
fn format_rpc_text(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let char_count = trimmed.chars().count();
    if char_count == 1 {
        return Some(format!("{trimmed} "));
    }
    if char_count <= MAX_FIELD_CHARS {
        return Some(trimmed.to_owned());
    }
    let mut out: String = trimmed.chars().take(MAX_FIELD_CHARS - 1).collect();
    out.push('…');
    Some(out)
}

/// Build the `SET_ACTIVITY` JSON command for Discord IPC.
///
/// When `track` is `None`, builds a clear-activity payload (`"activity": null`).
pub fn build_set_activity_payload(
    pid: u32,
    track: Option<&PresenceTrack>,
    now_secs: u64,
    nonce: &str,
) -> Value {
    let activity = match track {
        None => Value::Null,
        Some(t) => {
            let mut act = Map::new();
            // Activity type 2 = Listening.
            act.insert("type".to_owned(), json!(2));

            let details = format_rpc_text(&t.title).unwrap_or_else(|| "ytmusic-rs".to_owned());
            act.insert("details".to_owned(), Value::String(details));

            if let Some(state) = format_rpc_text(&t.artist) {
                act.insert("state".to_owned(), Value::String(state));
            }

            if t.playing {
                let mut ts = Map::new();
                let pos = match t.duration_secs.filter(|&d| d > 0) {
                    Some(dur) => t.position_secs.min(dur),
                    None => t.position_secs,
                };
                let start = now_secs.saturating_sub(pos);
                ts.insert("start".to_owned(), json!(start));
                if let Some(dur) = t.duration_secs.filter(|&d| d > 0) {
                    ts.insert("end".to_owned(), json!(start.saturating_add(dur)));
                }
                act.insert("timestamps".to_owned(), Value::Object(ts));
            }

            let mut assets = Map::new();
            if let Some(url) = t.cover_url.as_deref().map(str::trim).filter(|u| {
                (u.starts_with("https://") || u.starts_with("http://")) && u.len() <= 256
            }) {
                assets.insert("large_image".to_owned(), Value::String(url.to_owned()));
            }
            let large_text_src = if !t.album.trim().is_empty() {
                &t.album
            } else {
                &t.title
            };
            if let Some(large_text) = format_rpc_text(large_text_src) {
                assets.insert("large_text".to_owned(), Value::String(large_text));
            }
            if !assets.is_empty() {
                act.insert("assets".to_owned(), Value::Object(assets));
            }

            if is_valid_video_id(&t.video_id) {
                act.insert(
                    "buttons".to_owned(),
                    json!([{
                        "label": "YouTube Music'te Aç",
                        "url": format!("https://music.youtube.com/watch?v={}", t.video_id)
                    }]),
                );
            }

            Value::Object(act)
        }
    };

    json!({
        "cmd": "SET_ACTIVITY",
        "args": {
            "pid": pid,
            "activity": activity,
        },
        "nonce": nonce,
    })
}

// ------------------------------------------------------------------ transport

#[cfg(unix)]
struct IpcSocket {
    stream: std::os::unix::net::UnixStream,
}

#[cfg(unix)]
impl IpcSocket {
    fn connect() -> io::Result<Self> {
        let mut last_err = io::Error::new(io::ErrorKind::NotFound, "no discord ipc socket found");
        for path in unix_socket_candidates() {
            match std::os::unix::net::UnixStream::connect(&path) {
                Ok(stream) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    return Ok(Self { stream });
                }
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    fn send_frame(&mut self, opcode: u32, payload: &str) -> io::Result<()> {
        let frame = encode_frame(opcode, payload);
        self.stream.write_all(&frame)?;
        self.stream.flush()
    }

    fn recv_frame(&mut self) -> io::Result<(u32, String)> {
        decode_frame(&mut self.stream)
    }
}

#[cfg(unix)]
fn unix_socket_candidates() -> Vec<std::path::PathBuf> {
    let mut bases: Vec<std::path::PathBuf> = Vec::new();
    for var in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
        if let Some(val) = std::env::var_os(var) {
            if !val.is_empty() {
                let p = std::path::PathBuf::from(val);
                if !bases.contains(&p) {
                    bases.push(p);
                }
            }
        }
    }
    let tmp = std::path::PathBuf::from("/tmp");
    if !bases.contains(&tmp) {
        bases.push(tmp);
    }

    let mut out = Vec::new();
    for base in bases {
        for i in 0..10 {
            out.push(base.join(format!("discord-ipc-{i}")));
        }
        for i in 0..10 {
            out.push(base.join("app").join("com.discordapp.Discord").join(format!("discord-ipc-{i}")));
        }
        for i in 0..10 {
            out.push(base.join("snap.discord").join(format!("discord-ipc-{i}")));
        }
    }
    out
}

#[cfg(windows)]
struct IpcSocket {
    pipe: std::fs::File,
}

#[cfg(windows)]
impl IpcSocket {
    fn connect() -> io::Result<Self> {
        let mut last_err = io::Error::new(io::ErrorKind::NotFound, "no discord ipc pipe found");
        for i in 0..10 {
            let path = format!(r"\\.\pipe\discord-ipc-{i}");
            match std::fs::OpenOptions::new().read(true).write(true).open(&path) {
                Ok(pipe) => return Ok(Self { pipe }),
                Err(e) => last_err = e,
            }
        }
        Err(last_err)
    }

    fn send_frame(&mut self, opcode: u32, payload: &str) -> io::Result<()> {
        let frame = encode_frame(opcode, payload);
        self.pipe.write_all(&frame)?;
        self.pipe.flush()
    }

    fn recv_frame(&mut self) -> io::Result<(u32, String)> {
        decode_frame(&mut self.pipe)
    }
}

#[cfg(not(any(unix, windows)))]
struct IpcSocket;

#[cfg(not(any(unix, windows)))]
impl IpcSocket {
    fn connect() -> io::Result<Self> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "discord IPC unsupported on this platform"))
    }
    fn send_frame(&mut self, _opcode: u32, _payload: &str) -> io::Result<()> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported"))
    }
    fn recv_frame(&mut self) -> io::Result<(u32, String)> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "unsupported"))
    }
}

struct IpcConn {
    socket: IpcSocket,
    nonce: u64,
}

impl IpcConn {
    fn connect_and_handshake(client_id: &str) -> io::Result<Self> {
        let socket = IpcSocket::connect()?;
        Self::handshake_on(socket, client_id)
    }

    fn handshake_on(mut socket: IpcSocket, client_id: &str) -> io::Result<Self> {
        let handshake = json!({
            "v": 1,
            "client_id": client_id,
        })
        .to_string();
        socket.send_frame(OP_HANDSHAKE, &handshake)?;
        let (op, _reply) = read_response(&mut socket)?;
        if op == OP_CLOSE {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "discord rejected IPC handshake",
            ));
        }
        Ok(Self { socket, nonce: 0 })
    }

    fn set_activity(&mut self, track: Option<&PresenceTrack>) -> io::Result<()> {
        self.nonce = self.nonce.wrapping_add(1);
        let nonce = format!("ytm-{}", self.nonce);
        let payload = build_set_activity_payload(std::process::id(), track, unix_now(), &nonce);
        self.socket.send_frame(OP_FRAME, &payload.to_string())?;
        let (op, _reply) = read_response(&mut self.socket)?;
        if op == OP_CLOSE {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "discord closed IPC connection",
            ));
        }
        Ok(())
    }

    fn close(mut self) {
        let _ = self.socket.send_frame(OP_CLOSE, "{}");
    }
}

fn read_response(socket: &mut IpcSocket) -> io::Result<(u32, String)> {
    // Reply to any interleaved PING frames before returning the actual response.
    for _ in 0..4 {
        let (op, body) = socket.recv_frame()?;
        if op == OP_PING {
            socket.send_frame(OP_PONG, &body)?;
            continue;
        }
        return Ok((op, body));
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, "too many consecutive discord PING frames"))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ------------------------------------------------------------------ worker

fn worker(rx: crossbeam_channel::Receiver<Cmd>, mut enabled: bool, mut client_id: String) {
    let mut conn: Option<IpcConn> = None;
    let mut current: Option<PresenceTrack> = None;
    let mut dirty = false;
    let mut last_attempt: Option<Instant> = None;

    loop {
        // Decide whether we need a timed wake-up to retry connecting to Discord.
        let wait_timeout = if enabled && current.is_some() && conn.is_none() {
            match last_attempt {
                None => Some(Duration::ZERO),
                Some(t) => Some(RECONNECT_INTERVAL.saturating_sub(t.elapsed())),
            }
        } else {
            None
        };

        let first = match wait_timeout {
            Some(Duration::ZERO) => match rx.try_recv() {
                Ok(cmd) => Some(cmd),
                Err(crossbeam_channel::TryRecvError::Empty) => None,
                Err(crossbeam_channel::TryRecvError::Disconnected) => break,
            },
            Some(dur) => match rx.recv_timeout(dur) {
                Ok(cmd) => Some(cmd),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => break,
            },
            None => match rx.recv() {
                Ok(cmd) => Some(cmd),
                Err(_) => break,
            },
        };

        // Drain all queued commands so bursts coalesce cleanly.
        let mut handle_cmd = |cmd: Cmd| -> bool {
            match cmd {
                Cmd::Shutdown => return true,
                Cmd::SetEnabled(on) => {
                    if enabled != on {
                        enabled = on;
                        if !enabled {
                            if let Some(mut c) = conn.take() {
                                let _ = c.set_activity(None);
                                c.close();
                            }
                            last_attempt = None;
                            dirty = false;
                        } else if current.is_some() {
                            last_attempt = None;
                            dirty = true;
                        }
                    }
                }
                Cmd::SetClientId(id) => {
                    let norm = normalize_client_id(&id);
                    if norm != client_id {
                        client_id = norm;
                        if let Some(mut c) = conn.take() {
                            let _ = c.set_activity(None);
                            c.close();
                        }
                        last_attempt = None;
                        if enabled && current.is_some() {
                            dirty = true;
                        }
                    }
                }
                Cmd::Update(track) => {
                    current = track;
                    if enabled {
                        dirty = true;
                    }
                }
            }
            false
        };

        let mut shutdown = first.is_some_and(&mut handle_cmd);
        while !shutdown {
            match rx.try_recv() {
                Ok(cmd) => shutdown = handle_cmd(cmd),
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    shutdown = true;
                    break;
                }
            }
        }
        drop(handle_cmd);

        if shutdown {
            if let Some(mut c) = conn.take() {
                let _ = c.set_activity(None);
                c.close();
            }
            break;
        }

        if !enabled {
            continue;
        }

        // Lazily connect when we have a track to show and the retry window elapsed.
        if conn.is_none() && current.is_some() {
            let due = last_attempt.is_none_or(|t| t.elapsed() >= RECONNECT_INTERVAL);
            if due {
                last_attempt = Some(Instant::now());
                match IpcConn::connect_and_handshake(&client_id) {
                    Ok(c) => {
                        log::debug!("discord RPC connected");
                        conn = Some(c);
                        dirty = true;
                    }
                    Err(e) => {
                        log::debug!("discord RPC unavailable: {e}");
                    }
                }
            }
        }

        if dirty {
            if let Some(c) = conn.as_mut() {
                match c.set_activity(current.as_ref()) {
                    Ok(()) => {
                        dirty = false;
                    }
                    Err(e) => {
                        log::debug!("discord RPC send failed, will retry: {e}");
                        conn = None;
                        last_attempt = Some(Instant::now());
                    }
                }
            } else if current.is_none() {
                // Nothing to clear while already disconnected.
                dirty = false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn sample_track(playing: bool) -> PresenceTrack {
        PresenceTrack {
            title: "Bohemian Rhapsody".to_owned(),
            artist: "Queen".to_owned(),
            album: "A Night at the Opera".to_owned(),
            cover_url: Some("https://lh3.googleusercontent.com/cover.jpg".to_owned()),
            video_id: "fJ9rUzIMcZQ".to_owned(),
            duration_secs: Some(354),
            position_secs: 42,
            playing,
        }
    }

    #[test]
    fn frame_encode_decode_round_trip() {
        let json = r#"{"cmd":"SET_ACTIVITY","details":"İstanbul'da Sonbahar"}"#;
        let bytes = encode_frame(OP_FRAME, json);
        assert_eq!(&bytes[0..4], &1u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &(json.len() as u32).to_le_bytes());
        assert_eq!(&bytes[8..], json.as_bytes());

        let mut cursor = Cursor::new(bytes);
        let (op, decoded) = decode_frame(&mut cursor).expect("decode valid frame");
        assert_eq!(op, OP_FRAME);
        assert_eq!(decoded, json);
    }

    #[test]
    fn frame_decode_handles_empty_truncated_and_oversized() {
        let empty = encode_frame(OP_CLOSE, "");
        let (op, body) = decode_frame(&mut Cursor::new(empty)).expect("decode empty frame");
        assert_eq!(op, OP_CLOSE);
        assert!(body.is_empty());

        let truncated = vec![1, 0, 0, 0, 10, 0, 0, 0, b'{', b'}'];
        assert!(decode_frame(&mut Cursor::new(truncated)).is_err());

        let mut oversized = Vec::new();
        oversized.extend_from_slice(&OP_FRAME.to_le_bytes());
        oversized.extend_from_slice(&((MAX_FRAME_LEN as u32) + 1).to_le_bytes());
        assert!(decode_frame(&mut Cursor::new(oversized)).is_err());
    }

    #[test]
    fn set_activity_payload_playing_has_timestamps_assets_and_button() {
        let track = sample_track(true);
        let payload = build_set_activity_payload(4242, Some(&track), 1_700_000_100, "ytm-1");

        assert_eq!(payload["cmd"], "SET_ACTIVITY");
        assert_eq!(payload["nonce"], "ytm-1");
        assert_eq!(payload["args"]["pid"], 4242);

        let act = &payload["args"]["activity"];
        assert_eq!(act["type"], 2);
        assert_eq!(act["details"], "Bohemian Rhapsody");
        assert_eq!(act["state"], "Queen");
        assert_eq!(act["timestamps"]["start"], 1_700_000_100 - 42);
        assert_eq!(act["timestamps"]["end"], 1_700_000_100 - 42 + 354);
        assert_eq!(act["assets"]["large_image"], "https://lh3.googleusercontent.com/cover.jpg");
        assert_eq!(act["assets"]["large_text"], "A Night at the Opera");
        assert_eq!(act["buttons"][0]["label"], "YouTube Music'te Aç");
        assert_eq!(act["buttons"][0]["url"], "https://music.youtube.com/watch?v=fJ9rUzIMcZQ");
    }

    #[test]
    fn set_activity_payload_paused_omits_timestamps_and_invalid_id_omits_buttons() {
        let mut track = sample_track(false);
        track.album.clear();
        track.video_id = "local-file-not-11-chars".to_owned();
        track.cover_url = Some("file:///tmp/cover.png".to_owned());

        let payload = build_set_activity_payload(100, Some(&track), 1_700_000_000, "ytm-2");
        let act = &payload["args"]["activity"];
        assert_eq!(act["type"], 2);
        assert_eq!(act["details"], "Bohemian Rhapsody");
        assert_eq!(act["state"], "Queen");
        assert!(act.get("timestamps").is_none(), "paused track must not include timestamps");
        assert!(act.get("buttons").is_none(), "non-YT video_id must not include button");
        assert!(act["assets"].get("large_image").is_none(), "file:// URL must not be sent");
        assert_eq!(act["assets"]["large_text"], "Bohemian Rhapsody");
    }

    #[test]
    fn clear_activity_payload_sets_null_activity() {
        let payload = build_set_activity_payload(999, None, 1_700_000_000, "ytm-3");
        assert_eq!(payload["cmd"], "SET_ACTIVITY");
        assert_eq!(payload["args"]["pid"], 999);
        assert!(payload["args"]["activity"].is_null());
        assert_eq!(payload["nonce"], "ytm-3");
    }

    #[test]
    fn format_rpc_text_pads_single_char_and_truncates_utf8() {
        assert_eq!(format_rpc_text(""), None);
        assert_eq!(format_rpc_text("  "), None);
        assert_eq!(format_rpc_text("Ş"), Some("Ş ".to_owned()));

        let long_tr = "ğ".repeat(150);
        let formatted = format_rpc_text(&long_tr).unwrap();
        assert_eq!(formatted.chars().count(), MAX_FIELD_CHARS);
        assert!(formatted.ends_with('…'));
    }

    #[test]
    fn bridge_lifecycle_disabled_does_not_block() {
        let bridge = DiscordBridge::new(false);
        bridge.update(Some(sample_track(true)));
        bridge.clear();
        bridge.set_client_id("");
        drop(bridge);
    }

    #[cfg(unix)]
    #[test]
    fn unix_ipc_handshake_ping_and_set_activity_round_trip() {
        use std::os::unix::net::{UnixListener, UnixStream};

        let sock_path =
            std::env::temp_dir().join(format!("ytm-discord-test-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock_path);
        let listener = UnixListener::bind(&sock_path).expect("bind test unix socket");

        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept client");
            let (op0, hs) = decode_frame(&mut stream).expect("read handshake");
            assert_eq!(op0, OP_HANDSHAKE);
            let hs_val: Value = serde_json::from_str(&hs).expect("parse handshake");
            assert_eq!(hs_val["v"], 1);
            assert_eq!(hs_val["client_id"], DEFAULT_CLIENT_ID);

            let ready = encode_frame(OP_FRAME, r#"{"cmd":"DISPATCH","evt":"READY"}"#);
            stream.write_all(&ready).unwrap();

            let (op1, act) = decode_frame(&mut stream).expect("read set_activity");
            assert_eq!(op1, OP_FRAME);
            let act_val: Value = serde_json::from_str(&act).expect("parse set_activity");
            assert_eq!(act_val["cmd"], "SET_ACTIVITY");
            assert_eq!(act_val["args"]["activity"]["type"], 2);

            // Send a PING before the SET_ACTIVITY reply to verify PONG handling.
            stream.write_all(&encode_frame(OP_PING, r#"{"ping":1}"#)).unwrap();
            let (op_pong, pong_body) = decode_frame(&mut stream).expect("read pong");
            assert_eq!(op_pong, OP_PONG);
            assert_eq!(pong_body, r#"{"ping":1}"#);

            stream.write_all(&encode_frame(OP_FRAME, r#"{"cmd":"SET_ACTIVITY"}"#)).unwrap();

            let (op2, _) = decode_frame(&mut stream).expect("read close");
            assert_eq!(op2, OP_CLOSE);
        });

        let stream = UnixStream::connect(&sock_path).expect("connect to test socket");
        stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut conn = IpcConn::handshake_on(IpcSocket { stream }, DEFAULT_CLIENT_ID)
            .expect("handshake ok");
        conn.set_activity(Some(&sample_track(true))).expect("set_activity ok");
        conn.close();

        server.join().expect("server thread ok");
        let _ = std::fs::remove_file(&sock_path);
    }
}
