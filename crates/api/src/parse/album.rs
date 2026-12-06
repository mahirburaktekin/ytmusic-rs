//! Album page (`MPREb_...`), both the 2024+ two-column layout and the older
//! `musicDetailHeaderRenderer` layout.

use serde_json::Value;
use ytm_core::{Album, AlbumRef};

use super::common::*;
use crate::nav::{arr, text};

fn header(resp: &Value) -> Option<&Value> {
    nav!(
        resp,
        "contents",
        "twoColumnBrowseResultsRenderer",
        "tabs",
        0,
        "tabRenderer",
        "content",
        "sectionListRenderer",
        "contents",
        0,
        "musicResponsiveHeaderRenderer"
    )
    .or_else(|| nav!(resp, "header", "musicDetailHeaderRenderer"))
    .or_else(|| nav!(resp, "header", "musicResponsiveHeaderRenderer"))
}

fn track_shelf(resp: &Value) -> Option<&Value> {
    nav!(
        resp,
        "contents",
        "twoColumnBrowseResultsRenderer",
        "secondaryContents",
        "sectionListRenderer",
        "contents",
        0,
        "musicShelfRenderer"
    )
    .or_else(|| {
        single_column_section_list(resp).and_then(|sl| {
            arr(sl.get("contents"))
                .iter()
                .find_map(|s| s.get("musicShelfRenderer"))
        })
    })
}

/// Digits of a localized count ("12 şarkı", "1.234 songs") as a number.
pub fn count_in(s: &str) -> Option<u32> {
    let digits: String = s.chars().filter(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// `secondSubtitle` runs: "12 songs • 45 minutes" -> (count, duration text).
pub fn second_subtitle(h: &Value) -> (Option<u32>, Option<String>) {
    let runs = arr(nav!(h, "secondSubtitle", "runs"));
    let t = |i: usize| {
        runs.get(i)
            .and_then(|r| r.get("text")?.as_str())
            .map(str::to_string)
    };
    match runs.len() {
        0 => (None, None),
        1 | 2 => (None, t(0)),
        // "1.2M views • 12 songs • 45 minutes" (playlists) or "12 songs • 45 minutes"
        n => {
            let views = if n > 3 { 2 } else { 0 };
            (t(views).as_deref().and_then(count_in), t(n - 1))
        }
    }
}

fn audio_playlist_id(h: &Value, resp: &Value) -> Option<String> {
    let from_ep = |ep: Option<&Value>| {
        ep.and_then(|e| {
            nav_str!(e, "watchPlaylistEndpoint", "playlistId")
                .or_else(|| nav_str!(e, "watchEndpoint", "playlistId"))
        })
    };
    arr(h.get("buttons"))
        .iter()
        .find_map(|b| from_ep(nav!(b, "musicPlayButtonRenderer", "playNavigationEndpoint")))
        .or_else(|| {
            arr(nav!(h, "menu", "menuRenderer", "topLevelButtons"))
                .iter()
                .find_map(|b| from_ep(nav!(b, "buttonRenderer", "navigationEndpoint")))
        })
        .or_else(|| {
            // fall back to any OLAK5uy_ playlist id in the track list
            let mut v = Vec::new();
            crate::nav::find_all(track_shelf(resp)?, "playlistId", &mut v);
            v.into_iter()
                .filter_map(Value::as_str)
                .find(|p| p.starts_with("OLAK"))
                .map(str::to_string)
        })
}

/// Parse an album browse response.
pub fn parse_album(browse_id: &str, resp: &Value) -> Option<Album> {
    let h = header(resp)?;
    let sub = arr(nav!(h, "subtitle", "runs"));
    let mut artists = linked_artists(arr(nav!(h, "straplineTextOne", "runs")));
    if artists.is_empty() {
        artists = parse_runs(sub.get(2..).unwrap_or(&[]), false).artists;
    }
    let (track_count, duration_text) = second_subtitle(h);
    let thumbnails = thumbnails(h);
    let title = text(h.get("title")).unwrap_or_default();
    let description = nav!(
        h,
        "description",
        "musicDescriptionShelfRenderer",
        "description"
    )
    .or_else(|| h.get("description"))
    .and_then(|d| text(Some(d)))
    .filter(|d| !d.is_empty());

    let album_ref = AlbumRef {
        id: Some(browse_id.to_string()),
        name: title.clone(),
    };
    let tracks = track_shelf(resp)
        .map(|s| {
            arr(s.get("contents"))
                .iter()
                .filter_map(|it| parse_track_row(it.get("musicResponsiveListItemRenderer")?))
                .map(|mut t| {
                    if t.artists.is_empty() {
                        t.artists = artists.clone();
                    }
                    t.album = Some(album_ref.clone());
                    if t.thumbnails.is_empty() {
                        t.thumbnails = thumbnails.clone();
                    }
                    t
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Some(Album {
        browse_id: browse_id.to_string(),
        audio_playlist_id: audio_playlist_id(h, resp),
        title,
        artists,
        year: year_in(sub),
        kind: sub
            .first()
            .and_then(|r| r.get("text")?.as_str())
            .map(album_kind)
            .unwrap_or_default(),
        description,
        track_count: track_count.or(Some(tracks.len() as u32)).filter(|n| *n > 0),
        duration_text,
        thumbnails,
        tracks,
    })
}
