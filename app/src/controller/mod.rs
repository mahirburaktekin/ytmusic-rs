//! UI-thread controller.
//!
//! Owns the play [`Queue`], turns UI callbacks into [`Request`]s and
//! [`PlayerCommand`]s, and applies [`Response`]s / [`PlayerEvent`]s (delivered
//! by the bridge thread through `invoke_from_event_loop`) to the Slint models.
//! It never blocks: all I/O happens behind the channels.

mod auth;
mod downloads;
mod menu;
mod nav;
mod now_playing;
mod pages;
mod playback;
mod search;
mod sponsor;
mod theme;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::Sender;
use slint::{ComponentHandle, Image, ModelRc, SharedString, Timer, TimerMode, VecModel};
use ytm_core::{
    Envelope, LikeStatus, MoodChip, PlayerCommand, PlaylistSummary, Queue, RepeatMode, Request,
    RequestId, Response, SearchFilter, SearchResults, Shelf as CoreShelf, ShelfItem, StreamInfo,
    Thumbnail, Track,
};

use crate::convert::{card, item_thumbs, strings, track_row};
use crate::{thumbs, App, AppWindow, Card, Shelf as UiShelf, SidebarPlaylist, Theme, TrackRow};

// View ids (see App.view in ui/theme.slint)
pub(super) const V_HOME: i32 = 0;
pub(super) const V_SEARCH: i32 = 1;
pub(super) const V_ALBUM: i32 = 2;
pub(super) const V_ARTIST: i32 = 3;
pub(super) const V_PLAYLIST: i32 = 4;
pub(super) const V_LIST: i32 = 5;
pub(super) const V_SHELVES: i32 = 6;
pub(super) const V_GRID: i32 = 7;
pub(super) const V_INFO: i32 = 8;
pub(super) const V_STATS: i32 = 9;

// Sources (see global Src in ui/theme.slint)
pub(super) const S_HOME_RECENT: i32 = 0;
pub(super) const S_SEARCH_SONGS: i32 = 1;
pub(super) const S_SEARCH_VIDEOS: i32 = 2;
pub(super) const S_PAGE_TRACKS: i32 = 3;
pub(super) const S_QUEUE: i32 = 4;
pub(super) const S_HOME_ARTISTS: i32 = 10;
pub(super) const S_HOME_SHELVES: i32 = 11;
pub(super) const S_SEARCH_TOP: i32 = 12;
pub(super) const S_SEARCH_ALBUMS: i32 = 13;
pub(super) const S_SEARCH_ARTISTS: i32 = 14;
pub(super) const S_SEARCH_PLAYLISTS: i32 = 15;
pub(super) const S_PAGE_SECTIONS: i32 = 16;
pub(super) const S_GRID: i32 = 17;
pub(super) const S_SHELVES: i32 = 18;
pub(super) const S_RELATED: i32 = 19;
pub(super) const S_BANNER: i32 = 20;

pub(super) const WAVE_BARS: usize = 56;
pub(super) const HOME_RECENT_ROWS: usize = 5;
pub(super) const MAX_CONSECUTIVE_FAILURES: u32 = 3;

// Display sizes (logical px) thumbnails are decoded at.
pub(super) const PX_ROW: u32 = 44;
pub(super) const PX_CARD: u32 = 180;
pub(super) const PX_NOW: u32 = 240;

thread_local! {
    static CTRL: RefCell<Option<Rc<RefCell<Controller>>>> = const { RefCell::new(None) };
}

/// Run `f` with the controller (UI thread only). If the controller is busy
/// (re-entrant callback), the call is deferred to the next event-loop turn.
pub fn dispatch(f: impl FnOnce(&mut Controller) + 'static) {
    let Some(ctrl) = CTRL.with(|c| c.borrow().clone()) else { return };
    let mut f = Some(f);
    if let Ok(mut c) = ctrl.try_borrow_mut() {
        (f.take().unwrap())(&mut c);
        return;
    }
    Timer::single_shot(Duration::ZERO, move || {
        if let Some(f) = f.take() {
            dispatch(f)
        }
    });
}

