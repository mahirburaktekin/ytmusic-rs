//! Small persistent settings in the user's config dir
//! (`%APPDATA%\ytmusic-rs` on Windows, `~/.config/ytmusic-rs` elsewhere).

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use ytm_core::{Queue, RepeatMode};

pub fn dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    #[cfg(not(windows))]
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    base.map(|d| d.join("ytmusic-rs"))
}

fn read(name: &str) -> Option<String> {
    let text = std::fs::read_to_string(dir()?.join(name)).ok()?;
    Some(text.trim().to_owned()).filter(|t| !t.is_empty())
}

fn write(name: &str, value: Option<&str>) {
    let Some(d) = dir() else { return };
    let path = d.join(name);
    match value {
        None => {
            let _ = std::fs::remove_file(path);
        }
        Some(v) => {
            let _ = std::fs::create_dir_all(&d);
            if std::fs::write(&path, v).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
    }
}

fn write_atomic(name: &str, value: Option<&str>) {
    let Some(d) = dir() else { return };
    let path = d.join(name);
    match value {
        None => {
            let _ = std::fs::remove_file(path);
        }
        Some(v) => {
            let _ = std::fs::create_dir_all(&d);
            let tmp = d.join(format!("{name}.tmp"));
            if std::fs::write(&tmp, v).is_ok() {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
                }
                if std::fs::rename(&tmp, &path).is_err() {
                    let _ = std::fs::write(&path, v);
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }
}

/// Persisted user preferences (`prefs.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    pub autoplay: bool,
    pub loudness_norm: bool,
    pub repeat: RepeatMode,
    pub shuffle: bool,
    pub charts_country: Option<String>,
    pub search_history: Vec<String>,
    pub remember_session: bool,
    pub restricted_mode: bool,
    pub audio_quality: String,
    pub pause_search_history: bool,
    pub minimize_to_tray: bool,
    /// Open the window maximized (full screen, taskbar stays visible) on launch.
    pub start_maximized: bool,
    /// Automatically launch ytmusic-rs when signing into the OS (default: on).
    pub launch_at_startup: bool,
    /// Music-reactive background on/off, quality ("low"/"medium"/"high")
    /// and reaction strength ("low"/"medium"/"high").
    pub viz_enabled: bool,
    pub viz_quality: String,
    pub viz_intensity: String,
    pub crossfade_secs: u8,
    pub eq_enabled: bool,
    pub eq_bands: Vec<f32>,
    pub eq_preset: String,
    pub local_dir: Option<String>,
    /// Show a translation under each lyric line.
    pub lyrics_translate: bool,
    /// Target language code for lyric translations ("tr", "en", ...).
    pub translate_lang: String,
    /// Skip SponsorBlock segments (non-music parts, sponsors...).
    pub sponsorblock: bool,
    /// SponsorBlock categories to skip (API codes).
    pub sponsorblock_categories: Vec<String>,
    /// Left navigation sidebar width in logical pixels (clamped to 170..=360).
    pub sidebar_width: f32,
    /// Interface language code (one of the 12 supported locales, default `"tr"`).
    pub ui_lang: String,
    /// Visual theme preset (`"apple"`, `"oled"`, `"midnight"`, `"paper"`, `"rose"`).
    pub theme_preset: String,
    /// Enable the 20-band live audio spectrum visualizer.
    pub spectrum_enabled: bool,
    /// Playback speed multiplier (`0.5..=2.0`, default `1.0`).
    pub playback_speed: f32,
    /// Pitch shift in semitones (`-6.0..=6.0`, default `0.0`).
    pub pitch_semitones: f32,
    /// Stereo reverb wet mix (`0.0..=1.0`, default `0.0`).
    pub reverb_wet: f32,
    /// Skip leading/trailing silence automatically.
    pub skip_silence: bool,
    /// Enable Discord Rich Presence IPC updates.
    pub discord_rpc: bool,
    /// ListenBrainz + Last.fm scrobbler configuration.
    pub scrobble: crate::scrobble::ScrobbleConfig,
    /// Enable OS-level global media hotkeys (`Ctrl+Alt+...` on Windows).
    pub global_hotkeys: bool,
}

pub const SIDEBAR_WIDTH_DEFAULT: f32 = 230.0;
pub const SIDEBAR_WIDTH_MIN: f32 = 170.0;
pub const SIDEBAR_WIDTH_MAX: f32 = 360.0;

pub fn clamp_sidebar_width(width: f32) -> f32 {
    if !width.is_finite() {
        return SIDEBAR_WIDTH_DEFAULT;
    }
    width.clamp(SIDEBAR_WIDTH_MIN, SIDEBAR_WIDTH_MAX).round()
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            autoplay: true,
            loudness_norm: true,
            repeat: RepeatMode::Off,
            shuffle: false,
            charts_country: None,
            search_history: Vec::new(),
            remember_session: true,
            restricted_mode: false,
            audio_quality: "high".to_owned(),
            pause_search_history: false,
            minimize_to_tray: false,
            start_maximized: true,
            launch_at_startup: true,
            viz_enabled: true,
            viz_quality: "medium".to_owned(),
            viz_intensity: "medium".to_owned(),
            crossfade_secs: 0,
            eq_enabled: false,
            eq_bands: vec![0.0; 15],
            eq_preset: "flat".to_owned(),
            local_dir: None,
            lyrics_translate: false,
            translate_lang: "tr".to_owned(),
            sponsorblock: true,
            sponsorblock_categories: crate::sponsorblock::default_categories(),
            sidebar_width: SIDEBAR_WIDTH_DEFAULT,
            ui_lang: "tr".to_owned(),
            theme_preset: "apple".to_owned(),
            spectrum_enabled: true,
            playback_speed: 1.0,
            pitch_semitones: 0.0,
            reverb_wet: 0.0,
            skip_silence: false,
            discord_rpc: true,
            scrobble: crate::scrobble::ScrobbleConfig::default(),
            global_hotkeys: true,
        }
    }
}

