//! Playback state machine, queue management, stream resolution & player events.

use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use slint::{ComponentHandle, Image, ModelRc, SharedString, TimerMode, VecModel};
use ytm_core::{
    LikeStatus, PlaybackState, PlayerCommand, PlayerEvent, RepeatMode, Request, SearchFilter,
    StreamInfo, StreamQuality, Track, WatchPlaylist,
};

use crate::convert::{clock, cover_index, duration_text};
use crate::media_controls::{MediaAction, TrackMeta};
use crate::App;

use super::theme::{dominant_rgb, placeholder_wave, resample_wave};
use super::{
    dispatch, friendly_error, nanos, Controller, Pending, Route, Watch, WatchMeta,
    MAX_CONSECUTIVE_FAILURES, PX_NOW, S_HOME_RECENT, S_PAGE_TRACKS, S_QUEUE, S_SEARCH_SONGS,
    S_SEARCH_VIDEOS, WAVE_BARS,
};

pub(super) fn stream_quality(s: &str) -> StreamQuality {
    match s {
        "low" => StreamQuality::Low,
        "normal" => StreamQuality::Normal,
        _ => StreamQuality::High,
    }
}

impl Controller {
    pub(super) fn current_id(&self) -> Option<&str> {
        self.current.as_ref().map(|t| t.video_id.as_str())
    }

    pub(super) fn sync_media_metadata(&mut self) {
        let Some(t) = self.current.as_ref() else { return };
        let cover_url = crate::thumbs::pick(&t.thumbnails, PX_NOW).map(str::to_string);
        let meta = TrackMeta {
            title: t.title.clone(),
            artist: t.artist_line(),
            album: t.album.as_ref().map(|a| a.name.clone()),
            cover_url,
            duration: self.duration.or_else(|| t.duration_secs.map(|s| Duration::from_secs(s as u64))),
        };
        self.media.set_metadata(&meta);
    }

    pub(super) fn sync_media_playback(&mut self, stopped: bool) {
        let pos = if stopped { None } else { Some(self.position) };
        self.media.set_playback(self.playing, stopped, pos);
    }

    pub(super) fn on_media_action(&mut self, action: MediaAction) {
        match action {
            MediaAction::Play => {
                if !self.playing {
                    self.play_pause();
                }
            }
            MediaAction::Pause => {
                if self.playing {
                    self.play_pause();
                }
            }
            MediaAction::Toggle => self.play_pause(),
            MediaAction::Next => self.next(),
            MediaAction::Previous => self.previous(),
            MediaAction::Stop => self.stop(),
            MediaAction::SeekTo(pos) => self.seek_to(pos),
        }
    }

    pub fn on_tray_play_pause(&mut self) {
        self.play_pause();
    }

    pub fn on_tray_next(&mut self) {
        self.next();
    }

    pub fn on_tray_previous(&mut self) {
        self.previous();
    }

    pub(super) fn valid_stream(&self, video_id: &str) -> Option<StreamInfo> {
        let info = self.streams.get(video_id)?;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        match info.expires_at {
            Some(exp) if exp <= now + 60 => None,
            _ => Some(info.clone()),
        }
    }

    pub(super) fn request_stream(&mut self, video_id: &str) {
        if video_id.starts_with("file://") {
            return;
        }
        if self.stream_inflight.insert(video_id.to_string()) {
            self.send(
                Request::Stream { video_id: video_id.to_string() },
                Pending::Stream(video_id.to_string()),
            );
        }
    }

    /// Replace the queue with `tracks` and start at `start`.
    pub(super) fn play_list(&mut self, tracks: Vec<Track>, start: usize, shuffle: bool) {
        if tracks.is_empty() {
            return;
        }
        let start = if shuffle { (nanos() as usize) % tracks.len() } else { start.min(tracks.len() - 1) };
        if shuffle {
            self.queue.set_shuffle(true);
        }
        self.queue.set(tracks, start);
        self.radio_inflight = false;
        self.advance_after_extend = false;
        self.consecutive_failures = 0;
        self.retried_stream.clear();
        self.preloaded.clear();
        self.with_app(|a| a.set_shuffle(self.queue.is_shuffled()));
        self.play_current();
    }

    /// Play one song; "Sıradaki" is filled from its radio (autoplay).
    pub(super) fn play_single(&mut self, t: Track) {
        let id = t.video_id.clone();
        let is_local = id.starts_with("file://");
        self.queue.set(vec![t], 0);
        self.radio_inflight = !is_local;
        self.advance_after_extend = false;
        self.consecutive_failures = 0;
        self.retried_stream.clear();
        self.preloaded.clear();
        self.play_current();
        if !is_local {
            self.send(
                Request::WatchPlaylist { video_id: Some(id.clone()), playlist_id: None, radio: true },
                Pending::Watch(Watch::Radio(id)),
            );
        }
    }

