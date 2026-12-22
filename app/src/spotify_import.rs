//! Zero-auth Spotify public playlist extractor.
//!
//! Parses Spotify playlist URLs/URIs/IDs and fetches track metadata from
//! `https://open.spotify.com/embed/playlist/{id}` using `ureq`, reading the
//! embedded `__NEXT_DATA__` JSON (with fallback `"trackList"` + `og:title`
//! extraction). No Spotify OAuth token or API key is required.

use std::time::Duration;

use serde_json::Value;

const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// One track extracted from a public Spotify playlist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpotifyTrack {
    pub title: String,
    pub artist: String,
}

/// Extracted public Spotify playlist metadata and track list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpotifyPlaylist {
    pub name: String,
    pub tracks: Vec<SpotifyTrack>,
}

fn is_valid_spotify_id(s: &str) -> bool {
    s.len() == 22 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Extract a 22-character Spotify playlist ID from:
/// - `https://open.spotify.com/playlist/<id>?si=...`
/// - `https://open.spotify.com/intl-tr/playlist/<id>`
/// - `https://open.spotify.com/embed/playlist/<id>`
/// - `https://open.spotify.com/user/<user>/playlist/<id>`
/// - `spotify:playlist:<id>` or `spotify:user:<user>:playlist:<id>`
/// - a bare 22-character alphanumeric playlist ID
pub fn parse_playlist_id(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Bare 22-char base62 ID.
    if is_valid_spotify_id(trimmed) {
        return Some(trimmed.to_owned());
    }

    // `spotify:playlist:<id>` or `spotify:user:<user>:playlist:<id>`.
    if let Some(rest) = trimmed.strip_prefix("spotify:") {
        let parts: Vec<&str> = rest.split(':').collect();
        match parts.as_slice() {
            ["playlist", id] if is_valid_spotify_id(id) => return Some((*id).to_owned()),
            ["user", _, "playlist", id] if is_valid_spotify_id(id) => {
                return Some((*id).to_owned())
            }
            _ => return None,
        }
    }

    // HTTP(S) URL on open.spotify.com or play.spotify.com.
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))?;

    let (host_port, path_and_query) = without_scheme.split_once('/')?;
    let host = host_port.split(':').next().unwrap_or("").to_ascii_lowercase();
    if host != "open.spotify.com" && host != "play.spotify.com" {
        return None;
    }

    let path = path_and_query
        .split(['?', '#'])
        .next()
        .unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    // Accepted path shapes:
    // - playlist/<id>
    // - intl-<locale>/playlist/<id>
    // - embed/playlist/<id>
    // - embed-legacy/playlist/<id>
    // - user/<user>/playlist/<id>
    // - intl-<locale>/user/<user>/playlist/<id>
    let mut idx = 0usize;
    if let Some(first) = segments.get(idx) {
        if first.starts_with("intl-") || *first == "embed" || *first == "embed-legacy" {
            idx += 1;
        }
    }
    if segments.get(idx) == Some(&"user") {
        idx += 2;
    }
    if segments.get(idx) == Some(&"playlist") {
        if let Some(id) = segments.get(idx + 1) {
            if is_valid_spotify_id(id) {
                return Some((*id).to_owned());
            }
        }
    }

    None
}

/// Fetch and extract a public Spotify playlist by URL, URI, or 22-char ID.
pub fn fetch_public_playlist(url_or_id: &str) -> Result<SpotifyPlaylist, String> {
    let id = parse_playlist_id(url_or_id)
        .ok_or_else(|| "Geçersiz Spotify çalma listesi bağlantısı veya ID'si".to_owned())?;

    let url = format!("https://open.spotify.com/embed/playlist/{id}");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .build()
        .into();

    let mut resp = agent
        .get(&url)
        .header("Accept", "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8")
        .header("Accept-Language", "en-US,en;q=0.9")
        .call()
        .map_err(|e| format!("Spotify bağlantı hatası: {e}"))?;

    let status = resp.status().as_u16();
    if status == 404 {
        return Err("Spotify çalma listesi bulunamadı veya gizli".to_owned());
    }
    if status != 200 {
        return Err(format!("Spotify beklenmeyen yanıt (HTTP {status})"));
    }

    let html = resp
        .body_mut()
        .with_config()
        .limit(8 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("Spotify yanıtı okunamadı: {e}"))?;

    extract_playlist_from_html(&html)
}

