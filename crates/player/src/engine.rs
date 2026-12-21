//! The audio thread: command loop and playback state machine.
//!
//! The loop blocks on the command and internal channels; the only timer is
//! the 250 ms position tick while playing (and a one-shot device release
//! after a long idle), so a paused or stopped player uses no CPU.

use std::collections::VecDeque;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{after, bounded, never, select, unbounded, Receiver, Sender};
use symphonia::core::io::MediaSource;
use ytm_core::{PlaybackState, PlayerCommand, PlayerEvent};

use crate::buffer::{BufferReader, Interrupt, SharedBuffer};
use crate::decoder::{self, Chunk, DecCtl, DecEvent, OpenFn, PcmSource, TrackShared};
use crate::download::{self, DownloadEvent};
use crate::eq::EqState;
use crate::output::{AudioOut, OutputFactory};
use crate::waveform;
use crate::PlayerConfig;

const TICK: Duration = Duration::from_millis(250);
/// Close the audio device after this long without playback.
const RELEASE_AFTER: Duration = Duration::from_secs(30);

pub(crate) enum Internal {
    Download { buf: u64, ev: DownloadEvent },
    Decoder { track: u64, ev: DecEvent },
    Ended { track: u64 },
    Waveform { track: u64, data: Option<Vec<f32>> },
}

struct Preloaded {
    url: String,
    buf: Arc<SharedBuffer>,
}

enum Media {
    Remote(Arc<SharedBuffer>),
    File(PathBuf),
}

struct Current {
    id: u64,
    url: String,
    media: Media,
    hint: Option<String>,
    shared: Arc<TrackShared>,
    ctl: Sender<DecCtl>,
    chunks: Receiver<Chunk>,
    interrupt: Arc<Interrupt>,
    /// (sample rate, channels) once the first packet is decoded.
    format: Option<(u32, u16)>,
    duration: Option<Duration>,
    /// Start playing as soon as ready.
    want_play: bool,
    attached: bool,
    ended: bool,
    failed: bool,
    /// Seek requested before the format was known.
    pending_pos: Option<Duration>,
    waveform_started: bool,
    waveform_cancel: Arc<AtomicBool>,
    loaded_at: Instant,
}

impl Current {
    fn remote(&self) -> Option<&Arc<SharedBuffer>> {
        match &self.media {
            Media::Remote(b) => Some(b),
            Media::File(_) => None,
        }
    }

    fn open_fn(&self, interrupt: Arc<Interrupt>, allow_seek: Arc<AtomicBool>) -> OpenFn {
        match &self.media {
            Media::Remote(b) => {
                let b = b.clone();
                Box::new(move || {
                    Ok(Box::new(BufferReader::with_seekable(
                        b.clone(),
                        interrupt.clone(),
                        allow_seek.clone(),
                    )?) as Box<dyn MediaSource>)
                })
            }
            Media::File(p) => {
                let p = p.clone();
                Box::new(move || Ok(Box::new(File::open(&p)?) as Box<dyn MediaSource>))
            }
        }
    }
}

/// Convert YouTube's `loudnessDb` value into a linear gain multiplier.
/// Only attenuates loud tracks (`db > 0.0`, clamped to `[0.15, 1.0]`) to avoid
/// digital clipping on quiet tracks.
pub(crate) fn loudness_norm(loudness_db: Option<f32>) -> f32 {
    match loudness_db {
        Some(db) if db.is_finite() && db > 0.0 => 10f32.powf(-db / 20.0).clamp(0.15, 1.0),
        _ => 1.0,
    }
}

pub(crate) struct Engine {
    max_preloaded: usize,
    user_agent: String,
    agent: Option<ureq::Agent>,
    evt: Sender<PlayerEvent>,
    itx: Sender<Internal>,
    irx: Receiver<Internal>,
    factory: OutputFactory,
    out: Option<Box<dyn AudioOut>>,
    state: PlaybackState,
    cur: Option<Current>,
    preloaded: VecDeque<Preloaded>,
    user_volume: f32,
    track_norm: f32,
    loudness_enabled: bool,
    gain: Arc<AtomicU32>,
    eq: Arc<EqState>,
    crossfade_secs: u8,
    next_id: u64,
    idle_since: Option<Instant>,
}

pub fn is_remote(url: &str) -> bool {
    let l = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    l.starts_with("http://") || l.starts_with("https://")
}

fn file_path(url: &str) -> PathBuf {
    PathBuf::from(url.strip_prefix("file://").unwrap_or(url))
}

fn ext_hint(url: &str) -> Option<String> {
    if is_remote(url) {
        // googlevideo urls carry the mime type as a query parameter.
        let l = url.to_ascii_lowercase();
        if l.contains("mime=audio%2fmp4") || l.contains("mime=audio/mp4") {
            return Some("m4a".into());
        }
        if l.contains("mime=audio%2fwebm") || l.contains("mime=audio/webm") {
            return Some("webm".into());
        }
        return None;
    }
    Path::new(url).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase)
}

