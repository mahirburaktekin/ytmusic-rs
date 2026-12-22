//! Navigation, route history, breadcrumbs and card/shelf routing.

use slint::{ModelRc, SharedString};
use ytm_core::{Request, ShelfItem};

use super::{
    Controller, Lib, Pending, Route, S_BANNER, S_GRID, S_HOME_ARTISTS, S_HOME_SHELVES,
    S_PAGE_SECTIONS, S_RELATED, S_SEARCH_ALBUMS, S_SEARCH_ARTISTS, S_SEARCH_PLAYLISTS,
    S_SEARCH_TOP, S_SHELVES, V_ALBUM, V_ARTIST, V_GRID, V_HOME, V_INFO, V_LIST, V_PLAYLIST,
    V_SEARCH, V_SHELVES, V_STATS,
};

impl Controller {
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
            Route::Downloads => (10, "Müziğim"),
            Route::Stats => (9, "Müziğim"),
            _ => (-1, ""),
        }
    }

    pub(super) fn go(&mut self, route: Route, push: bool) {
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

    pub(super) fn set_label(&mut self, label: &str) {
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

    pub(super) fn show_route(&mut self) {
        self.gen += 1;
        let gen = self.gen;
        self.page_filter.clear();
        self.all_page_tracks.clear();
        self.filtered_track_indices.clear();
        let (nav, _) = Self::section(&self.route);
        let route = self.route.clone();
        let active_pl_id = match &route {
            Route::Playlist(id) => id.clone(),
            _ => String::new(),
        };
        self.with_app(|a| {
            if nav >= 0 {
                a.set_nav(nav);
            }
            a.set_active_playlist_id(active_pl_id.into());
            a.set_page_filter(SharedString::new());
            a.set_loading(false);
            a.set_empty_cta(false);
            a.set_show_create_playlist(false);
            a.set_show_charts_country(false);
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
                let country = self
                    .prefs
                    .charts_country
                    .clone()
                    .or_else(|| std::env::var("YTM_REGION").ok().filter(|s| !s.trim().is_empty()));
                let active_label = self.prefs.charts_country.as_deref().unwrap_or("Global").to_string();
                self.with_app(|a| {
                    a.set_tab(1);
                    a.set_list_title("Akış".into());
                    a.set_list_subtitle("Keşfet, yeni çıkanlar ve listeler".into());
                    a.set_show_charts_country(true);
                    a.set_charts_country(active_label.into());
                    a.set_shelves(ModelRc::default());
                });
                self.shelves.clear();
                view(self, V_SHELVES);
                self.set_label("Akış");
                loading(self);
                self.send(Request::Explore, Pending::View(gen));
                self.send(Request::NewReleases, Pending::View(gen));
                self.send(Request::Charts { country }, Pending::View(gen));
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
                let title = lib.title();
                if !self.signed_in {
                    self.show_signed_out_library(title);
                    return;
                }
                let (req, v) = match lib {
                    Lib::Songs => (Request::LibrarySongs, V_LIST),
                    Lib::History => (Request::History, V_LIST),
                    Lib::Liked => (Request::LikedSongs, V_LIST),
                    Lib::Albums => (Request::LibraryAlbums, V_GRID),
                    Lib::Artists => (Request::LibraryArtists, V_GRID),
                    Lib::Playlists => (Request::LibraryPlaylists, V_GRID),
                };
                self.clear_page("");
                self.clear_grid(title);
                if lib == Lib::Playlists {
                    self.with_app(|a| a.set_show_create_playlist(true));
                }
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
                let tracks = crate::local::scan_local_tracks(self.prefs.local_dir.as_deref());
                if tracks.is_empty() {
                    let hint = crate::local::downloads_dir(self.prefs.local_dir.as_deref())
                        .map(|d| format!("\nİndirilenler klasörü: {}", d.display()))
                        .unwrap_or_default();
                    self.with_app(|a| {
                        a.set_list_title("Yerel dosyalar".into());
                        a.set_empty_text(
                            format!(
                                "Müzik klasöründe veya indirilenlerde ses dosyası bulunamadı.\nDesteklenen biçimler: mp3, m4a, flac, wav, ogg, opus{hint}"
                            )
                            .into(),
                        );
                        a.set_empty_cta(false);
                    });
                    view(self, V_INFO);
                } else {
                    self.clear_page("");
                    let n = tracks.len();
                    self.set_page_tracks_unfiltered(tracks);
                    self.with_app(|a| {
                        a.set_list_title("Yerel dosyalar".into());
                        a.set_list_subtitle(format!("{n} yerel dosya").into());
                    });
                    view(self, V_LIST);
                }
                self.set_label("Yerel dosyalar");
            }
            Route::Downloads => self.show_downloads(),
            Route::Stats => {
                if self.stats_tab == 0 && self.signed_in {
                    if !self.yt_stats_loaded {
                        loading(self);
                    }
                    self.send(Request::History, Pending::StatsHistory);
                }
                self.refresh_listen_stats_ui();
                view(self, V_STATS);
                self.set_label("İstatistikler");
            }
        }
    }

    pub(super) fn select_stats_tab(&mut self, tab: i32) {
        let tab = if tab == 1 { 1 } else { 0 };
        self.stats_tab = tab;
        self.with_app(|a| a.set_stats_tab(tab));
        if tab == 0 && self.signed_in {
            if !self.yt_stats_loaded {
                self.with_app(|a| a.set_loading(true));
            }
            self.send(Request::History, Pending::StatsHistory);
        } else {
            self.with_app(|a| a.set_loading(false));
        }
        self.refresh_listen_stats_ui();
    }

    pub(super) fn navigate(&mut self, i: i32) {
        let route = match i {
            0 => Route::Home,
            1 => Route::Library(Lib::Songs),
            2 => Route::Library(Lib::Albums),
            3 => Route::Library(Lib::Artists),
            4 => Route::Moods,
            5 => Route::Library(Lib::History),
            6 => Route::Library(Lib::Liked),
            7 => Route::Library(Lib::Playlists),
            8 => Route::Local,
            9 => Route::Stats,
            10 => Route::Downloads,
            _ => Route::Local,
        };
        // sidebar entries start a fresh trail
        self.history.clear();
        self.go(route, false);
    }

    pub(super) fn open_sidebar_playlist(&mut self, id: String) {
        if id.is_empty() {
            return;
        }
        self.history.clear();
        self.go(Route::Playlist(id), false);
    }

    pub(super) fn select_tab(&mut self, i: i32) {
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
                if !self.signed_in {
                    self.toast("Favori şarkılarını çalmak için Google hesabınla giriş yap");
                    return;
                }
                // "Karışık çal": shuffle-play the liked songs
                self.toast("Favori şarkıların karışık çalınıyor");
                self.send(Request::LikedSongs, Pending::PlayTracks { shuffle: true });
            }
        }
    }

    pub(super) fn back(&mut self) {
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

    pub(super) fn open_search(&mut self) {
        if !matches!(self.route, Route::Search) {
            self.go(Route::Search, true);
        }
        self.with_app(|a| a.set_focus_search_tick(a.get_focus_search_tick() + 1));
    }

    pub(super) fn open_item(&mut self, item: ShelfItem) {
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

    pub(super) fn open_card(&mut self, src: i32, row: i32, idx: i32) {
        if let Some(item) = self.item_at(src, row, idx) {
            self.open_item(item);
        }
    }

    pub(super) fn see_all(&mut self, src: i32, row: i32) {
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

    pub(super) fn top_action(&mut self, i: i32) {
        match i {
            1 => self.toast("Yeni bildirim yok"),
            _ => self.with_app(|a| a.set_settings_tick(a.get_settings_tick() + 1)),
        }
    }

    pub(super) fn select_charts_country(&mut self, code: String) {
        let trimmed = code.trim();
        let next = if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("Global") {
            None
        } else {
            Some(trimmed.to_uppercase())
        };
        self.prefs.charts_country = next.clone();
        self.save_prefs();
        let label = next.as_deref().unwrap_or("Global").to_string();
        self.with_app(|a| a.set_charts_country(label.into()));
        if matches!(self.route, Route::Explore) {
            self.show_route();
        }
    }
}