/// Synchronously persist the current playback session (called on app exit).
pub fn save_session_now() {
    CTRL.with(|c| {
        if let Some(ctrl) = c.borrow().as_ref() {
            if let Ok(c) = ctrl.try_borrow() {
                c.save_session();
            }
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Lib {
    Songs,
    Albums,
    Artists,
    History,
    Liked,
    Playlists,
}

impl Lib {
    pub(super) fn title(self) -> &'static str {
        match self {
            Lib::Songs => "Şarkılar",
            Lib::History => "Son çalınanlar",
            Lib::Liked => "Favori şarkılar",
            Lib::Albums => "Albümler",
            Lib::Artists => "Sanatçılar",
            Lib::Playlists => "Çalma listeleri",
        }
    }
}

#[derive(Clone, Debug)]
pub(super) enum Route {
    Home,
    Explore,
    Search,
    Album(String),
    Artist(String),
    Playlist(String),
    Library(Lib),
    Moods,
    Items { title: String, items: Vec<ShelfItem> },
    Local,
    /// Downloaded songs (the offline library).
    Downloads,
    Stats,
}

#[derive(Debug)]
pub(super) enum Watch {
    /// Autoplay radio after playing a single song: fill "Sıradaki".
    Radio(String),
    /// The queue is (nearly) finished: append more similar songs.
    Extend(String),
    /// Only lyrics / related ids for a track.
    Meta(String),
    /// Play the returned tracks (album / playlist / artist shuffle or radio).
    Play { shuffle: bool },
}

#[derive(Debug)]
pub(super) enum Pending {
    Home,
    HomeMore,
    BannerDetails,
    HomeRecent,
    Account,
    SignIn,
    SignOut,
    Search(u64),
    SearchMore(u64),
    Suggest(u64),
    /// Data for the current view (checked against the view generation).
    View(u64),
    More(u64),
    Stream(String),
    /// Priority stream request for the track the user is waiting on.
    StreamNow(String),
    /// Best-quality stream for an offline download of this track.
    Download(Track),
    Watch(Watch),
    Lyrics(String),
    Related(String),
    Comments(String),
    PlayTracks { shuffle: bool },
    Rate { video_id: String, prev_status: LikeStatus },
    Subscribe { channel_id: String, prev: bool },
    CreatePlaylist { added_track: bool },
    DeletePlaylist,
    RenamePlaylist,
    SavePlaylist { prev: bool },
    PickerPlaylists,
    SidebarPlaylists,
    AddToPlaylist { title: String },
    RemoveFromPlaylist,
    StatsHistory,
    SpotifySearch { idx: usize },
    SpotifyCreate { name: String, matched: usize, total: usize },
    Silent,
}

pub(super) struct SpotifyImportState {
    pub(super) name: String,
    pub(super) tracks: Vec<crate::spotify_import::SpotifyTrack>,
    pub(super) next_idx: usize,
    pub(super) matched_ids: Vec<String>,
}

pub(super) enum MenuAction {
    PlayNext(Track),
    AddToQueue(Track),
    Radio(Track),
    Like(Track),
    Dislike(Track),
    AddToPlaylist(Track),
    RemoveFromPlaylist { index: usize, track: Track },
    Download(Track),
    DeleteDownload(String),
    CopyLink(String),
    GoArtist(String),
    GoAlbum(String),
    QueuePlay(usize),
    QueueMove(usize, usize),
    QueueMoveNext(usize),
    QueueRemove(usize),
    ClearQueue,
    ShowStats,
    SleepTimer(i32),
}

#[derive(Default)]
pub(super) struct HomeData {
    pub(super) loaded: bool,
    pub(super) banner: Option<ShelfItem>,
    pub(super) artists: Vec<ShelfItem>,
    pub(super) shelves: Vec<CoreShelf>,
    pub(super) chips: Vec<MoodChip>,
    pub(super) recent: Vec<Track>,
    pub(super) continuation: Option<String>,
    pub(super) loading_more: bool,
}

#[derive(Default)]
pub(super) struct PageData {
    pub(super) tracks: Vec<Track>,
    pub(super) sections: Vec<CoreShelf>,
    /// play-all playlist ids (album audio playlist, artist shuffle / radio)
    pub(super) shuffle_id: Option<String>,
    pub(super) radio_id: Option<String>,
    pub(super) playlist_id: Option<String>,
    pub(super) artist_id: Option<String>,
    pub(super) artist_subscribed: bool,
    pub(super) owned: bool,
    pub(super) saved: bool,
    pub(super) continuation: Option<String>,
    pub(super) loading_more: bool,
}

#[derive(Default, Clone)]
pub(super) struct WatchMeta {
    pub(super) lyrics: Option<String>,
    pub(super) related: Option<String>,
}

pub struct Controller {
    pub(super) ui: slint::Weak<AppWindow>,
    req_tx: Sender<Envelope<Request>>,
    player_tx: Sender<PlayerCommand>,
    next_id: RequestId,
    pending: HashMap<RequestId, Pending>,

    // persisted preferences
    pub(super) prefs: crate::config::Prefs,

    // OS media controls (SMTC on Windows, no-op elsewhere)
    pub(super) media: crate::media_controls::MediaBridge,
    // Discord Rich Presence, Scrobbler, and Global Hotkeys bridges
    pub(super) discord: crate::discord::DiscordBridge,
    pub(super) scrobble: crate::scrobble::ScrobbleBridge,
    pub(super) hotkeys: crate::hotkeys::HotkeyBridge,

    // auth
    pub(super) signed_in: bool,
    pub(super) had_startup_cookie: bool,

    // navigation
    pub(super) gen: u64,
    pub(super) route: Route,
    pub(super) label: String,
    pub(super) history: Vec<(Route, String)>,

    // data behind the UI models (index -> item)
    pub(super) home: HomeData,
    pub(super) search: SearchResults,
    pub(super) search_gen: u64,
    pub(super) search_loading_more: bool,
    pub(super) query: String,
    pub(super) filter: SearchFilter,
    pub(super) search_history: Vec<String>,
    pub(super) page: PageData,
    pub(super) grid: Vec<ShelfItem>,
    pub(super) grid_chips: Vec<MoodChip>,
    pub(super) shelves: Vec<CoreShelf>,
    pub(super) related: Vec<ShelfItem>,
    pub(super) row_models: HashMap<i32, (Rc<VecModel<TrackRow>>, Vec<Track>)>,

    // playlist picker cache
    pub(super) user_playlists: Vec<PlaylistSummary>,
    pub(super) user_playlists_loaded: bool,
    pub(super) picker_video_id: Option<String>,

    // playback
    pub(super) queue: Queue,
    pub(super) current: Option<Track>,
    pub(super) streams: HashMap<String, StreamInfo>,
    pub(super) stream_inflight: HashSet<String>,
    /// Ids with a priority (`StreamNow` / `StreamRefresh`) request in flight.
    pub(super) stream_urgent: HashSet<String>,
    pub(super) want_play: Option<String>,
    /// Downloaded files by video id: those tracks play from disk.
    pub(super) offline: HashMap<String, std::path::PathBuf>,
    pub(super) downloads_scanned: bool,
    pub(super) downloads_inflight: HashSet<String>,
    pub(super) offline_notice_shown: bool,
    pub(super) preloaded: HashSet<String>,
    pub(super) active_load_id: u64,
    pub(super) engine_load_id: u64,
    recovery: playback::Recovery,
    playback_requested: Option<std::time::Instant>,
    pub(super) preloaded_current_next: bool,
    /// SponsorBlock segments of the current track (video id, segments).
    pub(super) sponsor_segments: Option<(String, Vec<crate::sponsorblock::Segment>)>,
    pub(super) radio_inflight: bool,
    pub(super) advance_after_extend: bool,
    pub(super) autoplay: bool,
    pub(super) playing: bool,
    pub(super) restored_paused: bool,
    pub(super) restored_seek: Option<Duration>,
    pub(super) position: Duration,
    pub(super) duration: Option<Duration>,
    pub(super) last_buffered: f32,
    pub(super) volume: f32,
    pub(super) muted: bool,
    pub(super) watch_meta: HashMap<String, WatchMeta>,
    pub(super) meta_inflight: HashSet<String>,
    pub(super) lyrics_for: Option<String>,
    pub(super) synced: Vec<u32>,
    pub(super) ext_lyrics: Vec<crate::lyrics_ext::ExtLyricLine>,
    pub(super) lyric_offset_ms: i64,
    pub(super) last_lyric_progress: f32,
    /// Text of the lyric lines on screen (source for translation).
    pub(super) lyrics_lines: Vec<String>,
    pub(super) ab_start: Option<Duration>,
    pub(super) ab_end: Option<Duration>,
    pub(super) scrobbled_current: bool,
    pub(super) scrobble_np_sent: bool,
    pub(super) track_started_unix: u64,
    pub(super) track_listened_secs: u64,
    pub(super) page_filter: String,
    pub(super) all_page_tracks: Vec<Track>,
    pub(super) filtered_track_indices: Vec<usize>,
    pub(super) spotify_import: Option<SpotifyImportState>,
    pub(super) related_for: Option<String>,
    pub(super) comments_for: Option<String>,
    pub(super) liked: HashMap<String, LikeStatus>,
    // last values pushed to the UI (avoid redundant property writes)
    pub(super) last_secs: u64,
    pub(super) last_bars: i32,
    pub(super) last_progress: f32,
    pub(super) last_line: i32,

    pub(super) menu: Vec<MenuAction>,
    pub(super) cover_rgb: Option<[f32; 3]>,
    pub(super) suggest_timer: Timer,
    toast_timer: Timer,
    pub(super) sleep_timer: Timer,
    pub(super) sleep_timer_end_of_track: bool,
    pub(super) sleep_timer_remaining: u32,
    pub(super) sleep_timer_mode: i32,
    pub(super) update_url: String,
    pub(super) listen_stats: crate::stats::ListenStats,
    pub(super) yt_stats: crate::stats::ListenStats,
    pub(super) yt_stats_loaded: bool,
    pub(super) stats_tab: i32,
    pub(super) counted_current_play: bool,
    pub(super) last_stat_pos_secs: Option<u64>,
    pub(super) stats_dirty: bool,
}

impl Controller {
    fn new(ui: &AppWindow, req_tx: Sender<Envelope<Request>>, player_tx: Sender<PlayerCommand>) -> Self {
        let had_cookie = crate::config::load_cookie().is_some();
        let prefs = crate::config::load_prefs();
        let listen_stats = crate::stats::ListenStats::load();
        let mut queue = Queue::new();
        queue.repeat = prefs.repeat;
        queue.set_shuffle(prefs.shuffle);
        let autoplay = prefs.autoplay;
        let search_history = prefs.search_history.clone();
        let media = crate::media_controls::MediaBridge::new(crate::window::window_hwnd(ui), |action| {
            let _ = slint::invoke_from_event_loop(move || dispatch(move |c| c.on_media_action(action)));
        });
        let discord = crate::discord::DiscordBridge::new(prefs.discord_rpc);
        let scrobble = crate::scrobble::ScrobbleBridge::new(prefs.scrobble.clone());
        let hotkeys = crate::hotkeys::HotkeyBridge::new(prefs.global_hotkeys, |action| {
            let _ = slint::invoke_from_event_loop(move || dispatch(move |c| c.on_hotkey_action(action)));
        });
        Controller {
            ui: ui.as_weak(),
            req_tx,
            player_tx,
            next_id: 1,
            pending: HashMap::new(),
            prefs,
            media,
            discord,
            scrobble,
            hotkeys,
            signed_in: had_cookie,
            had_startup_cookie: had_cookie,
            gen: 0,
            route: Route::Home,
            label: "Senin için".into(),
            history: Vec::new(),
            home: HomeData::default(),
            search: SearchResults::default(),
            search_gen: 0,
            search_loading_more: false,
            query: String::new(),
            filter: SearchFilter::All,
            search_history,
            page: PageData::default(),
            grid: Vec::new(),
            grid_chips: Vec::new(),
            shelves: Vec::new(),
            related: Vec::new(),
            row_models: HashMap::new(),
            user_playlists: Vec::new(),
            user_playlists_loaded: false,
            picker_video_id: None,
            queue,
            current: None,
            streams: HashMap::new(),
            stream_inflight: HashSet::new(),
            stream_urgent: HashSet::new(),
            want_play: None,
            offline: HashMap::new(),
            downloads_scanned: false,
            downloads_inflight: HashSet::new(),
            offline_notice_shown: false,
            preloaded: HashSet::new(),
            active_load_id: 0,
            engine_load_id: 0,
            recovery: Default::default(),
            playback_requested: None,
            preloaded_current_next: false,
            sponsor_segments: None,
            radio_inflight: false,
            advance_after_extend: false,
            autoplay,
            playing: false,
            restored_paused: false,
            restored_seek: None,
            position: Duration::ZERO,
            duration: None,
            last_buffered: 0.0,
            volume: crate::config::load_volume(),
            muted: crate::config::load_muted(),
            watch_meta: HashMap::new(),
            meta_inflight: HashSet::new(),
            lyrics_for: None,
            synced: Vec::new(),
            ext_lyrics: Vec::new(),
            lyric_offset_ms: 0,
            last_lyric_progress: -1.0,
            lyrics_lines: Vec::new(),
            ab_start: None,
            ab_end: None,
            scrobbled_current: false,
            scrobble_np_sent: false,
            track_started_unix: 0,
            track_listened_secs: 0,
            page_filter: String::new(),
            all_page_tracks: Vec::new(),
            filtered_track_indices: Vec::new(),
            spotify_import: None,
            related_for: None,
            comments_for: None,
            liked: HashMap::new(),
            last_secs: u64::MAX,
            last_bars: -1,
            last_progress: -1.0,
            last_line: -2,
            menu: Vec::new(),
            cover_rgb: None,
            suggest_timer: Timer::default(),
            toast_timer: Timer::default(),
            sleep_timer: Timer::default(),
            sleep_timer_end_of_track: false,
            sleep_timer_remaining: 0,
            sleep_timer_mode: 0,
            update_url: String::new(),
            listen_stats,
            yt_stats: crate::stats::ListenStats::default(),
            yt_stats_loaded: false,
            stats_tab: 0,
            counted_current_play: false,
            last_stat_pos_secs: None,
            stats_dirty: false,
        }
    }

    // ------------------------------------------------------------ plumbing

    pub(super) fn send(&mut self, body: Request, pending: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, pending);
        if self.req_tx.send(Envelope { id, body }).is_err() {
            self.pending.remove(&id);
            self.toast("Arka uç bağlantısı yok");
        }
    }

    pub(super) fn player(&self, cmd: PlayerCommand) {
        let _ = self.player_tx.send(cmd);
    }

    pub(super) fn with_app(&self, f: impl FnOnce(&App)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui.global::<App>());
        }
    }

    pub(super) fn toast(&mut self, text: &str) {
        self.with_app(|a| a.set_toast(text.into()));
        let ui = self.ui.clone();
        self.toast_timer.start(TimerMode::SingleShot, Duration::from_millis(2600), move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<App>().set_toast(SharedString::new());
            }
        });
    }

    pub(super) fn save_prefs(&self) {
        crate::config::save_prefs(&self.prefs);
    }

    pub(super) fn save_session(&self) {
        if self.stats_dirty {
            self.listen_stats.save();
        }
        if !self.prefs.remember_session || self.queue.is_empty() {
            crate::config::save_session(None);
        } else {
            let session = crate::config::SavedSession {
                queue: self.queue.clone(),
                position_secs: self.position.as_secs(),
            };
            crate::config::save_session(Some(&session));
        }
    }

    fn start(&mut self) {
        let ui_lang = crate::i18n::normalize_lang(&self.prefs.ui_lang);
        self.prefs.ui_lang = ui_lang.to_owned();
        let saved_night = crate::config::load_night();
        let theme_preset = if self.prefs.theme_preset == "apple" && !saved_night {
            "paper"
        } else {
            theme::normalize_preset(&self.prefs.theme_preset)
        };
        self.prefs.theme_preset = theme_preset.to_owned();
        let night = theme_preset != "paper";
        if let Some(ui) = self.ui.upgrade() {
            crate::i18n::apply_to_ui(&ui, ui_lang);
            let t = ui.global::<Theme>();
            t.set_preset(theme_preset.into());
            t.set_night(night);
        }
        self.apply_tint();
        let volume = self.volume;
        let muted = self.muted;
        let autoplay = self.prefs.autoplay;
        let loudness_norm = self.prefs.loudness_norm;
        let remember_session = self.prefs.remember_session;
        let restricted_mode = self.prefs.restricted_mode;
        let minimize_to_tray = self.prefs.minimize_to_tray;
        let start_maximized = self.prefs.start_maximized;
        let launch_at_startup = self.prefs.launch_at_startup;
        crate::autostart::sync(launch_at_startup);
        let sidebar_width = crate::config::clamp_sidebar_width(self.prefs.sidebar_width);
        let spectrum_enabled = self.prefs.spectrum_enabled;
        crate::visualizer::set_spectrum_enabled(spectrum_enabled);
        self.apply_viz_settings();
        let playback_speed = ytm_player::fx::clamp_speed(self.prefs.playback_speed);
        let pitch_semitones = ytm_player::fx::clamp_pitch(self.prefs.pitch_semitones);
        let reverb_wet = if self.prefs.reverb_wet.is_finite() {
            self.prefs.reverb_wet.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let skip_silence = self.prefs.skip_silence;
        self.prefs.playback_speed = playback_speed;
        self.prefs.pitch_semitones = pitch_semitones;
        self.prefs.reverb_wet = reverb_wet;
        let discord_rpc = self.prefs.discord_rpc;
        let global_hotkeys = self.prefs.global_hotkeys;
        let scrobble_cfg = self.prefs.scrobble.clone();
        let audio_quality = self.prefs.audio_quality.clone();
        let crossfade_secs = self.prefs.crossfade_secs;
        let eq_enabled = self.prefs.eq_enabled;
        let eq_preset = self.prefs.eq_preset.clone();
        let eq_bands = playback::eq_bands_array(&self.prefs.eq_bands);
        let pause_search_history = self.prefs.pause_search_history;
        let lyrics_translate = self.prefs.lyrics_translate;
        let translate_lang = crate::translate::normalize_target(&self.prefs.translate_lang);
        let sponsorblock = self.prefs.sponsorblock;
        let (sb_categories, sb_categories_2) = self.sb_categories_model();
        let shuffle = self.queue.is_shuffled();
        let repeat = match self.queue.repeat {
            RepeatMode::Off => 0,
            RepeatMode::All => 1,
            RepeatMode::One => 2,
        };
        let charts_country = self.prefs.charts_country.as_deref().unwrap_or("Global").to_string();
        let hist = strings(self.search_history.iter().map(String::as_str));
        let eq_model = ModelRc::new(VecModel::from(eq_bands.to_vec()));
        self.with_app(|a| {
            a.set_ui_lang(ui_lang.into());
            a.set_theme_preset(theme_preset.into());
            a.set_spectrum_enabled(spectrum_enabled);
            a.set_playback_speed(playback_speed);
            a.set_pitch_semitones(pitch_semitones);
            a.set_reverb_wet(reverb_wet);
            a.set_skip_silence(skip_silence);
            a.set_ab_a_frac(-1.0);
            a.set_ab_b_frac(-1.0);
            a.set_ab_label(SharedString::new());
            a.set_lyric_progress(0.0);
            a.set_lyric_sung(SharedString::new());
            a.set_lyric_unsung(SharedString::new());
            a.set_lyric_offset_text("0.00s".into());
            a.set_discord_rpc(discord_rpc);
            a.set_global_hotkeys(global_hotkeys);
            a.set_lb_enabled(scrobble_cfg.lb_enabled);
            a.set_lb_token(scrobble_cfg.lb_token.as_str().into());
            a.set_lb_server(scrobble_cfg.lb_server.as_str().into());
            a.set_lastfm_enabled(scrobble_cfg.lastfm_enabled);
            a.set_lastfm_key(scrobble_cfg.lastfm_api_key.as_str().into());
            a.set_lastfm_secret(scrobble_cfg.lastfm_api_secret.as_str().into());
            a.set_lastfm_session(scrobble_cfg.lastfm_session_key.as_str().into());
            a.set_spotify_busy(false);
            a.set_spotify_status(SharedString::new());
            a.set_volume(volume);
            a.set_muted(muted);
            a.set_autoplay(autoplay);
            a.set_loudness_norm(loudness_norm);
            a.set_remember_session(remember_session);
            a.set_restricted_mode(restricted_mode);
            a.set_minimize_to_tray(minimize_to_tray);
            a.set_start_maximized(start_maximized);
            a.set_launch_at_startup(launch_at_startup);
            a.set_sidebar_width(sidebar_width);
            a.set_audio_quality(audio_quality.as_str().into());
            a.set_crossfade_secs(crossfade_secs as i32);
            a.set_eq_enabled(eq_enabled);
            a.set_eq_preset(eq_preset.into());
            a.set_eq_bands(eq_model);
            a.set_pause_search_history(pause_search_history);
            a.set_lyrics_translate(lyrics_translate);
            a.set_translate_lang(translate_lang.into());
            a.set_sponsorblock(sponsorblock);
            a.set_sb_categories(sb_categories);
            a.set_sb_categories_2(sb_categories_2);
            a.set_shuffle(shuffle);
            a.set_repeat(repeat);
            a.set_charts_country(charts_country.into());
            a.set_search_history(hist);
            a.set_buffered(0.0);
            a.set_progress(0.0);
            a.set_wave(ModelRc::new(VecModel::from(theme::placeholder_wave(""))));
            a.set_lyrics_note("Sözler için bir şarkı çalın.".into());
            a.set_related_note("İlgili içerik için bir şarkı çalın.".into());
            a.set_comments_note("Yorumlar için bir şarkı çalın.".into());
        });
        self.player(PlayerCommand::SetVolume(if muted { 0.0 } else { volume }));
        self.player(PlayerCommand::SetLoudnessNorm(loudness_norm));
        self.player(PlayerCommand::SetCrossfade(crossfade_secs));
        self.player(PlayerCommand::SetEq { enabled: eq_enabled, bands_db: eq_bands });
        self.player(PlayerCommand::SetPlaybackRate { speed: playback_speed, pitch_semitones });
        self.player(PlayerCommand::SetReverb(reverb_wet));
        self.player(PlayerCommand::SetSkipSilence(skip_silence));
        self.send(Request::SetQuality(playback::stream_quality(&audio_quality)), Pending::Silent);
        crate::updater::check_latest_async(|info| {
            if let Some(info) = info {
                let _ = slint::invoke_from_event_loop(move || {
                    dispatch(move |c| {
                        c.update_url = info.url.clone();
                        c.with_app(|a| {
                            a.set_update_version(info.version.into());
                            a.set_update_url(info.url.into());
                        });
                    });
                });
            }
        });
        if self.prefs.remember_session {
            if let Some(session) = crate::config::load_session() {
                self.restore_session(session);
            }
        }
        self.sync_download_dir_ui();
        self.rescan_downloads();
        self.send(Request::Home { continuation: None }, Pending::Home);
        self.send(Request::History, Pending::HomeRecent);
        self.send(Request::Account, Pending::Account);
        if self.signed_in {
            self.fetch_sidebar_playlists();
        }
        self.show_cookie_storage_warning();
        self.show_route();
    }

    pub(super) fn set_sidebar_playlists(&mut self, playlists: &[PlaylistSummary]) {
        let items: Vec<SidebarPlaylist> = playlists
            .iter()
            .take(8)
            .map(|p| SidebarPlaylist {
                id: p.id.as_str().into(),
                title: p.title.as_str().into(),
            })
            .collect();
        let m = ModelRc::new(VecModel::from(items));
        self.with_app(|a| a.set_sidebar_playlists(m));
    }

    pub(super) fn clear_sidebar_playlists(&mut self) {
        self.with_app(|a| a.set_sidebar_playlists(ModelRc::default()));
    }

    pub(super) fn fetch_sidebar_playlists(&mut self) {
        if self.signed_in {
            self.send(Request::LibraryPlaylists, Pending::SidebarPlaylists);
        }
    }

    // ------------------------------------------------------------ models

    pub(super) fn track_model(&mut self, src: i32, tracks: &[Track]) -> ModelRc<TrackRow> {
        let m = Rc::new(VecModel::from(tracks.iter().map(track_row).collect::<Vec<_>>()));
        self.row_models.insert(src, (m.clone(), tracks.to_vec()));
        ModelRc::from(m)
    }

    /// The UI asks for a row's art when the row becomes visible (ListView
    /// instantiates only visible rows), so long lists load lazily.
    fn want_art(&mut self, src: i32, idx: i32) {
        let Some((m, tracks)) = self.row_models.get(&src) else { return };
        if let Some(t) = tracks.get(idx as usize) {
            if !t.thumbnails.is_empty() {
                thumbs::load_row(m, idx as usize, &t.thumbnails, PX_ROW);
            }
        }
    }

    pub(super) fn card_model(items: &[ShelfItem]) -> ModelRc<Card> {
        let m = Rc::new(VecModel::from(items.iter().map(card).collect::<Vec<_>>()));
        for (i, it) in items.iter().enumerate() {
            if !item_thumbs(it).is_empty() {
                thumbs::load_row(&m, i, item_thumbs(it), PX_CARD);
            }
        }
        ModelRc::from(m)
    }

    pub(super) fn shelf_model(shelves: &[CoreShelf]) -> ModelRc<UiShelf> {
        let v: Vec<UiShelf> = shelves
            .iter()
            .map(|s| UiShelf { title: s.title.as_str().into(), items: Self::card_model(&s.items) })
            .collect();
        ModelRc::new(VecModel::from(v))
    }

    /// Load a single image (header, banner, now playing) and hand it to `set`
    /// when it arrives.
    pub(super) fn single_image(&self, thumbs_: &[Thumbnail], px: u32, set: impl Fn(&AppWindow, Image) + 'static) {
        let Some(url) = thumbs::pick(thumbs_, px).map(str::to_string) else { return };
        let ui = self.ui.clone();
        let set = Rc::new(set);
        let set2 = set.clone();
        if let Some(img) = thumbs::request(&url, px, move |img| {
            if let Some(ui) = ui.upgrade() {
                set2(&ui, img)
            }
        }) {
            if let Some(ui) = self.ui.upgrade() {
                set(&ui, img)
            }
        }
    }

    // ------------------------------------------------------------ responses

    pub fn on_response(&mut self, env: Envelope<Response>) {
        let Some(pending) = self.pending.remove(&env.id) else { return };
        let resp = env.body;
        if let Response::Error { message } = &resp {
            log::warn!("request failed ({pending:?}): {message}");
            // The saved cookie stopped working mid-session (or at startup):
            // say so once and offer a one-click re-login instead of showing
            // an empty library. The branches below then show the signed-out
            // state, since an expired session counts as not authenticated.
            if is_session_expired(message) && (self.signed_in || self.had_startup_cookie) {
                self.handle_expired_session();
            }
            match pending {
                Pending::Stream(v) => self.on_stream_error(v, message),
                Pending::Download(t) => self.on_download_stream_error(t, message),
                Pending::Home => {
                    self.with_app(|a| a.set_loading(false));
                    if is_network_error(message) {
                        self.on_offline_start();
                    } else {
                        self.toast(&friendly_error(message));
                    }
                }
                Pending::StreamNow(v) => {
                    self.stream_urgent.remove(&v);
                    self.on_stream_error(v, message);
                }
                Pending::Watch(Watch::Extend(_)) | Pending::Watch(Watch::Radio(_)) => {
                    self.radio_inflight = false;
                    self.advance_after_extend = false;
                }
                Pending::Watch(Watch::Meta(v)) => self.on_meta_error(&v),
                Pending::Lyrics(v) => self.on_lyrics_error(&v),
                Pending::Related(v) => self.on_related_error(&v),
                Pending::Comments(v) => self.on_comments_error(&v),
                Pending::HomeMore => {
                    self.home.loading_more = false;
                    self.toast(&friendly_error(message));
                }
                Pending::SearchMore(g) => {
                    if g == self.search_gen {
                        self.search_loading_more = false;
                    }
                    self.toast(&friendly_error(message));
                }
                Pending::More(g) => {
                    if g == self.gen {
                        self.page.loading_more = false;
                    }
                    self.toast(&friendly_error(message));
                }
                Pending::SignIn => self.on_sign_in_error(message),
                Pending::Rate { video_id, prev_status } => {
                    self.liked.insert(video_id.clone(), prev_status);
                    if self.current_id() == Some(video_id.as_str()) {
                        self.with_app(|a| {
                            a.set_np_liked(prev_status == LikeStatus::Like);
                            a.set_np_disliked(prev_status == LikeStatus::Dislike);
                        });
                    }
                    self.toast(&friendly_error(message));
                }
                Pending::Subscribe { channel_id, prev } => {
                    if self.page.artist_id.as_deref() == Some(channel_id.as_str()) {
                        self.page.artist_subscribed = prev;
                        self.with_app(|a| a.set_artist_subscribed(prev));
                    }
                    self.toast(&friendly_error(message));
                }
                Pending::SavePlaylist { prev } => {
                    self.page.saved = prev;
                    self.with_app(|a| a.set_page_saved(prev));
                    self.toast(&friendly_error(message));
                }
                Pending::PickerPlaylists => {
                    self.with_app(|a| a.set_picker_loading(false));
                    self.toast(&friendly_error(message));
                }
                Pending::View(g) => {
                    if g == self.gen {
                        self.with_app(|a| a.set_loading(false));
                        if is_not_authenticated(message) {
                            if let Route::Library(lib) = self.route {
                                self.signed_in = false;
                                self.show_signed_out_library(lib.title());
                                return;
                            }
                        }
                        self.toast(&friendly_error(message));
                    }
                }
                Pending::Account => {
                    if self.had_startup_cookie && is_not_authenticated(message) {
                        self.handle_expired_session();
                    }
                }
                Pending::StatsHistory => {
                    if matches!(self.route, Route::Stats) && self.stats_tab == 0 {
                        self.with_app(|a| a.set_loading(false));
                    }
                }
                Pending::SpotifySearch { idx } => self.on_spotify_search_error(idx),
                Pending::SpotifyCreate { .. } => self.on_spotify_create_error(message),
                Pending::HomeRecent
                | Pending::BannerDetails
                | Pending::SidebarPlaylists
                | Pending::Silent
                | Pending::SignOut
                | Pending::Suggest(_) => {}
                _ => {
                    self.with_app(|a| a.set_loading(false));
                    self.toast(&friendly_error(message));
                }
            }
            return;
        }
        match (pending, resp) {
            (Pending::Home, Response::Home(feed)) => self.apply_home(feed, true),
            (Pending::Download(t), Response::Stream { info, .. }) => self.kick_off_download(t, info),
            (Pending::HomeMore, Response::Home(feed)) => self.apply_home_more(feed),
            (Pending::View(g), Response::Home(feed)) if g == self.gen => self.apply_home(feed, false),
            (Pending::BannerDetails, Response::Playlist(p)) => self.apply_banner_details(p),
            (Pending::HomeRecent, Response::Tracks(t)) => {
                self.home.recent = t.into_iter().take(HOME_RECENT_ROWS).collect();
                let recent = self.home.recent.clone();
                let m = self.track_model(S_HOME_RECENT, &recent);
                self.with_app(|a| a.set_home_recent(m));
            }
            (Pending::SignIn, Response::SignedIn { account, cookie }) => self.on_signed_in(account, cookie),
            (Pending::SignOut, _) => self.on_signed_out(),
            (Pending::Account, Response::Account(Some(acc))) => {
                let was_signed_in = self.signed_in;
                self.had_startup_cookie = false;
                self.apply_account(&acc);
                if !self.user_playlists_loaded {
                    self.fetch_sidebar_playlists();
                }
                if !was_signed_in && matches!(self.route, Route::Library(_)) {
                    self.show_route();
                }
            }
            (Pending::Account, Response::Account(None)) => {
                if self.had_startup_cookie {
                    self.handle_expired_session();
                } else {
                    self.signed_in = false;
                }
            }
            (Pending::Search(g), Response::Search(r)) if g == self.search_gen => self.apply_search(r),
            (Pending::SearchMore(g), Response::Search(r)) if g == self.search_gen => self.apply_search_more(r),
            (Pending::Suggest(g), Response::SearchSuggestions(s)) if g == self.search_gen => {
                let m = strings(s.iter().map(String::as_str));
                self.with_app(|a| a.set_suggestions(m));
            }
            (Pending::View(g), resp) if g == self.gen => self.apply_view(resp),
            (Pending::More(g), Response::Playlist(p)) if g == self.gen => self.apply_more(p),
            (Pending::Stream(v), Response::Stream { video_id, info }) => {
                self.stream_inflight.remove(&v);
                self.on_stream(video_id, info);
            }
            (Pending::StreamNow(v), Response::Stream { video_id, info }) => {
                self.stream_urgent.remove(&v);
                self.on_stream(video_id, info);
            }
            (Pending::Watch(w), Response::WatchPlaylist(wp)) => self.on_watch(w, wp),
            (Pending::Lyrics(v), Response::Lyrics(l)) => {
                if self.current_id() == Some(v.as_str()) {
                    self.apply_lyrics(l);
                }
            }
            (Pending::Related(v), Response::Related(shelves)) => {
                if self.current_id() == Some(v.as_str()) {
                    self.apply_related(shelves);
                }
            }
            (Pending::Comments(v), Response::Comments(list)) => {
                if self.current_id() == Some(v.as_str()) {
                    self.apply_comments(list);
                }
            }
            (Pending::PlayTracks { shuffle }, Response::Tracks(t)) => self.play_list(t, 0, shuffle),
            (Pending::PlayTracks { shuffle }, Response::Playlist(p)) => self.play_list(p.tracks, 0, shuffle),
            (Pending::Rate { .. }, Response::Done { .. }) => {}
            (Pending::Subscribe { .. }, Response::Done { .. }) => {}
            (Pending::CreatePlaylist { added_track }, Response::Done { .. }) => {
                self.user_playlists.clear();
                self.user_playlists_loaded = false;
                self.fetch_sidebar_playlists();
                self.toast(if added_track {
                    "Yeni çalma listesi oluşturuldu ve şarkı eklendi"
                } else {
                    "Çalma listesi oluşturuldu"
                });
                if matches!(self.route, Route::Library(Lib::Playlists)) {
                    self.show_route();
                }
            }
            (Pending::DeletePlaylist, Response::Done { .. }) => {
                self.user_playlists.clear();
                self.user_playlists_loaded = false;
                self.fetch_sidebar_playlists();
                self.toast("Çalma listesi silindi");
                self.back();
            }
            (Pending::RenamePlaylist, Response::Done { .. }) => {
                self.user_playlists.clear();
                self.user_playlists_loaded = false;
                self.fetch_sidebar_playlists();
                self.toast("Çalma listesi adı güncellendi");
            }
            (Pending::SavePlaylist { prev }, Response::Done { .. }) => {
                self.user_playlists.clear();
                self.user_playlists_loaded = false;
                self.fetch_sidebar_playlists();
                self.toast(if !prev { "Kitaplığa kaydedildi" } else { "Kitaplıktan çıkarıldı" });
            }
            (Pending::SidebarPlaylists, Response::Playlists(v)) => {
                self.set_sidebar_playlists(&v);
                self.user_playlists = v;
                self.user_playlists_loaded = true;
            }
            (Pending::PickerPlaylists, Response::Playlists(v)) => {
                let titles = strings(v.iter().map(|p| p.title.as_str()));
                self.set_sidebar_playlists(&v);
                self.user_playlists = v;
                self.user_playlists_loaded = true;
                self.with_app(|a| {
                    a.set_picker_playlists(titles);
                    a.set_picker_loading(false);
                });
            }
            (Pending::AddToPlaylist { title }, Response::Done { .. }) => {
                self.toast(&format!("\"{title}\" listesine eklendi"));
            }
            (Pending::RemoveFromPlaylist, Response::Done { .. }) => {}
            (Pending::StatsHistory, Response::Tracks(tracks)) => {
                self.yt_stats = crate::stats::ListenStats::from_history(&tracks);
                self.yt_stats_loaded = true;
                if matches!(self.route, Route::Stats) {
                    self.with_app(|a| a.set_loading(false));
                    self.refresh_listen_stats_ui();
                }
            }
            (Pending::SpotifySearch { idx }, Response::Search(r)) => self.on_spotify_search_result(idx, r),
            (Pending::SpotifyCreate { name, matched, total }, Response::Done { .. }) => {
                self.on_spotify_created(name, matched, total);
            }
            (p, r) => log::debug!("ignored response {p:?}: {}", resp_name(&r)),
        }
    }
}

