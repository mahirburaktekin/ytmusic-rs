//! Playback state machine, queue management, stream resolution & player events.

use std::collections::HashSet;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use slint::{ComponentHandle, Image, ModelRc, SharedString, TimerMode, VecModel};
use ytm_core::{
    ArtistRef, LikeStatus, PlaybackState, PlayerCommand, PlayerEvent, RepeatMode, Request,
    SearchFilter, StreamInfo, StreamQuality, Track, WatchPlaylist,
};

use crate::convert::{clock, cover_index, duration_text};
use crate::media_controls::{MediaAction, TrackMeta};
use crate::{App, StatRow};

use super::theme::{dominant_rgb, placeholder_wave, resample_wave};
use super::{
    dispatch, friendly_error, nanos, Controller, Pending, Route, Watch, WatchMeta,
    MAX_CONSECUTIVE_FAILURES, PX_NOW, S_HOME_RECENT, S_PAGE_TRACKS, S_QUEUE, S_SEARCH_SONGS,
    S_SEARCH_VIDEOS, WAVE_BARS,
};

/// Playing only means the decoder opened the header. A later range can
/// still fail. Reset on completion or explicit selection, never on Playing.
#[derive(Default)]
pub(super) struct Recovery {
    retried: HashSet<String>,
    failures: u32,
}

impl Recovery {
    pub(super) fn reset(&mut self) {
        self.retried.clear();
        self.failures = 0;
    }

    fn try_refresh(&mut self, id: &str) -> bool {
        !id.starts_with("file://") && self.retried.insert(id.to_owned())
    }

    fn may_skip(&mut self) -> bool {
        self.failures = self.failures.saturating_add(1);
        self.failures < MAX_CONSECUTIVE_FAILURES
    }
}

#[test]
fn rejected_streams_have_a_bounded_recovery_budget() {
    let mut recovery = Recovery::default();
    assert!(!recovery.try_refresh("file://local.mp3"));
    for n in 1..=MAX_CONSECUTIVE_FAILURES {
        let id = format!("song-{n}");
        assert!(recovery.try_refresh(&id));
        assert!(!recovery.try_refresh(&id));
        assert_eq!(recovery.may_skip(), n < MAX_CONSECUTIVE_FAILURES);
    }
    assert!(!recovery.try_refresh("song-1"));
    recovery.reset();
    assert!(recovery.try_refresh("song-1"));
    assert!(recovery.may_skip());
}

pub(super) fn stream_quality(s: &str) -> StreamQuality {
    match s {
        "low" => StreamQuality::Low,
        "normal" => StreamQuality::Normal,
        _ => StreamQuality::High,
    }
}

