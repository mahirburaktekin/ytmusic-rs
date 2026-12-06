//! Small persistent settings in the user's config dir
//! (`%APPDATA%\ytmusic-rs` on Windows, `~/.config/ytmusic-rs` elsewhere).

use std::path::PathBuf;

pub fn dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("ytmusic-rs"))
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
