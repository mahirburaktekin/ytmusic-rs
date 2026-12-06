//! Renderer parsers shared by every page: list rows, carousel cards, shelves,
//! subtitle runs, thumbnails and continuation tokens.
//!
//! Item types are detected from structure (browse ids, page types, video types)
//! instead of localized labels, so parsing works for any `hl` language.

use serde_json::Value;
use ytm_core::*;

use crate::nav::{arr, first_run, renderer, text};

// ------------------------------------------------------------------ basics

/// Parse a list of `{url,width,height}` objects.
pub fn thumbs_from(list: Option<&Value>) -> Vec<Thumbnail> {
    arr(list)
        .iter()
        .filter_map(|t| {
            let url = t.get("url")?.as_str()?;
            let url = if url.starts_with("//") {
                format!("https:{url}")
            } else {
                url.to_string()
            };
            Some(Thumbnail {
                url,
                width: t.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
                height: t.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
            })
        })
        .collect()
}

/// Find the thumbnails of any renderer, whichever of the known layouts it uses.
pub fn thumbnails(v: &Value) -> Vec<Thumbnail> {
    let candidates = [
        nav!(
            v,
            "thumbnail",
            "musicThumbnailRenderer",
            "thumbnail",
            "thumbnails"
        ),
        nav!(
            v,
            "thumbnailRenderer",
            "musicThumbnailRenderer",
            "thumbnail",
            "thumbnails"
        ),
        nav!(
            v,
            "thumbnail",
            "croppedSquareThumbnailRenderer",
            "thumbnail",
            "thumbnails"
        ),
        nav!(
            v,
            "foregroundThumbnail",
            "musicThumbnailRenderer",
            "thumbnail",
            "thumbnails"
        ),
        nav!(v, "thumbnail", "thumbnails"),
        nav!(v, "thumbnails"),
    ];
    candidates
        .into_iter()
        .map(thumbs_from)
        .find(|t| !t.is_empty())
        .unwrap_or_default()
}

/// `browseEndpoint.browseEndpointContextSupportedConfigs...pageType` of a navigation endpoint.
pub fn page_type(endpoint: Option<&Value>) -> Option<&str> {
    nav!(
        endpoint?,
        "browseEndpoint",
        "browseEndpointContextSupportedConfigs",
        "browseEndpointContextMusicConfig",
        "pageType"
    )
    .and_then(Value::as_str)
}

/// `browseEndpoint.browseId` of a navigation endpoint.
pub fn browse_id(endpoint: Option<&Value>) -> Option<String> {
    nav_str!(endpoint?, "browseEndpoint", "browseId")
}

/// `musicVideoType` of a watch endpoint holder (`{"watchEndpoint": ..}`).
pub fn video_type(endpoint: Option<&Value>) -> Option<&str> {
    nav!(
        endpoint?,
        "watchEndpoint",
        "watchEndpointMusicSupportedConfigs",
        "watchEndpointMusicConfig",
        "musicVideoType"
    )
    .and_then(Value::as_str)
}

/// True when the video type denotes a (non-"art track") music video.
pub fn is_video_type(t: Option<&str>) -> bool {
    matches!(t, Some(t) if t != "MUSIC_VIDEO_TYPE_ATV")
}

/// Explicit badge in `badges` / `subtitleBadges`.
pub fn is_explicit(v: &Value) -> bool {
    ["badges", "subtitleBadges"].iter().any(|k| {
        arr(v.get(*k)).iter().any(|b| {
            nav!(b, "musicInlineBadgeRenderer", "icon", "iconType").and_then(Value::as_str)
                == Some("MUSIC_EXPLICIT_BADGE")
        })
    })
}

/// Like state from a renderer's menu (top-level like button or toggle item).
pub fn like_status(v: &Value) -> LikeStatus {
    let menu = nav!(v, "menu", "menuRenderer");
    for b in arr(menu.and_then(|m| m.get("topLevelButtons"))) {
        if let Some(s) = nav!(b, "likeButtonRenderer", "likeStatus").and_then(Value::as_str) {
            return parse_like(s);
        }
    }
    for item in arr(menu.and_then(|m| m.get("items"))) {
        let status = nav!(
            item,
            "toggleMenuServiceItemRenderer",
            "defaultServiceEndpoint",
            "likeEndpoint",
            "status"
        )
        .and_then(Value::as_str);
        match status {
            // The default action is "like" -> currently not liked, and vice versa.
            Some("LIKE") => return LikeStatus::Indifferent,
            Some("INDIFFERENT") => return LikeStatus::Like,
            _ => {}
        }
    }
    LikeStatus::Indifferent
}

