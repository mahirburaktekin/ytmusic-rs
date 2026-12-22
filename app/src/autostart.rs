//! Cross-platform "Launch at OS startup" management (zero external crates).
//!
//! - **Windows**: writes/deletes `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\ytmusic-rs`
//!   pointing to the current `ytmusic-rs.exe` using `reg.exe` (hidden console window).
//! - **Linux**: writes/deletes `~/.config/autostart/ytmusic-rs.desktop`.
//! - **macOS**: writes/deletes `~/Library/LaunchAgents/com.ytmusic-rs.app.plist`.
//!
//! Never modifies OS startup entries during unit tests or when invoked from a
//! non-app test runner binary.

use std::path::Path;

#[cfg(target_os = "windows")]
const WIN_RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
#[cfg(target_os = "windows")]
const APP_VALUE_NAME: &str = "ytmusic-rs";

/// True when `path` looks like the real `ytmusic-rs` executable rather than a
/// `cargo test` harness binary.
fn is_app_executable(path: &Path) -> bool {
    let Some(raw) = path.to_str() else {
        return false;
    };
    let name = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let stem = name.strip_suffix(".exe").or_else(|| name.strip_suffix(".EXE")).unwrap_or(name);
    stem.eq_ignore_ascii_case("ytmusic-rs")
}

/// Format the Windows registry command value for `exe`.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn format_windows_run_value(exe: &Path) -> String {
    let raw = exe.display().to_string();
    let cleaned = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    format!("\"{cleaned}\"")
}

/// Format an XDG `.desktop` autostart entry for Linux.
#[cfg_attr(not(any(target_os = "linux", test)), allow(dead_code))]
fn format_linux_desktop_entry(exe: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=ytmusic-rs\nExec=\"{}\"\nX-GNOME-Autostart-enabled=true\n",
        exe.display()
    )
}

/// Format a macOS LaunchAgent `.plist` entry.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
fn format_macos_plist(exe: &Path) -> String {
    let escaped = exe
        .display()
        .to_string()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
           <key>Label</key><string>com.ytmusic-rs.app</string>\n\
           <key>ProgramArguments</key><array><string>{escaped}</string></array>\n\
           <key>RunAtLoad</key><true/>\n\
         </dict>\n\
         </plist>\n"
    )
}

/// Synchronize OS startup registration with `enabled`.
/// Logs errors instead of failing so startup is never blocked.
pub fn sync(enabled: bool) {
    if cfg!(test) {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    if !is_app_executable(&exe) {
        return;
    }
    if let Err(e) = apply(enabled, &exe) {
        log::warn!("autostart sync ({enabled}) failed: {e}");
    }
}

#[cfg(target_os = "windows")]
fn apply(enabled: bool, exe: &Path) -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = Command::new("reg.exe");
    cmd.creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    if enabled {
        let val = format_windows_run_value(exe);
        cmd.args(["add", WIN_RUN_KEY, "/v", APP_VALUE_NAME, "/t", "REG_SZ", "/d", &val, "/f"]);
    } else {
        cmd.args(["delete", WIN_RUN_KEY, "/v", APP_VALUE_NAME, "/f"]);
    }

    let status = cmd.status()?;
    // Deleting a non-existent value returns exit code 1; treat that as clean success.
    if status.success() || !enabled {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("reg.exe exited with {status}")))
    }
}

#[cfg(target_os = "linux")]
fn apply(enabled: bool, exe: &Path) -> std::io::Result<()> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config")))
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no config dir"))?;
    let dir = base.join("autostart");
    let file = dir.join("ytmusic-rs.desktop");
    if enabled {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&file, format_linux_desktop_entry(exe))
    } else {
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(target_os = "macos")]
fn apply(enabled: bool, exe: &Path) -> std::io::Result<()> {
    let home = std::env::var_os("HOME")
        .map(std::path::PathBuf::from)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "no HOME"))?;
    let dir = home.join("Library").join("LaunchAgents");
    let file = dir.join("com.ytmusic-rs.app.plist");
    if enabled {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(&file, format_macos_plist(exe))
    } else {
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn apply(_enabled: bool, _exe: &Path) -> std::io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_app_executable_and_skips_test_binaries() {
        assert!(is_app_executable(Path::new(r"C:\Users\me\ytmusic-rs.exe")));
        assert!(is_app_executable(Path::new("/usr/local/bin/ytmusic-rs")));
        assert!(!is_app_executable(Path::new("/tmp/ytmusic_app-12345")));
    }

    #[test]
    fn formats_platform_entries_cleanly() {
        let p = Path::new("/opt/ytmusic-rs");
        assert_eq!(format_windows_run_value(p), "\"/opt/ytmusic-rs\"");
        assert_eq!(
            format_windows_run_value(Path::new(r"\\?\D:\ytmusic-rs\ytmusic-rs.exe")),
            r#""D:\ytmusic-rs\ytmusic-rs.exe""#
        );
        let desktop = format_linux_desktop_entry(p);
        assert!(desktop.contains("Name=ytmusic-rs"));
        assert!(desktop.contains("Exec=\"/opt/ytmusic-rs\""));
        let plist = format_macos_plist(Path::new("/Applications/a&b/ytmusic-rs"));
        assert!(plist.contains("a&amp;b/ytmusic-rs"));
        assert!(plist.contains("<true/>"));
    }
}
