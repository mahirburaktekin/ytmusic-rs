//! Message types between the UI thread and the background workers.
//!
//! The UI never blocks: it sends a [`Request`] (tagged with an id) to the
//! service worker and a [`PlayerCommand`] to the audio thread, and receives
//! [`Response`]s and [`PlayerEvent`]s back over channels.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model::*;

pub type RequestId = u64;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    Home { continuation: Option<String> },
    /// Home feed filtered by a mood chip.
    HomeChip { params: String },
    Search { query: String, filter: SearchFilter, continuation: Option<String> },
    SearchSuggestions { query: String },
    Album { browse_id: String },
    Artist { browse_id: String },
    Playlist { id: String, continuation: Option<String> },
    /// Radio / up-next for a track (optionally inside a playlist).
    WatchPlaylist { video_id: Option<String>, playlist_id: Option<String>, radio: bool },
    Lyrics { browse_id: String },
    Related { browse_id: String },
    Comments { video_id: String },
    MoodCategories,
    MoodPlaylists { params: String },
    Charts { country: Option<String> },
    NewReleases,
    Explore,
    // --- sign-in ---
    /// Sign in with a raw `Cookie` header, or by reading the cookies of a
    /// local browser (`"firefox"`, `"chrome"`, `"edge"`, `"brave"`...) via yt-dlp.
    SignIn { browser: Option<String>, cookie: Option<String> },
    /// Interactive "Sign in with Google" flow via an isolated system browser window.
    SignInGoogle,
    /// Cancel any in-progress interactive Google sign-in.
    CancelSignIn,
    SignOut,
    // --- requires sign-in ---
    Account,
    LibraryPlaylists,
    LibrarySongs,
    LibraryAlbums,
    LibraryArtists,
    LikedSongs,
    History,
    Rate { video_id: String, status: LikeStatus },
    CreatePlaylist {
        title: String,
        description: String,
        video_ids: Vec<String>,
        #[serde(default)]
        privacy: PlaylistPrivacy,
    },
    AddToPlaylist { playlist_id: String, video_ids: Vec<String> },
    RemoveFromPlaylist { playlist_id: String, tracks: Vec<Track> },
    DeletePlaylist { playlist_id: String },
    RenamePlaylist { playlist_id: String, title: String },
    SavePlaylist { playlist_id: String, save: bool },
    Subscribe { channel_id: String, subscribe: bool },
    // --- playback ---
    /// Resolve a playable audio url for a track (uses cache when fresh).
    Stream { video_id: String },
    /// Like [`Request::Stream`], for the track the user just asked to play:
    /// served on a priority lane that background prefetches never occupy.
    StreamNow { video_id: String },
    /// Evict any cached url for `video_id` and resolve a fresh one.
    StreamRefresh { video_id: String },
    /// Resolve the best available audio format for an offline download,
    /// regardless of the playback quality setting (never cached).
    DownloadStream { video_id: String },
    /// Select the preferred audio stream quality and clear cached stream urls.
    SetQuality(StreamQuality),
    /// Forget stream URLs and restart resolver sessions on next use.
    ClearStreamCache,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Response {
    Home(HomeFeed),
    Search(SearchResults),
    SearchSuggestions(Vec<String>),
    Album(Album),
    Artist(Artist),
    Playlist(Playlist),
    WatchPlaylist(WatchPlaylist),
    Lyrics(Option<Lyrics>),
    Related(Vec<Shelf>),
    Comments(Vec<Comment>),
    MoodCategories(Vec<(String, Vec<MoodChip>)>),
    Shelves(Vec<Shelf>),
    Account(Option<UserAccount>),
    /// Sign-in worked. `cookie` is what the app stores to stay signed in.
    SignedIn { account: Option<UserAccount>, cookie: String },
    Playlists(Vec<PlaylistSummary>),
    Tracks(Vec<Track>),
    Albums(Vec<AlbumSummary>),
    Artists(Vec<ArtistSummary>),
    /// Generic success for mutations; carries a new id when one was created.
    Done { created_id: Option<String> },
    Stream { video_id: String, info: StreamInfo },
    Error { message: String },
}

/// A request plus the id the UI uses to match the response.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Envelope<T> {
    pub id: RequestId,
    pub body: T,
}

// ---------------------------------------------------------------- player

#[derive(Clone, Debug, PartialEq)]
pub enum PlayerCommand {
    /// Start streaming `url` (http(s) or a local file path). Replaces the current source.
    Load {
        url: String,
        content_length: Option<u64>,
        autoplay: bool,
        user_agent: Option<String>,
        loudness_db: Option<f32>,
        load_id: u64,
    },
    /// Fetch `url` in the background so the next `Load` of it starts instantly.
    Preload {
        url: String,
        content_length: Option<u64>,
        user_agent: Option<String>,
    },
    Play,
    Pause,
    TogglePause,
    Stop,
    /// Stop and immediately cancel/drop the current download & decoder.
    Unload,
    Seek(Duration),
    /// 0.0 ..= 1.0
    SetVolume(f32),
    /// Enable or disable per-track loudness normalization.
    SetLoudnessNorm(bool),
    /// Configure the 15-band equalizer (`bands_db` clamped to `-12.0..=12.0`).
    SetEq { enabled: bool, bands_db: [f32; 15] },
    /// Set track transition fade duration in seconds (`0..=8`, `0` disables).
    SetCrossfade(u8),
    /// Set playback speed (`0.5..=2.0`) and pitch shift in semitones (`-6.0..=6.0`).
    /// Effective rate is `speed * 2^(pitch_semitones / 12.0)`, clamped to `0.5..=2.2`.
    SetPlaybackRate { speed: f32, pitch_semitones: f32 },
    /// Set stereo reverb wet mix (`0.0..=1.0`, `0.0` bypasses reverb).
    SetReverb(f32),
    /// Enable or disable leading/trailing silence skipping.
    SetSkipSilence(bool),
    /// Configure an A-B repeat loop; when both `Some(s)` and `Some(e)` with
    /// `e > s`, playback seamlessly loops back to `s` on reaching `e`.
    SetAbLoop { start: Option<Duration>, end: Option<Duration> },
    Shutdown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybackState {
    #[default]
    Stopped,
    Loading,
    Playing,
    Paused,
}

#[derive(Clone, Debug, PartialEq)]
pub enum PlayerEvent {
    /// Emitted when the engine begins handling a `PlayerCommand::Load` with this `load_id`.
    LoadStarted(u64),
    State(PlaybackState),
    /// Sent about 4 times per second while playing.
    Position { position: Duration, duration: Option<Duration> },
    /// Download progress of the current source, 0.0 ..= 1.0.
    Buffered(f32),
    /// Normalised peak levels (0..=1) of the current track, for the waveform.
    Waveform(Vec<f32>),
    /// The current track played to the end.
    Ended,
    Error(String),
}
