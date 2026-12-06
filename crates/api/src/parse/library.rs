//! Signed-in library pages, history and account info.

use serde_json::Value;
use ytm_core::*;

use super::common::*;
use crate::nav::{arr, find_all, text};

/// All items of every grid / shelf in the response (library tabs vary in layout).
pub fn library_items(resp: &Value) -> Vec<ShelfItem> {
    let Some(root) = resp.get("contents") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for key in ["gridRenderer", "musicShelfRenderer"] {
        let mut found = Vec::new();
        find_all(root, key, &mut found);
        for r in found {
            let items = r.get("items").or_else(|| r.get("contents"));
            out.extend(parse_items(arr(items)));
        }
    }
    out
}

/// Continuation-page items of library grids/shelves.
pub fn library_continuation_items(resp: &Value) -> Vec<ShelfItem> {
    let Some(c) = resp.get("continuationContents") else {
        return Vec::new();
    };
    ["gridContinuation", "musicShelfContinuation"]
        .iter()
        .filter_map(|k| c.get(*k))
        .flat_map(|r| parse_items(arr(r.get("items").or_else(|| r.get("contents")))))
        .collect()
}

/// Library playlists.
pub fn playlists(items: Vec<ShelfItem>) -> Vec<PlaylistSummary> {
    items
        .into_iter()
        .filter_map(|i| {
            if let ShelfItem::Playlist(p) = i {
                Some(p)
            } else {
                None
            }
        })
        .collect()
}

/// Library tracks.
pub fn tracks(items: Vec<ShelfItem>) -> Vec<Track> {
    items
        .into_iter()
        .filter_map(|i| {
            if let ShelfItem::Track(t) = i {
                Some(t)
            } else {
                None
            }
        })
        .collect()
}

/// Library albums.
pub fn albums(items: Vec<ShelfItem>) -> Vec<AlbumSummary> {
    items
        .into_iter()
        .filter_map(|i| {
            if let ShelfItem::Album(a) = i {
                Some(a)
            } else {
                None
            }
        })
        .collect()
}

/// Library artists.
pub fn artists(items: Vec<ShelfItem>) -> Vec<ArtistSummary> {
    items
        .into_iter()
        .filter_map(|i| {
            if let ShelfItem::Artist(a) = i {
                Some(a)
            } else {
                None
            }
        })
        .collect()
}

/// `account/account_menu` response.
pub fn parse_account(resp: &Value) -> Option<UserAccount> {
    let h = nav!(
        resp,
        "actions",
        0,
        "openPopupAction",
        "popup",
        "multiPageMenuRenderer",
        "header",
        "activeAccountHeaderRenderer"
    )?;
    Some(UserAccount {
        name: text(h.get("accountName"))?,
        channel_handle: text(h.get("channelHandle")).filter(|s| !s.is_empty()),
        thumbnails: thumbs_from(nav!(h, "accountPhoto", "thumbnails")),
    })
}

/// Mood & genre categories (`FEmusic_moods_and_genres`).
pub fn parse_mood_categories(resp: &Value) -> Vec<(String, Vec<MoodChip>)> {
    let sl = single_column_section_list(resp);
    arr(sl.and_then(|s| s.get("contents")))
        .iter()
        .filter_map(|section| {
            let grid = section.get("gridRenderer")?;
            let title =
                text(nav!(grid, "header", "gridHeaderRenderer", "title")).unwrap_or_default();
            let chips: Vec<MoodChip> = arr(grid.get("items"))
                .iter()
                .filter_map(|i| {
                    let b = i.get("musicNavigationButtonRenderer")?;
                    Some(MoodChip {
                        title: text(b.get("buttonText"))?,
                        params: nav_str!(b, "clickCommand", "browseEndpoint", "params")?,
                    })
                })
                .collect();
            (!chips.is_empty()).then_some((title, chips))
        })
        .collect()
}
