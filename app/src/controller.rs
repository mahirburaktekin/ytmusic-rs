//! UI-thread controller.
//!
//! Owns the play [`Queue`], turns UI callbacks into [`Request`]s and
//! [`PlayerCommand`]s, and applies [`Response`]s / [`PlayerEvent`]s (delivered
//! by the bridge thread through `invoke_from_event_loop`) to the Slint models.
//! It never blocks: all I/O happens behind the channels.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::Sender;
use slint::{ComponentHandle, Image, Model, ModelRc, SharedString, Timer, TimerMode, VecModel};
use ytm_core::{
    Envelope, LikeStatus, Lyrics, MoodChip, PlaybackState, PlayerCommand, PlayerEvent, Queue, RepeatMode, Request,
    RequestId, Response, SearchFilter, SearchResults, Shelf as CoreShelf, ShelfItem, StreamInfo, Thumbnail, Track,
};

use crate::convert::{card, clock, cover_index, duration_text, item_thumbs, kind_label, strings, track_row};
use crate::{thumbs, App, AppWindow, Theme, Banner, Card, PageHeader, Shelf as UiShelf, TrackRow};

// View ids (see App.view in ui/theme.slint)
const V_HOME: i32 = 0;
const V_SEARCH: i32 = 1;
const V_ALBUM: i32 = 2;
const V_ARTIST: i32 = 3;
const V_PLAYLIST: i32 = 4;
const V_LIST: i32 = 5;
const V_SHELVES: i32 = 6;
const V_GRID: i32 = 7;
const V_INFO: i32 = 8;

// Sources (see global Src in ui/theme.slint)
const S_HOME_RECENT: i32 = 0;
const S_SEARCH_SONGS: i32 = 1;
const S_SEARCH_VIDEOS: i32 = 2;
const S_PAGE_TRACKS: i32 = 3;
const S_QUEUE: i32 = 4;
const S_HOME_ARTISTS: i32 = 10;
const S_HOME_SHELVES: i32 = 11;
const S_SEARCH_TOP: i32 = 12;
const S_SEARCH_ALBUMS: i32 = 13;
const S_SEARCH_ARTISTS: i32 = 14;
const S_SEARCH_PLAYLISTS: i32 = 15;
const S_PAGE_SECTIONS: i32 = 16;
const S_GRID: i32 = 17;
const S_SHELVES: i32 = 18;
const S_RELATED: i32 = 19;
const S_BANNER: i32 = 20;

const WAVE_BARS: usize = 56;
const HOME_RECENT_ROWS: usize = 5;
// Display sizes (logical px) thumbnails are decoded at.
const PX_ROW: u32 = 44;
const PX_CARD: u32 = 180;
const PX_NOW: u32 = 240;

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

#[derive(Clone, Debug, PartialEq)]
enum Lib {
    Songs,
    Albums,
    Artists,
    History,
    Liked,
    Playlists,
}

#[derive(Clone, Debug)]
enum Route {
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
}

#[derive(Debug)]
enum Watch {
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
enum Pending {
    Home,
    BannerDetails,
    HomeRecent,
    Account,
    SignIn,
    SignOut,
    Search(u64),
    Suggest(u64),
    /// Data for the current view (checked against the view generation).
    View(u64),
    More(u64),
    Stream(String),
    Watch(Watch),
    Lyrics(String),
    Related(String),
    PlayTracks { shuffle: bool },
    Silent,
}

enum MenuAction {
    PlayNext(Track),
    AddToQueue(Track),
    Radio(Track),
    Like(Track),
    GoArtist(String),
    GoAlbum(String),
    QueuePlay(usize),
    QueueMoveNext(usize),
    QueueRemove(usize),
}

#[derive(Default)]
struct HomeData {
    loaded: bool,
    banner: Option<ShelfItem>,
    artists: Vec<ShelfItem>,
    shelves: Vec<CoreShelf>,
    chips: Vec<MoodChip>,
    recent: Vec<Track>,
}

#[derive(Default)]
struct PageData {
    tracks: Vec<Track>,
    sections: Vec<CoreShelf>,
    /// play-all playlist ids (album audio playlist, artist shuffle / radio)
    shuffle_id: Option<String>,
    radio_id: Option<String>,
    playlist_id: Option<String>,
    continuation: Option<String>,
    loading_more: bool,
}

#[derive(Default, Clone)]
struct WatchMeta {
    lyrics: Option<String>,
    related: Option<String>,
}

pub struct Controller {
    ui: slint::Weak<AppWindow>,
    req_tx: Sender<Envelope<Request>>,
    player_tx: Sender<PlayerCommand>,
    next_id: RequestId,
    pending: HashMap<RequestId, Pending>,

    // navigation
    gen: u64,
    route: Route,
    label: String,
    history: Vec<(Route, String)>,

    // data behind the UI models (index -> item)
    home: HomeData,
    search: SearchResults,
    search_gen: u64,
    query: String,
    filter: SearchFilter,
    search_history: Vec<String>,
    page: PageData,
    grid: Vec<ShelfItem>,
    grid_chips: Vec<MoodChip>,
    shelves: Vec<CoreShelf>,
    related: Vec<ShelfItem>,
    row_models: HashMap<i32, (Rc<VecModel<TrackRow>>, Vec<Track>)>,

    // playback
    queue: Queue,
    current: Option<Track>,
    streams: HashMap<String, StreamInfo>,
    stream_inflight: HashSet<String>,
    want_play: Option<String>,
    preloaded: Option<String>,
    radio_inflight: bool,
    advance_after_extend: bool,
    autoplay: bool,
    playing: bool,
    position: Duration,
    duration: Option<Duration>,
    volume: f32,
    muted: bool,
    watch_meta: HashMap<String, WatchMeta>,
    meta_inflight: HashSet<String>,
    lyrics_for: Option<String>,
    synced: Vec<u32>,
    related_for: Option<String>,
    liked: HashMap<String, LikeStatus>,
    // last values pushed to the UI (avoid redundant property writes)
    last_secs: u64,
    last_bars: i32,
    last_line: i32,

    menu: Vec<MenuAction>,
    cover_rgb: Option<[f32; 3]>,
    suggest_timer: Timer,
    toast_timer: Timer,
}

impl Controller {
    fn new(ui: &AppWindow, req_tx: Sender<Envelope<Request>>, player_tx: Sender<PlayerCommand>) -> Self {
        Controller {
            ui: ui.as_weak(),
            req_tx,
            player_tx,
            next_id: 1,
            pending: HashMap::new(),
            gen: 0,
            route: Route::Home,
            label: "Senin için".into(),
            history: Vec::new(),
            home: HomeData::default(),
            search: SearchResults::default(),
            search_gen: 0,
            query: String::new(),
            filter: SearchFilter::All,
            search_history: Vec::new(),
            page: PageData::default(),
            grid: Vec::new(),
            grid_chips: Vec::new(),
            shelves: Vec::new(),
            related: Vec::new(),
            row_models: HashMap::new(),
            queue: Queue::new(),
            current: None,
            streams: HashMap::new(),
            stream_inflight: HashSet::new(),
            want_play: None,
            preloaded: None,
            radio_inflight: false,
            advance_after_extend: false,
            autoplay: true,
            playing: false,
            position: Duration::ZERO,
            duration: None,
            volume: 0.8,
            muted: false,
            watch_meta: HashMap::new(),
            meta_inflight: HashSet::new(),
            lyrics_for: None,
            synced: Vec::new(),
            related_for: None,
            liked: HashMap::new(),
            last_secs: u64::MAX,
            last_bars: -1,
            last_line: -2,
            menu: Vec::new(),
            cover_rgb: None,
            suggest_timer: Timer::default(),
            toast_timer: Timer::default(),
        }
    }

    // ------------------------------------------------------------ plumbing

    fn send(&mut self, body: Request, pending: Pending) {
        let id = self.next_id;
        self.next_id += 1;
        self.pending.insert(id, pending);
        if self.req_tx.send(Envelope { id, body }).is_err() {
            self.pending.remove(&id);
            self.toast("Arka uç bağlantısı yok");
        }
    }

    fn player(&self, cmd: PlayerCommand) {
        let _ = self.player_tx.send(cmd);
    }

    fn with_app(&self, f: impl FnOnce(&App)) {
        if let Some(ui) = self.ui.upgrade() {
            f(&ui.global::<App>());
        }
    }

    fn toast(&mut self, text: &str) {
        self.with_app(|a| a.set_toast(text.into()));
        let ui = self.ui.clone();
        self.toast_timer.start(TimerMode::SingleShot, Duration::from_millis(2600), move || {
            if let Some(ui) = ui.upgrade() {
                ui.global::<App>().set_toast(SharedString::new());
            }
        });
    }