/// `"LIKE"` / `"DISLIKE"` / anything else.
pub fn parse_like(s: &str) -> LikeStatus {
    match s {
        "LIKE" => LikeStatus::Like,
        "DISLIKE" => LikeStatus::Dislike,
        _ => LikeStatus::Indifferent,
    }
}

/// Album / single / EP from the localized type label.
pub fn album_kind(label: &str) -> AlbumKind {
    let l = label.trim().to_lowercase();
    if l == "ep" || l.starts_with("ep ") {
        AlbumKind::Ep
    } else if l.contains("single") || l.contains("tekli") || l.contains("sencillo") {
        AlbumKind::Single
    } else {
        AlbumKind::Album
    }
}

/// Strip the `VL` browse prefix from a playlist browse id.
pub fn playlist_id_from_browse(id: &str) -> String {
    id.strip_prefix("VL").unwrap_or(id).to_string()
}

// ------------------------------------------------------------------ subtitle runs

/// Information extracted from "Artist • Album • 2020 • 3:21" style runs.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RunsInfo {
    pub artists: Vec<ArtistRef>,
    pub album: Option<AlbumRef>,
    pub duration: Option<String>,
    pub year: Option<String>,
    pub views: Option<String>,
}

enum RunKind {
    Album(AlbumRef),
    Artist(ArtistRef),
    Duration(String),
    Year(String),
    Views(String),
    Other,
}

fn is_duration(t: &str) -> bool {
    let parts: Vec<&str> = t.split(':').collect();
    parts.len() >= 2
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

fn is_year(t: &str) -> bool {
    t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit())
}

/// "1,2 Mn görüntüleme", "12K plays", "2.3M views". Never a bare token like "2Pac".
fn views(t: &str) -> Option<String> {
    let t = t.trim();
    if !t.chars().next()?.is_ascii_digit() {
        return None;
    }
    if t.is_ascii() && !t.contains(' ') {
        return None;
    }
    let head: Vec<&str> = t.split([' ', '\u{a0}']).take(2).collect();
    Some(head.join("\u{a0}"))
}

fn classify(run: &Value) -> RunKind {
    let Some(t) = run.get("text").and_then(Value::as_str) else {
        return RunKind::Other;
    };
    if let Some(ep) = run.get("navigationEndpoint") {
        let id = browse_id(Some(ep));
        let pt = page_type(Some(ep));
        let is_album = pt == Some("MUSIC_PAGE_TYPE_ALBUM")
            || pt == Some("MUSIC_PAGE_TYPE_AUDIOBOOK")
            || id
                .as_deref()
                .is_some_and(|i| i.starts_with("MPRE") || i.contains("release_detail"));
        return match (is_album, id) {
            (true, id) => RunKind::Album(AlbumRef {
                id,
                name: t.to_string(),
            }),
            (false, Some(id)) => RunKind::Artist(ArtistRef {
                id: Some(id),
                name: t.to_string(),
            }),
            (false, None) => RunKind::Other,
        };
    }
    let tt = t.trim();
    if tt.is_empty() {
        RunKind::Other
    } else if is_duration(tt) {
        RunKind::Duration(tt.to_string())
    } else if is_year(tt) {
        RunKind::Year(tt.to_string())
    } else if let Some(v) = views(tt) {
        RunKind::Views(v)
    } else {
        RunKind::Artist(ArtistRef {
            id: None,
            name: tt.to_string(),
        })
    }
}

fn is_separator(run: &Value) -> bool {
    run.get("text")
        .and_then(Value::as_str)
        .is_some_and(|t| t.trim() == "•")
}

