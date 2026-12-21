//! Offline track downloader: fetches audio streams to tagged `.m4a` files on disk.

use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use ytm_core::Track;

const MAX_FILENAME_CHARS: usize = 120;
const INVALID_FILENAME_CHARS: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Sanitizes a track/artist name for safe cross-platform filenames:
/// strips `< > : " / \ | ? *` and control characters, trims leading/trailing
/// dots and whitespace, and caps length at 120 characters.
pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control() && !INVALID_FILENAME_CHARS.contains(c))
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c == '.' || c.is_whitespace());
    let capped: String = trimmed.chars().take(MAX_FILENAME_CHARS).collect();
    capped
        .trim_matches(|c: char| c == '.' || c.is_whitespace())
        .to_owned()
}

/// Bytes per HTTP `Range` request: googlevideo throttles (or cuts off) large
/// single requests, so the file is fetched in pieces like the player does.
const CHUNK: u64 = 4 * 1024 * 1024;
const CHUNK_RETRIES: u32 = 3;
/// Downloads above this size are not remuxed / tagged in memory.
const MAX_IN_MEMORY: u64 = 512 * 1024 * 1024;
/// Edge length of the embedded cover.
const COVER_PX: u32 = 544;

/// Everything needed to download one track.
#[derive(Clone, Debug)]
pub struct DownloadJob {
    pub track: Track,
    pub url: String,
    pub user_agent: Option<String>,
    pub content_length: Option<u64>,
    pub dest_dir: PathBuf,
}

/// Download `job` in a detached `ytm-dl` thread to
/// `<dest_dir>/<Artist> - <Title>.m4a` (`<Title>.m4a` without an artist):
/// written to a `.part` file in `Range` chunks, remuxed from DASH to a plain
/// M4A, tagged (title, artist, album, cover, video id) and renamed into place.
/// An existing file of another song with the same name is never overwritten
/// (` (2)`, ` (3)`, ... is appended instead).
pub fn download_track(job: DownloadJob, on_done: impl FnOnce(Result<PathBuf, String>) + Send + 'static) {
    let spawn = std::thread::Builder::new().name("ytm-dl".into()).spawn(move || {
        let result = run_download(&job);
        if let Err(ref err) = result {
            log::warn!("download failed for '{}': {err}", job.track.title);
        }
        on_done(result);
    });
    if let Err(err) = spawn {
        log::error!("failed to spawn ytm-dl thread: {err}");
    }
}

/// `Artist - Title` file stem (sanitized).
pub fn file_stem(title: &str, artist: &str) -> String {
    let clean_artist = sanitize_filename(artist);
    let clean_title = sanitize_filename(title);
    match (clean_artist.is_empty(), clean_title.is_empty()) {
        (true, true) => "track".to_owned(),
        (true, false) => clean_title,
        (false, true) => clean_artist,
        (false, false) => format!("{clean_artist} - {clean_title}"),
    }
}

/// First free `<stem>.m4a`, `<stem> (2).m4a`, ... in `dir`. A file that
/// already holds `video_id` is returned as is (re-download replaces it).
pub fn target_path(dir: &Path, stem: &str, video_id: &str) -> PathBuf {
    for n in 1..1000 {
        let name = if n == 1 { format!("{stem}.m4a") } else { format!("{stem} ({n}).m4a") };
        let p = dir.join(name);
        if !p.exists() {
            return p;
        }
        if crate::tags::read(&p).and_then(|t| t.video_id).as_deref() == Some(video_id) {
            return p;
        }
    }
    dir.join(format!("{stem} ({video_id}).m4a"))
}

fn make_agent(user_agent: Option<&str>) -> ureq::Agent {
    let mut cfg = ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .http_status_as_error(true);
    if let Some(ua) = user_agent.map(str::trim).filter(|s| !s.is_empty()) {
        cfg = cfg.user_agent(ua);
    }
    cfg.build().into()
}