    fn start(&mut self) {
        if let Some(ui) = self.ui.upgrade() {
            ui.global::<Theme>().set_night(crate::config::load_night());
        }
        self.apply_tint();
        self.with_app(|a| {
            a.set_volume(0.8);
            a.set_wave(ModelRc::new(VecModel::from(placeholder_wave(""))));
            a.set_lyrics_note("Sözler için bir şarkı çalın.".into());
        });
        self.player(PlayerCommand::SetVolume(self.volume));
        self.send(Request::Home { continuation: None }, Pending::Home);
        self.send(Request::History, Pending::HomeRecent);
        self.send(Request::Account, Pending::Account);
        self.show_route();
    }

    // ------------------------------------------------------------ models

    fn track_model(&mut self, src: i32, tracks: &[Track]) -> ModelRc<TrackRow> {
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

    fn card_model(items: &[ShelfItem]) -> ModelRc<Card> {
        let m = Rc::new(VecModel::from(items.iter().map(card).collect::<Vec<_>>()));
        for (i, it) in items.iter().enumerate() {
            if !item_thumbs(it).is_empty() {
                thumbs::load_row(&m, i, item_thumbs(it), PX_CARD);
            }
        }
        ModelRc::from(m)
    }

    fn shelf_model(shelves: &[CoreShelf]) -> ModelRc<UiShelf> {
        let v: Vec<UiShelf> = shelves
            .iter()
            .map(|s| UiShelf { title: s.title.as_str().into(), items: Self::card_model(&s.items) })
            .collect();
        ModelRc::new(VecModel::from(v))
    }

    /// Load a single image (header, banner, now playing) and hand it to `set`
    /// if `still_valid` holds when it arrives.
    fn single_image(&self, thumbs_: &[Thumbnail], px: u32, set: impl Fn(&AppWindow, Image) + 'static) {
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

    // ------------------------------------------------------------ navigation

    fn section(route: &Route) -> (i32, &'static str) {
        match route {
            Route::Home | Route::Explore | Route::Search => (0, "Göz at"),
            Route::Library(Lib::Songs) => (1, "Kitaplık"),
            Route::Library(Lib::Albums) => (2, "Kitaplık"),
            Route::Library(Lib::Artists) => (3, "Kitaplık"),
            Route::Moods => (4, "Kitaplık"),
            Route::Library(Lib::History) => (5, "Müziğim"),
            Route::Library(Lib::Liked) => (6, "Müziğim"),
            Route::Library(Lib::Playlists) => (7, "Müziğim"),
            Route::Local => (8, "Müziğim"),
            _ => (-1, ""),
        }
    }

    fn go(&mut self, route: Route, push: bool) {
        if push {
            let same = matches!((&self.route, &route), (Route::Search, Route::Search));
            if !same {
                self.history.push((self.route.clone(), self.label.clone()));
                if self.history.len() > 40 {
                    self.history.remove(0);
                }
            }
        }
        self.route = route;
        self.show_route();
    }

    fn set_label(&mut self, label: &str) {
        self.label = label.to_string();
        let parent = self
            .history
            .last()
            .map(|(_, l)| l.clone())
            .unwrap_or_else(|| Self::section(&self.route).1.to_string());
        self.with_app(|a| {
            a.set_crumb_parent(parent.into());
            a.set_crumb_current(label.into());
        });
    }

    fn show_route(&mut self) {
        self.gen += 1;
        let gen = self.gen;
        let (nav, _) = Self::section(&self.route);
        let route = self.route.clone();
        self.with_app(|a| {
            if nav >= 0 {
                a.set_nav(nav);
            }
            a.set_loading(false);
        });
        let view = |c: &mut Controller, v: i32| c.with_app(|a| a.set_view(v));
        let loading = |c: &mut Controller| c.with_app(|a| a.set_loading(true));
        match route {
            Route::Home => {
                self.with_app(|a| a.set_tab(0));
                view(self, V_HOME);
                self.set_label("Yeni çıkanlar");
                if !self.home.loaded {
                    loading(self);
                }
            }
            Route::Explore => {
                self.with_app(|a| {
                    a.set_tab(1);
                    a.set_list_title("Akış".into());
                    a.set_list_subtitle("Keşfet, yeni çıkanlar ve listeler".into());
                    a.set_shelves(ModelRc::default());
                });
                self.shelves.clear();
                view(self, V_SHELVES);
                self.set_label("Akış");
                loading(self);
                self.send(Request::Explore, Pending::View(gen));
                self.send(Request::NewReleases, Pending::View(gen));
                self.send(Request::Charts { country: None }, Pending::View(gen));
            }
            Route::Search => {
                view(self, V_SEARCH);
                self.set_label("Arama");
            }
            Route::Album(id) => {
                self.clear_page("Albüm");
                view(self, V_ALBUM);
                self.set_label("Albüm");
                loading(self);
                self.send(Request::Album { browse_id: id }, Pending::View(gen));
            }
            Route::Playlist(id) => {
                self.clear_page("Çalma listesi");
                view(self, V_PLAYLIST);
                self.set_label("Çalma listesi");
                loading(self);
                self.page.playlist_id = Some(id.clone());
                self.send(Request::Playlist { id, continuation: None }, Pending::View(gen));
            }
            Route::Artist(id) => {
                self.clear_page("Sanatçı");
                view(self, V_ARTIST);
                self.set_label("Sanatçı");
                loading(self);
                self.send(Request::Artist { browse_id: id }, Pending::View(gen));
            }
            Route::Library(lib) => {
                let (title, req, v) = match lib {
                    Lib::Songs => ("Şarkılar", Request::LibrarySongs, V_LIST),
                    Lib::History => ("Son çalınanlar", Request::History, V_LIST),
                    Lib::Liked => ("Favori şarkılar", Request::LikedSongs, V_LIST),
                    Lib::Albums => ("Albümler", Request::LibraryAlbums, V_GRID),
                    Lib::Artists => ("Sanatçılar", Request::LibraryArtists, V_GRID),
                    Lib::Playlists => ("Çalma listeleri", Request::LibraryPlaylists, V_GRID),
                };
                self.clear_page("");
                self.clear_grid(title);
                view(self, v);
                self.set_label(title);
                loading(self);
                self.send(req, Pending::View(gen));
            }
            Route::Moods => {
                self.clear_grid("Radyo");
                self.with_app(|a| a.set_list_subtitle("Ruh haline ve türe göre istasyonlar".into()));
                view(self, V_GRID);
                self.set_label("Radyo");
                loading(self);
                self.send(Request::MoodCategories, Pending::View(gen));
            }
            Route::Items { title, items } => {
                self.clear_grid(&title);
                self.grid = items;
                let m = Self::card_model(&self.grid);
                self.with_app(|a| {
                    a.set_grid(m);
                    a.set_list_subtitle(SharedString::new());
                });
                view(self, V_GRID);
                self.set_label(&title);
            }
            Route::Local => {
                self.with_app(|a| {
                    a.set_list_title("Yerel dosyalar".into());
                    a.set_empty_text(
                        "Bilgisayarındaki müzik dosyaları burada listelenecek.\nBu özellik henüz hazır değil."
                            .into(),
                    );
                });
                view(self, V_INFO);
                self.set_label("Yerel dosyalar");
            }
        }
    }

    fn clear_page(&mut self, kicker: &str) {
        self.page = PageData::default();
        let empty = self.track_model(S_PAGE_TRACKS, &[]);
        self.with_app(|a| {
            a.set_page(PageHeader { kicker: kicker.to_uppercase().into(), cover: 8, ..Default::default() });
            a.set_page_tracks(empty);
            a.set_page_sections(ModelRc::default());
        });
    }

    fn clear_grid(&mut self, title: &str) {
        self.grid.clear();
        self.grid_chips.clear();
        self.with_app(|a| {
            a.set_list_title(title.into());
            a.set_list_subtitle(SharedString::new());
            a.set_grid(ModelRc::default());
            a.set_grid_chips(ModelRc::default());
            a.set_grid_chip(-1);
        });
    }

    fn navigate(&mut self, i: i32) {
        let route = match i {
            0 => Route::Home,
            1 => Route::Library(Lib::Songs),
            2 => Route::Library(Lib::Albums),
            3 => Route::Library(Lib::Artists),
            4 => Route::Moods,
            5 => Route::Library(Lib::History),
            6 => Route::Library(Lib::Liked),
            7 => Route::Library(Lib::Playlists),
            _ => Route::Local,
        };
        // sidebar entries start a fresh trail
        self.history.clear();
        self.go(route, false);
    }

    fn select_tab(&mut self, i: i32) {
        match i {
            0 => {
                self.history.clear();
                self.go(Route::Home, false)
            }
            1 => {
                self.history.clear();
                self.go(Route::Explore, false)
            }
            _ => {
                // "Karışık çal": shuffle-play the liked songs
                self.toast("Favori şarkıların karışık çalınıyor");
                self.send(Request::LikedSongs, Pending::PlayTracks { shuffle: true });
            }
        }
    }

    fn back(&mut self) {
        match self.history.pop() {
            Some((route, _)) => {
                self.route = route;
                self.show_route();
            }
            None => {
                if !matches!(self.route, Route::Home) {
                    self.go(Route::Home, false);
                }
            }
        }
    }

    fn open_search(&mut self) {
        if !matches!(self.route, Route::Search) {
            self.go(Route::Search, true);
        }
        self.with_app(|a| a.set_focus_search_tick(a.get_focus_search_tick() + 1));
    }

    fn open_item(&mut self, item: ShelfItem) {
        match item {
            ShelfItem::Track(t) => self.play_single(t),
            ShelfItem::Album(a) => self.go(Route::Album(a.browse_id), true),
            ShelfItem::Playlist(p) => self.go(Route::Playlist(p.id), true),
            ShelfItem::Artist(a) => self.go(Route::Artist(a.browse_id), true),
        }
    }

    fn item_at(&self, src: i32, row: i32, idx: i32) -> Option<ShelfItem> {
        let (row, idx) = (row.max(0) as usize, idx.max(0) as usize);
        match src {
            S_BANNER => self.home.banner.clone(),
            S_HOME_ARTISTS => self.home.artists.get(idx).cloned(),
            S_HOME_SHELVES => self.home.shelves.get(row)?.items.get(idx).cloned(),
            S_SEARCH_TOP => self.search.top_result.clone(),
            S_SEARCH_ALBUMS => self.search.albums.get(idx).cloned().map(ShelfItem::Album),
            S_SEARCH_ARTISTS => self.search.artists.get(idx).cloned().map(ShelfItem::Artist),
            S_SEARCH_PLAYLISTS => self.search.playlists.get(idx).cloned().map(ShelfItem::Playlist),
            S_PAGE_SECTIONS => self.page.sections.get(row)?.items.get(idx).cloned(),
            S_GRID => self.grid.get(idx).cloned(),
            S_SHELVES => self.shelves.get(row)?.items.get(idx).cloned(),
            S_RELATED => self.related.get(idx).cloned(),
            _ => None,
        }
    }

    fn open_card(&mut self, src: i32, row: i32, idx: i32) {
        // mood chips grid: a card is a mood playlist
        if let Some(item) = self.item_at(src, row, idx) {
            self.open_item(item);
        }
    }

    fn see_all(&mut self, src: i32, row: i32) {
        let (title, items) = match src {
            S_HOME_ARTISTS => ("Popüler sanatçılar".to_string(), self.home.artists.clone()),
            S_HOME_SHELVES => match self.home.shelves.get(row as usize) {
                Some(s) => (s.title.clone(), s.items.clone()),
                None => return,
            },
            S_PAGE_SECTIONS => match self.page.sections.get(row as usize) {
                Some(s) => (s.title.clone(), s.items.clone()),
                None => return,
            },
            S_SHELVES => match self.shelves.get(row as usize) {
                Some(s) => (s.title.clone(), s.items.clone()),
                None => return,
            },
            _ => return,
        };
        self.go(Route::Items { title, items }, true);
    }

    // ------------------------------------------------------------ search

    fn search_edited(&mut self, text: String) {
        self.query = text.clone();
        if text.trim().is_empty() {
            self.suggest_timer.stop();
            self.search_gen += 1;
            self.with_app(|a| a.set_suggestions(ModelRc::default()));
            return;
        }
        // debounce suggestions
        self.suggest_timer.start(TimerMode::SingleShot, Duration::from_millis(160), move || {
            let text = text.clone();
            dispatch(move |c| {
                c.search_gen += 1;
                let g = c.search_gen;
                c.send(Request::SearchSuggestions { query: text }, Pending::Suggest(g));
            })
        });
    }

    fn search_submit(&mut self, text: String) {
        let q = text.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.suggest_timer.stop();
        self.query = q.clone();
        self.search_history.retain(|h| h != &q);
        self.search_history.insert(0, q.clone());
        self.search_history.truncate(8);
        let hist = strings(self.search_history.iter().map(String::as_str));
        self.with_app(|a| {
            a.set_search_history(hist);
            a.set_suggestions(ModelRc::default());
            a.set_loading(true);
        });
        if !matches!(self.route, Route::Search) {
            self.go(Route::Search, true);
        }
        self.search_gen += 1;
        let g = self.search_gen;
        self.send(Request::Search { query: q, filter: self.filter }, Pending::Search(g));
    }

    fn select_filter(&mut self, i: i32) {
        self.filter = match i {
            1 => SearchFilter::Songs,
            2 => SearchFilter::Videos,
            3 => SearchFilter::Albums,
            4 => SearchFilter::Artists,
            5 => SearchFilter::Playlists,
            6 => SearchFilter::CommunityPlaylists,
            7 => SearchFilter::Podcasts,
            _ => SearchFilter::All,
        };
        self.with_app(|a| a.set_search_filter(i));
        if !self.query.trim().is_empty() {
            let q = self.query.clone();
            self.search_submit(q);
        }
    }

    fn apply_search(&mut self, r: SearchResults) {
        // The first song is the likely pick: resolve its audio url now, so
        // it starts right away instead of waiting seconds for yt-dlp.
        if let Some(first) = r.songs.first() {
            if self.valid_stream(&first.video_id).is_none() {
                let id = first.video_id.clone();
                self.request_stream(&id);
            }
        }
        let songs = self.track_model(S_SEARCH_SONGS, &r.songs);
        let videos = self.track_model(S_SEARCH_VIDEOS, &r.videos);
        let albums: Vec<ShelfItem> = r.albums.iter().cloned().map(ShelfItem::Album).collect();
        let artists: Vec<ShelfItem> = r.artists.iter().cloned().map(ShelfItem::Artist).collect();
        let playlists: Vec<ShelfItem> = r.playlists.iter().cloned().map(ShelfItem::Playlist).collect();
        let (albums, artists, playlists) =
            (Self::card_model(&albums), Self::card_model(&artists), Self::card_model(&playlists));
        let top = r.top_result.as_ref().map(card);
        if let Some(t) = &r.top_result {
            if !item_thumbs(t).is_empty() {
                self.single_image(item_thumbs(t), 200, |ui, img| {
                    let a = ui.global::<App>();
                    let mut c = a.get_search_top();
                    c.art = img;
                    c.has_art = true;
                    a.set_search_top(c);
                });
            }
        }
        self.with_app(|a| {
            a.set_has_top(top.is_some());
            a.set_search_top(top.unwrap_or_default());
            a.set_search_songs(songs);
            a.set_search_videos(videos);
            a.set_search_albums(albums);
            a.set_search_artists(artists);
            a.set_search_playlists(playlists);
            a.set_has_results(true);
            a.set_loading(false);
        });
        self.search = r;
    }

    // ------------------------------------------------------------ responses

    pub fn on_response(&mut self, env: Envelope<Response>) {
        let Some(pending) = self.pending.remove(&env.id) else { return };
        let resp = env.body;
        if let Response::Error { message } = &resp {
            log::warn!("request failed ({pending:?}): {message}");
            match pending {
                Pending::Stream(v) => {
                    self.stream_inflight.remove(&v);
                    if self.want_play.as_deref() == Some(v.as_str()) {
                        self.want_play = None;
                        self.with_app(|a| a.set_buffering(false));
                        self.toast("Şarkı çalınamadı, sonrakine geçiliyor");
                        self.next();
                    }
                }
                Pending::Watch(Watch::Extend(_)) | Pending::Watch(Watch::Radio(_)) => self.radio_inflight = false,
                Pending::Watch(Watch::Meta(v)) => {
                    self.meta_inflight.remove(&v);
                }
                Pending::SignIn => {
                    let msg = friendly_signin_error(message);
                    self.with_app(|a| {
                        a.set_signin_busy(false);
                        a.set_signin_status(msg.into());
                    });
                }
                Pending::HomeRecent | Pending::Account | Pending::BannerDetails | Pending::Silent | Pending::SignOut => {}
                Pending::Suggest(_) => {}
                _ => {
                    self.with_app(|a| a.set_loading(false));
                    self.toast(message);
                }
            }
            return;
        }
        match (pending, resp) {
            (Pending::Home, Response::Home(feed)) => self.apply_home(feed, true),
            (Pending::View(g), Response::Home(feed)) if g == self.gen => self.apply_home(feed, false),
            (Pending::BannerDetails, Response::Playlist(p)) => {
                let mut b = self.with_banner();
                if let Some(d) = &p.description {
                    b.description = d.as_str().into();
                }
                let mut meta = Vec::new();
                if let Some(n) = p.track_count {
                    meta.push(format!("{n} şarkı"));
                }
                if let Some(d) = &p.duration_text {
                    meta.push(d.clone());
                }
                if !meta.is_empty() {
                    b.meta = meta.join(", ").into();
                }
                self.with_app(|a| a.set_banner(b));
            }
            (Pending::HomeRecent, Response::Tracks(t)) => {
                self.home.recent = t.into_iter().take(HOME_RECENT_ROWS).collect();
                let recent = self.home.recent.clone();
                let m = self.track_model(S_HOME_RECENT, &recent);
                self.with_app(|a| a.set_home_recent(m));
            }
            (Pending::SignIn, Response::SignedIn { account, cookie }) => {
                crate::config::save_cookie(Some(&cookie));
                self.with_app(|a| {
                    a.set_signin_busy(false);
                    a.set_signin_status("Giriş yapıldı".into());
                });
                if let Some(acc) = account {
                    self.apply_account(&acc);
                }
                self.refresh_after_auth();
            }
            (Pending::SignOut, _) => {
                crate::config::save_cookie(None);
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_has_avatar(false);
                }
                self.with_app(|a| {
                    a.set_signed_in(false);
                    a.set_account_name(SharedString::new());
                    a.set_signin_status("Çıkış yapıldı".into());
                });
                self.refresh_after_auth();
            }
            (Pending::Account, Response::Account(Some(acc))) => {
                self.apply_account(&acc);
                self.single_image(&acc.thumbnails, 38, |ui, img| {
                    ui.set_avatar(img);
                    ui.set_has_avatar(true);
                });
            }
            (Pending::Search(g), Response::Search(r)) if g == self.search_gen => self.apply_search(r),
            (Pending::Suggest(g), Response::SearchSuggestions(s)) if g == self.search_gen => {
                let m = strings(s.iter().map(String::as_str));
                self.with_app(|a| a.set_suggestions(m));
            }
            (Pending::View(g), resp) if g == self.gen => self.apply_view(resp),
            (Pending::More(g), Response::Playlist(p)) if g == self.gen => {
                self.page.loading_more = false;
                self.page.continuation = p.continuation;
                self.page.tracks.extend(p.tracks);
                let tracks = self.page.tracks.clone();
                if let Some((m, data)) = self.row_models.get_mut(&S_PAGE_TRACKS) {
                    for t in &tracks[data.len()..] {
                        m.push(track_row(t));
                    }
                    *data = tracks;
                }
            }
            (Pending::Stream(v), Response::Stream { video_id, info }) => {
                self.stream_inflight.remove(&v);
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
                    self.related = shelves.into_iter().flat_map(|s| s.items).collect();
                    let m = Self::card_model(&self.related);
                    self.with_app(|a| a.set_related(m));
                }
            }
            (Pending::PlayTracks { shuffle }, Response::Tracks(t)) => self.play_list(t, 0, shuffle),
            (Pending::PlayTracks { shuffle }, Response::Playlist(p)) => self.play_list(p.tracks, 0, shuffle),
            (p, r) => log::debug!("ignored response {p:?}: {}", resp_name(&r)),
        }
    }