    /// Restore a previously saved queue and track position in paused state (no audio blast on startup).
    pub(super) fn restore_session(&mut self, session: crate::config::SavedSession) {
        self.queue = session.queue;
        self.queue.repeat = self.prefs.repeat;
        let Some(t) = self.queue.current().cloned() else { return };
        let id = t.video_id.clone();
        let dur = t.duration_secs.map(|s| Duration::from_secs(s as u64));
        let pos = match dur {
            Some(d) => Duration::from_secs(session.position_secs).min(d),
            None => Duration::from_secs(session.position_secs),
        };
        self.position = pos;
        self.duration = dur;
        self.playing = false;
        self.restored_paused = true;
        self.restored_seek = Some(pos);
        self.last_secs = u64::MAX;
        self.last_bars = -1;
        self.last_progress = -1.0;
        self.last_line = -2;
        self.last_buffered = 0.0;
        let status = self.liked.get(&id).copied().unwrap_or(t.like_status);
        self.with_app(|a| {
            a.set_has_track(true);
            a.set_current_id(id.as_str().into());
            a.set_np_title(t.title.as_str().into());
            a.set_np_artist(t.artist_line().into());
            a.set_np_cover(cover_index(&id));
            a.set_np_has_art(false);
            a.set_np_art(Image::default());
            a.set_np_liked(status == LikeStatus::Like);
            a.set_np_disliked(status == LikeStatus::Dislike);
            a.set_playing(false);
            a.set_buffering(false);
            a.set_duration_text(duration_text(t.duration_secs));
            a.set_buffered(0.0);
            a.set_wave(ModelRc::new(VecModel::from(placeholder_wave(&id))));
            a.set_shuffle(self.queue.is_shuffled());
        });
        self.current = Some(t.clone());
        self.sync_media_metadata();
        self.sync_media_playback(false);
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
    }

    pub(super) fn play_current(&mut self) {
        let Some(t) = self.queue.current().cloned() else {
            self.stop();
            return;
        };
        let id = t.video_id.clone();
        self.restored_paused = false;
        self.restored_seek = None;
        self.position = Duration::ZERO;
        self.duration = t.duration_secs.map(|s| Duration::from_secs(s as u64));
        self.last_secs = u64::MAX;
        self.last_bars = -1;
        self.last_progress = -1.0;
        self.last_line = -2;
        self.last_buffered = 0.0;
        self.lyrics_for = None;
        self.related_for = None;
        self.preloaded_current_next = false;
        self.synced.clear();
        self.related.clear();
        let status = self.liked.get(&id).copied().unwrap_or(t.like_status);
        let liked = status == LikeStatus::Like;
        let disliked = status == LikeStatus::Dislike;
        self.with_app(|a| {
            a.set_has_track(true);
            a.set_current_id(id.as_str().into());
            a.set_np_title(t.title.as_str().into());
            a.set_np_artist(t.artist_line().into());
            a.set_np_cover(cover_index(&id));
            a.set_np_has_art(false);
            a.set_np_art(Image::default());
            a.set_np_liked(liked);
            a.set_np_disliked(disliked);
            a.set_duration_text(duration_text(t.duration_secs));
            a.set_buffered(0.0);
            a.set_wave(ModelRc::new(VecModel::from(placeholder_wave(&id))));
            a.set_lyrics(ModelRc::default());
            a.set_lyrics_synced(false);
            a.set_lyrics_source(slint::SharedString::new());
            a.set_lyric_line(-1);
            a.set_lyrics_note("Sözler yükleniyor…".into());
            a.set_related(ModelRc::default());
            a.set_related_note("İlgili içerik yükleniyor…".into());
        });
        self.current = Some(t.clone());
        self.sync_media_metadata();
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
        self.save_session();

        if id.starts_with("file://") {
            self.load_local(&id);
        } else if let Some(info) = self.valid_stream(&id) {
            self.load(&id, info);
        } else {
            // Bump load id immediately so stale events from the previous track
            // are dropped while we resolve the new stream.
            self.active_load_id += 1;
            self.want_play = Some(id.clone());
            self.playing = false;
            self.player(PlayerCommand::Unload);
            self.with_app(|a| {
                a.set_buffering(true);
                a.set_playing(false);
                a.set_buffered(0.0);
            });
            self.request_stream(&id);
        }
        self.refresh_stats();
        self.np_tab_needs();
    }

    fn load_local(&mut self, file_url: &str) {
        self.want_play = None;
        self.active_load_id += 1;
        let load_id = self.active_load_id;
        self.preloaded_current_next = false;
        self.player(PlayerCommand::Load {
            url: file_url.to_string(),
            content_length: None,
            autoplay: true,
            user_agent: None,
            loudness_db: None,
            load_id,
        });
    }