pub fn load_prefs() -> Prefs {
    let mut prefs = read("prefs.json")
        .and_then(|s| serde_json::from_str::<Prefs>(&s).ok())
        .unwrap_or_default();
    prefs.eq_bands.resize(15, 0.0);
    prefs
}

pub fn save_prefs(prefs: &Prefs) {
    if let Ok(json) = serde_json::to_string_pretty(prefs) {
        write_atomic("prefs.json", Some(&json));
    }
}

/// Remove the on-disk stream URL cache (`streams-v4.json`).
pub fn clear_stream_cache() {
    if let Some(d) = dir() {
        let _ = std::fs::remove_file(d.join("streams-v4.json"));
    }
}

/// Persisted playback session (`session.json`).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SavedSession {
    pub queue: Queue,
    pub position_secs: u64,
}

pub fn load_session() -> Option<SavedSession> {
    let text = read("session.json")?;
    let session: SavedSession = serde_json::from_str(&text).ok()?;
    if session.queue.is_empty() {
        return None;
    }
    Some(session)
}

pub fn save_session(session: Option<&SavedSession>) {
    match session {
        None => write_atomic("session.json", None),
        Some(s) => {
            if let Ok(json) = serde_json::to_string(s) {
                write_atomic("session.json", Some(&json));
            }
        }
    }
}

/// True when `YTM_COOKIE` is set and non-empty in the environment.
pub fn cookie_from_env() -> bool {
    std::env::var("YTM_COOKIE").ok().is_some_and(|c| !c.trim().is_empty())
}

/// Raw `Cookie` header of the signed-in session (`YTM_COOKIE` wins).
pub fn load_cookie() -> Option<String> {
    std::env::var("YTM_COOKIE")
        .ok()
        .map(|c| c.trim().to_owned())
        .filter(|c| !c.is_empty())
        .or_else(|| crate::secret_store::global()?.load())
}

/// Save (`Some`) or forget (`None`) the signed-in cookie: encrypted, with
/// the key in the OS credential store (see [`crate::secret_store`]).
pub fn save_cookie(cookie: Option<&str>) {
    if let Some(store) = crate::secret_store::global() {
        store.save(cookie);
    }
}

pub fn load_night() -> bool {
    read("theme").as_deref() != Some("light")
}

pub fn save_night(night: bool) {
    write("theme", Some(if night { "dark" } else { "light" }));
}

pub fn load_volume() -> f32 {
    read("volume")
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0))
        .unwrap_or(0.8)
}

pub fn save_volume(volume: f32) {
    let v = volume.clamp(0.0, 1.0);
    write("volume", Some(&format!("{v:.3}")));
}