/// Parse subtitle runs. Separators sit at odd indices. With `skip_type`, a
/// leading unlinked type label ("Song", "Şarkı", "Album" ...) is dropped.
pub fn parse_runs(runs: &[Value], skip_type: bool) -> RunsInfo {
    let mut runs = runs;
    if skip_type
        && runs.len() > 2
        && runs[0].get("navigationEndpoint").is_none()
        && matches!(classify(&runs[0]), RunKind::Artist(_))
        && is_separator(&runs[1])
        && !matches!(classify(&runs[2]), RunKind::Album(_))
    {
        runs = &runs[2..];
    }
    let mut info = RunsInfo::default();
    for (i, run) in runs.iter().enumerate() {
        if i % 2 == 1 {
            continue;
        }
        match classify(run) {
            RunKind::Album(a) => info.album = Some(a),
            RunKind::Artist(a) => info.artists.push(a),
            RunKind::Duration(d) => info.duration = Some(d),
            RunKind::Year(y) => info.year = Some(y),
            RunKind::Views(v) => info.views = Some(v),
            RunKind::Other => {}
        }
    }
    info
}

/// Only the linked artists of a run list.
pub fn linked_artists(runs: &[Value]) -> Vec<ArtistRef> {
    runs.iter()
        .filter_map(|r| match classify(r) {
            RunKind::Artist(a) if a.id.is_some() => Some(a),
            _ => None,
        })
        .collect()
}

/// First 4-digit run.
pub fn year_in(runs: &[Value]) -> Option<String> {
    runs.iter()
        .filter_map(|r| r.get("text")?.as_str())
        .map(str::trim)
        .find(|t| is_year(t))
        .map(str::to_string)
}

// ------------------------------------------------------------------ list rows

fn flex_runs(v: &Value, i: usize) -> &[Value] {
    arr(nav!(
        v,
        "flexColumns",
        i,
        "musicResponsiveListItemFlexColumnRenderer",
        "text",
        "runs"
    ))
}

fn flex_count(v: &Value) -> usize {
    arr(v.get("flexColumns")).len()
}

fn play_endpoint(v: &Value) -> Option<&Value> {
    nav!(
        v,
        "overlay",
        "musicItemThumbnailOverlayRenderer",
        "content",
        "musicPlayButtonRenderer",
        "playNavigationEndpoint"
    )
}

fn menu_edit_action(v: &Value) -> Option<&Value> {
    arr(nav!(v, "menu", "menuRenderer", "items"))
        .iter()
        .find_map(|it| {
            nav!(
                it,
                "menuServiceItemRenderer",
                "serviceEndpoint",
                "playlistEditEndpoint",
                "actions",
                0
            )
        })
}

/// Parse a `musicResponsiveListItemRenderer` (inner object) as a playable track.
pub fn parse_track_row(v: &Value) -> Option<Track> {
    let col0 = flex_runs(v, 0);
    let title_ep = col0.first().and_then(|r| r.get("navigationEndpoint"));
    let play = play_endpoint(v);
    let edit = menu_edit_action(v);
    let video_id = nav_str!(title_ep.unwrap_or(&Value::Null), "watchEndpoint", "videoId")
        .or_else(|| nav_str!(play.unwrap_or(&Value::Null), "watchEndpoint", "videoId"))
        .or_else(|| nav_str!(v, "playlistItemData", "videoId"))
        .or_else(|| nav_str!(edit.unwrap_or(&Value::Null), "removedVideoId"))?;

    let title: String = col0
        .iter()
        .filter_map(|r| r.get("text")?.as_str())
        .collect();

    // Join the remaining columns with a " • " separator and parse them as one run list.
    let sep = serde_json::json!({"text": " • "});
    let mut runs: Vec<Value> = Vec::new();
    for i in 1..flex_count(v) {
        let col = flex_runs(v, i);
        if col.is_empty() {
            continue;
        }
        if !runs.is_empty() {
            runs.push(sep.clone());
        }
        runs.extend(col.iter().cloned());
    }
    let info = parse_runs(&runs, true);

    let fixed = nav!(
        v,
        "fixedColumns",
        0,
        "musicResponsiveListItemFixedColumnRenderer",
        "text"
    );
    let duration_secs = first_run(fixed)
        .as_deref()
        .and_then(parse_duration)
        .or_else(|| info.duration.as_deref().and_then(parse_duration));

    let vt = video_type(play)
        .or_else(|| video_type(title_ep))
        .or_else(|| {
            arr(nav!(v, "menu", "menuRenderer", "items"))
                .iter()
                .find_map(|it| {
                    video_type(nav!(it, "menuNavigationItemRenderer", "navigationEndpoint"))
                })
        });

    Some(Track {
        video_id,
        title,
        artists: info.artists,
        album: info.album,
        duration_secs,
        thumbnails: thumbnails(v),
        explicit: is_explicit(v),
        is_video: is_video_type(vt),
        like_status: like_status(v),
        set_video_id: nav_str!(v, "playlistItemData", "playlistSetVideoId")
            .or_else(|| nav_str!(edit.unwrap_or(&Value::Null), "setVideoId")),
    })
}

