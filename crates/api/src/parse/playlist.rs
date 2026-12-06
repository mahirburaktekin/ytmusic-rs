//! Playlist page (`VL...`) and its track continuations.

use serde_json::Value;
use ytm_core::{Playlist, Track};

use super::album::second_subtitle;
use super::common::*;
use crate::nav::{arr, text};

fn rows(items: &[Value]) -> Vec<Track> {
    items
        .iter()
        .filter_map(|i| parse_track_row(i.get("musicResponsiveListItemRenderer")?))
        .collect()
}

/// Parse a playlist browse response (first page) or a continuation page.
pub fn parse_playlist(id: &str, resp: &Value) -> Playlist {
    let id = playlist_id_from_browse(id);

    // --- continuation pages
    if let Some(items) = nav!(
        resp,
        "onResponseReceivedActions",
        0,
        "appendContinuationItemsAction",
        "continuationItems"
    ) {
        let items = arr(Some(items));
        return Playlist {
            id,
            tracks: rows(items),
            continuation: item_continuation(items),
            ..Playlist::default()
        };
    }
    if let Some(c) = nav!(
        resp,
        "continuationContents",
        "musicPlaylistShelfContinuation"
    ) {
        let items = arr(c.get("contents"));
        return Playlist {
            id,
            tracks: rows(items),
            continuation: next_continuation(c).or_else(|| item_continuation(items)),
            ..Playlist::default()
        };
    }

    // --- header: 2024+ layout first, then legacy headers
    let first = nav!(
        resp,
        "contents",
        "twoColumnBrowseResultsRenderer",
        "tabs",
        0,
        "tabRenderer",
        "content",
        "sectionListRenderer",
        "contents",
        0
    );
    let editable = first
        .and_then(|f| f.get("musicEditablePlaylistDetailHeaderRenderer"))
        .or_else(|| nav!(resp, "header", "musicEditablePlaylistDetailHeaderRenderer"));
    let owned = editable.is_some();
    let h = editable
        .and_then(|e| {
            nav!(e, "header", "musicResponsiveHeaderRenderer")
                .or_else(|| nav!(e, "header", "musicDetailHeaderRenderer"))
        })
        .or_else(|| first.and_then(|f| f.get("musicResponsiveHeaderRenderer")))
        .or_else(|| nav!(resp, "header", "musicDetailHeaderRenderer"))
        .or_else(|| nav!(resp, "header", "musicResponsiveHeaderRenderer"));

    let mut pl = Playlist {
        id,
        owned,
        ..Playlist::default()
    };
    if let Some(h) = h {
        pl.title = text(h.get("title")).unwrap_or_default();
        pl.thumbnails = thumbnails(h);
        pl.description = nav!(
            h,
            "description",
            "musicDescriptionShelfRenderer",
            "description"
        )
        .or_else(|| h.get("description"))
        .and_then(|d| text(Some(d)))
        .filter(|d| !d.is_empty());
        pl.author = nav_str!(h, "facepile", "avatarStackViewModel", "text", "content")
            .or_else(|| text(h.get("straplineTextOne")))
            .or_else(|| {
                // legacy: "Playlist • Author • 2024"
                let runs = arr(nav!(h, "subtitle", "runs"));
                runs.get(2)
                    .and_then(|r| r.get("text")?.as_str())
                    .map(str::to_string)
            })
            .filter(|a| !a.is_empty());
        let (count, duration) = second_subtitle(h);
        pl.track_count = count;
        pl.duration_text = duration;
    }

    // --- tracks
    let shelf = nav!(
        resp,
        "contents",
        "twoColumnBrowseResultsRenderer",
        "secondaryContents",
        "sectionListRenderer",
        "contents",
        0,
        "musicPlaylistShelfRenderer"
    )
    .or_else(|| {
        single_column_section_list(resp).and_then(|sl| {
            arr(sl.get("contents")).iter().find_map(|s| {
                s.get("musicPlaylistShelfRenderer")
                    .or_else(|| s.get("musicShelfRenderer"))
            })
        })
    });
    if let Some(shelf) = shelf {
        let items = arr(shelf.get("contents"));
        pl.tracks = rows(items);
        pl.continuation = item_continuation(items).or_else(|| next_continuation(shelf));
        if pl.track_count.is_none() {
            pl.track_count =
                Some(pl.tracks.len() as u32).filter(|n| *n > 0 && pl.continuation.is_none());
        }
    }
    pl
}
