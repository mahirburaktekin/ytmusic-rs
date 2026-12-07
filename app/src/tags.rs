//! Metadata of downloaded files: title / artist / album / cover art plus the
//! YouTube video id (so a download can stand in for the online track), read
//! and written with `lofty`.

use std::borrow::Cow;
use std::path::Path;

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::mp4::{Atom, AtomData, AtomIdent, Ilst, Mp4File};
use lofty::picture::{MimeType, Picture, PictureType};
use lofty::tag::{Accessor, TagExt};

const MEAN: &str = "com.apple.iTunes";
const VIDEO_ID: &str = "YTM_VIDEO_ID";
const THUMB_URL: &str = "YTM_THUMBNAIL";

/// What we write into / read from a downloaded file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrackTags {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub video_id: Option<String>,
    /// Online cover url (lets the UI show the sharp image when online).
    pub thumbnail_url: Option<String>,
    pub duration_secs: Option<u32>,
    pub has_cover: bool,
}

fn freeform(name: &'static str) -> AtomIdent<'static> {
    AtomIdent::Freeform {
        mean: Cow::Borrowed(MEAN),
        name: Cow::Borrowed(name),
    }
}

/// Write tags (and optionally a JPEG/PNG cover) into an MP4/M4A file.
pub fn write_mp4(path: &Path, tags: &TrackTags, cover: Option<Vec<u8>>) -> Result<(), String> {
    let mut ilst = Ilst::new();
    if !tags.title.is_empty() {
        ilst.set_title(tags.title.clone());
    }
    if !tags.artist.is_empty() {
        ilst.set_artist(tags.artist.clone());
        ilst.insert(Atom::new(
            AtomIdent::Fourcc(*b"aART"),
            AtomData::UTF8(tags.artist.clone()),
        ));
    }
    if let Some(album) = tags.album.as_ref().filter(|a| !a.is_empty()) {
        ilst.set_album(album.clone());
    }
    if let Some(id) = &tags.video_id {
        ilst.insert(Atom::new(freeform(VIDEO_ID), AtomData::UTF8(id.clone())));
        ilst.insert(Atom::new(
            AtomIdent::Fourcc(*b"\xa9cmt"),
            AtomData::UTF8(format!("https://music.youtube.com/watch?v={id}")),
        ));
    }
    if let Some(url) = &tags.thumbnail_url {
        ilst.insert(Atom::new(freeform(THUMB_URL), AtomData::UTF8(url.clone())));
    }
    if let Some(bytes) = cover {
        let mime = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
            MimeType::Png
        } else {
            MimeType::Jpeg
        };
        ilst.insert_picture(
            Picture::unchecked(bytes)
                .pic_type(PictureType::CoverFront)
                .mime_type(mime)
                .build(),
        );
    }
    ilst.save_to_path(path, WriteOptions::default())
        .map_err(|e| format!("tag write failed: {e}"))
}

fn text(ilst: &Ilst, ident: &AtomIdent<'_>) -> Option<String> {
    ilst.get(ident)?.data().find_map(|d| match d {
        AtomData::UTF8(s) | AtomData::UTF16(s) => Some(s.clone()),
        _ => None,
    })
}

/// Read tags of any supported audio file. `None` when nothing is readable.
pub fn read(path: &Path) -> Option<TrackTags> {
    let is_mp4 = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("m4a") || e.eq_ignore_ascii_case("mp4"));
    if is_mp4 {
        let mut f = std::fs::File::open(path).ok()?;
        let mp4 = Mp4File::read_from(&mut f, ParseOptions::new()).ok()?;
        let duration_secs = Some(mp4.properties().duration().as_secs() as u32).filter(|d| *d > 0);
        let Some(ilst) = mp4.ilst() else {
            return Some(TrackTags {
                duration_secs,
                ..Default::default()
            });
        };
        return Some(TrackTags {
            title: ilst.title().map(|s| s.into_owned()).unwrap_or_default(),
            artist: ilst.artist().map(|s| s.into_owned()).unwrap_or_default(),
            album: ilst.album().map(|s| s.into_owned()),
            video_id: text(ilst, &freeform(VIDEO_ID)),
            thumbnail_url: text(ilst, &freeform(THUMB_URL)),
            duration_secs,
            has_cover: ilst.pictures().is_some_and(|mut p| p.next().is_some()),
        });
    }
    let f = lofty::read_from_path(path).ok()?;
    let duration_secs = Some(f.properties().duration().as_secs() as u32).filter(|d| *d > 0);
    let tag = f.primary_tag().or_else(|| f.first_tag());
    Some(TrackTags {
        title: tag
            .and_then(|t| t.title())
            .map(|s| s.into_owned())
            .unwrap_or_default(),
        artist: tag
            .and_then(|t| t.artist())
            .map(|s| s.into_owned())
            .unwrap_or_default(),
        album: tag.and_then(|t| t.album()).map(|s| s.into_owned()),
        duration_secs,
        has_cover: tag.is_some_and(|t| !t.pictures().is_empty()),
        ..Default::default()
    })
}

/// Embedded front cover (or the first picture) of a file.
pub fn cover(path: &Path) -> Option<Vec<u8>> {
    let f = lofty::read_from_path(path).ok()?;
    let tag = f.primary_tag().or_else(|| f.first_tag())?;
    let pics = tag.pictures();
    pics.iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| pics.first())
        .map(|p| p.data().to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tiny but valid plain M4A (AAC) built by the remux tests' helper is not
    /// decodable, so use ffmpeg when present; skip otherwise.
    fn make_m4a(dir: &Path) -> Option<std::path::PathBuf> {
        let out = dir.join("t.m4a");
        let ok = std::process::Command::new("ffmpeg")
            .args([
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "sine=f=440:d=2",
                "-c:a",
                "aac",
            ])
            .arg(&out)
            .status()
            .ok()?
            .success();
        ok.then_some(out)
    }

    #[test]
    fn roundtrip_mp4_tags_and_cover() {
        let dir = std::env::temp_dir().join(format!("ytm-tags-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let Some(path) = make_m4a(&dir) else {
            eprintln!("ffmpeg not available, skipping");
            return;
        };
        let tags = TrackTags {
            title: "Şarkı".into(),
            artist: "Sanatçı".into(),
            album: Some("Albüm".into()),
            video_id: Some("abc_DEF-123".into()),
            thumbnail_url: Some("https://lh3.googleusercontent.com/x=w544-h544".into()),
            ..Default::default()
        };
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 0xFF, 0xD9];
        write_mp4(&path, &tags, Some(jpeg.clone())).unwrap();
        let back = read(&path).unwrap();
        assert_eq!(back.title, "Şarkı");
        assert_eq!(back.artist, "Sanatçı");
        assert_eq!(back.album.as_deref(), Some("Albüm"));
        assert_eq!(back.video_id.as_deref(), Some("abc_DEF-123"));
        assert_eq!(back.thumbnail_url, tags.thumbnail_url);
        assert!(back.has_cover);
        assert_eq!(back.duration_secs, Some(2));
        assert_eq!(cover(&path), Some(jpeg));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
