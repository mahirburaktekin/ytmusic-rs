//! Search results and suggestions.

use serde_json::Value;
use ytm_core::{SearchFilter, SearchResults, ShelfItem};

use super::common::*;
use crate::nav::arr;

/// `params` value of the `search` endpoint for a filter (as used by ytmusicapi).
pub fn filter_params(filter: SearchFilter) -> Option<&'static str> {
    match filter {
        SearchFilter::All => None,
        SearchFilter::Songs => Some("EgWKAQIIAWoMEA4QChADEAQQCRAF"),
        SearchFilter::Videos => Some("EgWKAQIQAWoMEA4QChADEAQQCRAF"),
        SearchFilter::Albums => Some("EgWKAQIYAWoMEA4QChADEAQQCRAF"),
        SearchFilter::Artists => Some("EgWKAQIgAWoMEA4QChADEAQQCRAF"),
        SearchFilter::Playlists => Some("Eg-KAQwIABAAGAAgACgBMABqChAEEAMQCRAFEAo%3D"),
        SearchFilter::CommunityPlaylists => Some("EgeKAQQoAEABagwQDhAKEAMQBBAJEAU%3D"),
        SearchFilter::Podcasts => Some("EgWKAQJQAWoMEA4QChADEAQQCRAF"),
    }
}

fn push(out: &mut SearchResults, item: ShelfItem) {
    match item {
        ShelfItem::Track(t) if t.is_video => out.videos.push(t),
        ShelfItem::Track(t) => out.songs.push(t),
        ShelfItem::Album(a) => out.albums.push(a),
        ShelfItem::Artist(a) => out.artists.push(a),
        ShelfItem::Playlist(p) => out.playlists.push(p),
    }
}

fn parse_sections(contents: &[Value], out: &mut SearchResults) {
    for section in contents {
        if let Some(card) = section.get("musicCardShelfRenderer") {
            if out.top_result.is_none() {
                out.top_result = parse_card(card);
            }
            arr(card.get("contents"))
                .iter()
                .filter_map(parse_item)
                .for_each(|i| push(out, i));
        } else if let Some(shelf) = section.get("musicShelfRenderer") {
            let items = arr(shelf.get("contents"));
            items
                .iter()
                .filter_map(parse_item)
                .for_each(|i| push(out, i));
            if out.continuation.is_none() {
                out.continuation = next_continuation(shelf).or_else(|| item_continuation(items));
            }
        } else if let Some(inner) = section.get("itemSectionRenderer") {
            parse_sections(arr(inner.get("contents")), out);
        } else if let Some(item) = parse_item(section) {
            // newer "All" pages put each result in its own itemSectionRenderer
            push(out, item);
        }
    }
}

/// Parse a search response (first page or `musicShelfContinuation`).
pub fn parse_search(resp: &Value) -> SearchResults {
    let mut out = SearchResults::default();
    if let Some(cont) = nav!(resp, "continuationContents", "musicShelfContinuation") {
        arr(cont.get("contents"))
            .iter()
            .filter_map(parse_item)
            .for_each(|i| push(&mut out, i));
        out.continuation = next_continuation(cont);
        return out;
    }
    let tabs = arr(nav!(
        resp,
        "contents",
        "tabbedSearchResultsRenderer",
        "tabs"
    ));
    let tab = tabs
        .iter()
        .find(|t| nav!(*t, "tabRenderer", "selected").and_then(Value::as_bool) == Some(true))
        .or_else(|| tabs.first());
    let contents = tab
        .and_then(|t| {
            nav!(
                t,
                "tabRenderer",
                "content",
                "sectionListRenderer",
                "contents"
            )
        })
        .or_else(|| nav!(resp, "contents", "sectionListRenderer", "contents"));
    parse_sections(arr(contents), &mut out);
    out
}

/// Parse `music/get_search_suggestions`.
pub fn parse_suggestions(resp: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for section in arr(resp.get("contents")) {
        for s in arr(nav!(
            section,
            "searchSuggestionsSectionRenderer",
            "contents"
        )) {
            let r = s
                .get("searchSuggestionRenderer")
                .or_else(|| s.get("historySuggestionRenderer"));
            let q = r
                .and_then(|r| crate::nav_str!(r, "navigationEndpoint", "searchEndpoint", "query"))
                .or_else(|| r.and_then(|r| crate::nav::text(r.get("suggestion"))));
            if let Some(q) = q.filter(|q| !q.is_empty()) {
                out.push(q);
            }
        }
    }
    out
}
