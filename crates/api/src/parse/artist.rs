//! Artist / channel page.

use serde_json::Value;
use ytm_core::{Artist, ShelfItem};

use super::common::*;
use crate::nav::{arr, text};

fn header(resp: &Value) -> Option<&Value> {
    let h = resp.get("header")?;
    h.get("musicImmersiveHeaderRenderer")
        .or_else(|| h.get("musicVisualHeaderRenderer"))
        .or_else(|| h.get("musicResponsiveHeaderRenderer"))
        .or_else(|| h.get("musicHeaderRenderer"))
}

fn button_playlist(h: &Value, key: &str) -> Option<String> {
    let ep = nav!(h, key, "buttonRenderer", "navigationEndpoint")?;
    nav_str!(ep, "watchEndpoint", "playlistId")
        .or_else(|| nav_str!(ep, "watchPlaylistEndpoint", "playlistId"))
}

/// Parse an artist browse response. `browse_id` is the requested channel id.
pub fn parse_artist(browse_id: &str, resp: &Value) -> Option<Artist> {
    let h = header(resp)?;
    let sub = nav!(h, "subscriptionButton", "subscribeButtonRenderer");
    let contents = arr(main_section_list(resp).and_then(|s| s.get("contents")));

    let mut artist = Artist {
        browse_id: sub
            .and_then(|s| nav_str!(s, "channelId"))
            .unwrap_or_else(|| browse_id.to_string()),
        name: text(h.get("title")).unwrap_or_default(),
        description: text(h.get("description")).filter(|d| !d.is_empty()),
        subscribers: sub.and_then(|s| {
            text(s.get("subscriberCountText")).or_else(|| text(s.get("longSubscriberCountText")))
        }),
        subscribed: sub
            .and_then(|s| s.get("subscribed"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        thumbnails: thumbnails(h),
        shuffle_playlist_id: button_playlist(h, "playButton"),
        radio_playlist_id: button_playlist(h, "startRadioButton"),
        ..Artist::default()
    };

    let mut album_carousels = 0;
    for section in contents {
        if let Some(d) = section.get("musicDescriptionShelfRenderer") {
            if artist.description.is_none() {
                artist.description = text(d.get("description")).filter(|s| !s.is_empty());
            }
            continue;
        }
        if let Some(shelf) = section.get("musicShelfRenderer") {
            if artist.top_songs.is_empty() {
                artist.top_songs = arr(shelf.get("contents"))
                    .iter()
                    .filter_map(|i| parse_track_row(i.get("musicResponsiveListItemRenderer")?))
                    .collect();
            }
            continue;
        }
        let Some(shelf) = parse_shelf(section) else {
            continue;
        };
        match shelf.items.first() {
            Some(ShelfItem::Album(_)) => {
                album_carousels += 1;
                let albums = shelf.items.into_iter().filter_map(|i| match i {
                    ShelfItem::Album(a) => Some(a),
                    _ => None,
                });
                match album_carousels {
                    1 => artist.albums = albums.collect(),
                    2 => artist.singles = albums.collect(),
                    _ => {}
                }
            }
            Some(ShelfItem::Track(_)) if artist.videos.is_empty() => {
                artist.videos = shelf
                    .items
                    .into_iter()
                    .filter_map(|i| match i {
                        ShelfItem::Track(t) => Some(t),
                        _ => None,
                    })
                    .collect();
            }
            Some(ShelfItem::Artist(_)) if artist.related.is_empty() => {
                artist.related = shelf
                    .items
                    .into_iter()
                    .filter_map(|i| match i {
                        ShelfItem::Artist(a) => Some(a),
                        _ => None,
                    })
                    .collect();
            }
            _ => {}
        }
    }
    // If the only album carousel is singles, move it.
    if artist.singles.is_empty()
        && !artist.albums.is_empty()
        && artist
            .albums
            .iter()
            .all(|a| a.kind != ytm_core::AlbumKind::Album)
    {
        artist.singles = std::mem::take(&mut artist.albums);
    }
    Some(artist)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_subscribed_state() {
        let subscribed_resp = json!({
            "header": {
                "musicImmersiveHeaderRenderer": {
                    "title": { "runs": [{ "text": "Test Artist" }] },
                    "subscriptionButton": {
                        "subscribeButtonRenderer": {
                            "channelId": "UC123",
                            "subscribed": true,
                            "subscriberCountText": { "runs": [{ "text": "1M" }] }
                        }
                    }
                }
            }
        });
        let a = parse_artist("UC123", &subscribed_resp).unwrap();
        assert!(a.subscribed);
        assert_eq!(a.subscribers.as_deref(), Some("1M"));

        let unsubscribed_resp = json!({
            "header": {
                "musicImmersiveHeaderRenderer": {
                    "title": { "runs": [{ "text": "Test Artist" }] },
                    "subscriptionButton": {
                        "subscribeButtonRenderer": {
                            "channelId": "UC123",
                            "subscribed": false
                        }
                    }
                }
            }
        });
        assert!(!parse_artist("UC123", &unsubscribed_resp).unwrap().subscribed);

        let missing_sub_resp = json!({
            "header": {
                "musicHeaderRenderer": {
                    "title": { "runs": [{ "text": "No Sub Button" }] }
                }
            }
        });
        assert!(!parse_artist("UC999", &missing_sub_resp).unwrap().subscribed);
    }
}
