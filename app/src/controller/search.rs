//! Search input, debounced suggestions, filters and results rendering.

use std::time::Duration;

use slint::{ComponentHandle, ModelRc, TimerMode};
use ytm_core::{Request, SearchFilter, SearchResults, ShelfItem};

use crate::convert::{card, item_thumbs, strings, track_row};
use crate::App;

use super::{dispatch, Controller, Pending, Route, S_SEARCH_SONGS, S_SEARCH_VIDEOS};

impl Controller {
    pub(super) fn search_edited(&mut self, text: String) {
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

    pub(super) fn search_submit(&mut self, text: String) {
        let q = text.trim().to_string();
        if q.is_empty() {
            return;
        }
        self.suggest_timer.stop();
        self.query = q.clone();
        if !self.prefs.pause_search_history {
            self.search_history.retain(|h| h != &q);
            self.search_history.insert(0, q.clone());
            self.search_history.truncate(8);
            self.prefs.search_history = self.search_history.clone();
            self.save_prefs();
        }
        let hist = strings(self.search_history.iter().map(String::as_str));
        // Navigate first so show_route() doesn't reset loading=false over our spinner.
        if !matches!(self.route, Route::Search) {
            self.go(Route::Search, true);
        }
        self.search_loading_more = false;
        self.with_app(|a| {
            a.set_search_history(hist);
            a.set_suggestions(ModelRc::default());
            a.set_search_has_more(false);
            a.set_loading(true);
        });
        self.search_gen += 1;
        let g = self.search_gen;
        self.send(
            Request::Search { query: q, filter: self.filter, continuation: None },
            Pending::Search(g),
        );
    }

    pub(super) fn select_filter(&mut self, i: i32) {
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

    pub(super) fn search_with_filter(&mut self, query: String, filter: SearchFilter) {
        let idx = match filter {
            SearchFilter::All => 0,
            SearchFilter::Songs => 1,
            SearchFilter::Videos => 2,
            SearchFilter::Albums => 3,
            SearchFilter::Artists => 4,
            SearchFilter::Playlists => 5,
            SearchFilter::CommunityPlaylists => 6,
            SearchFilter::Podcasts => 7,
        };
        self.filter = filter;
        let q = query.trim().to_string();
        self.with_app(|a| {
            a.set_search_filter(idx);
            a.set_query(q.as_str().into());
        });
        self.search_submit(q);
    }

    pub(super) fn clear_search_history(&mut self) {
        self.search_history.clear();
        self.prefs.search_history.clear();
        self.save_prefs();
        self.with_app(|a| a.set_search_history(ModelRc::default()));
        self.toast("Arama geçmişi temizlendi");
    }

    pub(super) fn apply_search(&mut self, r: SearchResults) {
        self.search_loading_more = false;
        // Speculatively resolve the first song only when nothing is actively waiting to play.
        if self.want_play.is_none() {
            if let Some(first) = r.songs.first() {
                if self.valid_stream(&first.video_id).is_none() {
                    let id = first.video_id.clone();
                    self.request_stream(&id);
                }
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
        let has_more = r.continuation.is_some();
        self.with_app(|a| {
            a.set_has_top(top.is_some());
            a.set_search_top(top.unwrap_or_default());
            a.set_search_songs(songs);
            a.set_search_videos(videos);
            a.set_search_albums(albums);
            a.set_search_artists(artists);
            a.set_search_playlists(playlists);
            a.set_search_has_more(has_more);
            a.set_has_results(true);
            a.set_loading(false);
        });
        self.search = r;
    }

    pub(super) fn load_more_search(&mut self) {
        if self.search_loading_more {
            return;
        }
        let Some(cont) = self.search.continuation.clone() else { return };
        self.search_loading_more = true;
        let g = self.search_gen;
        self.send(
            Request::Search { query: self.query.clone(), filter: self.filter, continuation: Some(cont) },
            Pending::SearchMore(g),
        );
    }

    pub(super) fn apply_search_more(&mut self, r: SearchResults) {
        self.search_loading_more = false;
        self.search.continuation = r.continuation;

        if !r.songs.is_empty() {
            let start = self.search.songs.len();
            self.search.songs.extend(r.songs);
            if let Some((m, data)) = self.row_models.get_mut(&S_SEARCH_SONGS) {
                for t in &self.search.songs[start..] {
                    m.push(track_row(t));
                }
                *data = self.search.songs.clone();
            }
        }
        if !r.videos.is_empty() {
            let start = self.search.videos.len();
            self.search.videos.extend(r.videos);
            if let Some((m, data)) = self.row_models.get_mut(&S_SEARCH_VIDEOS) {
                for t in &self.search.videos[start..] {
                    m.push(track_row(t));
                }
                *data = self.search.videos.clone();
            }
        }
        if !r.albums.is_empty() {
            self.search.albums.extend(r.albums);
            let items: Vec<ShelfItem> = self.search.albums.iter().cloned().map(ShelfItem::Album).collect();
            let m = Self::card_model(&items);
            self.with_app(|a| a.set_search_albums(m));
        }
        if !r.artists.is_empty() {
            self.search.artists.extend(r.artists);
            let items: Vec<ShelfItem> = self.search.artists.iter().cloned().map(ShelfItem::Artist).collect();
            let m = Self::card_model(&items);
            self.with_app(|a| a.set_search_artists(m));
        }
        if !r.playlists.is_empty() {
            self.search.playlists.extend(r.playlists);
            let items: Vec<ShelfItem> =
                self.search.playlists.iter().cloned().map(ShelfItem::Playlist).collect();
            let m = Self::card_model(&items);
            self.with_app(|a| a.set_search_playlists(m));
        }
        let has_more = self.search.continuation.is_some();
        self.with_app(|a| a.set_search_has_more(has_more));
    }
}