/// Parse playlist name and tracks from a Spotify embed HTML document.
pub fn extract_playlist_from_html(html: &str) -> Result<SpotifyPlaylist, String> {
    if let Some(json_str) = extract_next_data_script(html) {
        if let Ok(root) = serde_json::from_str::<Value>(json_str) {
            if let Some(entity) = root
                .get("props")
                .and_then(|v| v.get("pageProps"))
                .and_then(|v| v.get("state"))
                .and_then(|v| v.get("data"))
                .and_then(|v| v.get("entity"))
            {
                let name = entity
                    .get("name")
                    .or_else(|| entity.get("title"))
                    .and_then(Value::as_str)
                    .map(clean_text)
                    .filter(|s| !s.is_empty())
                    .or_else(|| extract_og_title(html))
                    .unwrap_or_else(|| "Spotify Çalma Listesi".to_owned());

                let tracks = extract_tracks_from_entity(entity);
                if !tracks.is_empty() {
                    return Ok(SpotifyPlaylist { name, tracks });
                }
            }
        }
    }

    // Fallback: locate `"trackList":[...]` directly in the HTML payload.
    if let Some(arr_json) = extract_json_array_after_key(html, "\"trackList\"") {
        if let Ok(items) = serde_json::from_str::<Vec<Value>>(arr_json) {
            let tracks = parse_track_list(&items);
            if !tracks.is_empty() {
                let name = extract_og_title(html)
                    .unwrap_or_else(|| "Spotify Çalma Listesi".to_owned());
                return Ok(SpotifyPlaylist { name, tracks });
            }
        }
    }

    Err("Spotify çalma listesinde parça bulunamadı (liste gizli veya boş olabilir)".to_owned())
}

fn extract_tracks_from_entity(entity: &Value) -> Vec<SpotifyTrack> {
    if let Some(list) = entity.get("trackList").and_then(Value::as_array) {
        let tracks = parse_track_list(list);
        if !tracks.is_empty() {
            return tracks;
        }
    }

    // Secondary schema fallback (`entity.tracks.items[].track`).
    if let Some(items) = entity
        .get("tracks")
        .and_then(|t| t.get("items"))
        .and_then(Value::as_array)
    {
        let mut out = Vec::new();
        for item in items {
            let track = item.get("track").unwrap_or(item);
            let Some(title) = track.get("name").or_else(|| track.get("title")).and_then(Value::as_str)
            else {
                continue;
            };
            let title = clean_text(title);
            if title.is_empty() {
                continue;
            }
            let artist = track
                .get("artists")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(|a| a.get("name").and_then(Value::as_str))
                        .map(clean_text)
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .unwrap_or_default();
            out.push(SpotifyTrack { title, artist });
        }
        return out;
    }

    Vec::new()
}

fn parse_track_list(items: &[Value]) -> Vec<SpotifyTrack> {
    let mut tracks = Vec::with_capacity(items.len());
    for item in items {
        let Some(raw_title) = item.get("title").and_then(Value::as_str) else {
            continue;
        };
        let title = clean_text(raw_title);
        if title.is_empty() {
            continue;
        }
        let artist = item
            .get("subtitle")
            .and_then(Value::as_str)
            .map(clean_text)
            .unwrap_or_default();
        tracks.push(SpotifyTrack { title, artist });
    }
    tracks
}

/// Find the inner JSON text of `<script id="__NEXT_DATA__" ...>...</script>`.
fn extract_next_data_script(html: &str) -> Option<&str> {
    let lower = html.to_ascii_lowercase();
    let mut offset = 0usize;
    while let Some(rel) = lower[offset..].find("<script") {
        let tag_start = offset + rel;
        let tag_end_rel = lower[tag_start..].find('>')?;
        let tag_end = tag_start + tag_end_rel;
        let open_tag = &html[tag_start..=tag_end];
        if open_tag.contains("id=\"__NEXT_DATA__\"") || open_tag.contains("id='__NEXT_DATA__'") {
            let content_start = tag_end + 1;
            let close_rel = lower[content_start..].find("</script>")?;
            return Some(html[content_start..content_start + close_rel].trim());
        }
        offset = tag_end + 1;
    }
    None
}

/// Extract a balanced JSON array `[...]` immediately following `key:` in `text`.
fn extract_json_array_after_key<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let key_pos = text.find(key)?;
    let after_key = &text[key_pos + key.len()..];
    let colon_pos = after_key.find(':')?;
    let after_colon = after_key[colon_pos + 1..].trim_start();
    if !after_colon.starts_with('[') {
        return None;
    }

    let bytes = after_colon.as_bytes();
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(&after_colon[..=i]);
                }
            }
            _ => {}
        }
    }
    None
}

