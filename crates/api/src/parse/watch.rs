//! `next` endpoint: up-next / radio queue (`playlistPanelVideoRenderer`).

use serde_json::Value;
use ytm_core::{parse_duration, Track, WatchPlaylist};

use super::common::*;
use crate::nav::{arr, text};

/// Parse one `playlistPanelVideoRenderer` (inner object).
pub fn parse_panel_video(v: &Value) -> Option<Track> {
    if v.get("unplayableText").is_some() {
        return None;
    }
    let video_id = nav_str!(v, "videoId")
        .or_else(|| nav_str!(v, "navigationEndpoint", "watchEndpoint", "videoId"))?;
    let info = parse_runs(arr(nav!(v, "longBylineText", "runs")), false);
    Some(Track {
        video_id,
        title: text(v.get("title")).unwrap_or_default(),
        artists: info.artists,
        album: info.album,
        duration_secs: text(v.get("lengthText"))
            .as_deref()
            .and_then(parse_duration),
        thumbnails: thumbnails(v),
        explicit: is_explicit(v),
        is_video: is_video_type(video_type(v.get("navigationEndpoint"))),
        like_status: like_status(v),
        set_video_id: nav_str!(v, "playlistSetVideoId"),
    })
}

fn panel_tracks(items: &[Value]) -> Vec<Track> {
    items
        .iter()
        .filter_map(|i| {
            let i = nav!(i, "playlistPanelVideoWrapperRenderer", "primaryRenderer").unwrap_or(i);
            parse_panel_video(i.get("playlistPanelVideoRenderer")?)
        })
        .collect()
}

/// Parse a `next` response (first page or `playlistPanelContinuation`).
pub fn parse_watch(resp: &Value) -> WatchPlaylist {
    if let Some(c) = nav!(resp, "continuationContents", "playlistPanelContinuation") {
        return WatchPlaylist {
            tracks: panel_tracks(arr(c.get("contents"))),
            playlist_id: nav_str!(c, "playlistId"),
            continuation: next_continuation(c),
            ..WatchPlaylist::default()
        };
    }
    let wn = nav!(
        resp,
        "contents",
        "singleColumnMusicWatchNextResultsRenderer",
        "tabbedRenderer",
        "watchNextTabbedResultsRenderer"
    );
    let mut out = WatchPlaylist::default();
    let Some(wn) = wn else { return out };
    for tab in arr(wn.get("tabs")) {
        let Some(t) = tab.get("tabRenderer") else {
            continue;
        };
        if t.get("unselectable").is_some() {
            continue;
        }
        let ep = t.get("endpoint");
        match page_type(ep) {
            Some("MUSIC_PAGE_TYPE_TRACK_LYRICS") => out.lyrics_browse_id = browse_id(ep),
            Some("MUSIC_PAGE_TYPE_TRACK_RELATED") => out.related_browse_id = browse_id(ep),
            _ => {}
        }
    }
    let Some(panel) = nav!(
        wn,
        "tabs",
        0,
        "tabRenderer",
        "content",
        "musicQueueRenderer",
        "content",
        "playlistPanelRenderer"
    ) else {
        return out;
    };
    let items = arr(panel.get("contents"));
    out.tracks = panel_tracks(items);
    out.playlist_id = nav_str!(panel, "playlistId").or_else(|| {
        items.iter().find_map(|i| {
            let i = nav!(i, "playlistPanelVideoWrapperRenderer", "primaryRenderer").unwrap_or(i);
            nav_str!(
                i,
                "playlistPanelVideoRenderer",
                "navigationEndpoint",
                "watchEndpoint",
                "playlistId"
            )
        })
    });
    out.continuation = next_continuation(panel).or_else(|| item_continuation(items));
    out
}
