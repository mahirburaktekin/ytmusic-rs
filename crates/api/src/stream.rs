//! Audio stream resolution through `yt-dlp` (no signature deciphering here),
//! with an in-memory cache of not-yet-expired urls.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::Value;
use ytm_core::StreamInfo;

use crate::client::unix_now;
use crate::error::ApiError;

/// Format selector: AAC in MP4 (itag 140) first, since the player decodes AAC.
pub const FORMAT: &str = "bestaudio[ext=m4a]/bestaudio[acodec^=mp4a]/bestaudio";
/// Urls are dropped from the cache this many seconds before they expire.
const EXPIRY_MARGIN: u64 = 120;

/// Locate the yt-dlp executable: configured path, else next to our own
/// executable (the Windows zip ships it there), else `PATH`.
pub fn find_yt_dlp(configured: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = configured {
        return p.is_file().then(|| p.to_path_buf());
    }
    let names: &[&str] = if cfg!(windows) {
        &["yt-dlp.exe", "yt-dlp"]
    } else {
        &["yt-dlp"]
    };
    let own_dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    let path_dirs = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default();
    own_dir
        .into_iter()
        .chain(path_dirs)
        .flat_map(|dir| names.iter().map(move |n| dir.join(n)))
        .find(|p| p.is_file())
}

/// Parse the `-J` output of yt-dlp for a single selected format.
pub fn parse_yt_dlp_json(v: &Value) -> Result<StreamInfo, ApiError> {
    // With a merged selection yt-dlp puts formats in `requested_formats`; with a
    // single audio format its fields are copied to the top level.
    let fmt = v
        .get("requested_formats")
        .and_then(Value::as_array)
        .and_then(|a| {
            a.iter()
                .find(|f| f.get("acodec").and_then(Value::as_str) != Some("none"))
        })
        .unwrap_or(v);
    let url = fmt
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::YtDlp("no url in yt-dlp output".into()))?
        .to_string();
    let ext = fmt.get("ext").and_then(Value::as_str).unwrap_or("");
    let acodec = fmt.get("acodec").and_then(Value::as_str).unwrap_or("");
    let container = match ext {
        "m4a" | "mp4" => "audio/mp4",
        "webm" => "audio/webm",
        "mp3" => "audio/mpeg",
        "" => "audio/unknown",
        other => return Ok(finish(fmt, url, format!("audio/{other}"))),
    };
    let mime = if acodec.is_empty() || acodec == "none" {
        container.to_string()
    } else {
        format!("{container}; codecs=\"{acodec}\"")
    };
    Ok(finish(fmt, url, mime))
}

fn finish(fmt: &Value, url: String, mime: String) -> StreamInfo {
    let num = |k: &str| fmt.get(k).and_then(Value::as_f64);
    let kbps = num("abr").or_else(|| num("tbr")).unwrap_or(0.0);
    StreamInfo {
        expires_at: expire_param(&url),
        bitrate: (kbps * 1000.0).round() as u32,
        content_length: num("filesize")
            .or_else(|| num("filesize_approx"))
            .map(|n| n as u64),
        loudness_db: None,
        mime,
        url,
    }
}

/// The `expire=<unix>` query parameter (or `/expire/<unix>/` path segment) of a googlevideo url.
pub fn expire_param(url: &str) -> Option<u64> {
    let query = url.split_once('?').map(|(_, q)| q).unwrap_or("");
    query
        .split('&')
        .find_map(|kv| kv.strip_prefix("expire="))
        .or_else(|| {
            url.split("/expire/")
                .nth(1)
                .and_then(|r| r.split('/').next())
        })
        .and_then(|s| s.parse().ok())
}

/// Resolves and caches stream urls.
pub(crate) struct StreamResolver {
    configured: Option<PathBuf>,
    cache: Mutex<HashMap<String, StreamInfo>>,
    /// Where resolved urls are kept between runs (urls live ~6 h).
    disk: Option<PathBuf>,
}

impl StreamResolver {
    pub(crate) fn new(configured: Option<PathBuf>) -> Self {
        StreamResolver {
            configured,
            cache: Mutex::new(HashMap::new()),
            disk: None,
        }
    }

    /// Keep the cache in `path` too, so songs played in a previous run
    /// start without waiting for yt-dlp again.
    pub(crate) fn with_disk_cache(mut self, path: PathBuf) -> Self {
        let now = unix_now();
        let saved: HashMap<String, StreamInfo> = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        if let Ok(mut c) = self.cache.lock() {
            c.extend(
                saved
                    .into_iter()
                    .filter(|(_, s)| s.expires_at.is_some_and(|e| e > now + EXPIRY_MARGIN)),
            );
        }
        self.disk = Some(path);
        self
    }

    fn cached(&self, video_id: &str) -> Option<StreamInfo> {
        let now = unix_now();
        let cache = self.cache.lock().ok()?;
        cache
            .get(video_id)
            .filter(|s| s.expires_at.is_some_and(|e| e > now + EXPIRY_MARGIN))
            .cloned()
    }

