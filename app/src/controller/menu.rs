//! Track context menu actions.

use ytm_core::LikeStatus;

use crate::convert::strings;

use super::{Controller, MenuAction, Route, S_QUEUE};

impl Controller {
    pub(super) fn track_menu(&mut self, src: i32, idx: i32, x: f32, y: f32) {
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

    pub(super) fn menu_action(&mut self, i: i32) {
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
                    self.consecutive_failures = 0;
                    self.retried_stream.clear();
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
}