pub(super) fn is_not_authenticated(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("requires signing in")
        || m.contains("notauthenticated")
        || m.contains("http 401")
        || is_session_expired(message)
}

/// `ApiError::SessionExpired`: a cookie was sent but YouTube answered signed out.
pub(super) fn is_session_expired(message: &str) -> bool {
    message.to_lowercase().contains("session expired")
}

/// Translate common backend / `ApiError` messages cleanly into Turkish.
/// The request failed because there is no (working) internet connection.
pub(super) fn is_network_error(message: &str) -> bool {
    let m = message.to_lowercase();
    m.contains("network error")
        || m.contains("timed out")
        || m.contains("timeout")
        || m.contains("dns")
        || m.contains("connection refused")
        || m.contains("connection reset")
        || m.contains("failed to lookup")
        || m.contains("no such host")
        || m.contains("network is unreachable")
        || m.contains("io error")
}

pub(super) fn friendly_error(message: &str) -> String {
    let m = message.to_lowercase();
    if is_not_authenticated(message) {
        "Bu işlem için Google hesabınla giriş yapmalısın".into()
    } else if (m.contains("yt-dlp") && m.contains("not found")) || m.contains("ytdlpmissing") {
        "yt-dlp bulunamadı; kurulu olduğundan emin ol".into()
    } else if m.contains("yt-dlp failed") {
        "Ses adresi alınamadı".into()
    } else if m.contains("network error")
        || m.contains("timed out")
        || m.contains("timeout")
        || m.contains("dns")
        || m.contains("connection refused")
        || m.contains("connection reset")
    {
        "Ağ hatası, internet bağlantını kontrol et".into()
    } else if m.contains("http 403") || m.contains("status 403") {
        "Erişim reddedildi veya bağlantı süresi doldu".into()
    } else if m.contains("http 429") || m.contains("status 429") {
        "Çok fazla istek gönderildi, biraz bekle".into()
    } else if m.contains("http 5") || m.contains("status 5") {
        "YouTube Music sunucusu yanıt vermiyor".into()
    } else if m.contains("server returned http") {
        "Sunucu hatası oluştu".into()
    } else if m.contains("could not parse response") {
        "Sunucu yanıtı okunamadı".into()
    } else if m.contains("request rejected") {
        "İstek sunucu tarafından reddedildi".into()
    } else if m.contains("invalid argument") {
        "Geçersiz istek".into()
    } else {
        message.to_string()
    }
}