pub(super) fn eq_bands_array(bands: &[f32]) -> [f32; 15] {
    let mut out = [0.0; 15];
    for (dst, &src) in out.iter_mut().zip(bands.iter()) {
        *dst = if src.is_finite() { src.clamp(-12.0, 12.0) } else { 0.0 };
    }
    out
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

impl Controller {
    pub(super) fn current_id(&self) -> Option<&str> {
        self.current.as_ref().map(|t| t.video_id.as_str())
    }

    pub(super) fn sync_discord(&self) {
        let Some(t) = self.current.as_ref() else {
            self.discord.clear();
            return;
        };
        let cover_url = crate::thumbs::pick(&t.thumbnails, PX_NOW).map(str::to_string);
        let duration_secs = self
            .duration
            .map(|d| d.as_secs())
            .or_else(|| t.duration_secs.map(u64::from));
        let presence = crate::discord::PresenceTrack {
            title: t.title.clone(),
            artist: t.artist_line(),
            album: t.album.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
            cover_url,
            video_id: t.video_id.clone(),
            duration_secs,
            position_secs: self.position.as_secs(),
            playing: self.playing,
        };
        self.discord.update(Some(presence));
    }

    fn current_scrobble_track(&self) -> Option<crate::scrobble::ScrobbleTrack> {
        let t = self.current.as_ref()?;
        let duration_secs = self
            .duration
            .map(|d| d.as_secs().min(u32::MAX as u64) as u32)
            .or(t.duration_secs);
        Some(crate::scrobble::ScrobbleTrack {
            title: t.title.clone(),
            artist: t.artist_line(),
            album: t.album.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
            duration_secs,
            started_unix: if self.track_started_unix > 0 {
                self.track_started_unix
            } else {
                unix_now()
            },
        })
    }

    pub(super) fn sync_ab_ui(&self) {
        let dur_secs = self.duration.filter(|d| !d.is_zero()).map(|d| d.as_secs_f64());
        let frac = |opt: Option<Duration>| -> f32 {
            match (opt, dur_secs) {
                (Some(p), Some(d)) => (p.as_secs_f64() / d).clamp(0.0, 1.0) as f32,
                (Some(_), None) => 0.0,
                (None, _) => -1.0,
            }
        };
        let a_frac = frac(self.ab_start);
        let b_frac = frac(self.ab_end);
        let label = match (self.ab_start, self.ab_end) {
            (Some(a), Some(b)) => format!("{} – {}", clock(a.as_secs()), clock(b.as_secs())),
            (Some(a), None) => format!("A: {}", clock(a.as_secs())),
            (None, Some(b)) => format!("B: {}", clock(b.as_secs())),
            (None, None) => String::new(),
        };
        self.with_app(|a| {
            a.set_ab_a_frac(a_frac);
            a.set_ab_b_frac(b_frac);
            a.set_ab_label(label.into());
        });
    }

    pub(super) fn on_hotkey_action(&mut self, action: crate::hotkeys::HotkeyAction) {
        match action {
            crate::hotkeys::HotkeyAction::PlayPause => self.play_pause(),
            crate::hotkeys::HotkeyAction::Next => self.next(),
            crate::hotkeys::HotkeyAction::Previous => self.previous(),
            crate::hotkeys::HotkeyAction::ToggleLike => self.toggle_like(),
        }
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

    /// Resolve the track the user is waiting on through the priority lane, even
    /// when a background prefetch for it is already in flight (that one may be
    /// queued behind other prefetches; whichever answers first wins).
    pub(super) fn request_stream_now(&mut self, video_id: &str) {
        if video_id.starts_with("file://") {
            return;
        }
        if self.stream_urgent.insert(video_id.to_string()) {
            self.send(
                Request::StreamNow { video_id: video_id.to_string() },
                Pending::StreamNow(video_id.to_string()),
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
        self.recovery.reset();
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
        self.recovery.reset();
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
        self.counted_current_play = false;
        self.last_stat_pos_secs = None;
        self.ext_lyrics.clear();
        self.lyric_offset_ms = 0;
        self.last_lyric_progress = -1.0;
        self.ab_start = None;
        self.ab_end = None;
        self.scrobbled_current = false;
        self.scrobble_np_sent = false;
        self.track_started_unix = unix_now();
        self.track_listened_secs = 0;
        self.last_secs = u64::MAX;
        self.last_bars = -1;
        self.last_progress = -1.0;
        self.last_line = -2;
        self.last_buffered = 0.0;
        self.sponsor_segments = None;
        self.request_sponsor_segments(&id);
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
            a.set_ab_a_frac(-1.0);
            a.set_ab_b_frac(-1.0);
            a.set_ab_label(SharedString::new());
            a.set_lyric_progress(0.0);
            a.set_lyric_sung(SharedString::new());
            a.set_lyric_unsung(SharedString::new());
            a.set_lyric_offset_text("0.00s".into());
        });
        self.current = Some(t.clone());
        self.sync_media_metadata();
        self.sync_media_playback(false);
        self.sync_discord();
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
        self.playback_requested = Some(std::time::Instant::now());
        self.flush_listen_stats();
        let Some(t) = self.queue.current().cloned() else {
            self.stop();
            return;
        };
        let id = t.video_id.clone();
        self.restored_paused = false;
        self.restored_seek = None;
        self.counted_current_play = false;
        self.last_stat_pos_secs = None;
        self.position = Duration::ZERO;
        self.duration = t.duration_secs.map(|s| Duration::from_secs(s as u64));
        self.last_secs = u64::MAX;
        self.last_bars = -1;
        self.last_progress = -1.0;
        self.last_line = -2;
        self.last_lyric_progress = -1.0;
        self.last_buffered = 0.0;
        self.lyrics_for = None;
        self.related_for = None;
        self.comments_for = None;
        self.preloaded_current_next = false;
        self.sponsor_segments = None;
        self.request_sponsor_segments(&id);
        self.synced.clear();
        self.ext_lyrics.clear();
        self.lyric_offset_ms = 0;
        self.ab_start = None;
        self.ab_end = None;
        self.scrobbled_current = false;
        self.scrobble_np_sent = false;
        self.track_started_unix = unix_now();
        self.track_listened_secs = 0;
        self.player(PlayerCommand::SetAbLoop { start: None, end: None });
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
            a.set_ab_a_frac(-1.0);
            a.set_ab_b_frac(-1.0);
            a.set_ab_label(SharedString::new());
            a.set_lyrics(ModelRc::default());
            a.set_lyrics_synced(false);
            a.set_lyrics_source(slint::SharedString::new());
            a.set_lyric_line(-1);
            a.set_lyric_progress(0.0);
            a.set_lyric_sung(SharedString::new());
            a.set_lyric_unsung(SharedString::new());
            a.set_lyric_offset_text("0.00s".into());
            a.set_lyrics_note("Sözler yükleniyor…".into());
            a.set_related(ModelRc::default());
            a.set_related_note("İlgili içerik yükleniyor…".into());
            a.set_comments(ModelRc::default());
            a.set_comments_note("Yorumlar yükleniyor…".into());
        });
        self.current = Some(t.clone());
        self.sync_media_metadata();
        self.sync_discord();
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
        } else if let Some(file) = self.offline_file(&id) {
            // Downloaded: play from disk (works offline, no data used).
            self.load_local(&file);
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
            self.request_stream_now(&id);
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
        self.sync_discord();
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
        self.sync_discord();
        self.preloaded.remove(video_id);
        // Resolve the next tracks' urls now (background lane, one at a time;
        // cheap next to the audio download) so a quick "next" click does not
        // wait for yt-dlp. Their audio preload stays deferred until Playing or
        // Buffered >= 0.25 so it never competes with current-track startup.
        self.resolve_upcoming();
    }

    /// Ask (background lane) for the urls of the next 2 tracks not resolved yet.
    pub(super) fn resolve_upcoming(&mut self) {
        for track in self.upcoming_tracks(2) {
            if !track.video_id.starts_with("file://") && self.valid_stream(&track.video_id).is_none() {
                self.request_stream(&track.video_id);
            }
        }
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
        if let Some(next) = self.upcoming_tracks(1).first() {
            self.prefetch_sponsor_segments(&next.video_id);
        }
        for track in self.upcoming_tracks(2) {
            if track.video_id.starts_with("file://") || self.offline.contains_key(&track.video_id) {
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
        if self.want_play.as_deref() == Some(video_id.as_str())
            && !self.stream_urgent.contains(&video_id)
        {
            // (A failed background prefetch is not final while a priority
            // request for the same track is still running.)
            self.fail_current(message);
        }
    }

    fn fail_current(&mut self, message: &str) {
        // Ignore any second error from the same load (download + decoder).
        self.stop();
        // A manual Play must load again, not resume a failed decoder.
        self.restored_paused = true;
        self.restored_seek = Some(self.position);
        let failed = self.current_id().map(str::to_owned);
        if self.recovery.may_skip() {
            if let Some(next) = self.queue.next() {
                if Some(next.video_id.as_str()) != failed.as_deref() {
                    self.toast("Şarkı çalınamadı, sonrakine geçiliyor");
                    self.play_current();
                    return;
                }
            } else if self.autoplay && failed.as_ref().is_some_and(|id| !id.starts_with("file://")) {
                self.toast(&friendly_error(message));
                self.extend_radio(true);
                return;
            }
        }
        self.advance_after_extend = false;
        self.toast(&format!("Şarkı çalınamadı: {}", friendly_error(message)));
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
        } else if self.want_play.is_none() && self.current.is_some() {
            // Still starting: at least resolve the new upcoming tracks' urls.
            self.resolve_upcoming();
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
        self.flush_listen_stats();
        self.last_stat_pos_secs = None;
        self.want_play = None;
        self.active_load_id += 1;
        self.player(PlayerCommand::Stop);
        self.playing = false;
        self.sync_media_playback(true);
        self.discord.clear();
        self.with_app(|a| {
            a.set_playing(false);
            a.set_buffering(false);
        });
    }

    pub(super) fn on_ended(&mut self) {
        self.recovery.reset();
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
        self.recovery.reset();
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
            self.recovery.reset();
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
            self.recovery.reset();
            self.playback_requested = Some(std::time::Instant::now());
            if let Some(id) = self.current_id().map(str::to_string) {
                if id.starts_with("file://") {
                    self.load_local(&id);
                } else if let Some(file) = self.offline_file(&id) {
                    self.load_local(&file);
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
                    self.request_stream_now(&id);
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
            self.discord.clear();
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
        self.sync_discord();
        if !self.playing {
            self.last_stat_pos_secs = None;
            self.flush_listen_stats();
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
        self.last_stat_pos_secs = Some(to.as_secs());
        if self.restored_paused {
            self.restored_seek = Some(to);
        } else {
            self.player(PlayerCommand::Seek(to));
        }
        self.sync_media_playback(false);
        self.sync_discord();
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
        let bands_db = eq_bands_array(&self.prefs.eq_bands);
        self.save_prefs();
        self.player(PlayerCommand::SetEq { enabled, bands_db });
        self.with_app(|a| a.set_eq_enabled(enabled));
    }

    pub(super) fn select_eq_preset(&mut self, preset: String) {
        let bands = match preset.as_str() {
            "bass" => [
                6.0, 5.5, 5.0, 4.0, 3.0, 2.0, 1.0, 0.0, -1.0, -0.5, 0.0, 1.0, 1.5, 2.0, 2.0,
            ],
            "vocal" => [
                -2.5, -2.0, -1.0, 0.0, 1.0, 2.0, 3.0, 4.0, 4.5, 4.0, 3.0, 1.5, 0.5, 0.0, -1.0,
            ],
            "rock" => [
                4.5, 4.0, 3.0, 2.0, 1.0, 0.0, -1.0, -1.5, -0.5, 0.5, 1.5, 3.0, 3.5, 4.0, 4.5,
            ],
            "electronic" => [
                5.5, 5.0, 4.0, 2.5, 1.0, 0.0, -1.0, -1.5, 0.0, 1.0, 2.0, 3.5, 4.0, 4.5, 5.0,
            ],
            _ => [0.0; 15],
        };
        self.prefs.eq_preset = preset.clone();
        self.prefs.eq_bands = bands.to_vec();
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
        if !(0..15).contains(&idx) {
            return;
        }
        let val = (db.clamp(-12.0, 12.0) * 2.0).round() / 2.0;
        if self.prefs.eq_bands.len() < 15 {
            self.prefs.eq_bands.resize(15, 0.0);
        }
        self.prefs.eq_bands[idx as usize] = val;
        self.prefs.eq_preset = "custom".to_string();
        let enabled = self.prefs.eq_enabled;
        let bands_db = eq_bands_array(&self.prefs.eq_bands);
        self.save_prefs();
        self.player(PlayerCommand::SetEq { enabled, bands_db });
        let model = ModelRc::new(VecModel::from(bands_db.to_vec()));
        self.with_app(|a| {
            a.set_eq_preset("custom".into());
            a.set_eq_bands(model);
        });
    }

    pub(super) fn reset_eq(&mut self) {
        let bands = [0.0; 15];
        self.prefs.eq_preset = "flat".to_string();
        self.prefs.eq_bands = bands.to_vec();
        let enabled = self.prefs.eq_enabled;
        self.save_prefs();
        self.player(PlayerCommand::SetEq { enabled, bands_db: bands });
        let model = ModelRc::new(VecModel::from(bands.to_vec()));
        self.with_app(|a| {
            a.set_eq_preset("flat".into());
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
                self.sync_discord();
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
        self.pending.retain(|_, p| !matches!(p, Pending::Stream(_) | Pending::StreamNow(_)));
        self.stream_inflight.clear();
        self.stream_urgent.clear();
        self.send(Request::ClearStreamCache, Pending::Silent);
        if let Some(id) = self.want_play.clone() {
            self.request_stream_now(&id);
        }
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
            self.recovery.reset();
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
            S_PAGE_TRACKS => self
                .filtered_track_indices
                .get(i)
                .copied()
                .and_then(|orig| self.all_page_tracks.get(orig))
                .or_else(|| self.page.tracks.get(i))
                .cloned(),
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
                let i = idx.max(0) as usize;
                let orig = self.filtered_track_indices.get(i).copied().unwrap_or(i);
                let tracks = if self.all_page_tracks.is_empty() {
                    self.page.tracks.clone()
                } else {
                    self.all_page_tracks.clone()
                };
                self.play_list(tracks, orig, false);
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
        // One background resolve at a time: a hover never queues ahead of the
        // upcoming tracks' urls.
        if self.want_play.is_some() || !self.stream_inflight.is_empty() {
            return;
        }
        if let Some(t) = self.track_at(src, idx) {
            if !t.video_id.starts_with("file://")
                && !self.offline.contains_key(&t.video_id)
                && self.valid_stream(&t.video_id).is_none()
            {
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
                crate::visualizer::set_playing(self.playing);
                if s == PlaybackState::Playing {
                    if let Some(seek_pos) = self.restored_seek.take() {
                        if !seek_pos.is_zero() {
                            self.player(PlayerCommand::Seek(seek_pos));
                        }
                    }
                    self.last_stat_pos_secs = Some(self.position.as_secs());
                    if !self.scrobble_np_sent {
                        self.scrobble_np_sent = true;
                        if self.track_started_unix == 0 {
                            self.track_started_unix = unix_now();
                        }
                        if let Some(st) = self.current_scrobble_track() {
                            self.scrobble.now_playing(st);
                        }
                    }
                    self.maybe_trigger_after_load();
                } else {
                    self.last_stat_pos_secs = None;
                    self.flush_listen_stats();
                }
                self.sync_media_playback(s == PlaybackState::Stopped);
                if s == PlaybackState::Stopped {
                    self.discord.clear();
                } else {
                    self.sync_discord();
                }
                let buffering = s == PlaybackState::Loading || self.want_play.is_some();
                self.with_app(|a| {
                    a.set_playing(self.playing);
                    a.set_buffering(buffering);
                });
            }
            PlayerEvent::Position { position, duration } => {
                // Ignore a ready decoder at 0 and large jumps from restoring a seek.
                let delta = position.saturating_sub(self.position);
                if self.playing && !delta.is_zero() && delta <= Duration::from_secs(1) {
                    if let Some(start) = self.playback_requested.take() {
                        let elapsed = start.elapsed();
                        log::info!("first playback progress after {} ms", elapsed.as_millis());
                        if let Some(t) = &self.current {
                            crate::config::record_start_time(
                                &t.title,
                                &t.artist_line(),
                                elapsed.as_secs_f32(),
                            );
                        }
                    }
                    if !self.counted_current_play {
                        if let Some(t) = &self.current {
                            self.listen_stats.record_play(t);
                            self.counted_current_play = true;
                            self.stats_dirty = true;
                            if matches!(self.route, Route::Stats) {
                                self.refresh_listen_stats_ui();
                            }
                        }
                    }
                }
                self.position = position;
                if let Some(d) = duration {
                    if self.duration != Some(d) {
                        self.duration = Some(d);
                        let secs = d.as_secs().min(u32::MAX as u64) as u32;
                        self.with_app(|a| a.set_duration_text(duration_text(Some(secs))));
                        if self.ab_start.is_some() || self.ab_end.is_some() {
                            self.sync_ab_ui();
                        }
                        self.sync_discord();
                    }
                }
                if self.playing {
                    let cur_secs = position.as_secs();
                    if let Some(prev) = self.last_stat_pos_secs {
                        if cur_secs > prev {
                            let delta = cur_secs - prev;
                            if delta <= 5 {
                                self.track_listened_secs = self.track_listened_secs.saturating_add(delta);
                                if !self.scrobbled_current {
                                    let dur_secs = self
                                        .duration
                                        .map(|d| d.as_secs())
                                        .or_else(|| {
                                            self.current.as_ref().and_then(|t| t.duration_secs.map(u64::from))
                                        });
                                    if crate::scrobble::should_scrobble(self.track_listened_secs, dur_secs) {
                                        self.scrobbled_current = true;
                                        if let Some(st) = self.current_scrobble_track() {
                                            self.scrobble.scrobble(st);
                                        }
                                    }
                                }
                                if let Some(t) = self.current.clone() {
                                    self.listen_stats.add_listen_secs(&t, delta);
                                    self.stats_dirty = true;
                                    if matches!(self.route, Route::Stats) {
                                        self.refresh_listen_stats_ui();
                                    }
                                }
                            }
                        }
                    }
                    self.last_stat_pos_secs = Some(cur_secs);
                }
                self.update_position_ui();
                self.check_sponsor_skip();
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
                    self.streams.remove(&id);
                    self.preloaded.remove(&id);
                    // A late prefetch or priority reply must not win the refresh.
                    self.pending.retain(|_, p| {
                        !matches!(p, Pending::Stream(v) | Pending::StreamNow(v) if v == &id)
                    });
                    self.stream_inflight.remove(&id);
                    self.stream_urgent.remove(&id);
                    if self.recovery.try_refresh(&id) {
                        log::info!(
                            "retrying stream for {id} after playback error at {:?}",
                            self.position
                        );
                        // Continue where the expired / rejected url stopped
                        // instead of restarting the song from 0:00.
                        if !self.position.is_zero() {
                            self.restored_seek = Some(self.position);
                        }
                        self.active_load_id += 1;
                        self.want_play = Some(id.clone());
                        self.playing = false;
                        self.with_app(|a| {
                            a.set_playing(false);
                            a.set_buffering(true);
                            a.set_buffered(0.0);
                        });
                        self.player(PlayerCommand::Unload);
                        self.stream_urgent.insert(id.clone());
                        self.send(Request::StreamRefresh { video_id: id.clone() }, Pending::StreamNow(id));
                        return;
                    }
                }
                self.fail_current(&e);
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

    /// Push time text / played bars / continuous progress / lyric line & karaoke sweep, only when they change.
    pub(super) fn update_position_ui(&mut self) {
        let secs = self.position.as_secs();
        let frac = match self.duration {
            Some(d) if !d.is_zero() => (self.position.as_secs_f64() / d.as_secs_f64()).clamp(0.0, 1.0),
            _ => 0.0,
        };
        let bars = (frac * WAVE_BARS as f64).floor() as i32;
        let progress = frac as f32;
        let pos_ms = (self.position.as_millis() as i64 + self.lyric_offset_ms).max(0) as u64;
        let line = if self.synced.is_empty() {
            -1
        } else {
            let ms_u32 = pos_ms.min(u32::MAX as u64) as u32;
            self.synced.partition_point(|&s| s <= ms_u32) as i32 - 1
        };
        let (lyric_progress, lyric_sung, lyric_unsung) = if line >= 0 {
            let idx = line as usize;
            if let Some(ext) = self.ext_lyrics.get(idx) {
                let lp = crate::lyrics_ext::line_progress(ext.start_ms, ext.end_ms, &ext.words, pos_ms);
                let (sung, unsung) = crate::lyrics_ext::split_sung_unsung(
                    &ext.text,
                    &ext.words,
                    ext.start_ms,
                    ext.end_ms,
                    pos_ms,
                );
                (lp, sung, unsung)
            } else if let Some(&start_u32) = self.synced.get(idx) {
                let start_ms = start_u32 as u64;
                let end_ms = self
                    .synced
                    .get(idx + 1)
                    .map(|&n| n as u64)
                    .or_else(|| self.duration.map(|d| d.as_millis() as u64))
                    .unwrap_or(start_ms.saturating_add(4_000))
                    .max(start_ms.saturating_add(1));
                let text = self.lyrics_lines.get(idx).map(String::as_str).unwrap_or("");
                let lp = crate::lyrics_ext::line_progress(start_ms, end_ms, &[], pos_ms);
                let (sung, unsung) = crate::lyrics_ext::split_sung_unsung(text, &[], start_ms, end_ms, pos_ms);
                (lp, sung, unsung)
            } else {
                (0.0, String::new(), String::new())
            }
        } else {
            (0.0, String::new(), String::new())
        };
        let ds = secs != self.last_secs;
        let db = bars != self.last_bars;
        let dp = (progress - self.last_progress).abs() >= 0.001;
        let dl = line != self.last_line;
        let dlp = dl || (lyric_progress - self.last_lyric_progress).abs() >= 0.004;
        if !ds && !db && !dp && !dl && !dlp {
            return;
        }
        self.last_secs = secs;
        self.last_bars = bars;
        self.last_progress = progress;
        self.last_line = line;
        if dlp {
            self.last_lyric_progress = lyric_progress;
        }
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
            if dlp {
                a.set_lyric_progress(lyric_progress);
                a.set_lyric_sung(lyric_sung.into());
                a.set_lyric_unsung(lyric_unsung.into());
            }
        });
    }

    pub(super) fn flush_listen_stats(&mut self) {
        if self.stats_dirty {
            self.listen_stats.save();
            self.stats_dirty = false;
        }
    }

    pub(super) fn refresh_listen_stats_ui(&self) {
        let stats = if self.stats_tab == 0 {
            &self.yt_stats
        } else {
            &self.listen_stats
        };
        let total_time = crate::stats::format_duration(stats.total_listen_secs);
        let total_plays = stats.total_plays.to_string();
        let unique_artists = stats.artists.len().to_string();

        let top_tracks = stats.top_tracks(10);
        let max_track_plays = top_tracks.first().map(|t| t.play_count).unwrap_or(1).max(1) as f32;
        let track_rows: Vec<StatRow> = top_tracks
            .into_iter()
            .enumerate()
            .map(|(i, t)| StatRow {
                rank: (i + 1) as i32,
                id: t.video_id.into(),
                title: t.title.into(),
                subtitle: t.artist.into(),
                count_text: format!("{} dinleme", t.play_count).into(),
                ratio: (t.play_count as f32 / max_track_plays).clamp(0.0, 1.0),
            })
            .collect();

        let top_artists = stats.top_artists(10);
        let max_artist_plays = top_artists.first().map(|a| a.play_count).unwrap_or(1).max(1) as f32;
        let artist_rows: Vec<StatRow> = top_artists
            .into_iter()
            .enumerate()
            .map(|(i, a)| {
                let dur = crate::stats::format_duration(a.listen_secs);
                let count_text = if a.listen_secs > 0 {
                    format!("{} dinleme · {dur}", a.play_count)
                } else {
                    format!("{} dinleme", a.play_count)
                };
                StatRow {
                    rank: (i + 1) as i32,
                    id: a.name.clone().into(),
                    title: a.name.into(),
                    subtitle: SharedString::new(),
                    count_text: count_text.into(),
                    ratio: (a.play_count as f32 / max_artist_plays).clamp(0.0, 1.0),
                }
            })
            .collect();

        let tracks_model = ModelRc::new(VecModel::from(track_rows));
        let artists_model = ModelRc::new(VecModel::from(artist_rows));
        self.with_app(|a| {
            a.set_stats_total_time(total_time.into());
            a.set_stats_total_plays(total_plays.into());
            a.set_stats_unique_artists(unique_artists.into());
            a.set_stats_top_tracks(tracks_model);
            a.set_stats_top_artists(artists_model);
        });
    }

    pub(super) fn play_stat_track(&mut self, video_id: String) {
        let primary = if self.stats_tab == 0 {
            &self.yt_stats
        } else {
            &self.listen_stats
        };
        let Some(stat) = primary
            .tracks
            .get(&video_id)
            .or_else(|| self.listen_stats.tracks.get(&video_id))
            .or_else(|| self.yt_stats.tracks.get(&video_id))
            .cloned()
        else {
            return;
        };
        let artists = if stat.artist.trim().is_empty() {
            Vec::new()
        } else {
            vec![ArtistRef { name: stat.artist, id: None }]
        };
        let track = Track {
            video_id: stat.video_id,
            title: stat.title,
            artists,
            ..Default::default()
        };
        self.play_single(track);
    }

    pub(super) fn open_stat_artist(&mut self, name: String) {
        if !name.trim().is_empty() {
            self.search_with_filter(name, SearchFilter::Artists);
        }
    }

    pub(super) fn clear_stats(&mut self) {
        self.listen_stats.clear();
        self.listen_stats.save();
        self.stats_dirty = false;
        self.refresh_listen_stats_ui();
        self.toast("Dinleme istatistikleri sıfırlandı");
    }

    // ------------------------------------------------------------ DSP, A-B loop, lyric offset, mini mode

    pub(super) fn set_playback_speed(&mut self, speed: f32) {
        let s = ytm_player::fx::clamp_speed(speed);
        let p = ytm_player::fx::clamp_pitch(self.prefs.pitch_semitones);
        self.prefs.playback_speed = s;
        self.save_prefs();
        self.player(PlayerCommand::SetPlaybackRate { speed: s, pitch_semitones: p });
        self.with_app(|a| a.set_playback_speed(s));
    }

    pub(super) fn set_pitch(&mut self, semitones: f32) {
        let p = ytm_player::fx::clamp_pitch(semitones);
        let s = ytm_player::fx::clamp_speed(self.prefs.playback_speed);
        self.prefs.pitch_semitones = p;
        self.save_prefs();
        self.player(PlayerCommand::SetPlaybackRate { speed: s, pitch_semitones: p });
        self.with_app(|a| a.set_pitch_semitones(p));
    }

    pub(super) fn set_reverb(&mut self, wet: f32) {
        let w = if wet.is_finite() { wet.clamp(0.0, 1.0) } else { 0.0 };
        self.prefs.reverb_wet = w;
        self.save_prefs();
        self.player(PlayerCommand::SetReverb(w));
        self.with_app(|a| a.set_reverb_wet(w));
    }

    pub(super) fn apply_fx_preset(&mut self, preset: String) {
        let (speed, pitch, reverb) = match preset.as_str() {
            "slowed" => (0.85_f32, -2.0_f32, 0.45_f32),
            "nightcore" => (1.25_f32, 2.0_f32, 0.0_f32),
            _ => (1.0_f32, 0.0_f32, 0.0_f32),
        };
        self.prefs.playback_speed = speed;
        self.prefs.pitch_semitones = pitch;
        self.prefs.reverb_wet = reverb;
        self.save_prefs();
        self.player(PlayerCommand::SetPlaybackRate { speed, pitch_semitones: pitch });
        self.player(PlayerCommand::SetReverb(reverb));
        self.with_app(|a| {
            a.set_playback_speed(speed);
            a.set_pitch_semitones(pitch);
            a.set_reverb_wet(reverb);
        });
    }

    pub(super) fn toggle_skip_silence(&mut self) {
        self.prefs.skip_silence = !self.prefs.skip_silence;
        let on = self.prefs.skip_silence;
        self.save_prefs();
        self.player(PlayerCommand::SetSkipSilence(on));
        self.with_app(|a| a.set_skip_silence(on));
    }

    pub(super) fn set_ab_a(&mut self) {
        if self.current.is_none() {
            return;
        }
        let pos = self.position;
        self.ab_start = Some(pos);
        if self.ab_end.is_some_and(|e| e <= pos) {
            self.ab_end = None;
        }
        self.player(PlayerCommand::SetAbLoop { start: self.ab_start, end: self.ab_end });
        self.sync_ab_ui();
    }

    pub(super) fn set_ab_b(&mut self) {
        if self.current.is_none() {
            return;
        }
        let pos = self.position;
        if let Some(a) = self.ab_start {
            if pos <= a {
                self.toast("B noktası A noktasından sonra olmalı");
                return;
            }
            self.ab_end = Some(pos);
        } else {
            self.ab_start = Some(Duration::ZERO);
            self.ab_end = Some(pos);
        }
        self.player(PlayerCommand::SetAbLoop { start: self.ab_start, end: self.ab_end });
        self.sync_ab_ui();
    }

    pub(super) fn clear_ab_loop(&mut self) {
        self.ab_start = None;
        self.ab_end = None;
        self.player(PlayerCommand::SetAbLoop { start: None, end: None });
        self.sync_ab_ui();
    }

    fn apply_lyric_offset(&mut self, offset_ms: i64) {
        self.lyric_offset_ms = offset_ms.clamp(-60_000, 60_000);
        let label = format_lyric_offset(self.lyric_offset_ms);
        self.last_line = -2;
        self.last_lyric_progress = -1.0;
        self.with_app(|a| a.set_lyric_offset_text(label.into()));
        self.update_position_ui();
    }

    pub(super) fn adjust_lyric_offset(&mut self, delta_ms: i32) {
        self.apply_lyric_offset(self.lyric_offset_ms + delta_ms as i64);
    }

    pub(super) fn set_lyric_offset(&mut self, raw: String) {
        match parse_lyric_offset_ms(&raw) {
            Some(ms) => self.apply_lyric_offset(ms),
            None => {
                if !raw.trim().is_empty() {
                    self.toast("Geçersiz değer (ör. -1.5 veya 350ms)");
                }
            }
        }
    }

    pub(super) fn toggle_mini_mode(&mut self) {
        if let Some(ui) = self.ui.upgrade() {
            let next = !ui.global::<App>().get_mini_mode();
            crate::window::set_mini_mode(&ui, next);
        }
    }

    pub(super) fn toggle_always_on_top(&mut self) {
        if let Some(ui) = self.ui.upgrade() {
            let next = !ui.global::<App>().get_always_on_top();
            crate::window::set_always_on_top(&ui, next);
        }
    }
}

fn format_lyric_offset(offset_ms: i64) -> String {
    if offset_ms == 0 {
        return "0.00s".to_owned();
    }
    let secs = offset_ms as f64 / 1000.0;
    if offset_ms > 0 {
        format!("+{secs:.2}s")
    } else {
        format!("{secs:.2}s")
    }
}

/// Parse a user-entered lyric timing offset string into milliseconds (clamped to ±60 s).
///
/// Accepts seconds with `.` or `,` (e.g. `"-1.5"`, `"-1,25"`, `"+0.8s"`, `"2sn"`, `"0"`)
/// as well as explicit milliseconds (e.g. `"-350ms"`, `"+200 ms"`).
pub(super) fn parse_lyric_offset_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim().replace(',', ".");
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let (num_str, is_ms) = if let Some(s) = lower.strip_suffix("ms") {
        (s.trim(), true)
    } else if let Some(s) = lower.strip_suffix("sn") {
        (s.trim(), false)
    } else if let Some(s) = lower.strip_suffix('s') {
        (s.trim(), false)
    } else {
        (lower.as_str(), false)
    };
    let val: f64 = num_str.parse().ok()?;
    if !val.is_finite() {
        return None;
    }
    let ms = if is_ms { val } else { val * 1000.0 };
    Some((ms.round() as i64).clamp(-60_000, 60_000))
}

#[cfg(test)]
mod lyric_offset_tests {
    use super::{format_lyric_offset, parse_lyric_offset_ms};

    #[test]
    fn parses_seconds_commas_suffixes_and_milliseconds() {
        assert_eq!(parse_lyric_offset_ms("0"), Some(0));
        assert_eq!(parse_lyric_offset_ms("-0.0"), Some(0));
        assert_eq!(parse_lyric_offset_ms("-1.5"), Some(-1500));
        assert_eq!(parse_lyric_offset_ms("-1,25"), Some(-1250));
        assert_eq!(parse_lyric_offset_ms("+0.8s"), Some(800));
        assert_eq!(parse_lyric_offset_ms("2 sn"), Some(2000));
        assert_eq!(parse_lyric_offset_ms("-350ms"), Some(-350));
        assert_eq!(parse_lyric_offset_ms("+200 ms"), Some(200));
        assert_eq!(parse_lyric_offset_ms("120"), Some(60_000));
        assert_eq!(parse_lyric_offset_ms("-999"), Some(-60_000));
        assert_eq!(parse_lyric_offset_ms(""), None);
        assert_eq!(parse_lyric_offset_ms("abc"), None);
        assert_eq!(parse_lyric_offset_ms("NaN"), None);
    }

    #[test]
    fn formats_offset_cleanly() {
        assert_eq!(format_lyric_offset(0), "0.00s");
        assert_eq!(format_lyric_offset(250), "+0.25s");
        assert_eq!(format_lyric_offset(-1500), "-1.50s");
    }
}