/// Extract playlist title from `<meta property="og:title" content="...">` or `<title>`.
fn extract_og_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut offset = 0usize;
    while let Some(rel) = lower[offset..].find("<meta") {
        let start = offset + rel;
        let Some(end_rel) = lower[start..].find('>') else {
            break;
        };
        let end = start + end_rel;
        let tag = &html[start..=end];
        let tag_lower = &lower[start..=end];
        if tag_lower.contains("og:title") {
            if let Some(content) = extract_attr(tag, "content") {
                let cleaned = strip_spotify_title_suffix(&clean_text(content));
                if !cleaned.is_empty() {
                    return Some(cleaned);
                }
            }
        }
        offset = end + 1;
    }

    if let Some(t_start) = lower.find("<title>") {
        let body_start = t_start + "<title>".len();
        if let Some(t_end_rel) = lower[body_start..].find("</title>") {
            let raw = &html[body_start..body_start + t_end_rel];
            let cleaned = strip_spotify_title_suffix(&clean_text(raw));
            if !cleaned.is_empty() {
                return Some(cleaned);
            }
        }
    }
    None
}

fn extract_attr<'a>(tag: &'a str, attr: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{attr}=");
    let pos = lower.find(&needle)?;
    let rest = tag[pos + needle.len()..].trim_start();
    let quote = rest.as_bytes().first().copied()?;
    if quote == b'"' || quote == b'\'' {
        let inner = &rest[1..];
        let end = inner.find(quote as char)?;
        Some(&inner[..end])
    } else {
        let end = rest.find(|c: char| c.is_whitespace() || c == '>' || c == '/').unwrap_or(rest.len());
        Some(&rest[..end])
    }
}

fn strip_spotify_title_suffix(s: &str) -> String {
    let mut out = s.trim();
    for suffix in [" | Spotify", " - Spotify"] {
        if let Some(stripped) = out.strip_suffix(suffix) {
            out = stripped.trim();
        }
    }
    if let Some((head, _)) = out.split_once(" - playlist by ") {
        out = head.trim();
    }
    out.to_owned()
}