fn resp_name(r: &Response) -> &'static str {
    match r {
        Response::Home(_) => "Home",
        Response::Search(_) => "Search",
        Response::SearchSuggestions(_) => "SearchSuggestions",
        Response::Album(_) => "Album",
        Response::Artist(_) => "Artist",
        Response::Playlist(_) => "Playlist",
        Response::WatchPlaylist(_) => "WatchPlaylist",
        Response::Lyrics(_) => "Lyrics",
        Response::Related(_) => "Related",
        Response::Comments(_) => "Comments",
        Response::MoodCategories(_) => "MoodCategories",
        Response::Shelves(_) => "Shelves",
        Response::Account(_) => "Account",
        Response::SignedIn { .. } => "SignedIn",
        Response::Playlists(_) => "Playlists",
        Response::Tracks(_) => "Tracks",
        Response::Albums(_) => "Albums",
        Response::Artists(_) => "Artists",
        Response::Done { .. } => "Done",
        Response::Stream { .. } => "Stream",
        Response::Error { .. } => "Error",
    }
}

pub(super) fn nanos() -> u64 {
    let t = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(7);
    let mut x = t ^ (std::process::id() as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Create the controller, wire every Slint callback to it.
pub fn install(ui: &AppWindow, req_tx: Sender<Envelope<Request>>, player_tx: Sender<PlayerCommand>) {
    let ctrl = Rc::new(RefCell::new(Controller::new(ui, req_tx, player_tx)));
    CTRL.with(|c| *c.borrow_mut() = Some(ctrl));

    let a = ui.global::<App>();
    a.on_navigate(|i| dispatch(move |c| c.navigate(i)));
    a.on_open_sidebar_playlist(|id| dispatch(move |c| c.open_sidebar_playlist(id.into())));
    a.on_select_tab(|i| dispatch(move |c| c.select_tab(i)));
    a.on_back(|| dispatch(|c| c.back()));
    a.on_open_search(|| dispatch(|c| c.open_search()));
    a.on_top_action(|i| dispatch(move |c| c.top_action(i)));
    a.on_play_track(|s, i| dispatch(move |c| c.play_track(s, i)));
    a.on_prefetch_track(|s, i| dispatch(move |c| c.prefetch_track(s, i)));
    a.on_track_menu(|s, i, x, y| dispatch(move |c| c.track_menu(s, i, x, y)));
    a.on_open_current_menu(|x, y| dispatch(move |c| c.open_current_menu(x, y)));
    a.on_menu_action(|i| dispatch(move |c| c.menu_action(i)));
    a.on_open_card(|s, r, i| dispatch(move |c| c.open_card(s, r, i)));
    a.on_see_all(|s, r| dispatch(move |c| c.see_all(s, r)));
    a.on_select_home_chip(|i| dispatch(move |c| c.select_home_chip(i)));
    a.on_select_grid_chip(|i| dispatch(move |c| c.select_grid_chip(i)));
    a.on_play_page(|s| dispatch(move |c| c.play_page(s)));
    a.on_page_extra(|| dispatch(|c| c.page_extra()));
    a.on_load_more(|| dispatch(|c| c.load_more()));
    a.on_create_playlist(|t, p| dispatch(move |c| c.create_playlist(t.into(), p)));
    a.on_delete_playlist(|| dispatch(|c| c.delete_playlist()));
    a.on_rename_playlist(|t| dispatch(move |c| c.rename_playlist(t.into())));
    a.on_toggle_save_playlist(|| dispatch(|c| c.toggle_save_playlist()));
    a.on_pick_playlist(|i| dispatch(move |c| c.pick_playlist(i)));
    a.on_create_and_add_playlist(|t, p| dispatch(move |c| c.create_and_add_playlist(t.into(), p)));
    a.on_add_current_to_playlist(|| dispatch(|c| c.add_current_to_playlist()));
    a.on_toggle_subscribe(|| dispatch(|c| c.toggle_subscribe()));
    a.on_select_charts_country(|code| dispatch(move |c| c.select_charts_country(code.into())));
    a.on_search_edited(|t| dispatch(move |c| c.search_edited(t.into())));
    a.on_search_submit(|t| dispatch(move |c| c.search_submit(t.into())));
    a.on_clear_search_history(|| dispatch(|c| c.clear_search_history()));
    a.on_select_filter(|i| dispatch(move |c| c.select_filter(i)));
    a.on_play_pause(|| dispatch(|c| c.play_pause()));
    a.on_next(|| dispatch(|c| c.next()));
    a.on_previous(|| dispatch(|c| c.previous()));
    a.on_seek(|f| dispatch(move |c| c.seek_fraction(f)));
    a.on_seek_relative(|s| dispatch(move |c| c.seek_relative(s)));
    a.on_seek_lyric(|i| dispatch(move |c| c.seek_lyric(i)));
    a.on_set_volume(|v| dispatch(move |c| c.set_volume(v)));
    a.on_toggle_mute(|| dispatch(|c| c.toggle_mute()));
    a.on_toggle_shuffle(|| dispatch(|c| c.toggle_shuffle()));
    a.on_cycle_repeat(|| dispatch(|c| c.cycle_repeat()));
    a.on_toggle_like(|| dispatch(|c| c.toggle_like()));
    a.on_toggle_dislike(|| dispatch(|c| c.toggle_dislike()));
    a.on_open_current_artist(|| dispatch(|c| c.open_current_artist()));
    a.on_open_current_album(|| dispatch(|c| c.open_current_album()));
    a.on_select_np_tab(|i| dispatch(move |c| c.select_np_tab(i)));
    a.on_play_queue(|i| dispatch(move |c| c.play_queue(i)));
    a.on_move_queue_item(|from, to| dispatch(move |c| c.move_queue_item(from, to)));
    a.on_clear_queue(|| dispatch(|c| c.clear_queue()));
    a.on_want_art(|s, i| dispatch(move |c| c.want_art(s, i)));
    a.on_select_stats_tab(|i| dispatch(move |c| c.select_stats_tab(i)));
    a.on_play_stat_track(|id| dispatch(move |c| c.play_stat_track(id.into())));
    a.on_open_stat_artist(|name| dispatch(move |c| c.open_stat_artist(name.into())));
    a.on_clear_stats(|| dispatch(|c| c.clear_stats()));
    a.on_ensure_lyrics(|| dispatch(|c| c.np_tab_needs()));
    a.on_toggle_lyrics_translate(|| dispatch(|c| c.toggle_lyrics_translate()));
    a.on_set_translate_lang(|l| dispatch(move |c| c.set_translate_lang(l.into())));
    a.on_toggle_sponsorblock(|| dispatch(|c| c.toggle_sponsorblock()));
    a.on_toggle_sb_category(|code| dispatch(move |c| c.toggle_sb_category(code.into())));
    a.on_toggle_night(|| dispatch(|c| c.toggle_night()));
    a.on_toggle_autoplay(|| dispatch(|c| c.toggle_autoplay()));
    a.on_toggle_loudness_norm(|| dispatch(|c| c.toggle_loudness_norm()));
    a.on_toggle_remember_session(|| dispatch(|c| c.toggle_remember_session()));
    a.on_toggle_restricted_mode(|| dispatch(|c| c.toggle_restricted_mode()));
    a.on_toggle_minimize_to_tray(|| dispatch(|c| c.toggle_minimize_to_tray()));
    a.on_toggle_start_maximized(|| dispatch(|c| c.toggle_start_maximized()));
    a.on_toggle_launch_at_startup(|| dispatch(|c| c.toggle_launch_at_startup()));
    a.on_save_sidebar_width(|w| dispatch(move |c| c.save_sidebar_width(w)));
    a.on_user_scrolled(crate::visualizer::notify_scroll);
    a.on_toggle_viz(|| dispatch(|c| c.toggle_viz()));
    a.on_set_viz_quality(|q| dispatch(move |c| c.set_viz_quality(q.into())));
    a.on_set_viz_intensity(|q| dispatch(move |c| c.set_viz_intensity(q.into())));
    a.on_set_audio_quality(|q| dispatch(move |c| c.set_audio_quality(q.into())));
    a.on_set_crossfade(|s| dispatch(move |c| c.set_crossfade(s)));
    a.on_toggle_eq(|| dispatch(|c| c.toggle_eq()));
    a.on_select_eq_preset(|p| dispatch(move |c| c.select_eq_preset(p.into())));
    a.on_set_eq_band(|i, db| dispatch(move |c| c.set_eq_band(i, db)));
    a.on_reset_eq(|| dispatch(|c| c.reset_eq()));
    a.on_set_sleep_timer(|m| dispatch(move |c| c.set_sleep_timer(m)));
    a.on_toggle_pause_search_history(|| dispatch(|c| c.toggle_pause_search_history()));
    a.on_clear_stream_cache(|| dispatch(|c| c.clear_stream_cache()));
    a.on_pick_download_dir(|| dispatch(|c| c.pick_download_dir()));
    a.on_reset_download_dir(|| dispatch(|c| c.set_download_dir(None)));
    a.on_open_download_dir(|| dispatch(|c| c.open_download_dir()));
    a.on_open_update_url(|| dispatch(|c| c.open_update_url()));
    a.on_copy_update_url(|| dispatch(|c| c.copy_update_url()));
    a.on_refresh_logs(|| dispatch(|c| c.refresh_logs()));
    a.on_copy_logs(|| dispatch(|c| c.copy_logs()));
    a.on_clear_logs(|| dispatch(|c| c.clear_logs()));
    a.on_copy_start_times(|| dispatch(|c| c.copy_start_times()));
    a.on_clear_start_times(|| dispatch(|c| c.clear_start_times()));
    a.on_sign_in_google(|| dispatch(|c| c.sign_in_google()));
    a.on_cancel_sign_in(|| dispatch(|c| c.cancel_sign_in()));
    a.on_sign_in_browser(|b| dispatch(move |c| c.sign_in(Some(b.to_string()), None)));
    a.on_sign_in_cookie(|k| dispatch(move |c| c.sign_in(None, Some(k.to_string()))));
    a.on_sign_out(|| dispatch(|c| c.sign_out()));
    a.on_relogin(|| dispatch(|c| c.relogin()));
    a.on_dismiss_session_expired(|| dispatch(|c| c.set_session_expired(false)));
    a.on_set_ui_lang(|code| dispatch(move |c| c.set_ui_lang(code.into())));
    a.on_set_theme_preset(|p| dispatch(move |c| c.set_theme_preset(p.into())));
    a.on_toggle_spectrum(|| dispatch(|c| c.toggle_spectrum()));
    a.on_set_playback_speed(|s| dispatch(move |c| c.set_playback_speed(s)));
    a.on_set_pitch(|p| dispatch(move |c| c.set_pitch(p)));
    a.on_set_reverb(|w| dispatch(move |c| c.set_reverb(w)));
    a.on_apply_fx_preset(|p| dispatch(move |c| c.apply_fx_preset(p.into())));
    a.on_toggle_skip_silence(|| dispatch(|c| c.toggle_skip_silence()));
    a.on_set_ab_a(|| dispatch(|c| c.set_ab_a()));
    a.on_set_ab_b(|| dispatch(|c| c.set_ab_b()));
    a.on_clear_ab_loop(|| dispatch(|c| c.clear_ab_loop()));
    a.on_adjust_lyric_offset(|d| dispatch(move |c| c.adjust_lyric_offset(d)));
    a.on_set_lyric_offset(|s| dispatch(move |c| c.set_lyric_offset(s.into())));
    a.on_toggle_mini_mode(|| dispatch(|c| c.toggle_mini_mode()));
    a.on_toggle_always_on_top(|| dispatch(|c| c.toggle_always_on_top()));
    a.on_set_page_filter(|q| dispatch(move |c| c.set_page_filter(q.into())));
    a.on_toggle_discord(|| dispatch(|c| c.toggle_discord()));
    a.on_toggle_global_hotkeys(|| dispatch(|c| c.toggle_global_hotkeys()));
    a.on_save_scrobble_settings(|lb_on, lb_tok, lb_srv, lfm_on, lfm_k, lfm_s, lfm_sess| {
        dispatch(move |c| {
            c.save_scrobble_settings(
                lb_on,
                lb_tok.into(),
                lb_srv.into(),
                lfm_on,
                lfm_k.into(),
                lfm_s.into(),
                lfm_sess.into(),
            )
        });
    });
    a.on_import_spotify_playlist(|url| dispatch(move |c| c.import_spotify_playlist(url.into())));

    dispatch(|c| c.start());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_session_is_recognised_and_counts_as_signed_out() {
        let msg = ytm_api::ApiError::SessionExpired.to_string();
        assert!(is_session_expired(&msg));
        assert!(is_not_authenticated(&msg));
        assert!(!is_session_expired(&ytm_api::ApiError::NotAuthenticated.to_string()));
    }

    #[test]
    fn translates_common_api_errors() {
        assert!(friendly_error("this action requires signing in").contains("giriş yap"));
        assert!(friendly_error("yt-dlp was not found; install it").contains("yt-dlp bulunamadı"));
        assert!(friendly_error("network error: connection reset").contains("Ağ hatası"));
        assert!(friendly_error("server returned HTTP 429").contains("Çok fazla istek"));
    }
}