    fn with_banner(&self) -> Banner {
        self.ui.upgrade().map(|ui| ui.global::<App>().get_banner()).unwrap_or_default()
    }

    fn apply_home(&mut self, feed: ytm_core::HomeFeed, first: bool) {
        let mut shelves = feed.shelves;
        // banner: first playlist / album of the feed
        let banner = shelves
            .iter()
            .flat_map(|s| s.items.iter())
            .find(|i| matches!(i, ShelfItem::Playlist(_) | ShelfItem::Album(_)))
            .cloned();
        // artists row: the first shelf made of artists
        let artists = shelves
            .iter()
            .position(|s| !s.items.is_empty() && s.items.iter().all(|i| matches!(i, ShelfItem::Artist(_))))
            .map(|i| shelves.remove(i).items)
            .unwrap_or_default();
        if first || self.home.banner.is_none() {
            self.set_banner(banner.clone());
            self.home.banner = banner;
        }
        if first || !artists.is_empty() {
            let m = Self::card_model(&artists);
            self.home.artists = artists;
            self.with_app(|a| a.set_home_artists(m));
        }
        if first {
            self.home.chips = feed.chips;
            let chips = strings(self.home.chips.iter().map(|c| c.title.as_str()));
            self.with_app(|a| a.set_home_chips(chips));
        }
        let m = Self::shelf_model(&shelves);
        self.home.shelves = shelves;
        self.home.loaded = true;
        self.with_app(|a| {
            a.set_home_shelves(m);
            a.set_loading(false);
        });
    }