/// Parse any `musicResponsiveListItemRenderer` (inner object): track, album, artist or playlist.
pub fn parse_responsive(v: &Value) -> Option<ShelfItem> {
    let ep = v.get("navigationEndpoint");
    let id = browse_id(ep);
    let col0 = flex_runs(v, 0);
    let title: String = col0
        .iter()
        .filter_map(|r| r.get("text")?.as_str())
        .collect();
    let col1 = flex_runs(v, 1);
    match (page_type(ep), id) {
        (Some("MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK"), Some(id)) => {
            let kind = col1
                .first()
                .and_then(|r| r.get("text")?.as_str())
                .map(album_kind)
                .unwrap_or_default();
            Some(ShelfItem::Album(AlbumSummary {
                browse_id: id,
                title,
                artists: linked_artists(col1),
                year: year_in(col1),
                kind,
                thumbnails: thumbnails(v),
            }))
        }
        (
            Some(
                "MUSIC_PAGE_TYPE_ARTIST"
                | "MUSIC_PAGE_TYPE_USER_CHANNEL"
                | "MUSIC_PAGE_TYPE_LIBRARY_ARTIST",
            ),
            Some(id),
        ) => {
            let subscribers = match col1.len() {
                0 => None,
                1 => col1[0]
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|t| t.chars().any(|c| c.is_ascii_digit())),
                _ => col1.last().and_then(|r| r.get("text")?.as_str()),
            };
            Some(ShelfItem::Artist(ArtistSummary {
                browse_id: id,
                name: title,
                subscribers: subscribers.map(str::to_string),
                thumbnails: thumbnails(v),
            }))
        }
        (Some("MUSIC_PAGE_TYPE_PLAYLIST"), Some(id)) => {
            Some(ShelfItem::Playlist(PlaylistSummary {
                id: playlist_id_from_browse(&id),
                title,
                subtitle: text(nav!(
                    v,
                    "flexColumns",
                    1,
                    "musicResponsiveListItemFlexColumnRenderer",
                    "text"
                ))
                .filter(|s| !s.is_empty()),
                thumbnails: thumbnails(v),
            }))
        }
        (Some(_), Some(_)) => None, // podcasts, episodes, unknown pages
        _ => {
            if v.get("navigationEndpoint")
                .and_then(|e| e.get("watchPlaylistEndpoint"))
                .is_some()
            {
                return None; // "shuffle all" style rows
            }
            parse_track_row(v).map(ShelfItem::Track)
        }
    }
}

/// Parse a `musicTwoRowItemRenderer` (inner object) carousel card.
pub fn parse_two_row(v: &Value) -> Option<ShelfItem> {
    let title_run = nav!(v, "title", "runs", 0);
    let ep = title_run
        .and_then(|r| r.get("navigationEndpoint"))
        .or_else(|| v.get("navigationEndpoint"));
    let title = text(v.get("title")).unwrap_or_default();
    let sub_runs = arr(nav!(v, "subtitle", "runs"));
    let thumbs = thumbnails(v);
    let id = browse_id(ep);
    match (page_type(ep), id) {
        (Some("MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK"), Some(id)) => {
            let first = sub_runs
                .first()
                .and_then(|r| r.get("text")?.as_str())
                .unwrap_or("");
            let kind = if is_year(first.trim()) {
                AlbumKind::Album
            } else {
                album_kind(first)
            };
            Some(ShelfItem::Album(AlbumSummary {
                browse_id: id,
                title,
                artists: linked_artists(sub_runs),
                year: year_in(sub_runs),
                kind,
                thumbnails: thumbs,
            }))
        }
        (
            Some(
                "MUSIC_PAGE_TYPE_ARTIST"
                | "MUSIC_PAGE_TYPE_USER_CHANNEL"
                | "MUSIC_PAGE_TYPE_LIBRARY_ARTIST",
            ),
            Some(id),
        ) => Some(ShelfItem::Artist(ArtistSummary {
            browse_id: id,
            name: title,
            subscribers: text(v.get("subtitle")).filter(|s| !s.is_empty()),
            thumbnails: thumbs,
        })),
        (Some("MUSIC_PAGE_TYPE_PLAYLIST"), Some(id)) => {
            Some(ShelfItem::Playlist(PlaylistSummary {
                id: playlist_id_from_browse(&id),
                title,
                subtitle: text(v.get("subtitle")).filter(|s| !s.is_empty()),
                thumbnails: thumbs,
            }))
        }
        (Some(_), _) => None,
        (None, _) => {
            let nav_ep = v.get("navigationEndpoint");
            if let Some(pid) = nav_str!(
                nav_ep.unwrap_or(&Value::Null),
                "watchPlaylistEndpoint",
                "playlistId"
            ) {
                return Some(ShelfItem::Playlist(PlaylistSummary {
                    id: pid,
                    title,
                    subtitle: text(v.get("subtitle")).filter(|s| !s.is_empty()),
                    thumbnails: thumbs,
                }));
            }
            let video_id = nav_str!(nav_ep.unwrap_or(&Value::Null), "watchEndpoint", "videoId")?;
            let info = parse_runs(sub_runs, true);
            Some(ShelfItem::Track(Track {
                video_id,
                title,
                artists: info.artists,
                album: info.album,
                duration_secs: info.duration.as_deref().and_then(parse_duration),
                thumbnails: thumbs,
                explicit: is_explicit(v),
                is_video: is_video_type(video_type(nav_ep)),
                like_status: like_status(v),
                set_video_id: None,
            }))
        }
    }
}