impl Engine {
    pub(crate) fn new(cfg: &PlayerConfig, evt: Sender<PlayerEvent>, factory: OutputFactory) -> Self {
        let (itx, irx) = unbounded();
        Self {
            max_preloaded: cfg.max_preloaded,
            user_agent: cfg.user_agent.clone(),
            agent: None,
            evt,
            itx,
            irx,
            factory,
            out: None,
            state: PlaybackState::Stopped,
            cur: None,
            preloaded: VecDeque::new(),
            user_volume: 1.0,
            track_norm: 1.0,
            loudness_enabled: true,
            gain: Arc::new(AtomicU32::new(1f32.to_bits())),
            eq: Arc::new(EqState::new()),
            crossfade_secs: 0,
            next_id: 1,
            idle_since: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_agent(mut self, agent: ureq::Agent) -> Self {
        self.agent = Some(agent);
        self
    }

    pub(crate) fn run(mut self, cmds: Receiver<PlayerCommand>) {
        let mut next_tick = Instant::now() + TICK;
        loop {
            let now = Instant::now();
            let deadline = if self.state == PlaybackState::Playing {
                Some(next_tick)
            } else if self.out.is_some() {
                self.idle_since.map(|t| t + RELEASE_AFTER)
            } else {
                None
            };
            let timer = match deadline {
                Some(d) => after(d.saturating_duration_since(now)),
                None => never(),
            };
            let was_playing = self.state == PlaybackState::Playing;
            select! {
                recv(cmds) -> c => match c {
                    Ok(PlayerCommand::Shutdown) | Err(_) => break,
                    Ok(c) => {
                        self.command(c);
                        self.idle_since = None; // activity: restart the release timer
                    }
                },
                recv(self.irx) -> m => if let Ok(m) = m { self.internal(m) },
                recv(timer) -> _ => {},
            }
            let now = Instant::now();
            if self.state == PlaybackState::Playing {
                if !was_playing {
                    next_tick = now + TICK;
                } else if now >= next_tick {
                    self.emit_position();
                    next_tick += TICK;
                    if next_tick < now {
                        next_tick = now + TICK;
                    }
                }
                self.idle_since = None;
            } else {
                let idle = *self.idle_since.get_or_insert(now);
                if now >= idle + RELEASE_AFTER {
                    if let Some(out) = &mut self.out {
                        out.release();
                    }
                    self.out = None;
                    if let Some(c) = &mut self.cur {
                        c.attached = false;
                    }
                }
            }
        }
        self.unload();
        for p in self.preloaded.drain(..) {
            p.buf.cancel();
        }
        if let Some(mut out) = self.out.take() {
            out.release();
        }
    }

    fn emit(&self, e: PlayerEvent) {
        let _ = self.evt.send(e);
    }

    fn set_state(&mut self, s: PlaybackState) {
        if self.state != s {
            self.state = s;
            self.emit(PlayerEvent::State(s));
        }
    }

    fn emit_position(&self) {
        if let Some(c) = &self.cur {
            let position = c.pending_pos.unwrap_or_else(|| c.shared.position());
            let position = c.duration.map_or(position, |d| position.min(d));
            self.emit(PlayerEvent::Position { position, duration: c.duration });
        }
    }

    fn agent(&mut self) -> ureq::Agent {
        self.agent
            .get_or_insert_with(|| download::make_agent(&self.user_agent, true))
            .clone()
    }

    fn update_gain(&self) {
        let norm = if self.loudness_enabled { self.track_norm } else { 1.0 };
        let g = decoder::volume_to_gain(self.user_volume) * norm;
        self.gain.store(g.to_bits(), Ordering::Relaxed);
    }

    fn start_download(
        &mut self,
        url: &str,
        len: Option<u64>,
        user_agent: Option<String>,
    ) -> Arc<SharedBuffer> {
        let buf = SharedBuffer::new(len);
        let id = buf.id();
        let itx = self.itx.clone();
        download::spawn(self.agent(), url.to_owned(), user_agent, buf.clone(), move |ev| {
            let _ = itx.send(Internal::Download { buf: id, ev });
        });
        buf
    }

    // ------------------------------------------------------------ commands

    fn command(&mut self, c: PlayerCommand) {
        match c {
            PlayerCommand::Load { url, content_length, autoplay, user_agent, loudness_db, load_id } => {
                self.load(url, content_length, autoplay, user_agent, loudness_db, load_id);
            }
            PlayerCommand::Preload { url, content_length, user_agent } => {
                self.preload(url, content_length, user_agent);
            }
            PlayerCommand::Play => self.play(),
            PlayerCommand::Pause => self.pause(),
            PlayerCommand::TogglePause => match self.state {
                PlaybackState::Playing => self.pause(),
                PlaybackState::Loading => {
                    if let Some(c) = &mut self.cur {
                        c.want_play = !c.want_play;
                    }
                }
                _ => self.play(),
            },
            PlayerCommand::Stop => self.stop(),
            PlayerCommand::Unload => {
                self.unload();
                self.set_state(PlaybackState::Stopped);
            }
            PlayerCommand::Seek(d) => self.seek(d),
            PlayerCommand::SetVolume(v) => {
                self.user_volume = v;
                self.update_gain();
            }
            PlayerCommand::SetLoudnessNorm(enabled) => {
                self.loudness_enabled = enabled;
                self.update_gain();
            }
            PlayerCommand::SetEq { enabled, bands_db } => {
                self.eq.set(enabled, bands_db);
            }
            PlayerCommand::SetCrossfade(secs) => {
                self.crossfade_secs = secs.min(8);
            }
            PlayerCommand::Shutdown => {}
        }
    }

    fn unload(&mut self) {
        if let Some(c) = self.cur.take() {
            c.shared.paused.store(true, Ordering::Relaxed);
            if c.attached {
                if let Some(out) = &mut self.out {
                    out.detach();
                }
            }
            let _ = c.ctl.send(DecCtl::Stop);
            c.waveform_cancel.store(true, Ordering::Relaxed);
            if let Some(b) = c.remote() {
                b.cancel(); // stops the download, unblocks the decoder
            }
        }
    }

    fn load(
        &mut self,
        url: String,
        len: Option<u64>,
        autoplay: bool,
        user_agent: Option<String>,
        loudness_db: Option<f32>,
        load_id: u64,
    ) {
        self.unload();
        self.emit(PlayerEvent::LoadStarted(load_id));
        let loaded_at = Instant::now();
        let source_kind = if is_remote(&url) { "remote" } else { "local" };
        log::info!(
            "load #{load_id}: {source_kind} content_length={:?} autoplay={autoplay}",
            len
        );
        self.track_norm = loudness_norm(loudness_db);
        self.update_gain();
        let media = if is_remote(&url) {
            let buf = match self.preloaded.iter().position(|p| p.url == url) {
                Some(i) => self.preloaded.remove(i).map(|p| p.buf).filter(|b| b.error().is_none()),
                None => None,
            };
            Media::Remote(buf.unwrap_or_else(|| self.start_download(&url, len, user_agent)))
        } else {
            Media::File(file_path(&url))
        };
        let id = self.next_id;
        self.next_id += 1;
        let itx = self.itx.clone();
        let shared = TrackShared::new(self.gain.clone(), move || {
            let _ = itx.send(Internal::Ended { track: id });
        });
        let (chunk_tx, chunk_rx) = bounded(decoder::CHUNK_QUEUE);
        let (ctl_tx, ctl_rx) = unbounded();
        let interrupt = Arc::new(Interrupt::default());
        let allow_seek = Arc::new(AtomicBool::new(true));
        let cur = Current {
            id,
            url: url.clone(),
            media,
            hint: ext_hint(&url),
            shared,
            ctl: ctl_tx,
            chunks: chunk_rx,
            interrupt: interrupt.clone(),
            format: None,
            duration: None,
            want_play: autoplay,
            attached: false,
            ended: false,
            failed: false,
            pending_pos: None,
            waveform_started: false,
            waveform_cancel: Arc::new(AtomicBool::new(false)),
            loaded_at,
        };
        let itx = self.itx.clone();
        let dec_interrupt = cur.remote().map(|_| interrupt);
        let dec_allow_seek = cur.remote().map(|_| allow_seek.clone());
        decoder::spawn_decoder(
            cur.open_fn(cur.interrupt.clone(), allow_seek),
            dec_interrupt,
            dec_allow_seek,
            cur.hint.clone(),
            chunk_tx,
            ctl_rx,
            move |ev| {
                let _ = itx.send(Internal::Decoder { track: id, ev });
            },
        );
        let buffered = cur.remote().map_or(1.0, |b| b.fraction());
        self.cur = Some(cur);
        self.state = PlaybackState::Stopped; // force the Loading event
        self.set_state(PlaybackState::Loading);
        self.emit(PlayerEvent::Position { position: Duration::ZERO, duration: None });
        self.emit(PlayerEvent::Buffered(buffered));
    }

    fn preload(&mut self, url: String, len: Option<u64>, user_agent: Option<String>) {
        if self.max_preloaded == 0
            || !is_remote(&url)
            || self.preloaded.iter().any(|p| p.url == url)
            || self.cur.as_ref().is_some_and(|c| c.url == url)
        {
            return;
        }
        let buf = self.start_download(&url, len, user_agent);
        self.preloaded.push_back(Preloaded { url, buf });
        while self.preloaded.len() > self.max_preloaded {
            if let Some(p) = self.preloaded.pop_front() {
                p.buf.cancel();
            }
        }
    }

    fn play(&mut self) {
        let Some(c) = &mut self.cur else { return };
        if c.failed {
            return;
        }
        if c.format.is_none() {
            c.want_play = true;
            return;
        }
        if c.ended {
            self.seek(Duration::ZERO);
        }
        if !self.ensure_attached() {
            return;
        }
        let Some(c) = &self.cur else { return };
        c.shared.paused.store(false, Ordering::Relaxed);
        self.set_state(PlaybackState::Playing);
        self.emit_position();
    }

    fn pause(&mut self) {
        let Some(c) = &mut self.cur else { return };
        if c.format.is_none() {
            c.want_play = false;
            return;
        }
        if self.state == PlaybackState::Playing {
            c.shared.paused.store(true, Ordering::Relaxed);
            self.set_state(PlaybackState::Paused);
            self.emit_position();
        }
    }

    fn stop(&mut self) {
        let Some(c) = &mut self.cur else { return };
        c.want_play = false;
        c.shared.paused.store(true, Ordering::Relaxed);
        if c.format.is_some() && !c.failed {
            self.seek(Duration::ZERO);
        }
        self.set_state(PlaybackState::Stopped);
    }

    fn seek(&mut self, to: Duration) {
        let Some(c) = &mut self.cur else { return };
        if c.failed {
            return;
        }
        let to = c.duration.map_or(to, |d| to.min(d));
        let gen = c.shared.generation.fetch_add(1, Ordering::AcqRel) + 1;
        c.shared.ended.store(false, Ordering::Release);
        c.ended = false;
        match c.format {
            Some((rate, _)) => {
                let frames = (to.as_secs_f64() * rate as f64).round() as u64;
                c.shared.pos_frames.store(frames, Ordering::Relaxed);
            }
            None => c.pending_pos = Some(to),
        }
        let _ = c.ctl.send(DecCtl::Seek { pos: to, gen });
        // Unblock a decoder waiting for network bytes (after queueing).
        // Do NOT interrupt while the decoder is still opening the container:
        // let open() finish and process the queued DecCtl::Seek right after.
        if c.format.is_some() {
            if let Some(b) = c.remote() {
                if !b.is_complete() {
                    c.interrupt.request(gen);
                    b.wake_readers();
                }
            }
        }
        let duration = c.duration;
        self.emit(PlayerEvent::Position { position: to, duration });
    }

    /// Route the current source to the output, opening the device if
    /// needed. Reports errors and returns false on failure.
    fn ensure_attached(&mut self) -> bool {
        let Some(c) = &mut self.cur else { return false };
        if c.attached {
            return true;
        }
        let Some((rate, channels)) = c.format else { return false };
        if self.out.is_none() {
            match (self.factory)() {
                Ok(o) => self.out = Some(o),
                Err(e) => return self.output_failed(e),
            }
        }
        let src = PcmSource::new(c.shared.clone(), c.chunks.clone(), rate, channels)
            .with_eq(self.eq.clone())
            .with_crossfade(self.crossfade_secs, c.duration);
        let out = self.out.as_mut().expect("output");
        match out.attach(src) {
            Ok(()) => {
                c.attached = true;
                true
            }
            Err(e) => {
                self.out = None;
                self.output_failed(e)
            }
        }
    }

    fn output_failed(&mut self, e: String) -> bool {
        log::error!("{e}");
        if let Some(c) = &mut self.cur {
            c.want_play = false;
            c.shared.paused.store(true, Ordering::Relaxed);
        }
        self.emit(PlayerEvent::Error(e));
        self.set_state(PlaybackState::Stopped);
        false
    }

    // ------------------------------------------------------------ internal

    fn internal(&mut self, m: Internal) {
        match m {
            Internal::Download { buf, ev } => self.download_event(buf, ev),
            Internal::Decoder { track, ev } => {
                if self.cur.as_ref().is_some_and(|c| c.id == track) {
                    self.decoder_event(ev);
                }
            }
            Internal::Ended { track } => {
                let Some(c) = &mut self.cur else { return };
                if c.id != track || c.ended || !c.shared.ended.load(Ordering::Acquire) {
                    return;
                }
                c.ended = true;
                c.shared.paused.store(true, Ordering::Relaxed);
                self.emit_position();
                self.emit(PlayerEvent::Ended);
                self.set_state(PlaybackState::Stopped);
            }
            Internal::Waveform { track, data } => {
                if let (Some(c), Some(w)) = (&self.cur, data) {
                    if c.id == track {
                        self.emit(PlayerEvent::Waveform(w));
                    }
                }
            }
        }
    }

    fn download_event(&mut self, buf: u64, ev: DownloadEvent) {
        let is_current = self.cur.as_ref().and_then(|c| c.remote()).is_some_and(|b| b.id() == buf);
        if !is_current {
            if let DownloadEvent::Error(e) = ev {
                log::warn!("preload failed: {e}");
                self.preloaded.retain(|p| p.buf.id() != buf);
            }
            return;
        }
        match ev {
            DownloadEvent::Progress(f) => self.emit(PlayerEvent::Buffered(f)),
            DownloadEvent::Done => self.maybe_waveform(),
            DownloadEvent::Error(e) => {
                if e == "HTTP 403" {
                    // The next load should establish a fresh connection, even
                    // when the host is unchanged after a network switch.
                    self.agent = None;
                }
                self.emit(PlayerEvent::Error(e));
                if let Some(c) = &mut self.cur {
                    if c.format.is_none() {
                        c.failed = true;
                        self.set_state(PlaybackState::Stopped);
                    }
                }
            }
        }
    }

    fn decoder_event(&mut self, ev: DecEvent) {
        let Some(c) = &mut self.cur else { return };
        match ev {
            DecEvent::Ready { rate, channels, duration } => {
                let elapsed_ms = c.loaded_at.elapsed().as_millis();
                log::info!(
                    "ready: {elapsed_ms} ms ({rate} Hz, {channels} ch, duration={:?})",
                    duration
                );
                c.format = Some((rate, channels));
                c.duration = duration;
                c.shared.sample_rate.store(rate, Ordering::Relaxed);
                if let Some(p) = c.pending_pos.take() {
                    c.shared
                        .pos_frames
                        .store((p.as_secs_f64() * rate as f64).round() as u64, Ordering::Relaxed);
                }
                let play = c.want_play;
                if play {
                    if self.ensure_attached() {
                        self.play();
                    }
                } else {
                    self.set_state(PlaybackState::Paused);
                    self.emit_position();
                }
                self.maybe_waveform();
            }
            DecEvent::Seeked { .. } => {}
            DecEvent::Error(e) => {
                // A download failure was already reported with its HTTP status.
                let dl_failed = c.remote().is_some_and(|b| b.error().is_some() || b.is_cancelled());
                let fatal = c.format.is_none();
                if fatal {
                    c.failed = true;
                }
                if !dl_failed {
                    self.emit(PlayerEvent::Error(e));
                }
                if fatal {
                    self.set_state(PlaybackState::Stopped);
                }
            }
        }
    }

    fn maybe_waveform(&mut self) {
        let Some(c) = &mut self.cur else { return };
        if c.waveform_started || c.format.is_none() {
            return;
        }
        if c.remote().is_some_and(|b| !b.is_complete()) {
            return;
        }
        if c.duration.is_some_and(|d| d > waveform::MAX_DURATION) {
            return;
        }
        c.waveform_started = true;
        let id = c.id;
        let itx = self.itx.clone();
        waveform::spawn(
            c.open_fn(Arc::new(Interrupt::default()), Arc::new(AtomicBool::new(true))),
            c.hint.clone(),
            c.waveform_cancel.clone(),
            move |data| {
                let _ = itx.send(Internal::Waveform { track: id, data });
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::tests::serve;
    use crate::output::NullOut;
    use crate::test_util::{dash_fmp4, fixture, wav};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU64;
    use std::thread;

    struct Harness {
        cmd: Sender<PlayerCommand>,
        evt: Receiver<PlayerEvent>,
        next_load_id: AtomicU64,
        join: Option<thread::JoinHandle<()>>,
    }

    impl Harness {
        fn new(cfg: PlayerConfig, factory: OutputFactory) -> Self {
            let (cmd, cmd_rx) = unbounded();
            let (evt_tx, evt) = unbounded();
            let join = thread::spawn(move || {
                Engine::new(&cfg, evt_tx, factory)
                    .with_agent(download::make_agent("test", false))
                    .run(cmd_rx)
            });
            Self { cmd, evt, next_load_id: AtomicU64::new(1), join: Some(join) }
        }

        fn send(&self, c: PlayerCommand) {
            self.cmd.send(c).unwrap();
        }

        fn load(&self, url: &str, autoplay: bool) -> u64 {
            let load_id = self.next_load_id.fetch_add(1, Ordering::Relaxed);
            self.send(PlayerCommand::Load {
                url: url.into(),
                content_length: None,
                autoplay,
                user_agent: None,
                loudness_db: None,
                load_id,
            });
            load_id
        }

        /// Collect events until `pred` matches one (returned last) or timeout.
        fn until(&self, timeout: Duration, pred: impl Fn(&PlayerEvent) -> bool) -> Vec<PlayerEvent> {
            let end = Instant::now() + timeout;
            let mut seen = Vec::new();
            while let Ok(e) = self.evt.recv_deadline(end) {
                let hit = pred(&e);
                seen.push(e);
                if hit {
                    return seen;
                }
            }
            panic!("timed out; events: {seen:?}");
        }

        /// Everything that arrives within `d`.
        fn collect(&self, d: Duration) -> Vec<PlayerEvent> {
            let end = Instant::now() + d;
            let mut seen = Vec::new();
            while let Ok(e) = self.evt.recv_deadline(end) {
                seen.push(e);
            }
            seen
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = self.cmd.send(PlayerCommand::Shutdown);
            if let Some(j) = self.join.take() {
                j.join().unwrap();
            }
        }
    }

    fn temp_wav(name: &str, secs: f32) -> String {
        let rate = 8000;
        let frames = (rate as f32 * secs) as u32;
        let bytes = wav(rate, 2, frames, |i| 0.5 * (i as f32 * 0.05).sin() * (i as f32 / frames as f32));
        let p = std::env::temp_dir().join(format!("ytm-player-{}-{name}.wav", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().into_owned()
    }

    fn state(s: PlaybackState) -> impl Fn(&PlayerEvent) -> bool {
        move |e| *e == PlayerEvent::State(s)
    }

    const T: Duration = Duration::from_secs(10);

    #[test]
    fn local_file_plays_to_end_with_waveform() {
        let path = temp_wav("end", 1.0);
        let h = Harness::new(PlayerConfig::default(), NullOut::factory(0.0));
        let load_id = h.load(&path, true);
        let mut ev = h.until(T, |e| *e == PlayerEvent::Ended);
        ev.extend(h.collect(Duration::from_millis(300)));
        assert_eq!(ev[0], PlayerEvent::LoadStarted(load_id));
        assert_eq!(ev[1], PlayerEvent::State(PlaybackState::Loading));
        assert!(ev.contains(&PlayerEvent::State(PlaybackState::Playing)));
        assert!(ev.contains(&PlayerEvent::Buffered(1.0)));
        assert_eq!(ev.iter().filter(|e| **e == PlayerEvent::Ended).count(), 1);
        assert!(ev.contains(&PlayerEvent::State(PlaybackState::Stopped)));
        let wf = ev
            .iter()
            .find_map(|e| match e {
                PlayerEvent::Waveform(w) => Some(w.clone()),
                _ => None,
            })
            .expect("waveform");
        assert_eq!(wf.len(), 64);
        assert!(wf[63] > wf[2]);
        // Duration known from the WAV header.
        assert!(ev.iter().any(|e| matches!(e, PlayerEvent::Position { duration: Some(d), .. }
            if (d.as_secs_f32() - 1.0).abs() < 0.01)));
        // Play after the end restarts from the beginning.
        h.send(PlayerCommand::Play);
        let ev = h.until(T, |e| *e == PlayerEvent::Ended);
        assert!(ev.contains(&PlayerEvent::State(PlaybackState::Playing)));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn pause_seek_and_ticks_in_real_time() {
        let path = temp_wav("rt", 4.0);
        let h = Harness::new(PlayerConfig::default(), NullOut::factory(1.0));
        h.load(&path, false);
        h.until(T, state(PlaybackState::Paused));
        h.collect(Duration::from_millis(100)); // the position sent with the state
        // Paused: no ticks.
        let idle = h.collect(Duration::from_millis(600));
        assert!(!idle.iter().any(|e| matches!(e, PlayerEvent::Position { .. })), "{idle:?}");

        h.send(PlayerCommand::Play);
        h.until(T, state(PlaybackState::Playing));
        let ev = h.collect(Duration::from_millis(900));
        let pos: Vec<Duration> = ev
            .iter()
            .filter_map(|e| match e {
                PlayerEvent::Position { position, .. } => Some(*position),
                _ => None,
            })
            .collect();
        assert!((3..=5).contains(&pos.len()), "{pos:?}");
        assert!(pos.windows(2).all(|w| w[1] >= w[0]), "{pos:?}");
        assert!(*pos.last().unwrap() > Duration::from_millis(300), "{pos:?}");

        h.send(PlayerCommand::TogglePause);
        h.until(T, state(PlaybackState::Paused));
        h.collect(Duration::from_millis(100));
        let idle = h.collect(Duration::from_millis(600));
        assert!(!idle.iter().any(|e| matches!(e, PlayerEvent::Position { .. })), "{idle:?}");

        // Seek reports the new position immediately.
        h.send(PlayerCommand::Seek(Duration::from_millis(2500)));
        let ev = h.until(T, |e| matches!(e, PlayerEvent::Position { .. }));
        assert!(matches!(ev.last(), Some(PlayerEvent::Position { position, .. }) if *position == Duration::from_millis(2500)));
        h.send(PlayerCommand::SetVolume(0.5));
        h.send(PlayerCommand::Play);
        let ev = h.collect(Duration::from_millis(600));
        for e in &ev {
            if let PlayerEvent::Position { position, .. } = e {
                assert!(*position >= Duration::from_millis(2500), "{ev:?}");
            }
        }
        // Remaining 1.5 s play out.
        h.until(T, |e| *e == PlayerEvent::Ended);

        // Stop: back to 0, Stopped.
        h.send(PlayerCommand::Stop);
        h.until(T, |e| matches!(e, PlayerEvent::Position { position, .. } if position.is_zero()));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn unload_stops_cleanly_without_stale_position() {
        let path = temp_wav("unload", 4.0);
        let h = Harness::new(PlayerConfig::default(), NullOut::factory(1.0));
        h.load(&path, true);
        h.until(T, state(PlaybackState::Playing));
        h.collect(Duration::from_millis(100));
        h.send(PlayerCommand::Unload);
        let mut ev = h.until(T, state(PlaybackState::Stopped));
        ev.extend(h.collect(Duration::from_millis(350)));
        assert_eq!(ev, vec![PlayerEvent::State(PlaybackState::Stopped)]);
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn missing_audio_device_reports_error_and_keeps_running() {
        let path = temp_wav("nodev", 0.5);
        let h = Harness::new(PlayerConfig::default(), Box::new(|| Err("no audio device".to_string())));
        h.load(&path, true);
        let ev = h.until(T, |e| matches!(e, PlayerEvent::Error(_)));
        assert_eq!(ev.last(), Some(&PlayerEvent::Error("no audio device".into())));
        h.until(T, state(PlaybackState::Stopped));
        h.send(PlayerCommand::SetVolume(0.3));
        h.send(PlayerCommand::Play);
        h.load(&path, true);
        h.until(T, |e| matches!(e, PlayerEvent::Error(_)));
        // Bad files are errors too, not panics.
        h.load("/nonexistent/file.mp3", true);
        h.until(T, |e| matches!(e, PlayerEvent::Error(m) if m.contains("open failed")));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn http_m4a_with_moov_at_end_and_preload() {
        let (url, log) = serve(fixture("tone_moov_end.m4a"), None);
        let h = Harness::new(PlayerConfig::default(), NullOut::factory(0.0));
        h.send(PlayerCommand::Preload { url: url.clone(), content_length: None, user_agent: None });
        // Let the preload finish.
        let t = Instant::now();
        while log.lock().unwrap().is_empty() && t.elapsed() < T {
            thread::sleep(Duration::from_millis(10));
        }
        thread::sleep(Duration::from_millis(100));
        let requests = log.lock().unwrap().len();
        h.load(&url, true);
        let mut ev = h.until(T, |e| *e == PlayerEvent::Ended);
        ev.extend(h.collect(Duration::from_millis(300)));
        assert!(ev.contains(&PlayerEvent::State(PlaybackState::Playing)), "{ev:?}");
        assert!(ev.contains(&PlayerEvent::Buffered(1.0)), "{ev:?}");
        assert!(ev.iter().any(|e| matches!(e, PlayerEvent::Waveform(w) if w.len() == 64)), "{ev:?}");
        assert!(!ev.iter().any(|e| matches!(e, PlayerEvent::Error(_))), "{ev:?}");
        assert_eq!(log.lock().unwrap().len(), requests, "Load re-downloaded a preloaded url");
    }

    /// YouTube-style multi-fragment DASH fMP4 (>2 MiB) served over HTTP starts
    /// playing using ONLY the initial 256 KiB chunk while subsequent ranges are
    /// deliberately gated by the test server.
    #[test]
    fn http_dash_fmp4_starts_playing_without_tail_request() {
        let data = dash_fmp4(20, 10);
        assert!(data.len() > 2 * 1024 * 1024);
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let gate = Arc::new(AtomicBool::new(false));
        let gate2 = gate.clone();
        let served_tail = Arc::new(AtomicBool::new(false));
        let served_tail2 = served_tail.clone();
        let data2 = data.clone();
        thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let data = data2.clone();
                let gate = gate2.clone();
                let served_tail = served_tail2.clone();
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    loop {
                        let mut range = None;
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        loop {
                            let mut h = String::new();
                            if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                                break;
                            }
                            if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                                let (a, b) = v.trim().split_once('-').unwrap();
                                range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                            }
                        }
                        let (a, b) = range.unwrap_or((0, data.len() - 1));
                        let b = b.min(data.len() - 1);
                        if a >= download::INITIAL_CHUNK as usize {
                            // Hold back everything past the first 256 KiB until Playing fires.
                            while !gate.load(Ordering::Acquire) {
                                thread::sleep(Duration::from_millis(10));
                            }
                            served_tail.store(true, Ordering::Release);
                        }
                        let body = &data[a..=b];
                        let _ = write!(
                            s,
                            "HTTP/1.1 206 Partial\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\n\r\n",
                            body.len(),
                            data.len()
                        );
                        if s.write_all(body).is_err() {
                            return;
                        }
                    }
                });
            }
        });

        let url = format!("http://{addr}/videoplayback?mime=audio%2Fmp4");
        let h = Harness::new(PlayerConfig::default(), NullOut::factory(1.0));
        let load_id = h.load(&url, true);
        let ev = h.until(Duration::from_secs(5), state(PlaybackState::Playing));
        assert_eq!(ev[0], PlayerEvent::LoadStarted(load_id));
        assert!(!served_tail.load(Ordering::Acquire), "tail was served before Playing");
        gate.store(true, Ordering::Release);
        h.send(PlayerCommand::Unload);
        h.until(T, state(PlaybackState::Stopped));
    }

    #[test]
    fn http_error_is_reported_once() {
        let (url, _) = serve(vec![0; 16], Some(403));
        let h = Harness::new(PlayerConfig::default(), NullOut::factory(0.0));
        h.load(&url, true);
        let mut ev = h.until(T, state(PlaybackState::Stopped));
        ev.extend(h.collect(Duration::from_millis(300)));
        let errors: Vec<_> = ev.iter().filter(|e| matches!(e, PlayerEvent::Error(_))).collect();
        assert_eq!(errors, vec![&PlayerEvent::Error("HTTP 403".into())]);
    }

    /// The real rodio output: in CI/containers there is no sound card and
    /// this must produce an Error event, not a panic. (With a device it
    /// plays half a second at volume 0.)
    #[test]
    fn rodio_output_never_panics() {
        let path = temp_wav("rodio", 0.5);
        let h = Harness::new(PlayerConfig::default(), crate::output::rodio_factory());
        h.send(PlayerCommand::SetVolume(0.0));
        h.load(&path, true);
        h.until(T, |e| matches!(e, PlayerEvent::Error(_) | PlayerEvent::State(PlaybackState::Playing)));
        h.send(PlayerCommand::Stop);
        h.until(T, state(PlaybackState::Stopped));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn volume_curve_and_loudness_norm() {
        assert_eq!(decoder::volume_to_gain(1.0), 1.0);
        assert_eq!(decoder::volume_to_gain(0.0), 0.0);
        assert!((decoder::volume_to_gain(0.5) - 0.125).abs() < 1e-6);
        assert_eq!(decoder::volume_to_gain(7.0), 1.0);
        assert_eq!(decoder::volume_to_gain(f32::NAN), 1.0);

        // Loudness normalization only attenuates positive loudnessDb, clamped to [0.15, 1.0].
        assert_eq!(loudness_norm(None), 1.0);
        assert_eq!(loudness_norm(Some(0.0)), 1.0);
        assert_eq!(loudness_norm(Some(-4.5)), 1.0);
        assert_eq!(loudness_norm(Some(f32::NAN)), 1.0);
        assert_eq!(loudness_norm(Some(f32::INFINITY)), 1.0);
        assert!((loudness_norm(Some(6.0)) - 10f32.powf(-6.0 / 20.0)).abs() < 1e-6);
        assert_eq!(loudness_norm(Some(30.0)), 0.15);
    }

    #[test]
    fn loudness_norm_toggle_updates_gain() {
        let (evt_tx, _evt_rx) = unbounded();
        let mut engine = Engine::new(&PlayerConfig::default(), evt_tx, NullOut::factory(0.0));
        let gain_of = |e: &Engine| f32::from_bits(e.gain.load(Ordering::Relaxed));

        assert!(engine.loudness_enabled);
        assert!((gain_of(&engine) - 1.0).abs() < 1e-6);

        // Simulate a loud track (+6 dB -> ~0.5012x attenuation).
        let expected_norm = loudness_norm(Some(6.0));
        engine.track_norm = expected_norm;
        engine.update_gain();
        assert!((gain_of(&engine) - expected_norm).abs() < 1e-6);

        // Disabling loudness norm restores full user volume immediately.
        engine.command(PlayerCommand::SetLoudnessNorm(false));
        assert!(!engine.loudness_enabled);
        assert!((gain_of(&engine) - 1.0).abs() < 1e-6);

        // Loading another loud track while disabled keeps norm bypassed.
        let path = temp_wav("loudnorm", 0.2);
        engine.command(PlayerCommand::Load {
            url: path.clone(),
            content_length: None,
            autoplay: false,
            user_agent: None,
            loudness_db: Some(6.0),
            load_id: 1,
        });
        assert!((gain_of(&engine) - 1.0).abs() < 1e-6);

        // Re-enabling loudness norm immediately applies the loaded track's attenuation.
        engine.command(PlayerCommand::SetLoudnessNorm(true));
        assert!((gain_of(&engine) - expected_norm).abs() < 1e-6);

        engine.unload();
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn crossfade_and_eq_commands_play_cleanly() {
        let path = temp_wav("crossfade", 1.0);
        let h = Harness::new(PlayerConfig::default(), NullOut::factory(0.0));
        // Values above 8 are clamped cleanly; EQ can be toggled before & during playback.
        h.send(PlayerCommand::SetCrossfade(12));
        h.send(PlayerCommand::SetCrossfade(2));
        h.send(PlayerCommand::SetEq {
            enabled: true,
            bands_db: [
                3.0, 2.5, 2.0, 1.5, 1.0, 0.5, 0.0, 0.0, 0.0, 0.5, 1.0, 2.0, 2.5, 3.0, 4.0,
            ],
        });
        let _ = h.load(&path, true);
        let ev = h.until(T, |e| *e == PlayerEvent::Ended);
        assert!(ev.contains(&PlayerEvent::State(PlaybackState::Playing)));
        assert!(!ev.iter().any(|e| matches!(e, PlayerEvent::Error(_))));
        h.send(PlayerCommand::SetCrossfade(0));
        h.send(PlayerCommand::SetEq { enabled: false, bands_db: [0.0; 15] });
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn crossfade_envelope_fades_in_and_out() {
        let shared = TrackShared::new(Arc::new(AtomicU32::new(1.0f32.to_bits())), || {});
        shared.paused.store(false, Ordering::Relaxed);
        let (tx, rx) = unbounded();
        // 4 seconds at 100 Hz mono = 400 frames of constant 1.0.
        tx.send(Chunk::Pcm {
            gen: 0,
            start_frame: 0,
            samples: vec![1.0; 400],
        })
        .unwrap();
        let mut src = PcmSource::new(shared, rx, 100, 1)
            .with_crossfade(1, Some(Duration::from_secs(4)));
        let mut out = vec![0.0; 400];
        assert_eq!(src.fill(&mut out), 400);
        // Frame 0 starts at 0.0, ramps up through frame 50, full gain at middle (frame 200),
        // ramps down through frame 350 toward 0.0 at frame 399.
        assert!(out[0].abs() < 1e-4, "expected fade-in start ~0, got {}", out[0]);
        assert!(out[50] > 0.5 && out[50] < 0.9, "expected mid fade-in, got {}", out[50]);
        assert!((out[200] - 1.0).abs() < 1e-4, "expected unity middle, got {}", out[200]);
        assert!(out[350] > 0.5 && out[350] < 0.9, "expected mid fade-out, got {}", out[350]);
        assert!(out[399] < 0.05, "expected fade-out end ~0, got {}", out[399]);
    }
}