    fn load(&mut self, video_id: &str, info: StreamInfo) {
        self.want_play = None;
        self.active_load_id += 1;
        let load_id = self.active_load_id;
        self.preloaded_current_next = false;
        self.player(PlayerCommand::Load {
            url: info.url,
            content_length: info.content_length,
            autoplay: true,
            user_agent: info.user_agent,
            loudness_db: info.loudness_db,
            load_id,
        });
        self.preloaded.remove(video_id);
        // Next-track resolution / preload is deferred until Playing or Buffered >= 0.25
        // so it never competes with current-track startup.
    }

    fn maybe_trigger_after_load(&mut self) {
        if !self.preloaded_current_next && self.want_play.is_none() && self.current.is_some() {
            self.preloaded_current_next = true;
            self.after_load();
        }
    }

    /// Prefetch and preload up to 2 upcoming tracks in the queue, or ask for more
    /// radio tracks when the queue is about to run out.
    fn after_load(&mut self) {
        if self.queue.peek_next().is_none() {
            let is_local = self.current_id().is_some_and(|id| id.starts_with("file://"));
            if !is_local && self.autoplay && self.queue.repeat == RepeatMode::Off {
                self.extend_radio(false);
            }
            return;
        }
        for track in self.upcoming_tracks(2) {
            if track.video_id.starts_with("file://") {
                continue;
            }
            if let Some(info) = self.valid_stream(&track.video_id) {
                if self.preloaded.insert(track.video_id.clone()) {
                    self.player(PlayerCommand::Preload {
                        url: info.url,
                        content_length: info.content_length,
                        user_agent: info.user_agent,
                    });
                }
            } else {
                self.request_stream(&track.video_id);
            }
        }
    }

    /// Up to `count` upcoming tracks in play order (starting from `peek_next()`).
    fn upcoming_tracks(&self, count: usize) -> Vec<Track> {
        let Some(first) = self.queue.peek_next() else {
            return Vec::new();
        };
        let len = self.queue.len();
        if len == 0 || count == 0 {
            return Vec::new();
        }
        let mut positions = Vec::with_capacity(count);
        positions.push(first);
        if count > 1 && self.queue.repeat != RepeatMode::One {
            let mut prev = first;
            while positions.len() < count {
                let next_pos = if prev + 1 < len {
                    Some(prev + 1)
                } else if self.queue.repeat == RepeatMode::All {
                    Some(0)
                } else {
                    None
                };
                match next_pos {
                    Some(p) if !positions.contains(&p) => {
                        positions.push(p);
                        prev = p;
                    }
                    _ => break,
                }
            }
        }
        let cur_id = self.current_id();
        positions
            .into_iter()
            .filter_map(|p| self.queue.tracks().nth(p).cloned())
            .filter(|t| Some(t.video_id.as_str()) != cur_id)
            .collect()
    }

    pub(super) fn on_stream(&mut self, video_id: String, info: StreamInfo) {
        self.streams.insert(video_id.clone(), info.clone());
        if self.streams.len() > 64 {
            // drop a few stale ones (urls expire anyway)
            let keep: HashSet<String> = self.queue.tracks().map(|t| t.video_id.clone()).collect();
            self.streams.retain(|k, _| keep.contains(k));
        }
        if self.pending_download.as_ref().is_some_and(|t| t.video_id == video_id) {
            if let Some(t) = self.pending_download.take() {
                self.kick_off_download(t, info.clone());
            }
        }
        if self.current_id() == Some(video_id.as_str()) {
            self.refresh_stats();
        }
        if self.want_play.as_deref() == Some(video_id.as_str()) {
            self.load(&video_id, info);
        } else if self.preloaded_current_next
            && self.upcoming_tracks(2).iter().any(|t| t.video_id == video_id)
            && self.preloaded.insert(video_id)
        {
            self.player(PlayerCommand::Preload {
                url: info.url,
                content_length: info.content_length,
                user_agent: info.user_agent,
            });
        }
    }