fn clean_text(raw: &str) -> String {
    let decoded = decode_html_entities(raw);
    decoded
        .replace('\u{00A0}', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Decode common named and numeric (`&#NNN;` / `&#xHHH;`) HTML entities in a
/// single left-to-right pass (no double-decoding).
pub fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        if let Some(semi) = after_amp.find(';') {
            if semi <= 12 {
                let entity = &after_amp[..semi];
                if let Some(decoded) = decode_single_entity(entity) {
                    out.push(decoded);
                    rest = &after_amp[semi + 1..];
                    continue;
                }
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

fn decode_single_entity(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            u32::from_str_radix(&entity[2..], 16).ok().and_then(char::from_u32)
        }
        _ if entity.starts_with('#') => {
            entity[1..].parse::<u32>().ok().and_then(char::from_u32)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_ID: &str = "37i9dQZF1DXcBWIGoYBM5M";

    #[test]
    fn parse_playlist_id_accepts_all_valid_formats() {
        assert_eq!(
            parse_playlist_id("https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M"),
            Some(SAMPLE_ID.into())
        );
        assert_eq!(
            parse_playlist_id(
                "https://open.spotify.com/playlist/37i9dQZF1DXcBWIGoYBM5M?si=abc123&pt=xyz"
            ),
            Some(SAMPLE_ID.into())
        );
        assert_eq!(
            parse_playlist_id(
                "https://open.spotify.com/intl-tr/playlist/37i9dQZF1DXcBWIGoYBM5M?si=deadbeef"
            ),
            Some(SAMPLE_ID.into())
        );
        assert_eq!(
            parse_playlist_id("https://open.spotify.com/embed/playlist/37i9dQZF1DXcBWIGoYBM5M"),
            Some(SAMPLE_ID.into())
        );
        assert_eq!(
            parse_playlist_id(
                "https://open.spotify.com/user/spotify/playlist/37i9dQZF1DXcBWIGoYBM5M"
            ),
            Some(SAMPLE_ID.into())
        );
        assert_eq!(
            parse_playlist_id("spotify:playlist:37i9dQZF1DXcBWIGoYBM5M"),
            Some(SAMPLE_ID.into())
        );
        assert_eq!(
            parse_playlist_id("spotify:user:mahir:playlist:37i9dQZF1DXcBWIGoYBM5M"),
            Some(SAMPLE_ID.into())
        );
        assert_eq!(parse_playlist_id(SAMPLE_ID), Some(SAMPLE_ID.into()));
    }

    #[test]
    fn parse_playlist_id_rejects_invalid_inputs() {
        assert_eq!(parse_playlist_id(""), None);
        assert_eq!(parse_playlist_id("   "), None);
        assert_eq!(parse_playlist_id("https://open.spotify.com/track/37i9dQZF1DXcBWIGoYBM5M"), None);
        assert_eq!(parse_playlist_id("https://open.spotify.com/album/37i9dQZF1DXcBWIGoYBM5M"), None);
        assert_eq!(parse_playlist_id("spotify:track:37i9dQZF1DXcBWIGoYBM5M"), None);
        assert_eq!(parse_playlist_id("https://example.com/playlist/37i9dQZF1DXcBWIGoYBM5M"), None);
        assert_eq!(parse_playlist_id("37i9dQZF1DXcBWIGoYBM5"), None); // 21 chars
        assert_eq!(parse_playlist_id("37i9dQZF1DXcBWIGoYBM5MX"), None); // 23 chars
        assert_eq!(parse_playlist_id("37i9dQZF1DXcBWIGoYBM-M"), None); // invalid char
    }

    #[test]
    fn extracts_playlist_from_next_data_fixture_html() {
        let html = r#"<!DOCTYPE html>
<html>
<head>
  <title>Gece Sürüşü - playlist by Mahir | Spotify</title>
  <meta property="og:title" content="Gece Sürüşü" />
</head>
<body>
  <script id="__NEXT_DATA__" type="application/json">{
    "props": {
      "pageProps": {
        "state": {
          "data": {
            "entity": {
              "type": "playlist",
              "name": "Gece Sürüşü &amp; Chill",
              "trackList": [
                {"title": "Instant Crush (feat. Julian Casablancas)", "subtitle": "Daft Punk,\u00a0Julian Casablancas"},
                {"title": "Senden Daha Güzel", "subtitle": "Duman"},
                {"title": "Don&#x27;t Stop Me Now", "subtitle": "Queen"}
              ]
            }
          }
        }
      }
    }
  }</script>
</body>
</html>"#;

        let pl = extract_playlist_from_html(html).expect("extract __NEXT_DATA__ playlist");
        assert_eq!(pl.name, "Gece Sürüşü & Chill");
        assert_eq!(
            pl.tracks,
            vec![
                SpotifyTrack {
                    title: "Instant Crush (feat. Julian Casablancas)".into(),
                    artist: "Daft Punk, Julian Casablancas".into(),
                },
                SpotifyTrack {
                    title: "Senden Daha Güzel".into(),
                    artist: "Duman".into(),
                },
                SpotifyTrack {
                    title: "Don't Stop Me Now".into(),
                    artist: "Queen".into(),
                },
            ]
        );
    }

    #[test]
    fn extracts_playlist_using_tracklist_and_og_title_fallback() {
        let html = r#"<html><head>
          <meta property="og:title" content="Rock Classics &#x27;90s - playlist by Spotify | Spotify">
        </head><body>
          <script>window.__DATA__ = {"entity":{"trackList":[
            {"title":"Smells Like Teen Spirit","subtitle":"Nirvana"},
            {"title":"Black [Live]","subtitle":"Pearl Jam"}
          ]}};</script>
        </body></html>"#;

        let pl = extract_playlist_from_html(html).expect("extract fallback playlist");
        assert_eq!(pl.name, "Rock Classics '90s");
        assert_eq!(pl.tracks.len(), 2);
        assert_eq!(pl.tracks[0], SpotifyTrack { title: "Smells Like Teen Spirit".into(), artist: "Nirvana".into() });
        assert_eq!(pl.tracks[1], SpotifyTrack { title: "Black [Live]".into(), artist: "Pearl Jam".into() });
    }

    #[test]
    fn html_entity_decoder_is_single_pass() {
        assert_eq!(decode_html_entities("Rock &amp; Roll"), "Rock & Roll");
        assert_eq!(decode_html_entities("&amp;quot;"), "&quot;");
        assert_eq!(decode_html_entities("&#x130;stanbul &#39;26 &lt;3"), "İstanbul '26 <3");
        assert_eq!(decode_html_entities("A&nbsp;B"), "A B");
    }
}