/// Parse any supported item wrapper (`{"musicTwoRowItemRenderer": {...}}` etc.).
pub fn parse_item(v: &Value) -> Option<ShelfItem> {
    match renderer(v)? {
        ("musicResponsiveListItemRenderer", r) => parse_responsive(r),
        ("musicTwoRowItemRenderer", r) => parse_two_row(r),
        ("playlistPanelVideoRenderer", r) => {
            crate::parse::watch::parse_panel_video(r).map(ShelfItem::Track)
        }
        _ => None,
    }
}

/// Parse a list of item wrappers, skipping what cannot be parsed.
pub fn parse_items(items: &[Value]) -> Vec<ShelfItem> {
    items.iter().filter_map(parse_item).collect()
}

/// Parse a `musicCardShelfRenderer` (search "top result") main item.
pub fn parse_card(v: &Value) -> Option<ShelfItem> {
    let title_run = nav!(v, "title", "runs", 0)?;
    let title = text(v.get("title")).unwrap_or_default();
    let sub_runs = arr(nav!(v, "subtitle", "runs"));
    let thumbs = thumbnails(v);
    if let Some(ep) = title_run
        .get("navigationEndpoint")
        .filter(|e| e.get("browseEndpoint").is_some())
    {
        let id = browse_id(Some(ep))?;
        return match page_type(Some(ep)) {
            Some("MUSIC_PAGE_TYPE_ALBUM" | "MUSIC_PAGE_TYPE_AUDIOBOOK") => {
                Some(ShelfItem::Album(AlbumSummary {
                    browse_id: id,
                    title,
                    artists: linked_artists(sub_runs),
                    year: year_in(sub_runs),
                    kind: sub_runs
                        .first()
                        .and_then(|r| r.get("text")?.as_str())
                        .map(album_kind)
                        .unwrap_or_default(),
                    thumbnails: thumbs,
                }))
            }
            Some("MUSIC_PAGE_TYPE_ARTIST" | "MUSIC_PAGE_TYPE_USER_CHANNEL") => {
                Some(ShelfItem::Artist(ArtistSummary {
                    browse_id: id,
                    name: title,
                    subscribers: (sub_runs.len() > 2)
                        .then(|| {
                            sub_runs
                                .last()
                                .and_then(|r| r.get("text")?.as_str())
                                .map(str::to_string)
                        })
                        .flatten(),
                    thumbnails: thumbs,
                }))
            }
            Some("MUSIC_PAGE_TYPE_PLAYLIST") => Some(ShelfItem::Playlist(PlaylistSummary {
                id: playlist_id_from_browse(&id),
                title,
                subtitle: text(v.get("subtitle")).filter(|s| !s.is_empty()),
                thumbnails: thumbs,
            })),
            _ => None,
        };
    }
    let watch = v
        .get("onTap")
        .or_else(|| title_run.get("navigationEndpoint"));
    let video_id = nav_str!(watch?, "watchEndpoint", "videoId")?;
    let info = parse_runs(sub_runs, true);
    Some(ShelfItem::Track(Track {
        video_id,
        title,
        artists: info.artists,
        album: info.album,
        duration_secs: info.duration.as_deref().and_then(parse_duration),
        thumbnails: thumbs,
        explicit: is_explicit(v),
        is_video: is_video_type(video_type(watch)),
        like_status: like_status(v),
        set_video_id: None,
    }))
}