    fn set_banner(&mut self, item: Option<ShelfItem>) {
        let Some(item) = item else {
            self.with_app(|a| a.set_banner(Banner::default()));
            return;
        };
        let mut b = Banner { visible: true, cover: 8, ..Default::default() };
        match &item {
            ShelfItem::Playlist(p) => {
                b.kicker = "SEÇİLMİŞ LİSTE".into();
                b.title = p.title.to_uppercase().into();
                b.strong = p.subtitle.clone().unwrap_or_default().into();
                self.send(Request::Playlist { id: p.id.clone(), continuation: None }, Pending::BannerDetails);
            }
            ShelfItem::Album(a) => {
                b.kicker = kind_label(a.kind).to_uppercase().into();
                b.title = a.title.to_uppercase().into();
                b.strong = a.artists.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ").into();
                b.meta = a.year.clone().unwrap_or_default().into();
            }
            _ => {}
        }
        self.with_app(|a| a.set_banner(b));
        if !item_thumbs(&item).is_empty() {
            self.single_image(item_thumbs(&item), 300, |ui, img| {
                let a = ui.global::<App>();
                let mut b = a.get_banner();
                b.art = img;
                b.has_art = true;
                a.set_banner(b);
            });
        }
    }

    fn page_header(&self, h: PageHeader, thumbs_: &[Thumbnail]) {
        self.with_app(|a| a.set_page(h));
        if !thumbs_.is_empty() {
            self.single_image(thumbs_, 180, |ui, img| {
                let a = ui.global::<App>();
                let mut p = a.get_page();
                p.art = img;
                p.has_art = true;
                a.set_page(p);
            });
        }
    }

    fn apply_view(&mut self, resp: Response) {
        self.with_app(|a| a.set_loading(false));
        match resp {
            Response::Album(al) => {
                let artists = al.artists.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ");
                let mut meta = Vec::new();
                if let Some(n) = al.track_count {
                    meta.push(format!("{n} şarkı"));
                }
                if let Some(d) = &al.duration_text {
                    meta.push(d.clone());
                }
                let subtitle = match &al.year {
                    Some(y) => format!("{artists} · {y}"),
                    None => artists,
                };
                self.page_header(
                    PageHeader {
                        kicker: kind_label(al.kind).to_uppercase().into(),
                        title: al.title.as_str().into(),
                        subtitle: subtitle.into(),
                        meta: meta.join(", ").into(),
                        description: al.description.clone().unwrap_or_default().into(),
                        cover: cover_index(&al.browse_id),
                        extra: "Sıraya ekle".into(),
                        ..Default::default()
                    },
                    &al.thumbnails,
                );
                self.set_label(&al.title);
                self.page.shuffle_id = al.audio_playlist_id.clone();
                let m = self.track_model(S_PAGE_TRACKS, &al.tracks);
                self.page.tracks = al.tracks;
                self.with_app(|a| a.set_page_tracks(m));
            }
            Response::Playlist(p) => {
                let mut meta = Vec::new();
                if let Some(n) = p.track_count {
                    meta.push(format!("{n} şarkı"));
                }
                if let Some(d) = &p.duration_text {
                    meta.push(d.clone());
                }
                self.page_header(
                    PageHeader {
                        kicker: "ÇALMA LİSTESİ".into(),
                        title: p.title.as_str().into(),
                        subtitle: p.author.clone().unwrap_or_default().into(),
                        meta: meta.join(", ").into(),
                        description: p.description.clone().unwrap_or_default().into(),
                        cover: cover_index(&p.id),
                        extra: "Sıraya ekle".into(),
                        ..Default::default()
                    },
                    &p.thumbnails,
                );
                self.set_label(&p.title);
                self.page.playlist_id = Some(p.id.clone());
                self.page.continuation = p.continuation;
                let m = self.track_model(S_PAGE_TRACKS, &p.tracks);
                self.page.tracks = p.tracks;
                self.with_app(|a| a.set_page_tracks(m));
            }
            Response::Artist(ar) => {
                self.page_header(
                    PageHeader {
                        kicker: "SANATÇI".into(),
                        title: ar.name.as_str().into(),
                        subtitle: ar.subscribers.clone().map(|s| format!("{s} abone")).unwrap_or_default().into(),
                        description: ar.description.clone().unwrap_or_default().into(),
                        cover: cover_index(&ar.browse_id),
                        round: true,
                        extra: if ar.radio_playlist_id.is_some() { "Radyo".into() } else { SharedString::new() },
                        ..Default::default()
                    },
                    &ar.thumbnails,
                );
                self.set_label(&ar.name);
                self.page.shuffle_id = ar.shuffle_playlist_id.clone();
                self.page.radio_id = ar.radio_playlist_id.clone();
                let top: Vec<Track> = ar.top_songs.iter().take(5).cloned().collect();
                let m = self.track_model(S_PAGE_TRACKS, &top);
                self.page.tracks = top;
                let mut sections = Vec::new();
                let mk = |title: &str, items: Vec<ShelfItem>| CoreShelf {
                    title: title.into(),
                    subtitle: None,
                    more_browse_id: None,
                    items,
                };
                if !ar.albums.is_empty() {
                    sections.push(mk("Albümler", ar.albums.into_iter().map(ShelfItem::Album).collect()));
                }
                if !ar.singles.is_empty() {
                    sections.push(mk("Single'lar", ar.singles.into_iter().map(ShelfItem::Album).collect()));
                }
                if !ar.videos.is_empty() {
                    sections.push(mk("Videolar", ar.videos.into_iter().map(ShelfItem::Track).collect()));
                }
                if !ar.related.is_empty() {
                    sections.push(mk("Benzer sanatçılar", ar.related.into_iter().map(ShelfItem::Artist).collect()));
                }
                let s = Self::shelf_model(&sections);
                self.page.sections = sections;
                self.with_app(|a| {
                    a.set_page_tracks(m);
                    a.set_page_sections(s);
                });
            }
            Response::Tracks(t) => {
                let m = self.track_model(S_PAGE_TRACKS, &t);
                let total: u32 = t.iter().filter_map(|x| x.duration_secs).sum();
                let sub = format!("{} şarkı · {} dk", t.len(), total / 60);
                self.page.tracks = t;
                self.with_app(|a| {
                    a.set_page_tracks(m);
                    a.set_list_subtitle(sub.into());
                });
            }
            Response::Albums(v) => self.set_grid(v.into_iter().map(ShelfItem::Album).collect()),
            Response::Artists(v) => self.set_grid(v.into_iter().map(ShelfItem::Artist).collect()),
            Response::Playlists(v) => self.set_grid(v.into_iter().map(ShelfItem::Playlist).collect()),
            Response::MoodCategories(cats) => {
                self.grid_chips = cats.into_iter().flat_map(|(_, chips)| chips).collect();
                let chips = strings(self.grid_chips.iter().map(|c| c.title.as_str()));
                self.with_app(|a| a.set_grid_chips(chips));
                if !self.grid_chips.is_empty() {
                    self.select_grid_chip(0);
                }
            }
            Response::Shelves(s) => {
                // Akış collects several shelf responses
                self.shelves.extend(s);
                let m = Self::shelf_model(&self.shelves);
                self.with_app(|a| a.set_shelves(m));
            }
            other => log::debug!("unexpected view response {}", resp_name(&other)),
        }
    }

