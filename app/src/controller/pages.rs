//! Home, album, artist, playlist, mood/radio and library page rendering & pagination.

use slint::{ComponentHandle, Model, ModelRc, SharedString};
use ytm_core::{HomeFeed, Playlist, Request, Response, Shelf as CoreShelf, ShelfItem, Thumbnail, Track};

use crate::convert::{cover_index, item_thumbs, kind_label, strings, track_row};
use crate::{App, Banner, PageHeader};

use super::{Controller, Lib, PageData, Pending, Route, Watch, S_PAGE_TRACKS, V_INFO};

impl Controller {
    pub(super) fn clear_page(&mut self, kicker: &str) {
        self.page = PageData::default();
        self.all_page_tracks.clear();
        self.filtered_track_indices.clear();
        self.page_filter.clear();
        let empty = self.track_model(S_PAGE_TRACKS, &[]);
        self.with_app(|a| {
            a.set_page(PageHeader { kicker: kicker.to_uppercase().into(), cover: 8, ..Default::default() });
            a.set_page_owned(false);
            a.set_page_saved(false);
            a.set_page_can_save(false);
            a.set_artist_subscribed(false);
            a.set_page_filter(SharedString::new());
            a.set_page_tracks(empty);
            a.set_page_sections(ModelRc::default());
        });
    }

    pub(super) fn set_page_tracks_unfiltered(&mut self, tracks: Vec<Track>) {
        self.all_page_tracks = tracks;
        self.apply_page_filter();
    }

    pub(super) fn set_page_filter(&mut self, query: String) {
        self.page_filter = query;
        let q = self.page_filter.clone();
        self.with_app(|a| a.set_page_filter(q.into()));
        self.apply_page_filter();
    }

    pub(super) fn apply_page_filter(&mut self) {
        let q = self.page_filter.trim().to_lowercase();
        let mut indices = Vec::with_capacity(self.all_page_tracks.len());
        let mut filtered = Vec::with_capacity(self.all_page_tracks.len());
        for (i, t) in self.all_page_tracks.iter().enumerate() {
            let matches = if q.is_empty() {
                true
            } else {
                t.title.to_lowercase().contains(&q)
                    || t.artist_line().to_lowercase().contains(&q)
                    || t.album
                        .as_ref()
                        .is_some_and(|a| a.name.to_lowercase().contains(&q))
            };
            if matches {
                indices.push(i);
                filtered.push(t.clone());
            }
        }
        self.filtered_track_indices = indices;
        let m = self.track_model(S_PAGE_TRACKS, &filtered);
        self.page.tracks = filtered;
        self.with_app(|a| a.set_page_tracks(m));
    }

