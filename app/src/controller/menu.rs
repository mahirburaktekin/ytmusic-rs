//! Track context menu actions, stats for nerds & update links.

use std::io::Write;
use std::process::{Command, Stdio};

use slint::{ModelRc, VecModel};
use ytm_core::{LikeStatus, Request};

use crate::MenuEntry;

use super::{Controller, MenuAction, Pending, Route, S_PAGE_TRACKS, S_QUEUE};

// 24x24 SVG icon paths matching `Icons` in `ui/theme.slint`.
const IC_PLAY: &str = "M7 4.5v15l13 -7.5z";
const IC_QUEUE: &str = "M4 6h16 M4 12h10 M4 18h8 M16 15l5 3 -5 3z";
const IC_PLUS: &str = "M12 5v14 M5 12h14";
const IC_RADIO: &str = "M4.9 19.1a10 10 0 0 1 0 -14.2 M19.1 4.9a10 10 0 0 1 0 14.2 M7.8 16.2a6 6 0 0 1 0 -8.4 M16.2 7.8a6 6 0 0 1 0 8.4 M12 10a2 2 0 1 0 0 4a2 2 0 1 0 0 -4";
const IC_HEART: &str = "M12 20s-7 -4.5 -9 -9a5 5 0 0 1 9 -3a5 5 0 0 1 9 3c-2 4.5 -9 9 -9 9z";
const IC_THUMBS_DOWN: &str = "M10 15v4a3 3 0 0 0 3 3l4 -9V2H5.72a2 2 0 0 0 -2 1.7l-1.38 9a2 2 0 0 0 2 2.3H10z M17 2h2.67A2.31 2.31 0 0 1 22 4v7a2.31 2.31 0 0 1 -2.33 2H17";
const IC_PLAYLIST: &str = "M3 6h14 M3 12h10 M3 18h7 M17 18a2 2 0 1 0 0 -4a2 2 0 1 0 0 4 M19 16V8l3 -1";
const IC_DOWNLOAD: &str = "M12 3v12 M7 11l5 5 5-5 M5 20h14";
const IC_LINK: &str = "M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71 M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71";
const IC_MIC: &str = "M12 2a3 3 0 0 0 -3 3v7a3 3 0 0 0 6 0V5a3 3 0 0 0 -3 -3z M19 10v2a7 7 0 0 1 -14 0v-2 M12 19v3 M8 22h8";
const IC_DISC: &str = "M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0 -20 M12 9a3 3 0 1 0 0 6a3 3 0 1 0 0 -6";
const IC_TRASH: &str = "M3 6h18 M8 6V4h8v2 M19 6l-1 14H6L5 6";
const IC_UP: &str = "M12 19V5 M5 12l7-7 7 7";
const IC_DOWN: &str = "M12 5v14 M5 12l7 7 7-7";
const IC_INFO: &str = "M12 2a10 10 0 1 0 0 20a10 10 0 1 0 0 -20 M12 16v-4 M12 8h.01";
const IC_MOON: &str = "M21 12.79A9 9 0 1 1 11.21 3 7 7 0 0 0 21 12.79z";

impl Controller {
    fn show_menu(&mut self, items: Vec<(&str, &str, MenuAction)>, x: f32, y: f32) {
        let entries: Vec<MenuEntry> = items
            .iter()
            .map(|(label, icon, _)| MenuEntry {
                label: (*label).into(),
                icon: (*icon).into(),
            })
            .collect();
        let model = ModelRc::new(VecModel::from(entries));
        self.menu = items.into_iter().map(|(_, _, a)| a).collect();
        self.with_app(|a| {
            a.set_menu_items(model);
            a.set_menu_x(x);
            a.set_menu_y(y);
            a.set_menu_tick(a.get_menu_tick() + 1);
        });
    }

