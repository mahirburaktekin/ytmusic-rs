//! Data models shared by the API client, the player and the UI.

use serde::{Deserialize, Serialize};

/// A thumbnail variant as returned by YouTube Music.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thumbnail {
    pub url: String,
    pub width: u32,
    pub height: u32,
}

/// Pick the smallest thumbnail that is at least `min_px` wide, else the largest one.
pub fn best_thumbnail(thumbs: &[Thumbnail], min_px: u32) -> Option<&Thumbnail> {
    thumbs
        .iter()
        .filter(|t| t.width >= min_px)
        .min_by_key(|t| t.width)
        .or_else(|| thumbs.iter().max_by_key(|t| t.width))
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistRef {
    /// Channel / browse id (`UC...`), when known.
    pub id: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumRef {
    /// Browse id (`MPREb_...`), when known.
    pub id: Option<String>,
    pub name: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LikeStatus {
    Like,
    Dislike,
    #[default]
    Indifferent,
}

/// A playable song or music video.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub video_id: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub album: Option<AlbumRef>,
    pub duration_secs: Option<u32>,
    pub thumbnails: Vec<Thumbnail>,
    pub explicit: bool,
    pub is_video: bool,
    pub like_status: LikeStatus,
    /// Set when the track comes from a playlist (needed to remove it again).
    pub set_video_id: Option<String>,
}

impl Track {
    /// "Artist A, Artist B"
    pub fn artist_line(&self) -> String {
        self.artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// Format seconds as `m:ss` or `h:mm:ss`.
pub fn format_duration(secs: u32) -> String {
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Parse `"3:21"` / `"1:02:03"` into seconds.
pub fn parse_duration(text: &str) -> Option<u32> {
    let mut total: u32 = 0;
    let mut parts = 0;
    for p in text.trim().split(':') {
        total = total.checked_mul(60)?.checked_add(p.trim().parse::<u32>().ok()?)?;
        parts += 1;
    }
    (1..=3).contains(&parts).then_some(total)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AlbumKind {
    #[default]
    Album,
    Single,
    Ep,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumSummary {
    pub browse_id: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub year: Option<String>,
    pub kind: AlbumKind,
    pub thumbnails: Vec<Thumbnail>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Album {
    pub browse_id: String,
    /// `OLAK5uy_...` playlist id used for "play all" / shuffle.
    pub audio_playlist_id: Option<String>,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub year: Option<String>,
    pub kind: AlbumKind,
    pub description: Option<String>,
    pub track_count: Option<u32>,
    pub duration_text: Option<String>,
    pub thumbnails: Vec<Thumbnail>,
    pub tracks: Vec<Track>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistSummary {
    pub browse_id: String,
    pub name: String,
    pub subscribers: Option<String>,
    pub thumbnails: Vec<Thumbnail>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    pub browse_id: String,
    pub name: String,
    pub description: Option<String>,
    pub subscribers: Option<String>,
    #[serde(default)]
    pub subscribed: bool,
    pub thumbnails: Vec<Thumbnail>,
    /// Playlist id for "shuffle" / "radio" of this artist.
    pub shuffle_playlist_id: Option<String>,
    pub radio_playlist_id: Option<String>,
    pub top_songs: Vec<Track>,
    pub albums: Vec<AlbumSummary>,
    pub singles: Vec<AlbumSummary>,
    pub videos: Vec<Track>,
    pub related: Vec<ArtistSummary>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistSummary {
    pub id: String,
    pub title: String,
    /// e.g. "Playlist • 25 songs" or the author.
    pub subtitle: Option<String>,
    pub thumbnails: Vec<Thumbnail>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub description: Option<String>,
    pub track_count: Option<u32>,
    pub duration_text: Option<String>,
    pub thumbnails: Vec<Thumbnail>,
    pub tracks: Vec<Track>,
    /// Continuation token for loading more tracks.
    pub continuation: Option<String>,
    /// True if the signed-in user owns it (editable).
    pub owned: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ShelfItem {
    Track(Track),
    Album(AlbumSummary),
    Playlist(PlaylistSummary),
    Artist(ArtistSummary),
}

/// A titled horizontal row ("Quick picks", "Recommended albums", ...).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shelf {
    pub title: String,
    pub subtitle: Option<String>,
    /// Browse id for "See all", when the shelf has one.
    pub more_browse_id: Option<String>,
    pub items: Vec<ShelfItem>,
}

/// Mood / genre chip ("Energize", "Focus", ...).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoodChip {
    pub title: String,
    /// Browse params for the chip.
    pub params: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeFeed {
    pub chips: Vec<MoodChip>,
    pub shelves: Vec<Shelf>,
    pub continuation: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SearchFilter {
    #[default]
    All,
    Songs,
    Videos,
    Albums,
    Artists,
    Playlists,
    CommunityPlaylists,
    Podcasts,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResults {
    pub top_result: Option<ShelfItem>,
    pub songs: Vec<Track>,
    pub videos: Vec<Track>,
    pub albums: Vec<AlbumSummary>,
    pub artists: Vec<ArtistSummary>,
    pub playlists: Vec<PlaylistSummary>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LyricLine {
    pub start_ms: u32,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lyrics {
    /// Plain text lyrics (newline separated).
    pub text: String,
    /// Synced lines, when available.
    pub synced: Vec<LyricLine>,
    /// "Source: LyricFind" etc.
    pub source: Option<String>,
}

/// The result of the "next" endpoint: radio / up next queue for a track.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchPlaylist {
    pub tracks: Vec<Track>,
    pub playlist_id: Option<String>,
    pub lyrics_browse_id: Option<String>,
    pub related_browse_id: Option<String>,
    pub continuation: Option<String>,
}

/// Preferred audio stream bitrate tier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamQuality {
    Low,
    Normal,
    #[default]
    High,
}

/// A resolved, directly playable audio stream.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StreamInfo {
    pub url: String,
    /// e.g. `audio/mp4; codecs="mp4a.40.2"`
    pub mime: String,
    pub bitrate: u32,
    pub content_length: Option<u64>,
    /// Unix seconds after which the url stops working.
    pub expires_at: Option<u64>,
    pub loudness_db: Option<f32>,
    /// User-Agent that resolved this stream (googlevideo enforces UA consistency).
    #[serde(default)]
    pub user_agent: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserAccount {
    pub name: String,
    pub channel_handle: Option<String>,
    pub thumbnails: Vec<Thumbnail>,
}

/// Visibility of a user-created playlist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaylistPrivacy {
    Public,
    Unlisted,
    #[default]
    Private,
}

impl PlaylistPrivacy {
    /// InnerTube `privacyStatus` string.
    pub fn as_api_str(self) -> &'static str {
        match self {
            PlaylistPrivacy::Public => "PUBLIC",
            PlaylistPrivacy::Unlisted => "UNLISTED",
            PlaylistPrivacy::Private => "PRIVATE",
        }
    }

    /// Map UI selector index (`0 = Private`, `1 = Unlisted`, `2 = Public`).
    pub fn from_index(idx: i32) -> Self {
        match idx {
            1 => PlaylistPrivacy::Unlisted,
            2 => PlaylistPrivacy::Public,
            _ => PlaylistPrivacy::Private,
        }
    }
}

/// A comment on a track / video.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Comment {
    pub author: String,
    pub text: String,
    pub likes: String,
    pub published: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_round_trip() {
        assert_eq!(parse_duration("3:21"), Some(201));
        assert_eq!(parse_duration("1:02:03"), Some(3723));
        assert_eq!(parse_duration("x"), None);
        assert_eq!(format_duration(201), "3:21");
        assert_eq!(format_duration(3723), "1:02:03");
    }

    #[test]
    fn picks_thumbnail() {
        let t = |w| Thumbnail { url: format!("{w}"), width: w, height: w };
        let v = vec![t(60), t(120), t(544)];
        assert_eq!(best_thumbnail(&v, 100).unwrap().width, 120);
        assert_eq!(best_thumbnail(&v, 1000).unwrap().width, 544);
        assert!(best_thumbnail(&[], 10).is_none());
    }
}