    fn set_grid(&mut self, items: Vec<ShelfItem>) {
        let m = Self::card_model(&items);
        let n = items.len();
        self.grid = items;
        self.with_app(|a| {
            a.set_grid(m);
            if a.get_grid_chips().row_count() == 0 {
                a.set_list_subtitle(format!("{n} öğe").into());
            }
        });
    }

    fn select_grid_chip(&mut self, i: i32) {
        let Some(chip) = self.grid_chips.get(i as usize).cloned() else { return };
        self.with_app(|a| {
            a.set_grid_chip(i);
            a.set_list_subtitle(format!("{} istasyonları", chip.title).into());
        });
        let g = self.gen;
        self.send(Request::MoodPlaylists { params: chip.params }, Pending::View(g));
    }

    fn select_home_chip(&mut self, i: i32) {
        let current = self.ui.upgrade().map(|u| u.global::<App>().get_home_chip()).unwrap_or(-1);
        let i = if current == i { -1 } else { i };
        self.with_app(|a| {
            a.set_home_chip(i);
            a.set_loading(true);
        });
        let g = self.gen;
        match self.home.chips.get(i.max(0) as usize).cloned() {
            Some(chip) if i >= 0 => self.send(Request::HomeChip { params: chip.params }, Pending::View(g)),
            _ => self.send(Request::Home { continuation: None }, Pending::View(g)),
        }
    }

    fn load_more(&mut self) {
        if !matches!(self.route, Route::Playlist(_)) || self.page.loading_more {
            return;
        }
        let (Some(id), Some(cont)) = (self.page.playlist_id.clone(), self.page.continuation.clone()) else {
            return;
        };
        self.page.loading_more = true;
        let g = self.gen;
        self.send(Request::Playlist { id, continuation: Some(cont) }, Pending::More(g));
    }

    // ------------------------------------------------------------ playback

    fn current_id(&self) -> Option<&str> {
        self.current.as_ref().map(|t| t.video_id.as_str())
    }

    fn valid_stream(&self, video_id: &str) -> Option<StreamInfo> {
        let info = self.streams.get(video_id)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        match info.expires_at {
            Some(exp) if exp <= now + 60 => None,
            _ => Some(info.clone()),
        }
    }

    fn request_stream(&mut self, video_id: &str) {
        if self.stream_inflight.insert(video_id.to_string()) {
            self.send(Request::Stream { video_id: video_id.to_string() }, Pending::Stream(video_id.to_string()));
        }
    }

    /// Replace the queue with `tracks` and start at `start`.
    fn play_list(&mut self, tracks: Vec<Track>, start: usize, shuffle: bool) {
        if tracks.is_empty() {
            return;
        }
        let start = if shuffle { (nanos() as usize) % tracks.len() } else { start.min(tracks.len() - 1) };
        if shuffle {
            self.queue.set_shuffle(true);
        }
        self.queue.set(tracks, start);
        self.radio_inflight = false;
        self.with_app(|a| a.set_shuffle(self.queue.is_shuffled()));
        self.play_current();
    }

    /// Play one song; "Sıradaki" is filled from its radio (autoplay).
    fn play_single(&mut self, t: Track) {
        let id = t.video_id.clone();
        self.queue.set(vec![t], 0);
        self.radio_inflight = true;
        self.play_current();
        self.send(
            Request::WatchPlaylist { video_id: Some(id.clone()), playlist_id: None, radio: true },
            Pending::Watch(Watch::Radio(id)),
        );
    }

    fn play_current(&mut self) {
        let Some(t) = self.queue.current().cloned() else {
            self.stop();
            return;
        };
        let id = t.video_id.clone();
        self.position = Duration::ZERO;
        self.duration = t.duration_secs.map(|s| Duration::from_secs(s as u64));
        self.last_secs = u64::MAX;
        self.last_bars = -1;
        self.last_line = -2;
        self.lyrics_for = None;
        self.related_for = None;
        self.synced.clear();
        self.related.clear();
        let liked = self.liked.get(&id).copied().unwrap_or(t.like_status) == LikeStatus::Like;
        self.with_app(|a| {
            a.set_has_track(true);
            a.set_current_id(id.as_str().into());
            a.set_np_title(t.title.as_str().into());
            a.set_np_artist(t.artist_line().into());
            a.set_np_cover(cover_index(&id));
            a.set_np_has_art(false);
            a.set_np_art(Image::default());
            a.set_np_liked(liked);
            a.set_duration_text(duration_text(t.duration_secs));
            a.set_wave(ModelRc::new(VecModel::from(placeholder_wave(&id))));
            a.set_lyrics(ModelRc::default());
            a.set_lyric_line(-1);
            a.set_lyrics_note("Sözler yükleniyor…".into());
            a.set_related(ModelRc::default());
        });
        self.current = Some(t.clone());
        self.update_position_ui();
        if !t.thumbnails.is_empty() {
            let want = id.clone();
            self.single_image(&t.thumbnails, PX_NOW, move |ui, img| {
                let a = ui.global::<App>();
                if a.get_current_id() == want.as_str() {
                    let rgb = dominant_rgb(&img);
                    a.set_np_art(img);
                    a.set_np_has_art(true);
                    dispatch(move |c| {
                        c.cover_rgb = rgb;
                        c.apply_tint();
                    });
                }
            });
        }
        self.refresh_queue();

        if let Some(info) = self.valid_stream(&id) {
            self.load(&id, info);
        } else {
            self.want_play = Some(id.clone());
            self.player(PlayerCommand::Stop);
            self.with_app(|a| {
                a.set_buffering(true);
                a.set_playing(false);
            });
            self.request_stream(&id);
        }
        self.np_tab_needs();
    }

    fn load(&mut self, video_id: &str, info: StreamInfo) {
        self.want_play = None;
        self.player(PlayerCommand::Load { url: info.url, content_length: info.content_length, autoplay: true });
        if self.preloaded.as_deref() == Some(video_id) {
            self.preloaded = None;
        }
        self.after_load();
    }

    /// Prefetch the next track's stream (and preload it), or ask for more
    /// radio tracks when the queue is about to run out.
    fn after_load(&mut self) {
        match self.next_track() {
            Some(next) if Some(next.video_id.as_str()) != self.current_id() => {
                if let Some(info) = self.valid_stream(&next.video_id) {
                    if self.preloaded.as_deref() != Some(next.video_id.as_str()) {
                        self.preloaded = Some(next.video_id.clone());
                        self.player(PlayerCommand::Preload { url: info.url, content_length: info.content_length });
                    }
                } else {
                    self.request_stream(&next.video_id);
                }
            }
            Some(_) => {}
            None => {
                if self.autoplay && self.queue.repeat == RepeatMode::Off {
                    self.extend_radio(false);
                }
            }
        }
    }