    pub(super) fn track_menu(&mut self, src: i32, idx: i32, x: f32, y: f32) {
        let Some(t) = self.track_at(src, idx) else { return };
        let is_local = t.video_id.starts_with("file://");
        let mut items: Vec<(&str, &str, MenuAction)> = Vec::new();
        if src == S_QUEUE {
            let start = self.queue.position().map_or(0, |p| p + 1);
            let pos = start + idx.max(0) as usize;
            items.push(("Şimdi çal", IC_PLAY, MenuAction::QueuePlay(pos)));
            if pos > start {
                items.push(("Yukarı taşı", IC_UP, MenuAction::QueueMove(pos, pos - 1)));
            }
            if pos + 1 < self.queue.len() {
                items.push(("Aşağı taşı", IC_DOWN, MenuAction::QueueMove(pos, pos + 1)));
            }
            items.push(("Sıradakine taşı", IC_QUEUE, MenuAction::QueueMoveNext(pos)));
            items.push(("Sıradan çıkar", IC_TRASH, MenuAction::QueueRemove(pos)));
        } else {
            items.push(("Sıradakine ekle", IC_QUEUE, MenuAction::PlayNext(t.clone())));
            items.push(("Sıranın sonuna ekle", IC_PLUS, MenuAction::AddToQueue(t.clone())));
            if !is_local {
                items.push(("Radyo başlat", IC_RADIO, MenuAction::Radio(t.clone())));
            }
        }
        if !is_local {
            let status = self.liked.get(&t.video_id).copied().unwrap_or(t.like_status);
            items.push((
                if status == LikeStatus::Like { "Favorilerden çıkar" } else { "Favorilere ekle" },
                IC_HEART,
                MenuAction::Like(t.clone()),
            ));
            items.push((
                if status == LikeStatus::Dislike { "Beğenmemeyi kaldır" } else { "Beğenme" },
                IC_THUMBS_DOWN,
                MenuAction::Dislike(t.clone()),
            ));
            items.push(("Çalma listesine ekle", IC_PLAYLIST, MenuAction::AddToPlaylist(t.clone())));
            if src == S_PAGE_TRACKS
                && matches!(self.route, Route::Playlist(_))
                && self.page.owned
                && t.set_video_id.is_some()
            {
                items.push((
                    "Listeden çıkar",
                    IC_TRASH,
                    MenuAction::RemoveFromPlaylist { index: idx.max(0) as usize, track: t.clone() },
                ));
            }
            if self.offline.contains_key(&t.video_id) {
                items.push(("İndirilenlerden sil", IC_TRASH, MenuAction::DeleteDownload(t.video_id.clone())));
            } else {
                items.push(("İndir", IC_DOWNLOAD, MenuAction::Download(t.clone())));
            }
            items.push(("Bağlantıyı kopyala", IC_LINK, MenuAction::CopyLink(t.video_id.clone())));
        }
        if let Some(id) = t.artists.first().and_then(|a| a.id.clone()) {
            items.push(("Sanatçıya git", IC_MIC, MenuAction::GoArtist(id)));
        }
        if let Some(id) = t.album.as_ref().and_then(|a| a.id.clone()) {
            items.push(("Albüme git", IC_DISC, MenuAction::GoAlbum(id)));
        }
        self.show_menu(items, x, y);
    }