fn run_download(job: &DownloadJob) -> Result<PathBuf, String> {
    let dest_dir = &job.dest_dir;
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("klasör oluşturulamadı {}: {e}", dest_dir.display()))?;
    let t = &job.track;
    let stem = file_stem(&t.title, &t.artist_line());
    let final_path = target_path(dest_dir, &stem, &t.video_id);
    let part_path = final_path.with_extension("m4a.part");
    let agent = make_agent(job.user_agent.as_deref());

    let res = (|| -> Result<(), String> {
        fetch_to_file(&agent, &job.url, job.content_length, &part_path)?;
        finish_file(&agent, &part_path, t);
        std::fs::rename(&part_path, &final_path)
            .map_err(|e| format!("{} kaydedilemedi: {e}", final_path.display()))
    })();
    if let Err(err) = res {
        let _ = std::fs::remove_file(&part_path);
        return Err(err);
    }
    Ok(final_path)
}

/// Fetch `url` into `path` with `Range` requests of [`CHUNK`] bytes.
fn fetch_to_file(agent: &ureq::Agent, url: &str, known_len: Option<u64>, path: &Path) -> Result<(), String> {
    let mut file = File::create(path).map_err(|e| format!("{} oluşturulamadı: {e}", path.display()))?;
    let mut total = known_len.filter(|l| *l > 0);
    let mut offset = 0u64;
    let mut failures = 0u32;
    loop {
        if total.is_some_and(|t| offset >= t) {
            break;
        }
        let end = match total {
            Some(t) => (offset + CHUNK).min(t),
            None => offset + CHUNK,
        };
        match fetch_range(agent, url, offset, end, &mut file) {
            Ok(RangeResult { written, total: t, whole }) => {
                failures = 0;
                if total.is_none() {
                    total = t;
                }
                offset += written;
                if whole || (written == 0 && total.is_none()) {
                    break;
                }
                if written == 0 {
                    return Err("sunucu boş yanıt verdi".into());
                }
            }
            Err(e) => {
                failures += 1;
                log::warn!("download range {offset}-{end} failed ({failures}): {e}");
                if failures > CHUNK_RETRIES {
                    return Err(e);
                }
                // Drop whatever arrived of the failed range.
                file.set_len(offset).map_err(|e| e.to_string())?;
                file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
                std::thread::sleep(Duration::from_millis(500 << failures));
            }
        }
    }
    if let Some(t) = total {
        if offset != t {
            return Err(format!("eksik indirme ({offset}/{t} bayt)"));
        }
    }
    file.sync_all().map_err(|e| format!("dosya yazılamadı: {e}"))
}

struct RangeResult {
    written: u64,
    total: Option<u64>,
    /// The server ignored `Range` and sent the whole file.
    whole: bool,
}

fn fetch_range(agent: &ureq::Agent, url: &str, start: u64, end: u64, file: &mut File) -> Result<RangeResult, String> {
    let resp = agent
        .get(url)
        .header("Range", format!("bytes={}-{}", start, end - 1))
        .call()
        .map_err(|e| format!("HTTP isteği başarısız: {e}"))?;
    let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let partial = resp.status().as_u16() == 206;
    let total = if partial {
        header("content-range")
            .as_deref()
            .and_then(ytm_player::download::parse_content_range)
            .and_then(|(_, t)| t)
    } else {
        if start > 0 {
            return Err("sunucu aralık isteğini desteklemiyor".into());
        }
        header("content-length").and_then(|v| v.parse().ok())
    };
    let mut reader = resp.into_body().into_reader();
    let written = io::copy(&mut reader, file).map_err(|e| format!("ses akışı yazılamadı: {e}"))?;
    Ok(RangeResult { written, total, whole: !partial })
}

/// Remux DASH to plain M4A and write tags + cover. Failures here are logged
/// and the plain download is kept: the audio itself is fine.
fn finish_file(agent: &ureq::Agent, path: &Path, t: &Track) {
    let len = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if len <= MAX_IN_MEMORY {
        match std::fs::read(path) {
            Ok(data) if crate::remux::is_fragmented(&data) => match crate::remux::defragment(&data) {
                Ok(out) => {
                    if let Err(e) = write_atomic(path, &out) {
                        log::warn!("remux write failed for {}: {e}", path.display());
                    }
                }
                Err(e) => log::warn!("remux skipped for {}: {e}", path.display()),
            },
            Ok(_) => {}
            Err(e) => log::warn!("could not read {}: {e}", path.display()),
        }
    }
    let thumb = ytm_core::best_thumbnail(&t.thumbnails, COVER_PX).map(|th| sized_cover_url(&th.url));
    let cover = thumb.as_deref().and_then(|u| match fetch_cover(agent, u) {
        Ok(c) => Some(c),
        Err(e) => {
            log::warn!("cover download failed ({u}): {e}");
            None
        }
    });
    let tags = crate::tags::TrackTags {
        title: t.title.clone(),
        artist: t.artist_line(),
        album: t.album.as_ref().map(|a| a.name.clone()),
        video_id: Some(t.video_id.clone()),
        thumbnail_url: thumb,
        ..Default::default()
    };
    if let Err(e) = crate::tags::write_mp4(path, &tags, cover) {
        log::warn!("tagging {} failed: {e}", path.display());
    }
}

fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("remux.tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

/// googleusercontent covers can be resized server side: ask for COVER_PX.
fn sized_cover_url(url: &str) -> String {
    if url.contains("googleusercontent.com") || url.contains("ggpht.com") {
        if let Some(eq) = url.rfind('=') {
            let tail = &url[eq + 1..];
            if tail.starts_with('w') || tail.starts_with('s') {
                return format!("{}=w{COVER_PX}-h{COVER_PX}-l90-rj", &url[..eq]);
            }
        }
    }
    url.to_string()
}

/// Download a cover and return it as a square JPEG (video thumbnails are
/// 16:9 and may be WebP; both get center-cropped / re-encoded).
fn fetch_cover(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let mut resp = agent.get(url).call().map_err(|e| e.to_string())?;
    let bytes = resp
        .body_mut()
        .with_config()
        .limit(8 << 20)
        .read_to_vec()
        .map_err(|e| e.to_string())?;
    square_jpeg(&bytes)
}

pub(crate) fn square_jpeg(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let (w, h) = (img.width(), img.height());
    let is_jpeg = bytes.starts_with(&[0xFF, 0xD8]);
    if w == h && is_jpeg {
        return Ok(bytes.to_vec());
    }
    let side = w.min(h);
    let img = img.crop_imm((w - side) / 2, (h - side) / 2, side, side).to_rgb8();
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90)
        .encode_image(&img)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_filename_strips_invalid_trims_and_caps() {
        assert_eq!(
            sanitize_filename(r#"  ..AC/DC: Back*In?Black<>|"..  "#),
            "ACDC BackInBlack"
        );
        assert_eq!(sanitize_filename("Song\x00\n\tName"), "SongName");
        assert_eq!(sanitize_filename("   ...   "), "");

        let long = "a".repeat(200);
        assert_eq!(sanitize_filename(&long).chars().count(), 120);

        let unicode_long = "ğ".repeat(150);
        assert_eq!(sanitize_filename(&unicode_long).chars().count(), 120);
    }

    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;
    use ytm_core::{AlbumRef, ArtistRef, Thumbnail};

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ytm-dl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// HTTP server: `/audio` honours `Range`, `/cover` returns `cover`.
    fn serve(audio: Vec<u8>, cover: Vec<u8>) -> String {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let (audio, cover) = (audio.clone(), cover.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let mut range = None;
                        loop {
                            let mut h = String::new();
                            if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                                break;
                            }
                            if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                                let (a, b) = v.trim().split_once('-').unwrap();
                                range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                            }
                        }
                        if line.contains("/cover") {
                            let _ = write!(s, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", cover.len());
                            let _ = s.write_all(&cover);
                            continue;
                        }
                        let (a, b) = range.unwrap_or((0, audio.len() - 1));
                        let b = b.min(audio.len() - 1);
                        let body = &audio[a..=b];
                        let _ = write!(
                            s,
                            "HTTP/1.1 206 Partial\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\n\r\n",
                            body.len(),
                            audio.len()
                        );
                        let _ = s.write_all(body);
                    }
                });
            }
        });
        format!("http://{addr}")
    }

    fn ffmpeg(args: &[&str]) -> bool {
        std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-y"])
            .args(args)
            .status()
            .is_ok_and(|s| s.success())
    }

    fn decoded_md5(path: &Path) -> String {
        // Compare all decoded AAC frames, including encoder padding. Some
        // ffmpeg versions trim the final frame only for non-fragmented MP4.
        let out = std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-flags2", "+skip_manual", "-i"])
            .arg(path)
            .args(["-map", "0:a", "-f", "md5", "-"])
            .output()
            .unwrap();
        assert!(out.status.success(), "ffmpeg: {}", String::from_utf8_lossy(&out.stderr));
        let digest = String::from_utf8_lossy(&out.stdout).trim().to_string();
        assert!(digest.starts_with("MD5="), "missing audio digest");
        digest
    }

    /// Full pipeline against a real DASH-style file made by ffmpeg: chunked
    /// download, remux to plain M4A (same decoded audio), tags and cover.
    #[test]
    fn downloads_remuxes_and_tags_dash_m4a() {
        let dir = tmp_dir("e2e");
        let src = dir.join("src.m4a");
        let made = ffmpeg(&[
            "-f", "lavfi", "-i", "sine=f=440:d=30", "-c:a", "aac", "-b:a", "128k", "-f", "mp4",
            "-movflags", "+dash+frag_keyframe+empty_moov+default_base_moof+global_sidx",
            "-frag_duration", "2000000", src.to_str().unwrap(),
        ]);
        if !made {
            eprintln!("ffmpeg not available, skipping");
            return;
        }
        let audio = std::fs::read(&src).unwrap();
        assert!(crate::remux::is_fragmented(&audio));
        // 16:9 PNG cover -> must become a square JPEG.
        let mut png = Vec::new();
        image::RgbImage::from_pixel(320, 180, image::Rgb([200, 40, 40]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let base = serve(audio.clone(), png);
        let out_dir = dir.join("out");
        let job = DownloadJob {
            track: Track {
                video_id: "vid_123-abc".into(),
                title: "Şarkı: Adı?".into(),
                artists: vec![ArtistRef { id: None, name: "Sanatçı".into() }],
                album: Some(AlbumRef { id: None, name: "Albüm".into() }),
                thumbnails: vec![Thumbnail { url: format!("{base}/cover"), width: 320, height: 180 }],
                ..Track::default()
            },
            url: format!("{base}/audio"),
            user_agent: Some("test".into()),
            content_length: None,
            dest_dir: out_dir.clone(),
        };
        let path = run_download(&job).unwrap();
        assert_eq!(path, out_dir.join("Sanatçı - Şarkı Adı.m4a"));
        assert!(!out_dir.join("Sanatçı - Şarkı Adı.m4a.part").exists());
        let data = std::fs::read(&path).unwrap();
        assert!(!crate::remux::is_fragmented(&data), "still fragmented");
        assert_eq!(decoded_md5(&path), decoded_md5(&src), "audio changed");
        let tags = crate::tags::read(&path).unwrap();
        assert_eq!(tags.title, "Şarkı: Adı?");
        assert_eq!(tags.artist, "Sanatçı");
        assert_eq!(tags.album.as_deref(), Some("Albüm"));
        assert_eq!(tags.video_id.as_deref(), Some("vid_123-abc"));
        assert!(tags.duration_secs.is_some_and(|d| (29..=31).contains(&d)), "{:?}", tags.duration_secs);
        let cover = crate::tags::cover(&path).unwrap();
        let img = image::load_from_memory(&cover).unwrap();
        assert!(cover.starts_with(&[0xFF, 0xD8]));
        assert_eq!((img.width(), img.height()), (180, 180));

        // The library sees it under its video id.
        let t = crate::local::downloaded_track(&path).unwrap();
        assert_eq!(t.video_id, "vid_123-abc");
        assert_eq!(t.title, "Şarkı: Adı?");
        assert!(t.thumbnails[0].url.starts_with(crate::local::COVER_SCHEME));

        // Same song again reuses its file; another song with the same name
        // gets " (2)" instead of overwriting.
        assert_eq!(target_path(&out_dir, "Sanatçı - Şarkı Adı", "vid_123-abc"), path);
        assert_eq!(
            target_path(&out_dir, "Sanatçı - Şarkı Adı", "other"),
            out_dir.join("Sanatçı - Şarkı Adı (2).m4a")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn chunked_fetch_handles_unknown_and_known_length() {
        let dir = tmp_dir("chunks");
        let data: Vec<u8> = (0..(CHUNK as usize * 2 + 1234)).map(|i| (i % 251) as u8).collect();
        let base = serve(data.clone(), Vec::new());
        let agent = make_agent(None);
        for known in [None, Some(data.len() as u64)] {
            let p = dir.join("f.part");
            fetch_to_file(&agent, &format!("{base}/audio"), known, &p).unwrap();
            let mut got = Vec::new();
            File::open(&p).unwrap().read_to_end(&mut got).unwrap();
            assert_eq!(got, data);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
