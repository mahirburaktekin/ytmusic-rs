//! Offline track downloader: fetches audio streams to `.m4a` files on disk.

use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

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

/// Downloads an audio stream in a detached `ytm-dl` thread to
/// `<dest_dir>/<Artist> - <Title>.m4a` (or `<Title>.m4a` when artist is empty),
/// writing to a `.part` file first and atomically renaming on completion.
pub fn download_track(
    title: String,
    artist: String,
    url: String,
    user_agent: Option<String>,
    dest_dir: PathBuf,
    on_done: impl FnOnce(Result<PathBuf, String>) + Send + 'static,
) {
    let spawn = std::thread::Builder::new()
        .name("ytm-dl".into())
        .spawn(move || {
            let result = run_download(&title, &artist, &url, user_agent.as_deref(), &dest_dir);
            if let Err(ref err) = result {
                log::warn!("download failed for '{title}': {err}");
            }
            on_done(result);
        });
    if let Err(err) = spawn {
        log::error!("failed to spawn ytm-dl thread: {err}");
    }
}

fn run_download(
    title: &str,
    artist: &str,
    url: &str,
    user_agent: Option<&str>,
    dest_dir: &Path,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("failed to create directory {}: {e}", dest_dir.display()))?;

    let clean_artist = sanitize_filename(artist);
    let clean_title = sanitize_filename(title);
    let stem = match (clean_artist.is_empty(), clean_title.is_empty()) {
        (true, true) => "track".to_owned(),
        (true, false) => clean_title,
        (false, true) => clean_artist,
        (false, false) => format!("{clean_artist} - {clean_title}"),
    };
    let final_path = dest_dir.join(format!("{stem}.m4a"));
    let part_path = dest_dir.join(format!("{stem}.m4a.part"));

    let mut cfg = ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_per_read(Some(Duration::from_secs(30)));
    if let Some(ua) = user_agent.map(str::trim).filter(|s| !s.is_empty()) {
        cfg = cfg.user_agent(ua);
    }
    let agent: ureq::Agent = cfg.build().into();

    let res = (|| -> Result<(), String> {
        let resp = agent
            .get(url)
            .call()
            .map_err(|e| format!("HTTP request failed: {e}"))?;
        let mut reader = resp.into_body().into_reader();
        let mut file = File::create(&part_path)
            .map_err(|e| format!("failed to create {}: {e}", part_path.display()))?;
        io::copy(&mut reader, &mut file)
            .map_err(|e| format!("failed to write audio stream: {e}"))?;
        file.sync_all()
            .map_err(|e| format!("failed to flush file: {e}"))?;
        drop(file);
        std::fs::rename(&part_path, &final_path)
            .map_err(|e| format!("failed to finalize {}: {e}", final_path.display()))?;
        Ok(())
    })();

    if let Err(err) = res {
        let _ = std::fs::remove_file(&part_path);
        return Err(err);
    }
    Ok(final_path)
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
}
