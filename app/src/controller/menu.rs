//! Track context menu actions.

use std::io::Write;
use std::process::{Command, Stdio};

use ytm_core::{LikeStatus, Request};

use crate::convert::strings;

use super::{Controller, MenuAction, Pending, Route, S_PAGE_TRACKS, S_QUEUE};

impl Controller {
    pub(super) fn track_menu(&mut self, src: i32, idx: i32, x: f32, y: f32) {
        let Some(t) = self.track_at(src, idx) else { return };
        let mut items: Vec<(&str, MenuAction)> = Vec::new();
        if src == S_QUEUE {
            let start = self.queue.position().map_or(0, |p| p + 1);
            let pos = start + idx.max(0) as usize;
            items.push(("Şimdi çal", MenuAction::QueuePlay(pos)));
            if pos > start {
                items.push(("Yukarı taşı", MenuAction::QueueMove(pos, pos - 1)));
            }
            if pos + 1 < self.queue.len() {
                items.push(("Aşağı taşı", MenuAction::QueueMove(pos, pos + 1)));
            }
            items.push(("Sıradakine taşı", MenuAction::QueueMoveNext(pos)));
            items.push(("Sıradan çıkar", MenuAction::QueueRemove(pos)));
        } else {
            items.push(("Sıradakine ekle", MenuAction::PlayNext(t.clone())));
            items.push(("Sıranın sonuna ekle", MenuAction::AddToQueue(t.clone())));
            items.push(("Radyo başlat", MenuAction::Radio(t.clone())));
        }
        let status = self.liked.get(&t.video_id).copied().unwrap_or(t.like_status);
        items.push((
            if status == LikeStatus::Like { "Favorilerden çıkar" } else { "Favorilere ekle" },
            MenuAction::Like(t.clone()),
        ));
        items.push((
            if status == LikeStatus::Dislike { "Beğenmemeyi kaldır" } else { "Beğenme" },
            MenuAction::Dislike(t.clone()),
        ));
        items.push(("Çalma listesine ekle", MenuAction::AddToPlaylist(t.clone())));
        if src == S_PAGE_TRACKS
            && matches!(self.route, Route::Playlist(_))
            && self.page.owned
            && t.set_video_id.is_some()
        {
            items.push((
                "Listeden çıkar",
                MenuAction::RemoveFromPlaylist { index: idx.max(0) as usize, track: t.clone() },
            ));
        }
        items.push(("Bağlantıyı kopyala", MenuAction::CopyLink(t.video_id.clone())));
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
                    self.save_session();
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
                    self.save_session();
                }
                self.toast("Sıranın sonuna eklendi");
            }
            MenuAction::Radio(t) => self.play_single(t),
            MenuAction::Like(t) => self.rate_as(&t, LikeStatus::Like),
            MenuAction::Dislike(t) => self.rate_as(&t, LikeStatus::Dislike),
            MenuAction::AddToPlaylist(t) => self.open_playlist_picker(t.video_id),
            MenuAction::RemoveFromPlaylist { index, track } => {
                let Some(playlist_id) = self.page.playlist_id.clone() else { return };
                self.send(
                    Request::RemoveFromPlaylist { playlist_id, tracks: vec![track] },
                    Pending::RemoveFromPlaylist,
                );
                if index < self.page.tracks.len() {
                    self.page.tracks.remove(index);
                }
                if let Some((m, data)) = self.row_models.get_mut(&S_PAGE_TRACKS) {
                    if index < data.len() {
                        data.remove(index);
                        m.remove(index);
                    }
                }
                self.toast("Listeden çıkarıldı");
            }
            MenuAction::CopyLink(video_id) => {
                let url = format!("https://music.youtube.com/watch?v={video_id}");
                if copy_to_clipboard(&url) {
                    self.toast("Bağlantı kopyalandı");
                } else {
                    self.toast("Pano aracı bulunamadı");
                }
            }
            MenuAction::GoArtist(id) => self.go(Route::Artist(id), true),
            MenuAction::GoAlbum(id) => self.go(Route::Album(id), true),
            MenuAction::QueuePlay(p) => {
                if self.queue.jump(p).is_some() {
                    self.consecutive_failures = 0;
                    self.retried_stream.clear();
                    self.play_current();
                }
            }
            MenuAction::QueueMove(from, to) => {
                self.queue.move_item(from, to);
                self.preloaded.clear();
                self.refresh_queue();
                self.after_load_if_loaded();
                self.save_session();
            }
            MenuAction::QueueMoveNext(p) => {
                if let Some(c) = self.queue.position() {
                    self.queue.move_item(p, c + 1);
                }
                self.preloaded.clear();
                self.refresh_queue();
                self.after_load_if_loaded();
                self.save_session();
            }
            MenuAction::QueueRemove(p) => {
                self.queue.remove(p);
                self.preloaded.clear();
                self.refresh_queue();
                self.after_load_if_loaded();
                self.save_session();
            }
        }
    }
}

fn try_clipboard_cmd(program: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(text.as_bytes()).is_err() {
            return false;
        }
    }
    child.wait().is_ok_and(|s| s.success())
}

fn copy_to_clipboard(text: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        try_clipboard_cmd("clip.exe", &[], text)
    }
    #[cfg(target_os = "macos")]
    {
        try_clipboard_cmd("pbcopy", &[], text)
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        try_clipboard_cmd("wl-copy", &[], text)
            || try_clipboard_cmd("xclip", &["-selection", "clipboard"], text)
            || try_clipboard_cmd("xsel", &["--clipboard", "--input"], text)
    }
}
