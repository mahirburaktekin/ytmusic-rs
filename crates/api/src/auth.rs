//! Sign-in helpers: hidden child processes and reading a browser's
//! YouTube cookies through yt-dlp. No password ever passes through here.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::client::{is_youtube_domain, sapisid_from_cookie, unix_now};
use crate::error::ApiError;
use crate::stream::find_yt_dlp;

static NEXT_JAR_ID: AtomicU64 = AtomicU64::new(0);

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
pub const BROWSERS: &[&str] = &[
    "firefox", "chrome", "edge", "brave", "opera", "vivaldi", "chromium", "safari",
];

/// Read the `youtube.com` cookies of a local browser profile (via
/// `yt-dlp --cookies-from-browser`) and return them as a `Cookie` header.
/// The temporary cookie jar is deleted before returning.
pub fn cookie_from_browser(browser: &str, yt_dlp: Option<&Path>) -> Result<String, ApiError> {
    cookie_from_browser_in(browser, yt_dlp, None)
}

/// Same as [`cookie_from_browser`], placing the temporary cookie jar inside
/// `auth_dir` when provided (falling back to the OS temp dir).
pub fn cookie_from_browser_in(
    browser: &str,
    yt_dlp: Option<&Path>,
    auth_dir: Option<&Path>,
) -> Result<String, ApiError> {
    if !BROWSERS.contains(&browser) {
        return Err(ApiError::InvalidArgument(format!(
            "unknown browser {browser:?}"
        )));
    }
    let exe = find_yt_dlp(yt_dlp).ok_or(ApiError::YtDlpMissing)?;
    let base_dir = match auth_dir {
        Some(d) => {
            let _ = std::fs::create_dir_all(d);
            d.to_path_buf()
        }
        None => std::env::temp_dir(),
    };
    let seq = NEXT_JAR_ID.fetch_add(1, Ordering::Relaxed);
    let jar = base_dir.join(format!("ytmusic-rs-cookies-{}-{seq}.txt", std::process::id()));
    let out = hidden_command(&exe)
        .args(["--cookies-from-browser", browser, "--cookies"])
        .arg(&jar)
        .args([
            "--skip-download",
            "--no-warnings",
            "--quiet",
            "--no-playlist",
            "--playlist-items",
            "0",
        ])
        .arg("https://music.youtube.com/watch?v=jNQXAC9IVRw")
        .output();
    let text = std::fs::read_to_string(&jar).unwrap_or_default();
    let _ = std::fs::remove_file(&jar);
    let out = out.map_err(|e| ApiError::YtDlp(e.to_string()))?;
    let header = netscape_to_header(&text);
    if sapisid_from_cookie(&header).is_some() {
        return Ok(header);
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let hint = extract_yt_dlp_error(&err)
        .unwrap_or_else(|| format!("{browser} içinde music.youtube.com oturumu bulunamadı"));
    Err(ApiError::YtDlp(hint))
}

fn extract_yt_dlp_error(stderr: &str) -> Option<String> {
    if let Some(line) = stderr.lines().find(|l| l.contains("ERROR:")) {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(str::to_string)
}

/// Convert a Netscape cookie jar into a deduplicated `Cookie` header for
/// `youtube.com`, skipping expired entries and preferring `music.youtube.com`.
pub fn netscape_to_header(jar: &str) -> String {
    netscape_to_header_at(jar, unix_now())
}

fn netscape_to_header_at(jar: &str, now: u64) -> String {
    // Map cookie name -> (came_from_music_host, value)
    let mut cookies: BTreeMap<String, (bool, String)> = BTreeMap::new();
    for line in jar.lines() {
        // "#HttpOnly_" prefixed lines are real cookies; other '#' lines are comments.
        let line = line
            .strip_prefix("#HttpOnly_")
            .unwrap_or(line)
            .trim_end_matches('\r');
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
        match cookies.get(name) {
            Some((existing_music, _)) if *existing_music && !is_music => {}
            _ => {
                cookies.insert(name.to_string(), (is_music, val.to_string()));
            }
        }
    }
    cookies
        .into_iter()
        .map(|(k, (_, v))| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("; ")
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
    fn deduplicates_and_skips_expired_netscape_cookies() {
        let jar = "\
            .youtube.com\tTRUE\t/\tTRUE\t2000\tSAPISID\tolder\n\
            music.youtube.com\tFALSE\t/\tTRUE\t2000\tSAPISID\tmusic_pref\n\
            .youtube.com\tTRUE\t/\tTRUE\t2000\tSAPISID\tlater_base\n\
            .youtube.com\tTRUE\t/\tTRUE\t500\tEXPIRED\tgone\n\
            .youtube.com\tTRUE\t/\tTRUE\t0\tSESSION\tok\n";
        assert_eq!(
            netscape_to_header_at(jar, 1000),
            "SAPISID=music_pref; SESSION=ok"
        );
    }

    #[test]
    fn extracts_error_line_from_stderr() {
        let stderr = "WARNING: something\nERROR: Could not copy Chrome cookie database.\nTraceback details\n";
        assert_eq!(
            extract_yt_dlp_error(stderr).as_deref(),
            Some("ERROR: Could not copy Chrome cookie database.")
        );
    }

    #[test]
    fn rejects_unknown_browser() {
        assert!(cookie_from_browser("netscape", None).is_err());
    }
}