    fn next_track(&self) -> Option<Track> {
        let p = self.queue.peek_next()?;
        self.queue.tracks().nth(p).cloned()
    }

    fn on_stream(&mut self, video_id: String, info: StreamInfo) {
        self.streams.insert(video_id.clone(), info.clone());
        if self.streams.len() > 64 {
            // drop a few stale ones (urls expire anyway)
            let keep: HashSet<String> = self.queue.tracks().map(|t| t.video_id.clone()).collect();
            self.streams.retain(|k, _| keep.contains(k));
        }
        if self.want_play.as_deref() == Some(video_id.as_str()) {
            self.load(&video_id, info);
        } else if self.next_track().is_some_and(|t| t.video_id == video_id)
            && self.preloaded.as_deref() != Some(video_id.as_str())
        {
            self.preloaded = Some(video_id);
            self.player(PlayerCommand::Preload { url: info.url, content_length: info.content_length });
        }
    }

    fn extend_radio(&mut self, advance: bool) {
        self.advance_after_extend |= advance;
        if self.radio_inflight {
            return;
        }
        let Some(seed) = self.current_id().map(str::to_string) else { return };
        self.radio_inflight = true;
        self.send(
            Request::WatchPlaylist { video_id: Some(seed.clone()), playlist_id: None, radio: true },
            Pending::Watch(Watch::Extend(seed)),
        );
    }

    fn on_watch(&mut self, purpose: Watch, wp: ytm_core::WatchPlaylist) {
        let meta = WatchMeta { lyrics: wp.lyrics_browse_id.clone(), related: wp.related_browse_id.clone() };
        match purpose {
            Watch::Radio(seed) => {
                self.radio_inflight = false;
                self.watch_meta.insert(seed.clone(), meta);
                if self.current_id() == Some(seed.as_str()) {
                    self.append_unique(wp.tracks);
                    self.after_load_if_loaded();
                    self.np_tab_needs();
                }
            }
            Watch::Extend(seed) => {
                self.radio_inflight = false;
                self.watch_meta.entry(seed).or_insert(meta);
                self.append_unique(wp.tracks);
                if std::mem::take(&mut self.advance_after_extend) {
                    if self.queue.next().is_some() {
                        self.play_current();
                    }
                } else {
                    self.after_load_if_loaded();
                }
            }
            Watch::Meta(v) => {
                self.meta_inflight.remove(&v);
                self.watch_meta.insert(v, meta);
                self.np_tab_needs();
            }
            Watch::Play { shuffle } => self.play_list(wp.tracks, 0, shuffle),
        }
    }

    fn after_load_if_loaded(&mut self) {
        if self.want_play.is_none() && self.current.is_some() {
            self.after_load();
        }
    }

    fn append_unique(&mut self, tracks: Vec<Track>) {
        let have: HashSet<String> = self.queue.tracks().map(|t| t.video_id.clone()).collect();
        self.queue.push_back(tracks.into_iter().filter(|t| !have.contains(&t.video_id)));
        self.refresh_queue();
    }

    fn refresh_queue(&mut self) {
        let start = self.queue.position().map_or(0, |p| p + 1);
        let upcoming: Vec<Track> = self.queue.tracks().skip(start).cloned().collect();
        let m = self.track_model(S_QUEUE, &upcoming);
        self.with_app(|a| a.set_up_next(m));
    }

    fn stop(&mut self) {
        self.player(PlayerCommand::Stop);
        self.playing = false;
        self.with_app(|a| {
            a.set_playing(false);
            a.set_buffering(false);
        });
    }

    fn on_ended(&mut self) {
        if self.queue.advance().is_some() {
            self.play_current();
        } else if self.autoplay {
            self.extend_radio(true);
        } else {
            self.stop();
        }
    }

    fn next(&mut self) {
        if self.queue.next().is_some() {
            self.play_current();
        } else if self.autoplay && self.current.is_some() {
            self.extend_radio(true);
        }
    }

    fn previous(&mut self) {
        if self.position > Duration::from_secs(3) {
            self.seek_to(Duration::ZERO);
        } else if self.queue.previous().is_some() {
            self.play_current();
        }
    }

    fn play_pause(&mut self) {
        if self.current.is_none() {
            if !self.queue.is_empty() {
                self.play_current();
            }
            return;
        }
        if self.want_play.is_some() {
            return;
        }
        self.playing = !self.playing;
        self.with_app(|a| a.set_playing(self.playing));
        self.player(PlayerCommand::TogglePause);
    }

    fn seek_to(&mut self, to: Duration) {
        if self.current.is_none() {
            return;
        }
        let to = match self.duration {
            Some(d) => to.min(d),
            None => to,
        };
        self.position = to;
        self.player(PlayerCommand::Seek(to));
        self.update_position_ui();
    }

    fn seek_fraction(&mut self, f: f32) {
        if let Some(d) = self.duration {
            self.seek_to(d.mul_f32(f.clamp(0.0, 1.0)));
        }
    }

    fn seek_relative(&mut self, secs: i32) {
        let p = self.position.as_secs_f64() + secs as f64;
        self.seek_to(Duration::from_secs_f64(p.max(0.0)));
    }

    fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        self.muted = false;
        self.player(PlayerCommand::SetVolume(self.volume));
        self.with_app(|a| {
            a.set_volume(self.volume);
            a.set_muted(false);
        });
    }

    fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        self.player(PlayerCommand::SetVolume(if self.muted { 0.0 } else { self.volume }));
        self.with_app(|a| a.set_muted(self.muted));
    }

    fn toggle_shuffle(&mut self) {
        let on = !self.queue.is_shuffled();
        self.queue.set_shuffle(on);
        self.preloaded = None;
        self.with_app(|a| a.set_shuffle(on));
        self.refresh_queue();
        self.after_load_if_loaded();
    }

    fn cycle_repeat(&mut self) {
        self.queue.repeat = self.queue.repeat.cycle();
        let r = match self.queue.repeat {
            RepeatMode::Off => 0,
            RepeatMode::All => 1,
            RepeatMode::One => 2,
        };
        self.with_app(|a| a.set_repeat(r));
        self.after_load_if_loaded();
    }

    fn rate(&mut self, t: &Track) {
        let liked = self.liked.get(&t.video_id).copied().unwrap_or(t.like_status) == LikeStatus::Like;
        let status = if liked { LikeStatus::Indifferent } else { LikeStatus::Like };
        self.liked.insert(t.video_id.clone(), status);
        self.send(Request::Rate { video_id: t.video_id.clone(), status }, Pending::Silent);
        if self.current_id() == Some(t.video_id.as_str()) {
            self.with_app(|a| a.set_np_liked(status == LikeStatus::Like));
        }
        self.toast(if status == LikeStatus::Like { "Favori şarkılara eklendi" } else { "Favorilerden çıkarıldı" });
    }

    fn toggle_like(&mut self) {
        if let Some(t) = self.current.clone() {
            self.rate(&t);
        }
    }

    fn play_queue(&mut self, i: i32) {
        let start = self.queue.position().map_or(0, |p| p + 1);
        if self.queue.jump(start + i.max(0) as usize).is_some() {
            self.play_current();
        }
    }

    fn track_at(&self, src: i32, idx: i32) -> Option<Track> {
        let i = idx.max(0) as usize;
        match src {
            S_HOME_RECENT => self.home.recent.get(i).cloned(),
            S_SEARCH_SONGS => self.search.songs.get(i).cloned(),
            S_SEARCH_VIDEOS => self.search.videos.get(i).cloned(),
            S_PAGE_TRACKS => self.page.tracks.get(i).cloned(),
            S_QUEUE => {
                let start = self.queue.position().map_or(0, |p| p + 1);
                self.queue.tracks().nth(start + i).cloned()
            }
            _ => None,
        }
    }

    fn play_track(&mut self, src: i32, idx: i32) {
        match src {
            S_PAGE_TRACKS => {
                let tracks = self.page.tracks.clone();
                self.play_list(tracks, idx.max(0) as usize, false);
            }
            S_QUEUE => self.play_queue(idx),
            _ => {
                if let Some(t) = self.track_at(src, idx) {
                    self.play_single(t);
                }
            }
        }
    }

    fn play_page(&mut self, shuffle: bool) {
        if !self.page.tracks.is_empty() && !(shuffle && matches!(self.route, Route::Artist(_))) {
            let tracks = self.page.tracks.clone();
            self.play_list(tracks, 0, shuffle);
        } else if let Some(pl) = self.page.shuffle_id.clone() {
            self.send(
                Request::WatchPlaylist { video_id: None, playlist_id: Some(pl), radio: false },
                Pending::Watch(Watch::Play { shuffle }),
            );
        }
    }

    fn page_extra(&mut self) {
        match self.route {
            Route::Artist(_) => {
                if let Some(pl) = self.page.radio_id.clone() {
                    self.send(
                        Request::WatchPlaylist { video_id: None, playlist_id: Some(pl), radio: true },
                        Pending::Watch(Watch::Play { shuffle: false }),
                    );
                }
            }
            _ => {
                let n = self.page.tracks.len();
                let was_empty = self.queue.is_empty();
                self.queue.push_back(self.page.tracks.clone());
                self.refresh_queue();
                if was_empty || self.current.is_none() {
                    self.play_current();
                } else {
                    self.after_load_if_loaded();
                }
                self.toast(&format!("{n} şarkı sıraya eklendi"));
            }
        }
    }

    // ------------------------------------------------------------ now playing tabs

    fn select_np_tab(&mut self, i: i32) {
        self.with_app(|a| a.set_np_tab(i));
        self.np_tab_needs();
    }

    /// Fetch lyrics / related for the visible tab, lazily.
    fn np_tab_needs(&mut self) {
        let tab = self.ui.upgrade().map(|u| u.global::<App>().get_np_tab()).unwrap_or(0);
        let Some(id) = self.current_id().map(str::to_string) else { return };
        if tab == 0 {
            return;
        }
        let Some(meta) = self.watch_meta.get(&id).cloned() else {
            if self.meta_inflight.insert(id.clone()) && !self.radio_inflight {
                self.send(
                    Request::WatchPlaylist { video_id: Some(id.clone()), playlist_id: None, radio: false },
                    Pending::Watch(Watch::Meta(id)),
                );
            }
            return;
        };
        if tab == 1 && self.lyrics_for.as_deref() != Some(id.as_str()) {
            self.lyrics_for = Some(id.clone());
            match meta.lyrics {
                Some(b) => self.send(Request::Lyrics { browse_id: b }, Pending::Lyrics(id.clone())),
                None => self.apply_lyrics(None),
            }
        }
        if tab == 2 && self.related_for.as_deref() != Some(id.as_str()) {
            self.related_for = Some(id.clone());
            match meta.related {
                Some(b) => self.send(Request::Related { browse_id: b }, Pending::Related(id)),
                None => self.with_app(|a| a.set_lyrics_note("İlgili içerik yok.".into())),
            }
        }
    }

    fn apply_lyrics(&mut self, l: Option<Lyrics>) {
        self.last_line = -2;
        match l {
            Some(l) if !l.synced.is_empty() => {
                self.synced = l.synced.iter().map(|s| s.start_ms).collect();
                let lines = strings(l.synced.iter().map(|s| s.text.as_str()));
                self.with_app(|a| a.set_lyrics(lines));
                self.update_position_ui();
            }
            Some(l) if !l.text.trim().is_empty() => {
                self.synced.clear();
                let lines = strings(l.text.lines());
                self.with_app(|a| {
                    a.set_lyrics(lines);
                    a.set_lyric_line(-1);
                });
            }
            _ => {
                self.synced.clear();
                self.with_app(|a| {
                    a.set_lyrics(ModelRc::default());
                    a.set_lyrics_note("Bu şarkı için söz bulunamadı.".into());
                });
            }
        }
    }

    // ------------------------------------------------------------ player events

    pub fn on_player_event(&mut self, ev: PlayerEvent) {
        match ev {
            PlayerEvent::State(s) => {
                self.playing = s == PlaybackState::Playing;
                let buffering = s == PlaybackState::Loading || self.want_play.is_some();
                self.with_app(|a| {
                    a.set_playing(self.playing);
                    a.set_buffering(buffering);
                });
            }
            PlayerEvent::Position { position, duration } => {
                self.position = position;
                if duration.is_some() {
                    self.duration = duration;
                }
                self.update_position_ui();
            }
            PlayerEvent::Buffered(_) => {}
            PlayerEvent::Waveform(peaks) => {
                let w = resample_wave(&peaks);
                self.with_app(|a| a.set_wave(ModelRc::new(VecModel::from(w))));
            }
            PlayerEvent::Ended => self.on_ended(),
            PlayerEvent::Error(e) => {
                log::warn!("player error: {e}");
                self.with_app(|a| {
                    a.set_playing(false);
                    a.set_buffering(false);
                });
                self.toast("Çalma hatası");
            }
        }
    }

    /// Push time text / played bars / lyric line, only when they change.
    fn update_position_ui(&mut self) {
        let secs = self.position.as_secs();
        let bars = match self.duration {
            Some(d) if !d.is_zero() => {
                ((self.position.as_secs_f64() / d.as_secs_f64()) * WAVE_BARS as f64).floor() as i32
            }
            _ => 0,
        };
        let line = if self.synced.is_empty() {
            -1
        } else {
            let ms = self.position.as_millis() as u32;
            self.synced.partition_point(|&s| s <= ms) as i32 - 1
        };
        if secs == self.last_secs && bars == self.last_bars && line == self.last_line {
            return;
        }
        let (ds, db, dl) = (secs != self.last_secs, bars != self.last_bars, line != self.last_line);
        self.last_secs = secs;
        self.last_bars = bars;
        self.last_line = line;
        self.with_app(|a| {
            if ds {
                a.set_time_text(clock(secs));
            }
            if db {
                a.set_played_bars(bars);
            }
            if dl {
                a.set_lyric_line(line);
            }
        });
    }

    // ------------------------------------------------------------ context menu

    fn track_menu(&mut self, src: i32, idx: i32, x: f32, y: f32) {
        let Some(t) = self.track_at(src, idx) else { return };
        let mut items: Vec<(&str, MenuAction)> = Vec::new();
        if src == S_QUEUE {
            let pos = self.queue.position().map_or(0, |p| p + 1) + idx.max(0) as usize;
            items.push(("Şimdi çal", MenuAction::QueuePlay(pos)));
            items.push(("Sıradakine taşı", MenuAction::QueueMoveNext(pos)));
            items.push(("Sıradan çıkar", MenuAction::QueueRemove(pos)));
        } else {
            items.push(("Sıradakine ekle", MenuAction::PlayNext(t.clone())));
            items.push(("Sıranın sonuna ekle", MenuAction::AddToQueue(t.clone())));
            items.push(("Radyo başlat", MenuAction::Radio(t.clone())));
        }
        let liked = self.liked.get(&t.video_id).copied().unwrap_or(t.like_status) == LikeStatus::Like;
        items.push((if liked { "Favorilerden çıkar" } else { "Favorilere ekle" }, MenuAction::Like(t.clone())));
        if let Some(id) = t.artists.first().and_then(|a| a.id.clone()) {
            items.push(("Sanatçıya git", MenuAction::GoArtist(id)));
        }
        if let Some(id) = t.album.as_ref().and_then(|a| a.id.clone()) {
            items.push(("Albüme git", MenuAction::GoAlbum(id)));
        }
        let labels = strings(items.iter().map(|(l, _)| *l));
        self.menu = items.into_iter().map(|(_, a)| a).collect();
        self.with_app(|a| {
            a.set_menu_items(labels);
            a.set_menu_x(x);
            a.set_menu_y(y);
            a.set_menu_tick(a.get_menu_tick() + 1);
        });
    }

    fn menu_action(&mut self, i: i32) {
        if i < 0 || i as usize >= self.menu.len() {
            return;
        }
        let action = self.menu.swap_remove(i as usize);
        self.menu.clear();
        match action {
            MenuAction::PlayNext(t) => {
                let idle = self.current.is_none();
                self.queue.play_next([t]);
                self.refresh_queue();
                if idle {
                    self.play_current();
                } else {
                    self.after_load_if_loaded();
                }
                self.toast("Sıradakine eklendi");
            }
            MenuAction::AddToQueue(t) => {
                let idle = self.current.is_none();
                self.queue.push_back([t]);
                self.refresh_queue();
                if idle {
                    self.play_current();
                } else {
                    self.after_load_if_loaded();
                }
                self.toast("Sıranın sonuna eklendi");
            }
            MenuAction::Radio(t) => self.play_single(t),
            MenuAction::Like(t) => self.rate(&t),
            MenuAction::GoArtist(id) => self.go(Route::Artist(id), true),
            MenuAction::GoAlbum(id) => self.go(Route::Album(id), true),
            MenuAction::QueuePlay(p) => {
                if self.queue.jump(p).is_some() {
                    self.play_current();
                }
            }
            MenuAction::QueueMoveNext(p) => {
                if let Some(c) = self.queue.position() {
                    self.queue.move_item(p, c + 1);
                }
                self.refresh_queue();
                self.after_load_if_loaded();
            }
            MenuAction::QueueRemove(p) => {
                self.queue.remove(p);
                self.refresh_queue();
                self.after_load_if_loaded();
            }
        }
    }

    fn apply_account(&mut self, acc: &ytm_core::UserAccount) {
        let name = acc.name.clone();
        self.with_app(|a| {
            a.set_signed_in(true);
            a.set_account_name(name.into());
        });
        self.single_image(&acc.thumbnails, 38, |ui, img| {
            ui.set_avatar(img);
            ui.set_has_avatar(true);
        });
    }

    /// Reload everything that depends on the signed-in account.
    fn refresh_after_auth(&mut self) {
        self.send(Request::Home { continuation: None }, Pending::Home);
        self.send(Request::History, Pending::HomeRecent);
        self.show_route();
    }

    fn sign_in(&mut self, browser: Option<String>, cookie: Option<String>) {
        if browser.is_none() && cookie.as_deref().map_or(true, |c| c.trim().is_empty()) {
            self.with_app(|a| a.set_signin_status("Önce Cookie başlığını yapıştır".into()));
            return;
        }
        self.with_app(|a| {
            a.set_signin_busy(true);
            a.set_signin_status(SharedString::new());
        });
        self.send(Request::SignIn { browser, cookie }, Pending::SignIn);
    }

    fn sign_out(&mut self) {
        self.send(Request::SignOut, Pending::SignOut);
    }

    fn toggle_night(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let t = ui.global::<Theme>();
        let night = !t.get_night();
        t.set_night(night);
        crate::config::save_night(night);
        self.apply_tint();
    }

    /// Window background: a muted version of the current cover's colour.
    fn apply_tint(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let night = ui.global::<Theme>().get_night();
        let c = tint_color(self.cover_rgb, night);
        ui.global::<App>().set_tint(c);
    }

    fn top_action(&mut self, i: i32) {
        match i {
            1 => self.toast("Yeni bildirim yok"),
            _ => self.with_app(|a| a.set_settings_tick(a.get_settings_tick() + 1)),
        }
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

fn friendly_signin_error(message: &str) -> String {
    let m = message.to_lowercase();
    if m.contains("yt-dlp") && m.contains("not found") || m.contains("ytdlpmissing") {
        "yt-dlp bulunamadı".into()
    } else if m.contains("dpapi") || m.contains("app-bound") || m.contains("could not copy") || m.contains("decrypt") {
        "Bu tarayıcının çerezleri okunamadı (tarayıcıyı kapatıp tekrar dene ya da Firefox kullan)".into()
    } else if m.contains("sapisid") || m.contains("bulunamadı") {
        "Bu tarayıcıda music.youtube.com oturumu bulunamadı".into()
    } else {
        format!("Giriş başarısız: {message}")
    }
}

/// Average colour of an image, weighted towards saturated pixels.
fn dominant_rgb(img: &Image) -> Option<[f32; 3]> {
    let buf = img.to_rgba8()?;
    let (mut acc, mut wsum) = ([0f32; 3], 0f32);
    for p in buf.as_slice().iter().step_by(7) {
        let (r, g, b) = (p.r as f32, p.g as f32, p.b as f32);
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        let w = 0.15 + (mx - mn) / 255.0;
        acc[0] += r * w;
        acc[1] += g * w;
        acc[2] += b * w;
        wsum += w;
    }
    (wsum > 0.0).then(|| acc.map(|v| v / wsum / 255.0))
}

/// Muted, low-saturation background derived from a cover colour.
fn tint_color(rgb: Option<[f32; 3]>, night: bool) -> slint::Color {
    let (h, s) = match rgb {
        Some([r, g, b]) => {
            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            let d = mx - mn;
            let l = (mx + mn) / 2.0;
            let s = if d == 0.0 { 0.0 } else { d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-3) };
            let h = if d == 0.0 {
                0.0
            } else if mx == r {
                60.0 * (((g - b) / d).rem_euclid(6.0))
            } else if mx == g {
                60.0 * ((b - r) / d + 2.0)
            } else {
                60.0 * ((r - g) / d + 4.0)
            };
            (h, (s * 0.45).min(0.30))
        }
        // the design's warm taupe
        None => (15.0, 0.08),
    };
    let l = if night { 0.13 } else { 0.68 };
    let c = (1.0 - (2.0 * l - 1.0_f32).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let u = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    slint::Color::from_rgb_u8(u(r), u(g), u(b))
}

fn nanos() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos() as u64).unwrap_or(7)
}

