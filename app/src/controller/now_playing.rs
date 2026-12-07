//! Now Playing sidebar tabs (Up Next, Lyrics, Related, Comments).

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use ytm_core::{Comment, Lyrics, Request, Shelf as CoreShelf};

use crate::convert::strings;
use crate::{App, CommentItem};

use super::{Controller, Pending, Watch};

impl Controller {
    pub(super) fn select_np_tab(&mut self, i: i32) {
        self.with_app(|a| a.set_np_tab(i));
        self.np_tab_needs();
    }

    /// Fetch lyrics / related / comments for the visible tab (or Focus Mode), lazily.
    pub(super) fn np_tab_needs(&mut self) {
        let (tab, focus_open) = self
            .ui
            .upgrade()
            .map(|u| {
                let a = u.global::<App>();
                (a.get_np_tab(), a.get_focus_open())
            })
            .unwrap_or((0, false));
        let want_lyrics = tab == 1 || focus_open;
        let want_related = tab == 2;
        let want_comments = tab == 3;
        let Some(id) = self.current_id().map(str::to_string) else { return };
        if !want_lyrics && !want_related && !want_comments {
            return;
        }
        if id.starts_with("file://") {
            self.with_app(|a| {
                a.set_lyrics_note("Yerel dosyalar için sözler kullanılamaz.".into());
                a.set_related_note("Yerel dosyalar için ilgili içerik kullanılamaz.".into());
                a.set_comments_note("Yerel dosyalar için yorumlar kullanılamaz.".into());
            });
            return;
        }
        if want_comments && self.comments_for.as_deref() != Some(id.as_str()) {
            self.comments_for = Some(id.clone());
            self.with_app(|a| a.set_comments_note("Yorumlar yükleniyor…".into()));
            self.send(Request::Comments { video_id: id.clone() }, Pending::Comments(id.clone()));
        }
        if !want_lyrics && !want_related {
            return;
        }
        let Some(meta) = self.watch_meta.get(&id).cloned() else {
            // Check !radio_inflight BEFORE inserting into meta_inflight so we don't
            // poison meta_inflight when radio is still in-flight.
            if !self.radio_inflight && self.meta_inflight.insert(id.clone()) {
                self.send(
                    Request::WatchPlaylist { video_id: Some(id.clone()), playlist_id: None, radio: false },
                    Pending::Watch(Watch::Meta(id)),
                );
            }
            return;
        };
        if want_lyrics && self.lyrics_for.as_deref() != Some(id.as_str()) {
            self.lyrics_for = Some(id.clone());
            match meta.lyrics {
                Some(b) => {
                    self.with_app(|a| a.set_lyrics_note("Sözler yükleniyor…".into()));
                    self.send(Request::Lyrics { browse_id: b }, Pending::Lyrics(id.clone()));
                }
                None => self.apply_lyrics(None),
            }
        }
        if want_related && self.related_for.as_deref() != Some(id.as_str()) {
            self.related_for = Some(id.clone());
            match meta.related {
                Some(b) => {
                    self.with_app(|a| a.set_related_note("İlgili içerik yükleniyor…".into()));
                    self.send(Request::Related { browse_id: b }, Pending::Related(id));
                }
                None => self.with_app(|a| a.set_related_note("İlgili içerik yok.".into())),
            }
        }
    }

    pub(super) fn seek_lyric(&mut self, idx: i32) {
        if let Some(&ms) = self.synced.get(idx.max(0) as usize) {
            self.seek_to(std::time::Duration::from_millis(ms as u64));
        }
    }

    pub(super) fn apply_lyrics(&mut self, l: Option<Lyrics>) {
        self.last_line = -2;
        match l {
            Some(l) if !l.synced.is_empty() => {
                self.synced = l.synced.iter().map(|s| s.start_ms).collect();
                let lines = strings(l.synced.iter().map(|s| s.text.as_str()));
                let src = l.source.unwrap_or_default();
                self.with_app(|a| {
                    a.set_lyrics(lines);
                    a.set_lyrics_synced(true);
                    a.set_lyrics_source(src.into());
                    a.set_lyrics_note(SharedString::new());
                });
                self.update_position_ui();
            }
            Some(l) if !l.text.trim().is_empty() => {
                self.synced.clear();
                let lines = strings(l.text.lines());
                let src = l.source.unwrap_or_default();
                self.with_app(|a| {
                    a.set_lyrics(lines);
                    a.set_lyrics_synced(false);
                    a.set_lyrics_source(src.into());
                    a.set_lyric_line(-1);
                    a.set_lyrics_note(SharedString::new());
                });
            }
            _ => {
                self.synced.clear();
                self.with_app(|a| {
                    a.set_lyrics(ModelRc::default());
                    a.set_lyrics_synced(false);
                    a.set_lyrics_source(SharedString::new());
                    a.set_lyrics_note("Bu şarkı için söz bulunamadı.".into());
                });
            }
        }
    }

    pub(super) fn apply_related(&mut self, shelves: Vec<CoreShelf>) {
        self.related = shelves.into_iter().flat_map(|s| s.items).collect();
        let empty = self.related.is_empty();
        let m = Self::card_model(&self.related);
        self.with_app(|a| {
            a.set_related(m);
            a.set_related_note(if empty { "İlgili içerik yok.".into() } else { SharedString::new() });
        });
    }

    pub(super) fn apply_comments(&mut self, list: Vec<Comment>) {
        let empty = list.is_empty();
        let items: Vec<CommentItem> = list
            .into_iter()
            .map(|c| CommentItem {
                author: c.author.into(),
                text: c.text.into(),
                likes: c.likes.into(),
                published: c.published.into(),
            })
            .collect();
        let model = ModelRc::new(VecModel::from(items));
        self.with_app(|a| {
            a.set_comments(model);
            a.set_comments_note(if empty { "Bu parça için yorum yok.".into() } else { SharedString::new() });
        });
    }

    pub(super) fn on_lyrics_error(&mut self, video_id: &str) {
        if self.current_id() == Some(video_id) {
            self.synced.clear();
            self.with_app(|a| {
                a.set_lyrics(ModelRc::default());
                a.set_lyrics_synced(false);
                a.set_lyrics_source(SharedString::new());
                a.set_lyrics_note("Sözler yüklenemedi.".into());
            });
        }
    }

    pub(super) fn on_related_error(&mut self, video_id: &str) {
        if self.current_id() == Some(video_id) {
            self.related.clear();
            self.with_app(|a| {
                a.set_related(ModelRc::default());
                a.set_related_note("İlgili içerik yüklenemedi.".into());
            });
        }
    }

    pub(super) fn on_comments_error(&mut self, video_id: &str) {
        if self.current_id() == Some(video_id) {
            self.with_app(|a| {
                a.set_comments(ModelRc::default());
                a.set_comments_note("Yorumlar yüklenemedi.".into());
            });
        }
    }

    pub(super) fn on_meta_error(&mut self, video_id: &str) {
        self.meta_inflight.remove(video_id);
        if self.current_id() == Some(video_id) {
            self.with_app(|a| {
                if self.lyrics_for.is_none() {
                    a.set_lyrics_note("Sözler yüklenemedi.".into());
                }
                if self.related_for.is_none() {
                    a.set_related_note("İlgili içerik yüklenemedi.".into());
                }
            });
        }
    }
}