// ------------------------------------------------------------------ shelves

fn carousel_header(r: &Value) -> (String, Option<String>, Option<String>) {
    let h = nav!(r, "header", "musicCarouselShelfBasicHeaderRenderer").or_else(|| {
        nav!(
            r,
            "header",
            "musicImmersiveCarouselShelfBasicHeaderRenderer"
        )
    });
    let Some(h) = h else {
        return (String::new(), None, None);
    };
    let title = text(h.get("title")).unwrap_or_default();
    let strap = text(h.get("strapline")).filter(|s| !s.is_empty());
    let more = browse_id(nav!(h, "title", "runs", 0, "navigationEndpoint")).or_else(|| {
        browse_id(nav!(
            h,
            "moreContentButton",
            "buttonRenderer",
            "navigationEndpoint"
        ))
    });
    (title, strap, more)
}

/// Parse one section-list entry into a [`Shelf`] (returns `None` for empty or unknown sections).
pub fn parse_shelf(section: &Value) -> Option<Shelf> {
    let (key, r) = renderer(section)?;
    let shelf = match key {
        "musicCarouselShelfRenderer" | "musicImmersiveCarouselShelfRenderer" => {
            let (title, subtitle, more) = carousel_header(r);
            Shelf {
                title,
                subtitle,
                more_browse_id: more,
                items: parse_items(arr(r.get("contents"))),
            }
        }
        "musicShelfRenderer" | "musicPlaylistShelfRenderer" => Shelf {
            title: text(r.get("title")).unwrap_or_default(),
            subtitle: None,
            more_browse_id: browse_id(r.get("bottomEndpoint"))
                .or_else(|| browse_id(nav!(r, "title", "runs", 0, "navigationEndpoint"))),
            items: parse_items(arr(r.get("contents"))),
        },
        "gridRenderer" => Shelf {
            title: text(nav!(r, "header", "gridHeaderRenderer", "title")).unwrap_or_default(),
            subtitle: None,
            more_browse_id: None,
            items: parse_items(arr(r.get("items"))),
        },
        "musicCardShelfRenderer" => {
            let mut items: Vec<ShelfItem> = parse_card(r).into_iter().collect();
            items.extend(parse_items(arr(r.get("contents"))));
            Shelf {
                title: text(nav!(
                    r,
                    "header",
                    "musicCardShelfHeaderBasicRenderer",
                    "title"
                ))
                .unwrap_or_default(),
                subtitle: None,
                more_browse_id: None,
                items,
            }
        }
        "itemSectionRenderer" => return arr(r.get("contents")).iter().find_map(parse_shelf),
        _ => return None,
    };
    (!shelf.items.is_empty()).then_some(shelf)
}

/// Parse every section of a section list.
pub fn parse_shelves(contents: &[Value]) -> Vec<Shelf> {
    contents.iter().filter_map(parse_shelf).collect()
}

/// `singleColumnBrowseResultsRenderer.tabs[0]...sectionListRenderer` of a browse response.
pub fn single_column_section_list(resp: &Value) -> Option<&Value> {
    nav!(
        resp,
        "contents",
        "singleColumnBrowseResultsRenderer",
        "tabs",
        0,
        "tabRenderer",
        "content",
        "sectionListRenderer"
    )
}

/// The main section list of any browse response (single- or two-column layouts).
pub fn main_section_list(resp: &Value) -> Option<&Value> {
    single_column_section_list(resp)
        .or_else(|| {
            nav!(
                resp,
                "contents",
                "twoColumnBrowseResultsRenderer",
                "tabs",
                0,
                "tabRenderer",
                "content",
                "sectionListRenderer"
            )
        })
        .or_else(|| nav!(resp, "contents", "sectionListRenderer"))
}

