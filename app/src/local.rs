//! Local audio file scanner for offline playback (`file://` tracks).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ytm_core::{AlbumRef, ArtistRef, Thumbnail, Track};

const AUDIO_EXTENSIONS: &[&str] = &["mp3", "m4a", "flac", "wav", "ogg", "opus"];
const MAX_SCAN_DEPTH: usize = 3;
const DEFAULT_LOCAL_ARTIST: &str = "Yerel dosya";

/// Returns the user's default Music directory (`USERPROFILE\Music` on Windows,
/// `XDG_MUSIC_DIR` or `HOME/Music` on Unix/macOS).
pub fn default_music_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
            .map(|h| PathBuf::from(h).join("Music"))
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_MUSIC_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join("Music"))
            })
    }
}

/// Returns the offline downloads directory: `custom` when non-empty, otherwise
/// `<default_music_dir>/ytmusic-rs`.
pub fn downloads_dir(custom: Option<&str>) -> Option<PathBuf> {
    if let Some(dir) = custom.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    default_music_dir().map(|d| d.join("ytmusic-rs"))
}

/// Scans the user's Music directory recursively up to depth 3 for supported
/// audio files. The downloads directory is left out (it has its own
/// "İndirilenler" page, see [`scan_downloads`]).
pub fn scan_local_tracks(custom_dir: Option<&str>) -> Vec<Track> {
    let Some(music) = default_music_dir() else { return Vec::new() };
    let skip = downloads_dir(custom_dir).map(|d| std::fs::canonicalize(&d).unwrap_or(d));
    scan_dirs(&[music], skip.as_deref())
        .into_iter()
        .filter_map(|p| track_from_path(&p))
        .collect()
}

/// A downloaded file found on disk.
#[derive(Clone, Debug)]
pub struct Downloaded {
    pub track: Track,
    pub path: PathBuf,
}

/// Scans the downloads directory and reads each file's tags. Files we
/// downloaded carry their YouTube video id, so the returned track uses it
/// (likes, lyrics and radio keep working online, and playback is served from
/// the file); other files get a `file://` id.
pub fn scan_downloads(custom_dir: Option<&str>) -> Vec<Downloaded> {
    let Some(dir) = downloads_dir(custom_dir) else { return Vec::new() };
    scan_dirs(&[dir], None)
        .into_iter()
        .filter_map(|path| {
            let track = downloaded_track(&path)?;
            Some(Downloaded { track, path })
        })
        .collect()
}

/// Track for one file, from its tags with the file name as fallback.
pub fn downloaded_track(path: &Path) -> Option<Track> {
    let mut track = track_from_path(path)?;
    let Some(tags) = crate::tags::read(path) else { return Some(track) };
    if !tags.title.trim().is_empty() {
        track.title = tags.title.trim().to_owned();
    }
    if !tags.artist.trim().is_empty() {
        track.artists = vec![ArtistRef { id: None, name: tags.artist.trim().to_owned() }];
    }
    if let Some(album) = tags.album.filter(|a| !a.trim().is_empty()) {
        track.album = Some(AlbumRef { id: None, name: album });
    }
    track.duration_secs = tags.duration_secs.or(track.duration_secs);
    if tags.has_cover {
        track.thumbnails = vec![Thumbnail { url: cover_url(path), width: 544, height: 544 }];
    } else if let Some(url) = tags.thumbnail_url {
        track.thumbnails = vec![Thumbnail { url, width: 544, height: 544 }];
    }
    if let Some(id) = tags.video_id.filter(|id| !id.is_empty()) {
        track.video_id = id;
    }
    Some(track)
}

/// Pseudo url the thumbnail loader resolves to a file's embedded cover.
pub fn cover_url(path: &Path) -> String {
    format!("{COVER_SCHEME}{}", path.display())
}

pub const COVER_SCHEME: &str = "cover://";

fn scan_dirs(roots: &[PathBuf], skip: Option<&Path>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for root in roots {
        if root.is_dir() {
            walk_dir(root, 0, skip, &mut seen, &mut files);
        }
    }
    files.sort_by(|a, b| {
        let fa = a
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let fb = b
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        fa.cmp(&fb).then_with(|| a.cmp(b))
    });
    files
}

fn walk_dir(dir: &Path, depth: usize, skip: Option<&Path>, seen: &mut HashSet<PathBuf>, out: &mut Vec<PathBuf>) {
    if depth > MAX_SCAN_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_dir() {
            if depth < MAX_SCAN_DEPTH {
                let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if skip.is_some_and(|s| s == canonical) {
                    continue;
                }
                walk_dir(&path, depth + 1, skip, seen, out);
            }
        } else if ft.is_file() && is_audio_file(&path) {
            let canonical = std::fs::canonicalize(&path).unwrap_or(path);
            if seen.insert(canonical.clone()) {
                out.push(canonical);
            }
        }
    }
}

fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| AUDIO_EXTENSIONS.iter().any(|a| ext.eq_ignore_ascii_case(a)))
}

fn track_from_path(path: &Path) -> Option<Track> {
    let stem = path.file_stem()?.to_string_lossy().trim().to_owned();
    if stem.is_empty() {
        return None;
    }
    let (artist_name, title) = match stem.split_once(" - ") {
        Some((artist, song)) if !artist.trim().is_empty() && !song.trim().is_empty() => {
            (artist.trim().to_owned(), song.trim().to_owned())
        }
        _ => (DEFAULT_LOCAL_ARTIST.to_owned(), stem),
    };
    let album = path
        .parent()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .map(|name| AlbumRef { id: None, name });

    Some(Track {
        video_id: format!("file://{}", path.display()),
        title,
        artists: vec![ArtistRef {
            id: None,
            name: artist_name,
        }],
        album,
        ..Track::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn parse_artist_and_title_filename() {
        let path = Path::new("/tmp/Favorites/Daft Punk - Instant Crush.m4a");
        let track = track_from_path(path).expect("track parsed");
        assert_eq!(
            track.video_id,
            "file:///tmp/Favorites/Daft Punk - Instant Crush.m4a"
        );
        assert_eq!(track.title, "Instant Crush");
        assert_eq!(track.artists.len(), 1);
        assert_eq!(track.artists[0].name, "Daft Punk");
        assert_eq!(track.artists[0].id, None);
        assert_eq!(
            track.album.as_ref().map(|a| a.name.as_str()),
            Some("Favorites")
        );
    }

    #[test]
    fn parse_solo_title_filename() {
        let path = Path::new("/tmp/Downloads/SoloTrack.mp3");
        let track = track_from_path(path).expect("track parsed");
        assert_eq!(track.video_id, "file:///tmp/Downloads/SoloTrack.mp3");
        assert_eq!(track.title, "SoloTrack");
        assert_eq!(track.artists.len(), 1);
        assert_eq!(track.artists[0].name, DEFAULT_LOCAL_ARTIST);
        assert_eq!(track.artists[0].id, None);
        assert_eq!(
            track.album.as_ref().map(|a| a.name.as_str()),
            Some("Downloads")
        );
    }

    #[test]
    fn scan_temp_dir_filters_dedups_and_respects_depth() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root = std::env::temp_dir().join(format!("ytmusic-rs-local-test-{unique}"));
        let sub1 = root.join("AlbumA");
        let sub2 = sub1.join("Disc1");
        let sub3 = sub2.join("Bonus");
        let sub4 = sub3.join("TooDeep");
        std::fs::create_dir_all(&sub4).expect("create test dirs");

        std::fs::write(root.join("Artist - Song.m4a"), b"audio").unwrap();
        std::fs::write(sub1.join("SoloTrack.mp3"), b"audio").unwrap();
        std::fs::write(sub1.join("notes.txt"), b"ignore").unwrap();
        std::fs::write(sub3.join("DeepTrack.FLAC"), b"audio").unwrap();
        std::fs::write(sub4.join("IgnoredDepth.ogg"), b"audio").unwrap();

        // Passing the same root twice verifies canonical-path deduplication.
        let tracks: Vec<Track> = scan_dirs(&[root.clone(), root.clone()], None)
            .iter()
            .filter_map(|p| track_from_path(p))
            .collect();
        let skipped = scan_dirs(std::slice::from_ref(&root), Some(&std::fs::canonicalize(&sub1).unwrap()));

        let _ = std::fs::remove_dir_all(&root);

        // Skipping AlbumA leaves only the root file.
        assert_eq!(skipped.len(), 1);
        assert_eq!(tracks.len(), 3);
        let titles: Vec<&str> = tracks.iter().map(|t| t.title.as_str()).collect();
        // Sorted by filename: "Artist - Song.m4a", "DeepTrack.FLAC", "SoloTrack.mp3"
        assert_eq!(titles, vec!["Song", "DeepTrack", "SoloTrack"]);
        assert_eq!(tracks[0].artists[0].name, "Artist");
        assert_eq!(tracks[1].artists[0].name, DEFAULT_LOCAL_ARTIST);
        assert_eq!(
            tracks[1].album.as_ref().map(|a| a.name.as_str()),
            Some("Bonus")
        );
        assert!(tracks.iter().all(|t| t.video_id.starts_with("file://")));
    }

    #[test]
    fn downloads_dir_prefers_custom() {
        assert_eq!(
            downloads_dir(Some("/custom/music")),
            Some(PathBuf::from("/custom/music"))
        );
        assert_eq!(
            downloads_dir(Some("  ")),
            default_music_dir().map(|d| d.join("ytmusic-rs"))
        );
    }
}
