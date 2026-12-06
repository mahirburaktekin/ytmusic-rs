//! Conversions from the shared core models to the Slint row / card structs.

use slint::{Image, ModelRc, SharedString, VecModel};
use ytm_core::{AlbumKind, ShelfItem, Thumbnail, Track};

use crate::{Card, TrackRow};

/// Number of placeholder gradients in `Theme.covers`.
pub const COVER_PALETTE: u32 = 9;

/// Stable placeholder gradient for an id (FNV-1a).
pub fn cover_index(id: &str) -> i32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in id.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    (h % COVER_PALETTE) as i32
}

pub fn duration_text(secs: Option<u32>) -> SharedString {
    secs.map(|s| ytm_core::format_duration(s).into()).unwrap_or_default()
}

/// `03:12` style clock used in the player bar.
pub fn clock(secs: u64) -> SharedString {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}").into()
    } else {
        format!("{m:02}:{s:02}").into()
    }
}

pub fn track_row(t: &Track) -> TrackRow {
    TrackRow {
        id: t.video_id.as_str().into(),
        title: t.title.as_str().into(),
        artist: t.artist_line().into(),
        album: t.album.as_ref().map(|a| a.name.as_str()).unwrap_or_default().into(),
        duration: duration_text(t.duration_secs),
        cover: cover_index(&t.video_id),
        art: Image::default(),
        has_art: false,
        explicit: t.explicit,
    }
}

pub fn kind_label(kind: AlbumKind) -> &'static str {
    match kind {
        AlbumKind::Album => "Albüm",
        AlbumKind::Single => "Single",
        AlbumKind::Ep => "EP",
    }
}

pub fn item_id(item: &ShelfItem) -> &str {
    match item {
        ShelfItem::Track(t) => &t.video_id,
        ShelfItem::Album(a) => &a.browse_id,
        ShelfItem::Playlist(p) => &p.id,
        ShelfItem::Artist(a) => &a.browse_id,
    }
}

pub fn item_thumbs(item: &ShelfItem) -> &[Thumbnail] {
    match item {
        ShelfItem::Track(t) => &t.thumbnails,
        ShelfItem::Album(a) => &a.thumbnails,
        ShelfItem::Playlist(p) => &p.thumbnails,
        ShelfItem::Artist(a) => &a.thumbnails,
    }
}

pub fn card(item: &ShelfItem) -> Card {
    let (kind, title, subtitle) = match item {
        ShelfItem::Track(t) => (0, t.title.clone(), t.artist_line()),
        ShelfItem::Album(a) => {
            let artists = a.artists.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ");
            let mut sub = kind_label(a.kind).to_string();
            if let Some(y) = &a.year {
                sub.push_str(" · ");
                sub.push_str(y);
            }
            if !artists.is_empty() {
                sub = format!("{sub} · {artists}");
            }
            (1, a.title.clone(), sub)
        }
        ShelfItem::Playlist(p) => (2, p.title.clone(), p.subtitle.clone().unwrap_or_default()),
        ShelfItem::Artist(a) => (
            3,
            a.name.clone(),
            a.subscribers.clone().map(|s| format!("{s} abone")).unwrap_or_else(|| "Sanatçı".into()),
        ),
    };
    Card {
        id: item_id(item).into(),
        kind,
        title: title.into(),
        subtitle: subtitle.into(),
        cover: cover_index(item_id(item)),
        art: Image::default(),
        has_art: false,
    }
}

pub fn strings(v: impl IntoIterator<Item = impl Into<SharedString>>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(Into::into).collect::<Vec<_>>()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clock_and_cover() {
        assert_eq!(clock(192).as_str(), "03:12");
        assert_eq!(clock(3723).as_str(), "1:02:03");
        assert!((0..COVER_PALETTE as i32).contains(&cover_index("abc")));
        assert_eq!(cover_index("x"), cover_index("x"));
    }
}