    pub(super) fn clear_grid(&mut self, title: &str) {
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

    pub(super) fn show_signed_out_library(&mut self, title: &str) {
        self.clear_page("");
        self.clear_grid(title);
        self.with_app(|a| {
            a.set_loading(false);
            a.set_list_title(title.into());
            a.set_list_subtitle(SharedString::new());
            a.set_empty_text("Bu bölümü görmek için Google hesabınla giriş yap.".into());
            a.set_empty_cta(true);
            a.set_view(V_INFO);
        });
        self.set_label(title);
    }

    fn with_banner(&self) -> Banner {
        self.ui.upgrade().map(|ui| ui.global::<App>().get_banner()).unwrap_or_default()
    }

    pub(super) fn apply_banner_details(&mut self, p: Playlist) {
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
        let need_art = !b.has_art && !p.thumbnails.is_empty();
        self.with_app(|a| a.set_banner(b));
        if need_art {
            self.single_image(&p.thumbnails, 300, |ui, img| {
                let a = ui.global::<App>();
                let mut b = a.get_banner();
                b.art = img;
                b.has_art = true;
                a.set_banner(b);
            });
        }
    }

    pub(super) fn apply_home(&mut self, feed: HomeFeed, first: bool) {
        let mut shelves = feed.shelves;
        // banner: pick a personalized album / playlist from the feed (rotates each launch)
        let candidates: Vec<&ShelfItem> = shelves
            .iter()
            .flat_map(|s| s.items.iter())
            .filter(|i| matches!(i, ShelfItem::Album(_) | ShelfItem::Playlist(_)))
            .collect();
        let banner = if candidates.is_empty() {
            None
        } else {
            let pick = (super::nanos() as usize) % candidates.len();
            Some(candidates[pick].clone())
        };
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
        self.home.continuation = feed.continuation;
        self.home.loading_more = false;
        self.home.loaded = true;
        let has_more = self.home.continuation.is_some();
        self.with_app(|a| {
            a.set_home_shelves(m);
            a.set_home_has_more(has_more);
            a.set_loading(false);
        });
    }

    pub(super) fn apply_home_more(&mut self, feed: HomeFeed) {
        self.home.loading_more = false;
        self.home.continuation = feed.continuation;
        if !feed.shelves.is_empty() {
            self.home.shelves.extend(feed.shelves);
            let m = Self::shelf_model(&self.home.shelves);
            self.with_app(|a| a.set_home_shelves(m));
        }
        let has_more = self.home.continuation.is_some();
        self.with_app(|a| a.set_home_has_more(has_more));
    }

    fn set_banner(&mut self, item: Option<ShelfItem>) {
        let Some(item) = item else {
            self.with_app(|a| a.set_banner(Banner::default()));
            return;
        };
        let mut b = Banner { visible: true, cover: 8, ..Default::default() };
        match &item {
            ShelfItem::Playlist(p) => {
                b.cover = cover_index(&p.id);
                b.kicker = "SEÇİLMİŞ LİSTE".into();
                b.title = p.title.to_uppercase().into();
                b.strong = p.subtitle.clone().unwrap_or_default().into();
                self.send(Request::Playlist { id: p.id.clone(), continuation: None }, Pending::BannerDetails);
            }
            ShelfItem::Album(a) => {
                b.cover = cover_index(&a.browse_id);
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

    fn prefetch_page_tracks(&mut self, limit: usize) {
        if self.want_play.is_some() {
            return;
        }
        let ids: Vec<String> = self
            .page
            .tracks
            .iter()
            .take(limit)
            .map(|t| t.video_id.clone())
            .collect();
        for id in ids {
            if id.starts_with("file://") || self.offline.contains_key(&id) {
                continue;
            }
            // One background resolve at a time (it only ever runs one).
            if self.want_play.is_some() || !self.stream_inflight.is_empty() {
                break;
            }
            if self.valid_stream(&id).is_none() {
                self.request_stream(&id);
            }
        }
    }

    pub(super) fn apply_view(&mut self, resp: Response) {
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
                let can_save = al.audio_playlist_id.is_some();
                let saved = al
                    .audio_playlist_id
                    .as_deref()
                    .is_some_and(|pid| self.user_playlists.iter().any(|u| u.id == pid));
                self.page.shuffle_id = al.audio_playlist_id.clone();
                self.page.saved = saved;
                self.set_page_tracks_unfiltered(al.tracks);
                self.with_app(|a| {
                    a.set_page_can_save(can_save);
                    a.set_page_saved(saved);
                });
                self.prefetch_page_tracks(3);
            }
            Response::Playlist(p) => {
                if matches!(self.route, Route::Library(Lib::Liked)) {
                    let count = p.track_count.map(|n| n as usize).unwrap_or(p.tracks.len());
                    let dur = p.duration_text.clone().unwrap_or_else(|| {
                        let total: u32 = p.tracks.iter().filter_map(|x| x.duration_secs).sum();
                        format!("{} dk", total / 60)
                    });
                    let sub = format!("{count} şarkı · {dur}");
                    let pid = if p.id.is_empty() { "LM".to_string() } else { p.id.clone() };
                    self.page.playlist_id = Some(pid);
                    self.page.owned = false;
                    self.page.continuation = p.continuation;
                    self.set_page_tracks_unfiltered(p.tracks);
                    self.with_app(|a| {
                        a.set_page_owned(false);
                        a.set_list_subtitle(sub.into());
                    });
                } else {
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
                    let saved = !p.owned && self.user_playlists.iter().any(|u| u.id == p.id);
                    self.page.playlist_id = Some(p.id.clone());
                    self.page.owned = p.owned;
                    self.page.saved = saved;
                    self.page.continuation = p.continuation;
                    self.set_page_tracks_unfiltered(p.tracks);
                    self.with_app(|a| {
                        a.set_page_owned(p.owned);
                        a.set_page_can_save(!p.owned);
                        a.set_page_saved(saved);
                    });
                }
                self.prefetch_page_tracks(3);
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
                self.page.artist_id = Some(ar.browse_id.clone());
                self.page.artist_subscribed = ar.subscribed;
                self.page.shuffle_id = ar.shuffle_playlist_id.clone();
                self.page.radio_id = ar.radio_playlist_id.clone();
                let top: Vec<Track> = ar.top_songs.iter().take(5).cloned().collect();
                self.set_page_tracks_unfiltered(top);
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
                let subscribed = ar.subscribed;
                self.with_app(|a| {
                    a.set_artist_subscribed(subscribed);
                    a.set_page_sections(s);
                });
            }
            Response::Tracks(t) => {
                let total: u32 = t.iter().filter_map(|x| x.duration_secs).sum();
                let sub = format!("{} şarkı · {} dk", t.len(), total / 60);
                self.set_page_tracks_unfiltered(t);
                self.with_app(|a| {
                    a.set_list_subtitle(sub.into());
                });
            }
            Response::Albums(v) => self.set_grid(v.into_iter().map(ShelfItem::Album).collect()),
            Response::Artists(v) => self.set_grid(v.into_iter().map(ShelfItem::Artist).collect()),
            Response::Playlists(v) => {
                if matches!(self.route, Route::Library(Lib::Playlists)) {
                    self.set_sidebar_playlists(&v);
                    self.user_playlists = v.clone();
                    self.user_playlists_loaded = true;
                }
                self.set_grid(v.into_iter().map(ShelfItem::Playlist).collect());
            }
            Response::MoodCategories(cats) => {
                self.grid_chips = cats.into_iter().flat_map(|(_, chips)| chips).collect();
                let chips = strings(self.grid_chips.iter().map(|c| c.title.as_str()));
                self.with_app(|a| a.set_grid_chips(chips));
                if !self.grid_chips.is_empty() {
                    self.select_grid_chip(0);
                }
            }
            Response::Shelves(s) => {
                if matches!(self.route, Route::Moods) {
                    let items: Vec<ShelfItem> = s.into_iter().flat_map(|sh| sh.items).collect();
                    self.set_grid(items);
                } else {
                    // Akış collects several shelf responses
                    self.shelves.extend(s);
                    let m = Self::shelf_model(&self.shelves);
                    self.with_app(|a| a.set_shelves(m));
                }
            }
            other => log::debug!("unexpected view response {}", super::resp_name(&other)),
        }
    }

    pub(super) fn apply_more(&mut self, p: Playlist) {
        self.page.loading_more = false;
        self.page.continuation = p.continuation;
        let old_len = self.all_page_tracks.len();
        self.all_page_tracks.extend(p.tracks);
        if self.page_filter.trim().is_empty() {
            let new_len = self.all_page_tracks.len();
            self.filtered_track_indices.extend(old_len..new_len);
            self.page.tracks.extend(self.all_page_tracks[old_len..].iter().cloned());
            let tracks = self.page.tracks.clone();
            if let Some((m, data)) = self.row_models.get_mut(&S_PAGE_TRACKS) {
                for t in &tracks[data.len()..] {
                    m.push(track_row(t));
                }
                *data = tracks;
            }
        } else {
            self.apply_page_filter();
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

    pub(super) fn select_grid_chip(&mut self, i: i32) {
        let Some(chip) = self.grid_chips.get(i as usize).cloned() else { return };
        self.grid.clear();
        self.with_app(|a| {
            a.set_grid_chip(i);
            a.set_grid(ModelRc::default());
            a.set_list_subtitle(format!("{} istasyonları", chip.title).into());
            a.set_loading(true);
        });
        let g = self.gen;
        self.send(Request::MoodPlaylists { params: chip.params }, Pending::View(g));
    }

    pub(super) fn select_home_chip(&mut self, i: i32) {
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

    pub(super) fn load_more(&mut self) {
        match self.route {
            Route::Home => {
                if self.home.loading_more {
                    return;
                }
                let Some(cont) = self.home.continuation.clone() else { return };
                self.home.loading_more = true;
                self.send(Request::Home { continuation: Some(cont) }, Pending::HomeMore);
            }
            Route::Search => self.load_more_search(),
            Route::Playlist(_) | Route::Library(Lib::Liked) => {
                if self.page.loading_more {
                    return;
                }
                let (Some(id), Some(cont)) = (self.page.playlist_id.clone(), self.page.continuation.clone())
                else {
                    return;
                };
                self.page.loading_more = true;
                let g = self.gen;
                self.send(Request::Playlist { id, continuation: Some(cont) }, Pending::More(g));
            }
            _ => {}
        }
    }

    pub(super) fn toggle_subscribe(&mut self) {
        if !self.signed_in {
            self.toast("Abone olmak için Google hesabınla giriş yap");
            return;
        }
        let Some(channel_id) = self.page.artist_id.clone() else { return };
        let prev = self.page.artist_subscribed;
        let next = !prev;
        self.page.artist_subscribed = next;
        self.with_app(|a| a.set_artist_subscribed(next));
        self.send(
            Request::Subscribe { channel_id: channel_id.clone(), subscribe: next },
            Pending::Subscribe { channel_id, prev },
        );
        self.toast(if next { "Abone olundu" } else { "Abonelikten çıkıldı" });
    }

    pub(super) fn create_playlist(&mut self, title: String, privacy_idx: i32) {
        let title = title.trim().to_string();
        if title.is_empty() {
            return;
        }
        if !self.signed_in {
            self.toast("Çalma listesi oluşturmak için Google hesabınla giriş yap");
            return;
        }
        let privacy = ytm_core::PlaylistPrivacy::from_index(privacy_idx);
        self.send(
            Request::CreatePlaylist {
                title,
                description: String::new(),
                video_ids: Vec::new(),
                privacy,
            },
            Pending::CreatePlaylist { added_track: false },
        );
    }

    pub(super) fn delete_playlist(&mut self) {
        if !self.page.owned {
            return;
        }
        let Some(playlist_id) = self.page.playlist_id.clone() else { return };
        self.send(Request::DeletePlaylist { playlist_id }, Pending::DeletePlaylist);
    }

    pub(super) fn rename_playlist(&mut self, title: String) {
        let title = title.trim().to_string();
        if title.is_empty() || !self.page.owned {
            return;
        }
        let Some(playlist_id) = self.page.playlist_id.clone() else { return };
        if let Some(ui) = self.ui.upgrade() {
            let a = ui.global::<App>();
            let mut h = a.get_page();
            h.title = title.as_str().into();
            a.set_page(h);
        }
        self.set_label(&title);
        self.send(Request::RenamePlaylist { playlist_id, title }, Pending::RenamePlaylist);
    }

    pub(super) fn toggle_save_playlist(&mut self) {
        if !self.signed_in {
            self.toast("Kitaplığa kaydetmek için Google hesabınla giriş yap");
            return;
        }
        let target_id = self
            .page
            .playlist_id
            .clone()
            .or_else(|| self.page.shuffle_id.clone());
        let Some(playlist_id) = target_id else { return };
        let prev = self.page.saved;
        let next = !prev;
        self.page.saved = next;
        self.with_app(|a| a.set_page_saved(next));
        self.send(
            Request::SavePlaylist { playlist_id, save: next },
            Pending::SavePlaylist { prev },
        );
    }

    pub(super) fn open_playlist_picker(&mut self, video_id: String) {
        if !self.signed_in {
            self.toast("Çalma listesine eklemek için Google hesabınla giriş yap");
            return;
        }
        self.picker_video_id = Some(video_id);
        if self.user_playlists_loaded {
            let titles = strings(self.user_playlists.iter().map(|p| p.title.as_str()));
            self.with_app(|a| {
                a.set_picker_playlists(titles);
                a.set_picker_loading(false);
                a.set_picker_tick(a.get_picker_tick() + 1);
            });
        } else {
            self.with_app(|a| {
                a.set_picker_playlists(ModelRc::default());
                a.set_picker_loading(true);
                a.set_picker_tick(a.get_picker_tick() + 1);
            });
            self.send(Request::LibraryPlaylists, Pending::PickerPlaylists);
        }
    }

    pub(super) fn add_current_to_playlist(&mut self) {
        if let Some(id) = self.current_id().map(str::to_string) {
            self.open_playlist_picker(id);
        }
    }

    pub(super) fn pick_playlist(&mut self, idx: i32) {
        let Some(video_id) = self.picker_video_id.take() else { return };
        let Some(pl) = self.user_playlists.get(idx.max(0) as usize).cloned() else { return };
        self.send(
            Request::AddToPlaylist { playlist_id: pl.id, video_ids: vec![video_id] },
            Pending::AddToPlaylist { title: pl.title },
        );
    }

    pub(super) fn create_and_add_playlist(&mut self, title: String, privacy_idx: i32) {
        let title = title.trim().to_string();
        if title.is_empty() {
            return;
        }
        let video_ids = self.picker_video_id.take().into_iter().collect::<Vec<_>>();
        let added_track = !video_ids.is_empty();
        let privacy = ytm_core::PlaylistPrivacy::from_index(privacy_idx);
        self.send(
            Request::CreatePlaylist {
                title,
                description: String::new(),
                video_ids,
                privacy,
            },
            Pending::CreatePlaylist { added_track },
        );
    }

    pub(super) fn play_page(&mut self, shuffle: bool) {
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

    pub(super) fn page_extra(&mut self) {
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
                    self.save_session();
                }
                self.toast(&format!("{n} şarkı sıraya eklendi"));
            }
        }
    }
}
