//! Sign-in helpers: hidden child processes and reading a browser's
//! YouTube cookies through yt-dlp. No password ever passes through here.

use std::path::Path;
use std::process::Command;

use crate::error::ApiError;
use crate::stream::find_yt_dlp;

/// A `Command` that never flashes a console window on Windows.
pub fn hidden_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Browsers yt-dlp can read cookies from.
pub const BROWSERS: &[&str] = &["firefox", "chrome", "edge", "brave", "opera", "vivaldi", "chromium", "safari"];

/// Read the `youtube.com` cookies of a local browser profile (via
/// `yt-dlp --cookies-from-browser`) and return them as a `Cookie` header.
/// The temporary cookie jar is deleted before returning.
pub fn cookie_from_browser(browser: &str, yt_dlp: Option<&Path>) -> Result<String, ApiError> {
    if !BROWSERS.contains(&browser) {
        return Err(ApiError::InvalidArgument(format!("unknown browser {browser:?}")));
    }
    let exe = find_yt_dlp(yt_dlp).ok_or(ApiError::YtDlpMissing)?;
    let jar = std::env::temp_dir().join(format!("ytmusic-rs-cookies-{}.txt", std::process::id()));
    let out = hidden_command(&exe)
        .args(["--cookies-from-browser", browser, "--cookies"])
        .arg(&jar)
        .args(["--skip-download", "--no-warnings", "--quiet", "--no-playlist", "--playlist-items", "0"])
        .arg("https://music.youtube.com/watch?v=jNQXAC9IVRw")
        .output();
    let text = std::fs::read_to_string(&jar).unwrap_or_default();
    let _ = std::fs::remove_file(&jar);
    let out = out.map_err(|e| ApiError::YtDlp(e.to_string()))?;
    let header = netscape_to_header(&text);
    if header.contains("SAPISID=") {
        return Ok(header);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let hint = if err.trim().is_empty() {
        format!("{browser} içinde music.youtube.com oturumu bulunamadı")
    } else {
        err.lines().last().unwrap_or_default().to_string()
    };
    Err(ApiError::YtDlp(hint))
}

/// Convert a Netscape cookie jar into a `Cookie` header for youtube.com.
pub fn netscape_to_header(jar: &str) -> String {
    let mut parts: Vec<String> = Vec::new();
    for line in jar.lines() {
        // "#HttpOnly_" prefixed lines are real cookies; other '#' lines are comments.
        let line = line.strip_prefix("#HttpOnly_").unwrap_or(line);
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split('\t').collect();
        if f.len() < 7 {
            continue;
        }
        let domain = f[0].trim_start_matches('.');
        if domain != "youtube.com" && !domain.ends_with(".youtube.com") {
            continue;
        }
        let kv = format!("{}={}", f[5], f[6].trim_end());
        if !parts.contains(&kv) {
            parts.push(kv);
        }
    }
    parts.join("; ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_netscape_jar() {
        let jar = "# Netscape HTTP Cookie File\n\
                   .youtube.com\tTRUE\t/\tTRUE\t0\tSAPISID\tabc\n\
                   #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t0\tSID\txyz\n\
                   .google.com\tTRUE\t/\tTRUE\t0\tNID\tno\n";
        assert_eq!(netscape_to_header(jar), "SAPISID=abc; SID=xyz");
    }

    #[test]
    fn rejects_unknown_browser() {
        assert!(cookie_from_browser("netscape", None).is_err());
    }
}