/// Shelves of a whole browse response (both columns of two-column pages).
pub fn browse_shelves(resp: &Value) -> Vec<Shelf> {
    let mut out = parse_shelves(arr(main_section_list(resp).and_then(|s| s.get("contents"))));
    out.extend(parse_shelves(arr(nav!(
        resp,
        "contents",
        "twoColumnBrowseResultsRenderer",
        "secondaryContents",
        "sectionListRenderer",
        "contents"
    ))));
    out
}

// ------------------------------------------------------------------ continuations

/// Old-style token: `continuations[0].next(Radio)?ContinuationData.continuation`.
pub fn next_continuation(r: &Value) -> Option<String> {
    let c = nav!(r, "continuations", 0)?;
    [
        "nextContinuationData",
        "nextRadioContinuationData",
        "reloadContinuationData",
    ]
    .iter()
    .find_map(|k| nav_str!(c, *k, "continuation"))
}

/// New-style token: the last item is a `continuationItemRenderer`.
pub fn item_continuation(items: &[Value]) -> Option<String> {
    let last = items.last()?.get("continuationItemRenderer")?;
    if let Some(t) = nav_str!(last, "continuationEndpoint", "continuationCommand", "token") {
        return Some(t);
    }
    arr(nav!(
        last,
        "continuationEndpoint",
        "commandExecutorCommand",
        "commands"
    ))
    .iter()
    .find_map(|c| nav_str!(c, "continuationCommand", "token"))
}

/// Url query for old-style continuations.
pub fn continuation_query(token: &str) -> String {
    let t = encode_component(token);
    format!("&ctoken={t}&continuation={t}&type=next")
}

/// Minimal percent-encoding for a query component.
pub fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'%') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(t: &str) -> Value {
        json!({"text": t})
    }
    fn artist(t: &str, id: &str) -> Value {
        json!({"text": t, "navigationEndpoint": {"browseEndpoint": {"browseId": id,
            "browseEndpointContextSupportedConfigs": {"browseEndpointContextMusicConfig": {"pageType": "MUSIC_PAGE_TYPE_ARTIST"}}}}})
    }
    fn album(t: &str, id: &str) -> Value {
        json!({"text": t, "navigationEndpoint": {"browseEndpoint": {"browseId": id}}})
    }

    #[test]
    fn parses_song_runs_with_type_label() {
        let runs = vec![
            run("Şarkı"),
            run(" • "),
            artist("A", "UC1"),
            run(" & "),
            artist("B", "UC2"),
            run(" • "),
            album("Alb", "MPREb_x"),
            run(" • "),
            run("3:21"),
        ];
        let i = parse_runs(&runs, true);
        assert_eq!(i.artists.len(), 2);
        assert_eq!(i.artists[1].id.as_deref(), Some("UC2"));
        assert_eq!(i.album.unwrap().id.as_deref(), Some("MPREb_x"));
        assert_eq!(i.duration.as_deref(), Some("3:21"));
    }

    #[test]
    fn keeps_unlinked_artist_without_type_label() {
        let runs = vec![
            run("Someone"),
            run(" • "),
            run("1,2 Mn görüntüleme"),
            run(" • "),
            run("2019"),
        ];
        let i = parse_runs(&runs, false);
        assert_eq!(i.artists[0].name, "Someone");
        assert_eq!(i.views.as_deref(), Some("1,2\u{a0}Mn"));
        assert_eq!(i.year.as_deref(), Some("2019"));
        assert!(views("2Pac").is_none());
    }

    #[test]
    fn album_kinds() {
        assert_eq!(album_kind("Single"), AlbumKind::Single);
        assert_eq!(album_kind("EP"), AlbumKind::Ep);
        assert_eq!(album_kind("Albüm"), AlbumKind::Album);
    }

    #[test]
    fn encodes_tokens() {
        assert_eq!(encode_component("a+b/c=="), "a%2Bb%2Fc%3D%3D");
        assert_eq!(encode_component("x%3D"), "x%3D");
    }

    #[test]
    fn unknown_shapes_are_skipped() {
        assert!(parse_item(&json!({"fooRenderer": {}})).is_none());
        assert!(parse_item(&json!({"musicResponsiveListItemRenderer": {}})).is_none());
        assert!(parse_item(&json!({"musicTwoRowItemRenderer": {"title": 5}})).is_none());
        assert!(parse_item(&json!(null)).is_none());
        assert!(parse_shelf(&json!({"musicCarouselShelfRenderer": {"contents": "x"}})).is_none());
    }
}