/// The design's bar heights (22%..100%), phase-shifted per track, used until
/// the player reports real peaks.
fn placeholder_wave(id: &str) -> Vec<f32> {
    let phase = if id.is_empty() { 0.0 } else { (cover_index(id) as f32) * 1.3 };
    (0..WAVE_BARS)
        .map(|i| {
            let x = i as f32 + phase;
            let h = 22.0 + ((x * 1.7).sin() * 48.0 + (x * 0.45).sin() * 26.0).abs().round();
            h.min(100.0) / 100.0
        })
        .collect()
}

/// Peaks (any length) -> WAVE_BARS heights in 0.22..=1.0 (bucket averages,
/// which keep more contrast than bucket maxima).
fn resample_wave(peaks: &[f32]) -> Vec<f32> {
    if peaks.is_empty() {
        return placeholder_wave("");
    }
    let n = peaks.len();
    let raw: Vec<f32> = (0..WAVE_BARS)
        .map(|b| {
            let s = (b * n / WAVE_BARS).min(n - 1);
            let e = ((b + 1) * n / WAVE_BARS).clamp(s + 1, n);
            peaks[s..e].iter().sum::<f32>() / (e - s) as f32
        })
        .collect();
    let max = raw.iter().copied().fold(0.0, f32::max).max(1e-3);
    raw.into_iter().map(|v| 0.22 + 0.78 * (v / max).clamp(0.0, 1.0)).collect()
}

/// Create the controller, wire every Slint callback to it.
pub fn install(ui: &AppWindow, req_tx: Sender<Envelope<Request>>, player_tx: Sender<PlayerCommand>) {
    let ctrl = Rc::new(RefCell::new(Controller::new(ui, req_tx, player_tx)));
    CTRL.with(|c| *c.borrow_mut() = Some(ctrl));

    let a = ui.global::<App>();
    a.on_navigate(|i| dispatch(move |c| c.navigate(i)));
    a.on_select_tab(|i| dispatch(move |c| c.select_tab(i)));
    a.on_back(|| dispatch(|c| c.back()));
    a.on_open_search(|| dispatch(|c| c.open_search()));
    a.on_top_action(|i| dispatch(move |c| c.top_action(i)));
    a.on_play_track(|s, i| dispatch(move |c| c.play_track(s, i)));
    a.on_track_menu(|s, i, x, y| dispatch(move |c| c.track_menu(s, i, x, y)));
    a.on_menu_action(|i| dispatch(move |c| c.menu_action(i)));
    a.on_open_card(|s, r, i| dispatch(move |c| c.open_card(s, r, i)));
    a.on_see_all(|s, r| dispatch(move |c| c.see_all(s, r)));
    a.on_select_home_chip(|i| dispatch(move |c| c.select_home_chip(i)));
    a.on_select_grid_chip(|i| dispatch(move |c| c.select_grid_chip(i)));
    a.on_play_page(|s| dispatch(move |c| c.play_page(s)));
    a.on_page_extra(|| dispatch(|c| c.page_extra()));
    a.on_load_more(|| dispatch(|c| c.load_more()));
    a.on_search_edited(|t| dispatch(move |c| c.search_edited(t.into())));
    a.on_search_submit(|t| dispatch(move |c| c.search_submit(t.into())));
    a.on_select_filter(|i| dispatch(move |c| c.select_filter(i)));
    a.on_play_pause(|| dispatch(|c| c.play_pause()));
    a.on_next(|| dispatch(|c| c.next()));
    a.on_previous(|| dispatch(|c| c.previous()));
    a.on_seek(|f| dispatch(move |c| c.seek_fraction(f)));
    a.on_seek_relative(|s| dispatch(move |c| c.seek_relative(s)));
    a.on_set_volume(|v| dispatch(move |c| c.set_volume(v)));
    a.on_toggle_mute(|| dispatch(|c| c.toggle_mute()));
    a.on_toggle_shuffle(|| dispatch(|c| c.toggle_shuffle()));
    a.on_cycle_repeat(|| dispatch(|c| c.cycle_repeat()));
    a.on_toggle_like(|| dispatch(|c| c.toggle_like()));
    a.on_select_np_tab(|i| dispatch(move |c| c.select_np_tab(i)));
    a.on_play_queue(|i| dispatch(move |c| c.play_queue(i)));
    a.on_want_art(|s, i| dispatch(move |c| c.want_art(s, i)));
    a.on_toggle_night(|| dispatch(|c| c.toggle_night()));
    a.on_sign_in_browser(|b| dispatch(move |c| c.sign_in(Some(b.to_string()), None)));
    a.on_sign_in_cookie(|k| dispatch(move |c| c.sign_in(None, Some(k.to_string()))));
    a.on_sign_out(|| dispatch(|c| c.sign_out()));

    dispatch(|c| c.start());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_shapes() {
        assert_eq!(placeholder_wave("x").len(), WAVE_BARS);
        let w = resample_wave(&[0.0, 1.0, 0.5]);
        assert_eq!(w.len(), WAVE_BARS);
        assert!(w.iter().all(|v| (0.22..=1.0).contains(v)));
    }
}