    pub(super) fn open_current_menu(&mut self, x: f32, y: f32) {
        let Some(t) = self.current.clone() else { return };
        let is_local = t.video_id.starts_with("file://");
        let mut items: Vec<(&str, &str, MenuAction)> = Vec::new();
        if !is_local {
            items.push(("Radyo başlat", IC_RADIO, MenuAction::Radio(t.clone())));
            let status = self.liked.get(&t.video_id).copied().unwrap_or(t.like_status);
            items.push((
                if status == LikeStatus::Like { "Favorilerden çıkar" } else { "Favorilere ekle" },
                IC_HEART,
                MenuAction::Like(t.clone()),
            ));
            items.push((
                if status == LikeStatus::Dislike { "Beğenmemeyi kaldır" } else { "Beğenme" },
                IC_THUMBS_DOWN,
                MenuAction::Dislike(t.clone()),
            ));
            items.push(("Çalma listesine ekle", IC_PLAYLIST, MenuAction::AddToPlaylist(t.clone())));
            if self.offline.contains_key(&t.video_id) {
                items.push(("İndirilenlerden sil", IC_TRASH, MenuAction::DeleteDownload(t.video_id.clone())));
            } else {
                items.push(("İndir", IC_DOWNLOAD, MenuAction::Download(t.clone())));
            }
            items.push(("Bağlantıyı kopyala", IC_LINK, MenuAction::CopyLink(t.video_id.clone())));
        }
        if let Some(id) = t.artists.first().and_then(|a| a.id.clone()) {
            items.push(("Sanatçıya git", IC_MIC, MenuAction::GoArtist(id)));
        }
        if let Some(id) = t.album.as_ref().and_then(|a| a.id.clone()) {
            items.push(("Albüme git", IC_DISC, MenuAction::GoAlbum(id)));
        }
        if self.sleep_timer_mode != 0 {
            items.push(("Uyku zamanlayıcısını kapat", IC_MOON, MenuAction::SleepTimer(0)));
        } else {
            items.push(("Uyku zamanlayıcısı (30 dk)", IC_MOON, MenuAction::SleepTimer(30)));
            items.push(("Uyku zamanlayıcısı (Şarkı sonu)", IC_MOON, MenuAction::SleepTimer(-1)));
        }
        items.push(("Sırayı kapat", IC_TRASH, MenuAction::ClearQueue));
        items.push(("Meraklısı için istatistikler", IC_INFO, MenuAction::ShowStats));
        self.show_menu(items, x, y);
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
                let real_idx = self.filtered_track_indices.get(index).copied().unwrap_or(index);
                if real_idx < self.all_page_tracks.len() {
                    self.all_page_tracks.remove(real_idx);
                    self.apply_page_filter();
                } else {
                    if index < self.page.tracks.len() {
                        self.page.tracks.remove(index);
                    }
                    if let Some((m, data)) = self.row_models.get_mut(&S_PAGE_TRACKS) {
                        if index < data.len() {
                            data.remove(index);
                            m.remove(index);
                        }
                    }
                }
                self.toast("Listeden çıkarıldı");
            }
            MenuAction::Download(t) => self.start_download(t),
            MenuAction::DeleteDownload(id) => self.delete_download(id),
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
                    self.recovery.reset();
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
            MenuAction::ClearQueue => self.clear_queue(),
            MenuAction::ShowStats => self.open_stats(),
            MenuAction::SleepTimer(mins) => self.set_sleep_timer(mins),
        }
    }

    pub(super) fn refresh_stats(&self) {
        let Some(t) = self.current.as_ref() else { return };
        let id = t.video_id.clone();
        let is_local = id.starts_with("file://");
        let info = self.streams.get(&id);
        let codec = if is_local {
            "Yerel dosya".to_string()
        } else {
            info.map(|s| s.mime.clone()).unwrap_or_else(|| "—".into())
        };
        let bitrate = info
            .filter(|s| s.bitrate > 0)
            .map(|s| format!("{} kbps", s.bitrate / 1000))
            .unwrap_or_else(|| "—".into());
        let loudness = info
            .and_then(|s| s.loudness_db)
            .map(|l| format!("{l:.1} dB"))
            .unwrap_or_else(|| "—".into());
        let size = info
            .and_then(|s| s.content_length)
            .map(|bytes| {
                if bytes >= 1_048_576 {
                    format!("{:.2} MB", bytes as f64 / 1_048_576.0)
                } else {
                    format!("{:.0} KB", bytes as f64 / 1024.0)
                }
            })
            .unwrap_or_else(|| "—".into());
        let buffer = format!("{}%", (self.last_buffered * 100.0).round() as u32);
        let quality = match self.prefs.audio_quality.as_str() {
            "low" => "Düşük",
            "normal" => "Normal",
            _ => "Yüksek",
        };
        self.with_app(|a| {
            a.set_stats_video_id(id.into());
            a.set_stats_codec(codec.into());
            a.set_stats_bitrate(bitrate.into());
            a.set_stats_loudness(loudness.into());
            a.set_stats_size(size.into());
            a.set_stats_buffer(buffer.into());
            a.set_stats_quality(quality.into());
        });
    }

    pub(super) fn open_stats(&mut self) {
        if self.current.is_none() {
            return;
        }
        self.refresh_stats();
        self.with_app(|a| a.set_stats_tick(a.get_stats_tick() + 1));
    }

    pub(super) fn open_update_url(&mut self) {
        if self.update_url.is_empty() {
            return;
        }
        let url = self.update_url.clone();
        let ok = open_external_url(&url);
        if !ok {
            if copy_to_clipboard(&url) {
                self.toast("Tarayıcı açılamadı, bağlantı kopyalandı");
            } else {
                self.toast("Tarayıcı açılamadı");
            }
        }
    }

    pub(super) fn copy_update_url(&mut self) {
        if self.update_url.is_empty() {
            return;
        }
        if copy_to_clipboard(&self.update_url) {
            self.toast("İndirme bağlantısı kopyalandı");
        } else {
            self.toast("Pano aracı bulunamadı");
        }
    }

    pub(super) fn refresh_logs(&self) {
        let text = crate::config::recent_logs();
        let entries = crate::config::load_start_times();
        let (st_text, st_summary) = crate::config::format_start_times(&entries);
        self.with_app(|a| {
            a.set_log_text(text.into());
            a.set_start_times_text(st_text.into());
            a.set_start_times_summary(st_summary.into());
        });
    }

    pub(super) fn copy_logs(&mut self) {
        let text = crate::config::recent_logs();
        if text.is_empty() {
            self.toast("Kopyalanacak kayıt yok");
            return;
        }
        if copy_to_clipboard(&text) {
            self.toast("Günlük kopyalandı");
        } else {
            self.toast("Pano aracı bulunamadı");
        }
    }

    pub(super) fn clear_logs(&mut self) {
        crate::config::clear_logs();
        self.with_app(|a| a.set_log_text(slint::SharedString::new()));
        self.toast("Günlük temizlendi");
    }

    pub(super) fn copy_start_times(&mut self) {
        let entries = crate::config::load_start_times();
        let (text, summary) = crate::config::format_start_times(&entries);
        if text.is_empty() {
            self.toast("Kopyalanacak süre kaydı yok");
            return;
        }
        let full = format!("{summary}\n\n{text}");
        if copy_to_clipboard(&full) {
            self.toast("Başlatma süreleri kopyalandı");
        } else {
            self.toast("Pano aracı bulunamadı");
        }
    }

    pub(super) fn clear_start_times(&mut self) {
        crate::config::clear_start_times();
        self.with_app(|a| {
            a.set_start_times_text(slint::SharedString::new());
            a.set_start_times_summary("Henüz kayıt yok.".into());
        });
        self.toast("Başlatma süreleri temizlendi");
    }
}

pub(super) fn open_external_url(url: &str) -> bool {
    #[cfg(target_os = "windows")]
    {
        Command::new("cmd")
            .args(["/C", "start", "", url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        Command::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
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