pub fn load_muted() -> bool {
    matches!(read("muted").as_deref(), Some("1" | "true"))
}

pub fn save_muted(muted: bool) {
    write("muted", Some(if muted { "1" } else { "0" }));
}

const LOG_BUFFER_CAP: usize = 300;
static LOG_BUFFER: std::sync::OnceLock<std::sync::Mutex<std::collections::VecDeque<String>>> =
    std::sync::OnceLock::new();
static LOG_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

fn log_buffer() -> &'static std::sync::Mutex<std::collections::VecDeque<String>> {
    LOG_BUFFER.get_or_init(|| {
        std::sync::Mutex::new(std::collections::VecDeque::with_capacity(LOG_BUFFER_CAP))
    })
}

fn log_start() -> std::time::Instant {
    *LOG_START.get_or_init(std::time::Instant::now)
}

fn push_log_line(entry: String) {
    if let Ok(mut buf) = log_buffer().lock() {
        if buf.len() >= LOG_BUFFER_CAP {
            buf.pop_front();
        }
        buf.push_back(entry);
    }
}

/// Recent in-memory log lines (up to 300), joined by `\n`.
pub fn recent_logs() -> String {
    log_buffer()
        .lock()
        .map(|buf| buf.iter().cloned().collect::<Vec<_>>().join("\n"))
        .unwrap_or_default()
}

/// Clear the in-memory log ring buffer.
pub fn clear_logs() {
    if let Ok(mut buf) = log_buffer().lock() {
        buf.clear();
    }
}

const START_TIMES_CAP: usize = 200;

/// Recorded playback startup latency for a single song play (`start_times.json`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StartTimeEntry {
    pub title: String,
    pub artist: String,
    pub secs: f32,
}

pub fn load_start_times() -> Vec<StartTimeEntry> {
    read("start_times.json")
        .and_then(|s| serde_json::from_str::<Vec<StartTimeEntry>>(&s).ok())
        .unwrap_or_default()
}

pub fn record_start_time(title: &str, artist: &str, secs: f32) {
    if !secs.is_finite() || secs < 0.0 {
        return;
    }
    let mut entries = load_start_times();
    entries.insert(
        0,
        StartTimeEntry {
            title: title.to_owned(),
            artist: artist.to_owned(),
            secs: (secs * 100.0).round() / 100.0,
        },
    );
    entries.truncate(START_TIMES_CAP);
    if let Ok(json) = serde_json::to_string_pretty(&entries) {
        write_atomic("start_times.json", Some(&json));
    }
}

pub fn format_start_times(entries: &[StartTimeEntry]) -> (String, String) {
    if entries.is_empty() {
        return (String::new(), "Henüz kayıt yok.".to_owned());
    }
    let avg = entries.iter().map(|e| e.secs as f64).sum::<f64>() / entries.len() as f64;
    let summary = format!("{} şarkı · Ortalama: {:.2} sn", entries.len(), avg);
    let body = entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            if e.artist.is_empty() {
                format!("{:>3}.  {:>5.2} sn  —  {}", i + 1, e.secs, e.title)
            } else {
                format!("{:>3}.  {:>5.2} sn  —  {} · {}", i + 1, e.secs, e.title, e.artist)
            }
        })
        .collect::<Vec<_>>()
        .join("\n");
    (body, summary)
}

pub fn clear_start_times() {
    write_atomic("start_times.json", None);
}

/// Minimal logger: info/warnings/errors (debug with `YTM_DEBUG=1`) go to the
/// in-memory ring buffer, `ytmusic-rs.log` in the config directory, and stderr.
struct FileLog {
    file: Option<std::sync::Mutex<std::fs::File>>,
    level: log::LevelFilter,
}

impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= self.level
    }
    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) || !r.target().starts_with("ytm") {
            return;
        }
        let elapsed = log_start().elapsed().as_secs();
        let mins = elapsed / 60;
        let secs = elapsed % 60;
        let entry = format!("[{mins:02}:{secs:02}] [{}] {}: {}", r.level(), r.target(), r.args());
        push_log_line(entry.clone());
        let line = format!("{entry}\n");
        eprint!("{line}");
        if let Some(f) = &self.file {
            if let Ok(mut f) = f.lock() {
                use std::io::Write;
                let _ = f.write_all(line.as_bytes());
                let _ = f.flush();
            }
        }
    }
    fn flush(&self) {
        if let Some(f) = &self.file {
            if let Ok(mut f) = f.lock() {
                use std::io::Write;
                let _ = f.flush();
            }
        }
    }
}

