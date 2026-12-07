//! Small persistent settings in the user's config dir
//! (`%APPDATA%\ytmusic-rs` on Windows, `~/.config/ytmusic-rs` elsewhere).

use std::path::PathBuf;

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
        .or_else(|| read("cookie.txt"))
}

pub fn save_cookie(cookie: Option<&str>) {
    write("cookie.txt", cookie);
}

pub fn load_night() -> bool {
    read("theme").as_deref() == Some("dark")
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

/// Minimal logger: warnings and errors (debug with `YTM_DEBUG=1`) go to
/// `ytmusic-rs.log` in the config directory, and to stderr.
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
        let line = format!("[{}] {}: {}\n", r.level(), r.target(), r.args());
        eprint!("{line}");
        if let Some(f) = &self.file {
            if let Ok(mut f) = f.lock() {
                use std::io::Write;
                let _ = f.write_all(line.as_bytes());
            }
        }
    }
    fn flush(&self) {}
}

pub fn init_log() {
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