    fn store(&self, video_id: &str, info: &StreamInfo) {
        let Ok(mut cache) = self.cache.lock() else {
            return;
        };
        let now = unix_now();
        cache.retain(|_, s| s.expires_at.is_some_and(|e| e > now + EXPIRY_MARGIN));
        if info.expires_at.is_some() {
            cache.insert(video_id.to_string(), info.clone());
        }
        if let Some(path) = &self.disk {
            if let Ok(bytes) = serde_json::to_vec(&*cache) {
                let _ = std::fs::write(path, bytes);
            }
        }
    }

    /// Cache, then `direct` (fast InnerTube `/player`), then yt-dlp as the fallback.
    pub(crate) fn resolve(
        &self,
        video_id: &str,
        direct: Option<&dyn Fn(&str) -> Result<StreamInfo, ApiError>>,
    ) -> Result<StreamInfo, ApiError> {
        if video_id.is_empty()
            || !video_id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return Err(ApiError::InvalidArgument(format!(
                "bad video id {video_id:?}"
            )));
        }
        if let Some(s) = self.cached(video_id) {
            return Ok(s);
        }
        if let Some(direct) = direct {
            match direct(video_id) {
                Ok(info) => {
                    self.store(video_id, &info);
                    return Ok(info);
                }
                Err(e) => log::warn!("direct resolve failed for {video_id}, falling back to yt-dlp: {e}"),
            }
        }
        let exe = find_yt_dlp(self.configured.as_deref()).ok_or(ApiError::YtDlpMissing)?;
        // www is about twice as fast as music.youtube.com for yt-dlp (no
        // extra music page and clients) and offers the same audio formats.
        let url = format!("https://www.youtube.com/watch?v={video_id}");
        let t0 = std::time::Instant::now();
        log::debug!("yt-dlp resolving {video_id}");
        let out = crate::auth::hidden_command(&exe)
            .args([
                "-J",
                "--no-warnings",
                "--no-playlist",
                "--socket-timeout",
                "15",
                "-f",
                FORMAT,
                &url,
            ])
            .output()
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => ApiError::YtDlpMissing,
                _ => ApiError::YtDlp(e.to_string()),
            })?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("unknown error");
            return Err(ApiError::YtDlp(line.trim().to_string()));
        }
        let v: Value =
            serde_json::from_slice(&out.stdout).map_err(|e| ApiError::YtDlp(e.to_string()))?;
        let info = parse_yt_dlp_json(&v)?;
        log::info!("yt-dlp resolved {video_id} in {:.1}s", t0.elapsed().as_secs_f32());
        self.store(video_id, &info);
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_expire() {
        let u = "https://rr1.googlevideo.com/videoplayback?expire=1765000000&ei=x&itag=140";
        assert_eq!(expire_param(u), Some(1_765_000_000));
        assert_eq!(
            expire_param("https://x/videoplayback/expire/1700000000/ei/y"),
            Some(1_700_000_000)
        );
        assert_eq!(expire_param("https://x/?a=1"), None);
    }

    #[test]
    fn falls_back_to_yt_dlp_when_direct_fails() {
        let r = StreamResolver::new(Some("/nonexistent/yt-dlp".into()));
        let direct = |_: &str| -> Result<StreamInfo, ApiError> { Err(ApiError::Status(403)) };
        // the fallback was tried: it fails only because yt-dlp is absent here
        assert!(matches!(r.resolve("dQw4w9WgXcQ", Some(&direct)), Err(ApiError::YtDlpMissing)));
        let ok = |_: &str| -> Result<StreamInfo, ApiError> {
            Ok(StreamInfo { url: "https://x/?expire=9999999999".into(), expires_at: Some(9_999_999_999), ..Default::default() })
        };
        assert_eq!(r.resolve("dQw4w9WgXcQ", Some(&ok)).unwrap().url, "https://x/?expire=9999999999");
        // now cached: no resolver needed
        assert!(r.resolve("dQw4w9WgXcQ", Some(&direct)).is_ok());
    }

    #[test]
    fn rejects_weird_ids() {
        let r = StreamResolver::new(Some("/nonexistent/yt-dlp".into()));
        assert!(matches!(
            r.resolve("a b", None),
            Err(ApiError::InvalidArgument(_))
        ));
        assert!(matches!(
            r.resolve("dQw4w9WgXcQ", None),
            Err(ApiError::YtDlpMissing)
        ));
    }

    #[test]
    fn caches_until_expiry() {
        let r = StreamResolver::new(None);
        let fresh = StreamInfo {
            url: "u".into(),
            expires_at: Some(unix_now() + 3600),
            ..Default::default()
        };
        let stale = StreamInfo {
            url: "s".into(),
            expires_at: Some(unix_now() + 10),
            ..Default::default()
        };
        r.store("a", &fresh);
        r.store("b", &stale);
        assert_eq!(r.cached("a").unwrap().url, "u");
        assert!(r.cached("b").is_none());
    }
}
