//! Lyrics pages: plain text (`musicDescriptionShelfRenderer`) and time-synced
//! lyrics (`timedLyricsModel`, served to the Android client).

use serde_json::Value;
use ytm_core::{LyricLine, Lyrics};

use crate::nav::{arr, find_key, text};

/// Plain lyrics from a web `browse` response.
pub fn parse_plain(resp: &Value) -> Option<Lyrics> {
    let shelf = find_key(resp.get("contents")?, "musicDescriptionShelfRenderer")?;
    let body = text(shelf.get("description")).filter(|t| !t.trim().is_empty())?;
    Some(Lyrics {
        text: body,
        synced: Vec::new(),
        source: text(shelf.get("footer")).filter(|s| !s.is_empty()),
    })
}

/// Time-synced lyrics from an Android `browse` response, if present.
pub fn parse_timed(resp: &Value) -> Option<Lyrics> {
    let data =
        find_key(resp.get("contents")?, "timedLyricsModel").and_then(|m| m.get("lyricsData"))?;
    let raw = arr(data.get("timedLyricsData"));
    let synced: Vec<LyricLine> = raw
        .iter()
        .filter_map(|l| {
            let text = nav_str!(l, "lyricLine")?;
            let start = nav!(l, "cueRange", "startTimeMilliseconds")?;
            let start_ms = start.as_u64().or_else(|| start.as_str()?.parse().ok())? as u32;
            Some(LyricLine { start_ms, text })
        })
        .collect();
    if synced.is_empty() {
        return None;
    }
    let text = synced
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    let source = nav_str!(data, "sourceMessage").filter(|s| !s.is_empty());
    Some(Lyrics {
        text,
        synced,
        source,
    })
}