pub fn init_log() {
    let _ = log_start();
    let level = if std::env::var_os("YTM_DEBUG").is_some() {
        log::LevelFilter::Debug
    } else {
        log::LevelFilter::Info
    };
    let file = dir().and_then(|d| {
        let _ = std::fs::create_dir_all(&d);
        std::fs::File::create(d.join("ytmusic-rs.log")).ok()
    });
    let logger = Box::new(FileLog { file: file.map(std::sync::Mutex::new), level });
    if log::set_boxed_logger(logger).is_ok() {
        log::set_max_level(level);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ytm_core::Track;

    #[test]
    fn prefs_default_values() {
        let prefs = Prefs::default();
        assert!(prefs.autoplay);
        assert!(prefs.loudness_norm);
        assert_eq!(prefs.repeat, RepeatMode::Off);
        assert!(!prefs.shuffle);
        assert_eq!(prefs.charts_country, None);
        assert!(prefs.search_history.is_empty());
        assert!(prefs.remember_session);
        assert!(!prefs.restricted_mode);
        assert_eq!(prefs.audio_quality, "high");
        assert!(!prefs.pause_search_history);
        assert!(!prefs.minimize_to_tray);
        assert!(prefs.start_maximized);
        assert!(prefs.launch_at_startup);
        assert_eq!(prefs.crossfade_secs, 0);
        assert!(!prefs.eq_enabled);
        assert_eq!(prefs.eq_bands, vec![0.0; 15]);
        assert_eq!(prefs.eq_preset, "flat");
        assert_eq!(prefs.local_dir, None);
        assert!(!prefs.lyrics_translate);
        assert_eq!(prefs.translate_lang, "tr");
        assert_eq!(prefs.ui_lang, "tr");
        assert_eq!(prefs.theme_preset, "apple");
        assert!(prefs.spectrum_enabled);
        assert_eq!(prefs.playback_speed, 1.0);
        assert_eq!(prefs.pitch_semitones, 0.0);
        assert_eq!(prefs.reverb_wet, 0.0);
        assert!(!prefs.skip_silence);
        assert!(prefs.discord_rpc);
        assert_eq!(prefs.scrobble, crate::scrobble::ScrobbleConfig::default());
        assert!(prefs.global_hotkeys);
    }

    #[test]
    fn prefs_serde_round_trip_and_partial_default() {
        let prefs = Prefs {
            autoplay: false,
            loudness_norm: false,
            repeat: RepeatMode::All,
            shuffle: true,
            charts_country: Some("US".to_owned()),
            search_history: vec!["daft punk".to_owned(), "radiohead".to_owned()],
            remember_session: false,
            restricted_mode: true,
            audio_quality: "normal".to_owned(),
            pause_search_history: true,
            minimize_to_tray: true,
            start_maximized: false,
            launch_at_startup: false,
            viz_enabled: false,
            viz_quality: "high".to_owned(),
            viz_intensity: "low".to_owned(),
            crossfade_secs: 5,
            eq_enabled: true,
            eq_bands: vec![
                3.0, 2.5, 2.0, 1.5, 1.0, 0.0, -1.0, -1.5, -0.5, 0.5, 1.5, 2.0, 2.5, 3.0, 3.5,
            ],
            eq_preset: "rock".to_owned(),
            local_dir: Some("/music/offline".to_owned()),
            lyrics_translate: true,
            translate_lang: "en".to_owned(),
            sponsorblock: false,
            sponsorblock_categories: vec!["intro".to_owned()],
            sidebar_width: 264.0,
            ui_lang: "en".to_owned(),
            theme_preset: "midnight".to_owned(),
            spectrum_enabled: false,
            playback_speed: 0.85,
            pitch_semitones: -2.0,
            reverb_wet: 0.45,
            skip_silence: true,
            discord_rpc: false,
            scrobble: crate::scrobble::ScrobbleConfig {
                lb_enabled: true,
                lb_token: "tok123".to_owned(),
                lb_server: "https://lb.example.org".to_owned(),
                lastfm_enabled: true,
                lastfm_api_key: "key".to_owned(),
                lastfm_api_secret: "sec".to_owned(),
                lastfm_session_key: "sk".to_owned(),
            },
            global_hotkeys: false,
        };
        let json = serde_json::to_string_pretty(&prefs).expect("serialize Prefs");
        let back: Prefs = serde_json::from_str(&json).expect("deserialize Prefs");
        assert_eq!(back, prefs);

        let from_empty: Prefs = serde_json::from_str("{}").expect("deserialize empty Prefs");
        assert_eq!(from_empty, Prefs::default());

        // Legacy 10-band prefs.json deserializes cleanly and normalizes to 15 bands.
        let mut legacy: Prefs = serde_json::from_str(
            r#"{"eq_enabled": true, "eq_bands": [1, 2, 3, 4, 5, 6, 7, 8, 9, 10]}"#,
        )
        .expect("legacy 10-band Prefs");
        legacy.eq_bands.resize(15, 0.0);
        assert_eq!(legacy.eq_bands.len(), 15);
        assert_eq!(legacy.eq_bands[0], 1.0);
        assert_eq!(legacy.eq_bands[9], 10.0);
        assert_eq!(legacy.eq_bands[14], 0.0);

        let partial: Prefs =
            serde_json::from_str(r#"{"autoplay": false, "repeat": "One"}"#).expect("partial Prefs");
        assert!(!partial.autoplay);
        assert!(partial.loudness_norm);
        assert_eq!(partial.repeat, RepeatMode::One);
        assert!(!partial.shuffle);
        assert_eq!(partial.charts_country, None);
        assert!(partial.search_history.is_empty());
        assert!(partial.remember_session);
        assert!(!partial.restricted_mode);
        assert_eq!(partial.audio_quality, "high");
        assert!(!partial.pause_search_history);
        assert!(!partial.minimize_to_tray);
        assert!(partial.start_maximized, "older prefs.json without the field opens maximized");
        assert!(partial.launch_at_startup);
        assert_eq!(partial.crossfade_secs, 0);
        assert!(!partial.eq_enabled);
        assert_eq!(partial.eq_bands, vec![0.0; 15]);
        assert_eq!(partial.eq_preset, "flat");
        assert_eq!(partial.local_dir, None);
        assert_eq!(partial.sidebar_width, SIDEBAR_WIDTH_DEFAULT);
        assert_eq!(partial.ui_lang, "tr");
        assert_eq!(partial.theme_preset, "apple");
        assert!(partial.spectrum_enabled);
        assert_eq!(partial.playback_speed, 1.0);
        assert_eq!(partial.pitch_semitones, 0.0);
        assert_eq!(partial.reverb_wet, 0.0);
        assert!(!partial.skip_silence);
        assert!(partial.discord_rpc);
        assert_eq!(partial.scrobble, crate::scrobble::ScrobbleConfig::default());
        assert!(partial.global_hotkeys);
        assert_eq!(clamp_sidebar_width(80.0), SIDEBAR_WIDTH_MIN);
        assert_eq!(clamp_sidebar_width(900.0), SIDEBAR_WIDTH_MAX);
        assert_eq!(clamp_sidebar_width(f32::NAN), SIDEBAR_WIDTH_DEFAULT);
    }

    #[test]
    fn saved_session_serde_round_trip() {
        let mut queue = Queue::new();
        queue.set(
            vec![
                Track { video_id: "vid1".into(), title: "Track One".into(), ..Default::default() },
                Track { video_id: "vid2".into(), title: "Track Two".into(), ..Default::default() },
            ],
            1,
        );
        queue.repeat = RepeatMode::One;

        let session = SavedSession { queue, position_secs: 42 };
        let json = serde_json::to_string(&session).expect("serialize SavedSession");
        let back: SavedSession = serde_json::from_str(&json).expect("deserialize SavedSession");

        assert_eq!(back.position_secs, 42);
        assert_eq!(back.queue.len(), 2);
        assert_eq!(back.queue.position(), Some(1));
        assert_eq!(back.queue.current().map(|t| t.video_id.as_str()), Some("vid2"));
        assert_eq!(back.queue.repeat, RepeatMode::One);
        assert!(!back.queue.is_shuffled());
    }
}
