//! Search input, debounced suggestions, filters and results rendering.

use std::time::Duration;

use slint::{ComponentHandle, ModelRc, TimerMode};
use ytm_core::{Request, SearchFilter, SearchResults, ShelfItem};

use crate::convert::{card, item_thumbs, strings};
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
        self.search_history.retain(|h| h != &q);
        self.search_history.insert(0, q.clone());
        self.search_history.truncate(8);
        let hist = strings(self.search_history.iter().map(String::as_str));
        // Navigate first so show_route() doesn't reset loading=false over our spinner.
        if !matches!(self.route, Route::Search) {
            self.go(Route::Search, true);
        }
        self.with_app(|a| {
            a.set_search_history(hist);
            a.set_suggestions(ModelRc::default());
            a.set_loading(true);
        });
        self.search_gen += 1;
        let g = self.search_gen;
        self.send(Request::Search { query: q, filter: self.filter }, Pending::Search(g));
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

    pub(super) fn apply_search(&mut self, r: SearchResults) {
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
}