    pub(super) fn on_stream_error(&mut self, video_id: String, message: &str) {
        self.stream_inflight.remove(&video_id);
        if self.pending_download.as_ref().is_some_and(|t| t.video_id == video_id) {
            self.pending_download = None;
            let err = friendly_error(message);
            self.toast(&format!("İndirme başarısız: {err}"));
        }
        if self.want_play.as_deref() == Some(video_id.as_str()) {
            self.want_play = None;
            self.with_app(|a| a.set_buffering(false));
            self.consecutive_failures += 1;
            if self.consecutive_failures < MAX_CONSECUTIVE_FAILURES {
                self.toast("Şarkı çalınamadı, sonrakine geçiliyor");
                self.next();
            } else {
                self.stop();
                let err = friendly_error(message);
                self.toast(&format!("Şarkı çalınamadı: {err}"));
            }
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

    pub(super) fn on_watch(&mut self, purpose: Watch, wp: WatchPlaylist) {
        let meta = WatchMeta { lyrics: wp.lyrics_browse_id.clone(), related: wp.related_browse_id.clone() };
        match purpose {
            Watch::Radio(seed) => {
                self.radio_inflight = false;
                self.watch_meta.insert(seed.clone(), meta);
                if self.current_id() == Some(seed.as_str()) {
                    self.append_unique(wp.tracks);
                    if std::mem::take(&mut self.advance_after_extend) {
                        if self.queue.next().is_some() {
                            self.play_current();
                        }
                    } else {
                        self.after_load_if_loaded();
                        self.np_tab_needs();
                    }
                } else {
                    self.advance_after_extend = false;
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

    pub(super) fn after_load_if_loaded(&mut self) {
        if self.preloaded_current_next && self.want_play.is_none() && self.current.is_some() {
            self.after_load();
        }
    }

    fn append_unique(&mut self, tracks: Vec<Track>) {
        let have: HashSet<String> = self.queue.tracks().map(|t| t.video_id.clone()).collect();
        self.queue.push_back(tracks.into_iter().filter(|t| !have.contains(&t.video_id)));
        self.refresh_queue();
        self.save_session();
    }

    pub(super) fn refresh_queue(&mut self) {
        let start = self.queue.position().map_or(0, |p| p + 1);
        let upcoming: Vec<Track> = self.queue.tracks().skip(start).cloned().collect();
        let m = self.track_model(S_QUEUE, &upcoming);
        self.with_app(|a| a.set_up_next(m));
    }

    pub(super) fn clear_queue(&mut self) {
        if let Some(pos) = self.queue.position() {
            while self.queue.len() > pos + 1 {
                self.queue.remove(pos + 1);
            }
        } else {
            self.queue.clear();
        }
        self.preloaded.clear();
        self.refresh_queue();
        self.save_session();
        self.toast("Sıra temizlendi");
    }

    pub(super) fn stop(&mut self) {
        self.want_play = None;
        self.active_load_id += 1;
        self.player(PlayerCommand::Stop);
        self.playing = false;
        self.sync_media_playback(true);
        self.with_app(|a| {
            a.set_playing(false);
            a.set_buffering(false);
        });
    }

    fn on_ended(&mut self) {
        if self.sleep_timer_end_of_track {
            self.sleep_timer.stop();
            self.sleep_timer_end_of_track = false;
            self.sleep_timer_remaining = 0;
            self.sleep_timer_mode = 0;
            self.with_app(|a| {
                a.set_sleep_timer_mode(0);
                a.set_sleep_timer_text(SharedString::new());
            });
            self.stop();
            self.toast("Uyku zamanlayıcısı: oynatma durduruldu");
            return;
        }
        if self.queue.advance().is_some() {
            self.play_current();
        } else if self.autoplay && !self.current_id().is_some_and(|id| id.starts_with("file://")) {
            self.extend_radio(true);
        } else {
            self.stop();
        }
    }

    pub(super) fn next(&mut self) {
        if self.queue.next().is_some() {
            self.play_current();
        } else if self.autoplay
            && self.current.is_some()
            && !self.current_id().is_some_and(|id| id.starts_with("file://"))
        {
            self.extend_radio(true);
        }
    }

    pub(super) fn previous(&mut self) {
        if self.position > Duration::from_secs(3) {
            self.seek_to(Duration::ZERO);
        } else if self.queue.previous().is_some() {
            self.play_current();
        }
    }

    pub(super) fn play_pause(&mut self) {
        if self.current.is_none() {
            if !self.queue.is_empty() {
                self.play_current();
            }
            return;
        }
        if self.restored_paused {
            self.restored_paused = false;
            if let Some(id) = self.current_id().map(str::to_string) {
                if id.starts_with("file://") {
                    self.load_local(&id);
                } else if let Some(info) = self.valid_stream(&id) {
                    self.load(&id, info);
                } else {
                    self.active_load_id += 1;
                    self.want_play = Some(id.clone());
                    self.playing = false;
                    self.player(PlayerCommand::Unload);
                    self.with_app(|a| {
                        a.set_buffering(true);
                        a.set_playing(false);
                        a.set_buffered(0.0);
                    });
                    self.request_stream(&id);
                }
                self.np_tab_needs();
            }
            return;
        }
        if self.want_play.is_some() {
            // Cancel pending stream load cleanly.
            self.want_play = None;
            self.active_load_id += 1;
            self.playing = false;
            self.player(PlayerCommand::Unload);
            self.sync_media_playback(false);
            self.with_app(|a| {
                a.set_buffering(false);
                a.set_playing(false);
            });
            return;
        }
        self.playing = !self.playing;
        self.with_app(|a| a.set_playing(self.playing));
        self.player(if self.playing { PlayerCommand::Play } else { PlayerCommand::Pause });
        self.sync_media_playback(false);
        if !self.playing {
            self.save_session();
        }
    }

    pub(super) fn seek_to(&mut self, to: Duration) {
        if self.current.is_none() {
            return;
        }
        let to = match self.duration {
            Some(d) => to.min(d),
            None => to,
        };
        self.position = to;
        if self.restored_paused {
            self.restored_seek = Some(to);
        } else {
            self.player(PlayerCommand::Seek(to));
        }
        self.sync_media_playback(false);
        self.update_position_ui();
    }

    pub(super) fn seek_fraction(&mut self, f: f32) {
        if let Some(d) = self.duration {
            self.seek_to(d.mul_f32(f.clamp(0.0, 1.0)));
        }
    }

    pub(super) fn seek_relative(&mut self, secs: i32) {
        let p = self.position.as_secs_f64() + secs as f64;
        self.seek_to(Duration::from_secs_f64(p.max(0.0)));
    }

    pub(super) fn set_volume(&mut self, v: f32) {
        self.volume = v.clamp(0.0, 1.0);
        self.muted = false;
        crate::config::save_volume(self.volume);
        crate::config::save_muted(false);
        self.player(PlayerCommand::SetVolume(self.volume));
        self.with_app(|a| {
            a.set_volume(self.volume);
            a.set_muted(false);
        });
    }

    pub(super) fn toggle_mute(&mut self) {
        self.muted = !self.muted;
        crate::config::save_muted(self.muted);
        self.player(PlayerCommand::SetVolume(if self.muted { 0.0 } else { self.volume }));
        self.with_app(|a| a.set_muted(self.muted));
    }

    pub(super) fn toggle_autoplay(&mut self) {
        self.autoplay = !self.autoplay;
        self.prefs.autoplay = self.autoplay;
        self.save_prefs();
        let on = self.autoplay;
        self.with_app(|a| a.set_autoplay(on));
    }

    pub(super) fn toggle_loudness_norm(&mut self) {
        self.prefs.loudness_norm = !self.prefs.loudness_norm;
        let on = self.prefs.loudness_norm;
        self.save_prefs();
        self.player(PlayerCommand::SetLoudnessNorm(on));
        self.with_app(|a| a.set_loudness_norm(on));
    }

    pub(super) fn toggle_remember_session(&mut self) {
        self.prefs.remember_session = !self.prefs.remember_session;
        let on = self.prefs.remember_session;
        self.save_prefs();
        self.with_app(|a| a.set_remember_session(on));
        if !on {
            crate::config::save_session(None);
        } else {
            self.save_session();
        }
    }

    pub(super) fn toggle_restricted_mode(&mut self) {
        self.prefs.restricted_mode = !self.prefs.restricted_mode;
        let on = self.prefs.restricted_mode;
        self.save_prefs();
        self.with_app(|a| a.set_restricted_mode(on));
    }

    pub(super) fn toggle_minimize_to_tray(&mut self) {
        self.prefs.minimize_to_tray = !self.prefs.minimize_to_tray;
        let on = self.prefs.minimize_to_tray;
        self.save_prefs();
        self.with_app(|a| a.set_minimize_to_tray(on));
    }

    pub(super) fn set_audio_quality(&mut self, quality: String) {
        let q = match quality.as_str() {
            "low" | "normal" | "high" => quality,
            _ => "high".to_string(),
        };
        self.prefs.audio_quality = q.clone();
        self.save_prefs();
        self.streams.clear();
        self.preloaded.clear();
        self.send(Request::SetQuality(stream_quality(&q)), Pending::Silent);
        self.with_app(|a| a.set_audio_quality(q.into()));
        self.refresh_stats();
    }

    pub(super) fn set_crossfade(&mut self, secs: i32) {
        let clamped = secs.clamp(0, 8) as u8;
        self.prefs.crossfade_secs = clamped;
        self.save_prefs();
        self.player(PlayerCommand::SetCrossfade(clamped));
        self.with_app(|a| a.set_crossfade_secs(clamped as i32));
    }

    pub(super) fn toggle_eq(&mut self) {
        self.prefs.eq_enabled = !self.prefs.eq_enabled;
        let enabled = self.prefs.eq_enabled;
        let bands_db = self.prefs.eq_bands;
        self.save_prefs();
        self.player(PlayerCommand::SetEq { enabled, bands_db });
        self.with_app(|a| a.set_eq_enabled(enabled));
    }

    pub(super) fn select_eq_preset(&mut self, preset: String) {
        let bands = match preset.as_str() {
            "bass" => [6.0, 5.0, 4.0, 2.0, 0.0, -1.0, 0.0, 1.0, 2.0, 2.0],
            "vocal" => [-2.0, -1.0, 0.0, 2.0, 4.0, 4.5, 3.0, 1.0, 0.0, -1.0],
            "rock" => [4.0, 3.0, 1.5, 0.0, -1.5, -0.5, 1.5, 3.0, 4.0, 4.5],
            "electronic" => [5.0, 4.0, 1.5, 0.0, -1.5, 0.0, 1.5, 3.5, 4.5, 5.0],
            _ => [0.0; 10],
        };
        self.prefs.eq_preset = preset.clone();
        self.prefs.eq_bands = bands;
        let enabled = self.prefs.eq_enabled;
        self.save_prefs();
        self.player(PlayerCommand::SetEq { enabled, bands_db: bands });
        let model = ModelRc::new(VecModel::from(bands.to_vec()));
        self.with_app(|a| {
            a.set_eq_preset(preset.into());
            a.set_eq_bands(model);
        });
    }

    pub(super) fn set_eq_band(&mut self, idx: i32, db: f32) {
        if !(0..10).contains(&idx) {
            return;
        }
        let val = (db.clamp(-12.0, 12.0) * 2.0).round() / 2.0;
        self.prefs.eq_bands[idx as usize] = val;
        self.prefs.eq_preset = "custom".to_string();
        let enabled = self.prefs.eq_enabled;
        let bands_db = self.prefs.eq_bands;
        self.save_prefs();
        self.player(PlayerCommand::SetEq { enabled, bands_db });
        let model = ModelRc::new(VecModel::from(bands_db.to_vec()));
        self.with_app(|a| {
            a.set_eq_preset("custom".into());
            a.set_eq_bands(model);
        });
    }

    pub(super) fn set_sleep_timer(&mut self, minutes: i32) {
        self.sleep_timer.stop();
        if minutes == 0 {
            self.sleep_timer_mode = 0;
            self.sleep_timer_end_of_track = false;
            self.sleep_timer_remaining = 0;
            self.with_app(|a| {
                a.set_sleep_timer_mode(0);
                a.set_sleep_timer_text(SharedString::new());
            });
            self.toast("Uyku zamanlayıcısı kapatıldı");
        } else if minutes < 0 {
            self.sleep_timer_mode = -1;
            self.sleep_timer_end_of_track = true;
            self.sleep_timer_remaining = 0;
            self.with_app(|a| {
                a.set_sleep_timer_mode(-1);
                a.set_sleep_timer_text("Şarkı sonu".into());
            });
            self.toast("Uyku zamanlayıcısı: şarkı sonunda durdurulacak");
        } else {
            let secs = (minutes as u32) * 60;
            self.sleep_timer_mode = minutes;
            self.sleep_timer_end_of_track = false;
            self.sleep_timer_remaining = secs;
            let text = format!("{:02}:{:02}", secs / 60, secs % 60);
            self.with_app(|a| {
                a.set_sleep_timer_mode(minutes);
                a.set_sleep_timer_text(text.into());
            });
            self.sleep_timer.start(TimerMode::Repeated, Duration::from_secs(1), || {
                dispatch(|c| c.tick_sleep_timer());
            });
            self.toast(&format!("Uyku zamanlayıcısı: {minutes} dk"));
        }
    }

    fn tick_sleep_timer(&mut self) {
        if self.sleep_timer_remaining <= 1 {
            self.sleep_timer.stop();
            self.sleep_timer_remaining = 0;
            self.sleep_timer_mode = 0;
            self.sleep_timer_end_of_track = false;
            self.with_app(|a| {
                a.set_sleep_timer_mode(0);
                a.set_sleep_timer_text(SharedString::new());
            });
            if self.playing {
                self.playing = false;
                self.with_app(|a| a.set_playing(false));
                self.player(PlayerCommand::Pause);
                self.sync_media_playback(false);
                self.save_session();
            }
            self.toast("Uyku zamanlayıcısı: oynatma durduruldu");
        } else {
            self.sleep_timer_remaining -= 1;
            let text = format!("{:02}:{:02}", self.sleep_timer_remaining / 60, self.sleep_timer_remaining % 60);
            self.with_app(|a| a.set_sleep_timer_text(text.into()));
        }
    }

    pub(super) fn toggle_pause_search_history(&mut self) {
        self.prefs.pause_search_history = !self.prefs.pause_search_history;
        let on = self.prefs.pause_search_history;
        self.save_prefs();
        self.with_app(|a| a.set_pause_search_history(on));
    }

    pub(super) fn clear_stream_cache(&mut self) {
        crate::config::clear_stream_cache();
        self.streams.clear();
        self.preloaded.clear();
        self.toast("Akış önbelleği temizlendi");
    }

    pub(super) fn toggle_shuffle(&mut self) {
        let on = !self.queue.is_shuffled();
        self.queue.set_shuffle(on);
        self.prefs.shuffle = on;
        self.save_prefs();
        self.preloaded.clear();
        self.with_app(|a| a.set_shuffle(on));
        self.refresh_queue();
        self.after_load_if_loaded();
        self.save_session();
    }

    pub(super) fn cycle_repeat(&mut self) {
        self.queue.repeat = self.queue.repeat.cycle();
        self.prefs.repeat = self.queue.repeat;
        self.save_prefs();
        let r = match self.queue.repeat {
            RepeatMode::Off => 0,
            RepeatMode::All => 1,
            RepeatMode::One => 2,
        };
        self.with_app(|a| a.set_repeat(r));
        self.after_load_if_loaded();
    }

    pub(super) fn rate_as(&mut self, t: &Track, target: LikeStatus) {
        let prev_status = self.liked.get(&t.video_id).copied().unwrap_or(t.like_status);
        let status = if prev_status == target { LikeStatus::Indifferent } else { target };
        self.liked.insert(t.video_id.clone(), status);
        self.send(
            Request::Rate { video_id: t.video_id.clone(), status },
            Pending::Rate { video_id: t.video_id.clone(), prev_status },
        );
        if self.current_id() == Some(t.video_id.as_str()) {
            self.with_app(|a| {
                a.set_np_liked(status == LikeStatus::Like);
                a.set_np_disliked(status == LikeStatus::Dislike);
            });
        }
        let msg = match (status, prev_status) {
            (LikeStatus::Like, _) => "Favori şarkılara eklendi",
            (LikeStatus::Dislike, _) => "Beğenilmedi olarak işaretlendi",
            (LikeStatus::Indifferent, LikeStatus::Dislike) => "Beğenmeme kaldırıldı",
            (LikeStatus::Indifferent, _) => "Favorilerden çıkarıldı",
        };
        self.toast(msg);
    }

    pub(super) fn toggle_like(&mut self) {
        if let Some(t) = self.current.clone() {
            self.rate_as(&t, LikeStatus::Like);
        }
    }

    pub(super) fn toggle_dislike(&mut self) {
        if let Some(t) = self.current.clone() {
            self.rate_as(&t, LikeStatus::Dislike);
        }
    }

    pub(super) fn play_queue(&mut self, i: i32) {
        let start = self.queue.position().map_or(0, |p| p + 1);
        if self.queue.jump(start + i.max(0) as usize).is_some() {
            self.consecutive_failures = 0;
            self.retried_stream.clear();
            self.play_current();
        }
    }

    pub(super) fn move_queue_item(&mut self, from: i32, to: i32) {
        if from < 0 || to < 0 || from == to {
            return;
        }
        let start = self.queue.position().map_or(0, |p| p + 1);
        self.queue.move_item(start + from as usize, start + to as usize);
        self.preloaded.clear();
        self.refresh_queue();
        self.after_load_if_loaded();
        self.save_session();
    }

    pub(super) fn track_at(&self, src: i32, idx: i32) -> Option<Track> {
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

    pub(super) fn play_track(&mut self, src: i32, idx: i32) {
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

    pub(super) fn prefetch_track(&mut self, src: i32, idx: i32) {
        if self.want_play.is_some() || self.stream_inflight.len() >= 3 {
            return;
        }
        if let Some(t) = self.track_at(src, idx) {
            if !t.video_id.starts_with("file://") && self.valid_stream(&t.video_id).is_none() {
                self.request_stream(&t.video_id);
            }
        }
    }

    // ------------------------------------------------------------ player events

    pub fn on_player_event(&mut self, ev: PlayerEvent) {
        if let PlayerEvent::LoadStarted(id) = ev {
            self.engine_load_id = id;
            return;
        }
        if self.engine_load_id != self.active_load_id {
            log::debug!(
                "ignoring stale player event (engine_load_id={}, active_load_id={})",
                self.engine_load_id,
                self.active_load_id
            );
            return;
        }
        match ev {
            PlayerEvent::LoadStarted(_) => unreachable!(),
            PlayerEvent::State(s) => {
                self.playing = s == PlaybackState::Playing;
                if s == PlaybackState::Playing {
                    self.consecutive_failures = 0;
                    if let Some(id) = self.current_id().map(str::to_string) {
                        self.retried_stream.remove(&id);
                    }
                    if let Some(seek_pos) = self.restored_seek.take() {
                        if !seek_pos.is_zero() {
                            self.player(PlayerCommand::Seek(seek_pos));
                        }
                    }
                    self.maybe_trigger_after_load();
                }
                self.sync_media_playback(s == PlaybackState::Stopped);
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
            PlayerEvent::Buffered(f) => {
                let f = f.clamp(0.0, 1.0);
                self.last_buffered = f;
                let pct = format!("{}%", (f * 100.0).round() as u32);
                self.with_app(|a| {
                    a.set_buffered(f);
                    a.set_stats_buffer(pct.into());
                });
                if f >= 0.25 {
                    self.maybe_trigger_after_load();
                }
            }
            PlayerEvent::Waveform(peaks) => {
                let w = resample_wave(&peaks);
                self.with_app(|a| a.set_wave(ModelRc::new(VecModel::from(w))));
            }
            PlayerEvent::Ended => self.on_ended(),
            PlayerEvent::Error(e) => {
                log::warn!("player error: {e}");
                // Auto-retry a stale cached stream URL once before failing over (remote tracks only).
                if let Some(id) = self.current_id().map(str::to_string) {
                    if !id.starts_with("file://") && self.retried_stream.insert(id.clone()) {
                        log::info!("retrying stream for {id} after playback error");
                        self.streams.remove(&id);
                        self.stream_inflight.remove(&id);
                        self.active_load_id += 1;
                        self.want_play = Some(id.clone());
                        self.playing = false;
                        self.with_app(|a| {
                            a.set_playing(false);
                            a.set_buffering(true);
                            a.set_buffered(0.0);
                        });
                        self.player(PlayerCommand::Unload);
                        self.stream_inflight.insert(id.clone());
                        self.send(Request::StreamRefresh { video_id: id.clone() }, Pending::Stream(id));
                        return;
                    }
                }
                self.playing = false;
                self.with_app(|a| {
                    a.set_playing(false);
                    a.set_buffering(false);
                });
                self.consecutive_failures += 1;
                if self.consecutive_failures < MAX_CONSECUTIVE_FAILURES {
                    self.toast("Şarkı çalınamadı, sonrakine geçiliyor");
                    self.next();
                } else {
                    self.stop();
                    let err = friendly_error(&e);
                    self.toast(&format!("Şarkı çalınamadı: {err}"));
                }
            }
        }
    }

    pub(super) fn open_current_artist(&mut self) {
        let Some(t) = self.current.clone() else { return };
        if let Some(id) = t.artists.iter().find_map(|a| a.id.clone()).filter(|id| !id.is_empty()) {
            self.go(Route::Artist(id), true);
            return;
        }
        let artist_name = t.artist_line();
        if !artist_name.trim().is_empty() {
            self.search_with_filter(artist_name, SearchFilter::Artists);
        } else {
            self.toast("Sanatçı bilgisi bulunamadı");
        }
    }

    pub(super) fn open_current_album(&mut self) {
        let Some(t) = self.current.clone() else { return };
        if let Some(id) = t.album.as_ref().and_then(|a| a.id.clone()).filter(|id| !id.is_empty()) {
            self.go(Route::Album(id), true);
            return;
        }
        let query = format!("{} {}", t.title, t.artist_line());
        if !query.trim().is_empty() {
            self.search_with_filter(query, SearchFilter::Albums);
        } else {
            self.toast("Albüm bilgisi bulunamadı");
        }
    }

    /// Push time text / played bars / continuous progress / lyric line, only when they change.
    pub(super) fn update_position_ui(&mut self) {
        let secs = self.position.as_secs();
        let frac = match self.duration {
            Some(d) if !d.is_zero() => (self.position.as_secs_f64() / d.as_secs_f64()).clamp(0.0, 1.0),
            _ => 0.0,
        };
        let bars = (frac * WAVE_BARS as f64).floor() as i32;
        let progress = frac as f32;
        let line = if self.synced.is_empty() {
            -1
        } else {
            let ms = self.position.as_millis() as u32;
            self.synced.partition_point(|&s| s <= ms) as i32 - 1
        };
        let ds = secs != self.last_secs;
        let db = bars != self.last_bars;
        let dp = (progress - self.last_progress).abs() >= 0.001;
        let dl = line != self.last_line;
        if !ds && !db && !dp && !dl {
            return;
        }
        self.last_secs = secs;
        self.last_bars = bars;
        self.last_progress = progress;
        self.last_line = line;
        self.with_app(|a| {
            if ds {
                a.set_time_text(clock(secs));
            }
            if db {
                a.set_played_bars(bars);
            }
            if dp {
                a.set_progress(progress);
            }
            if dl {
                a.set_lyric_line(line);
            }
        });
    }
}
