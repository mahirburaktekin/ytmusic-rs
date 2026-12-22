//! symphonia decoding and the rodio `Source` that plays the decoded PCM.
//!
//! Decoding runs on its own thread per track ([`spawn_decoder`]) and pushes
//! interleaved `f32` chunks into a small bounded channel. The output side
//! ([`PcmSource`]) only does non-blocking `try_recv`s from the audio
//! callback, so a slow network or a seek never stalls the audio device.
//! (rodio's own `Decoder` decodes inside the audio callback, where a
//! blocking network read would stall the device; it also can't be told to
//! stop a pending read.)
//!
//! Seeks are generation-tagged: the engine bumps [`TrackShared::generation`]
//! and the source drops chunks of older generations immediately, so a seek
//! is audible as soon as the decoder produces the first new packet.

use std::io;
use std::num::NonZero;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::{select, Receiver, Sender, TryRecvError};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::{Time, TimeBase};

use crate::buffer::{is_interrupted, Interrupt};
use crate::eq::{EqProcessor, EqState};
use crate::fx::{SharedFx, SilenceDetector, StereoReverb};
use crate::levels::LevelMeter;

/// Capacity of the PCM chunk channel (one chunk = one codec packet, ~23 ms
/// for AAC at 44.1 kHz), i.e. ~1.5 s of audio for jitter resilience.
pub const CHUNK_QUEUE: usize = 64;

/// An opened media file: container reader plus codec.
pub struct Opened {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    /// Sample rate from the container (may be refined after the first packet).
    pub sample_rate: Option<u32>,
    /// Channel count from the container (may be refined after the first packet).
    pub channels: Option<u16>,
    n_frames: Option<u64>,
    sbuf: Option<SampleBuffer<f32>>,
}

/// One decoded packet (owned).
pub struct Pcm {
    pub start_frame: u64,
    pub rate: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

pub enum Step {
    Pcm(Pcm),
    /// A packet that produced nothing usable (other track, corrupt packet).
    Skip,
    Eof,
}

/// Borrowed view of one decoded packet, backed by [`Opened`]'s reusable
/// [`SampleBuffer`] (avoids per-packet heap allocations in e.g. waveform scan).
pub enum StepRef<'a> {
    Pcm { start_frame: u64, rate: u32, channels: u16, samples: &'a [f32] },
    Skip,
    Eof,
}

impl Opened {
    pub fn open(src: Box<dyn MediaSource>, ext_hint: Option<&str>) -> Result<Self, String> {
        let mss = MediaSourceStream::new(src, Default::default());
        let mut hint = Hint::new();
        if let Some(e) = ext_hint {
            hint.with_extension(e);
        }
        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions { enable_gapless: true, ..Default::default() },
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("unsupported or corrupt media: {e}"))?;
        let format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or("no audio track")?;
        let params = track.codec_params.clone();
        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| format!("unsupported codec: {e}"))?;
        Ok(Self {
            track_id: track.id,
            time_base: params.time_base,
            sample_rate: params.sample_rate,
            channels: params.channels.map(|c| c.count() as u16),
            n_frames: params.n_frames,
            format,
            decoder,
            sbuf: None,
        })
    }

    /// Track duration from the container, if known.
    pub fn duration(&self) -> Option<Duration> {
        let n = self.n_frames?;
        if let Some(tb) = self.time_base {
            let t = tb.calc_time(n);
            return Some(Duration::from_secs(t.seconds) + Duration::from_secs_f64(t.frac));
        }
        self.sample_rate.map(|r| Duration::from_secs_f64(n as f64 / r as f64))
    }

    fn ts_to_frame(time_base: Option<TimeBase>, ts: u64, rate: u32) -> u64 {
        match time_base {
            Some(tb) if tb.denom != 0 => {
                (ts as u128 * rate as u128 * tb.numer as u128 / tb.denom as u128) as u64
            }
            _ => ts,
        }
    }

    /// Decode the next packet into the internal reusable sample buffer without
    /// allocating a new `Vec<f32>`.
    pub fn next_step_ref(&mut self) -> Result<StepRef<'_>, SymError> {
        let packet = match self.format.next_packet() {
            Ok(p) => p,
            Err(SymError::IoError(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {
                return Ok(StepRef::Eof);
            }
            Err(SymError::ResetRequired) => {
                self.decoder.reset();
                return Ok(StepRef::Skip);
            }
            Err(e) => return Err(e),
        };
        if packet.track_id() != self.track_id {
            return Ok(StepRef::Skip);
        }
        let decoded = match self.decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymError::DecodeError(e)) => {
                log::debug!("skipping corrupt packet: {e}");
                return Ok(StepRef::Skip);
            }
            Err(e) => return Err(e),
        };
        let spec = *decoded.spec();
        let frames = decoded.frames();
        if frames == 0 {
            return Ok(StepRef::Skip);
        }
        let rate = spec.rate;
        let channels = spec.channels.count() as u16;
        let ts = packet.ts();
        let need = decoded.capacity();
        let realloc = match &self.sbuf {
            Some(b) => b.capacity() < need * spec.channels.count() || b.capacity() == 0,
            None => true,
        };
        if realloc {
            self.sbuf = Some(SampleBuffer::new(need as u64, spec));
        }
        let sbuf = self.sbuf.as_mut().unwrap();
        sbuf.copy_interleaved_ref(decoded);
        let start_frame = Self::ts_to_frame(self.time_base, ts, rate);
        Ok(StepRef::Pcm { start_frame, rate, channels, samples: sbuf.samples() })
    }

    /// Decode the next packet into an owned [`Pcm`] buffer.
    pub fn next_step(&mut self) -> Result<Step, SymError> {
        match self.next_step_ref()? {
            StepRef::Pcm { start_frame, rate, channels, samples } => {
                Ok(Step::Pcm(Pcm { start_frame, rate, channels, samples: samples.to_vec() }))
            }
            StepRef::Skip => Ok(Step::Skip),
            StepRef::Eof => Ok(Step::Eof),
        }
    }

    /// Accurate seek. Returns the frame playback must resume at (decoded
    /// frames before it must be discarded).
    pub fn seek(&mut self, pos: Duration, rate: u32) -> Result<u64, SymError> {
        let to = self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time { time: Time::from(pos), track_id: Some(self.track_id) },
        )?;
        self.decoder.reset();
        Ok(Self::ts_to_frame(self.time_base, to.required_ts, rate))
    }
}

// ------------------------------------------------------------------ shared

/// State shared by the engine, the decoder thread and the output source.
pub struct TrackShared {
    pub paused: AtomicBool,
    /// Bumped on every seek; chunks of older generations are dropped.
    pub generation: AtomicU64,
    /// Frames played so far (position = pos_frames / sample_rate).
    pub pos_frames: AtomicU64,
    pub sample_rate: AtomicU32,
    /// The end-of-stream marker of the current generation was played.
    pub ended: AtomicBool,
    /// Global output gain (f32 bits), shared across tracks.
    gain: Arc<AtomicU32>,
    on_ended: Box<dyn Fn() + Send + Sync>,
}

impl TrackShared {
    pub fn new(gain: Arc<AtomicU32>, on_ended: impl Fn() + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            paused: AtomicBool::new(true),
            generation: AtomicU64::new(0),
            pos_frames: AtomicU64::new(0),
            sample_rate: AtomicU32::new(0),
            ended: AtomicBool::new(false),
            gain,
            on_ended: Box::new(on_ended),
        })
    }

    pub fn position(&self) -> Duration {
        let r = self.sample_rate.load(Ordering::Relaxed);
        if r == 0 {
            return Duration::ZERO;
        }
        let f = self.pos_frames.load(Ordering::Relaxed);
        Duration::from_secs(f / r as u64) + Duration::from_nanos((f % r as u64) * 1_000_000_000 / r as u64)
    }
}

pub enum Chunk {
    Pcm { gen: u64, start_frame: u64, samples: Vec<f32> },
    End { gen: u64 },
}

pub enum DecCtl {
    Seek { pos: Duration, gen: u64 },
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub enum DecEvent {
    /// First packet decoded: the output can be set up.
    Ready { rate: u32, channels: u16, duration: Option<Duration> },
    /// A seek landed (reports the real position).
    Seeked { gen: u64 },
    Error(String),
}

/// Something that can (re)create the byte source. Called on the decoder thread
/// (may be called a second time when falling back from non-seekable open to
/// seekable open for non-faststart MP4s).
pub type OpenFn = Box<dyn Fn() -> io::Result<Box<dyn MediaSource>> + Send>;

/// Start the decoder thread for one track.
pub fn spawn_decoder(
    open: OpenFn,
    interrupt: Option<Arc<Interrupt>>,
    allow_seek: Option<Arc<AtomicBool>>,
    ext_hint: Option<String>,
    chunks: Sender<Chunk>,
    ctl: Receiver<DecCtl>,
    on_event: impl Fn(DecEvent) + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("ytm-decode".into())
        .spawn(move || decode_loop(open, interrupt, allow_seek, ext_hint, chunks, ctl, &on_event))
        .expect("spawn decoder thread")
}

struct DecState {
    media: Opened,
    gen: u64,
    rate: u32,
    /// Discard decoded frames before this one (accurate seek).
    skip_until: u64,
    at_end: bool,
    /// The end marker still has to be queued.
    end_pending: bool,
    /// Unblocks network reads when a seek is queued.
    interrupt: Option<Arc<Interrupt>>,
}

impl DecState {
    /// Apply a control message. Returns false when the thread must exit.
    fn control(&mut self, m: DecCtl, on_event: &dyn Fn(DecEvent)) -> bool {
        match m {
            DecCtl::Stop => false,
            DecCtl::Seek { pos, gen } => {
                self.gen = gen;
                self.at_end = false;
                self.end_pending = false;
                // Acknowledge first, so reads block normally again.
                if let Some(i) = &self.interrupt {
                    i.handled(gen);
                }
                match self.media.seek(pos, self.rate) {
                    Ok(f) => self.skip_until = f,
                    // A newer seek interrupted this one: it is next in the queue.
                    Err(SymError::IoError(e)) if is_interrupted(&e) => return true,
                    Err(e) => {
                        // Out of range etc.: treat as the end of the track.
                        log::debug!("seek to {pos:?} failed: {e}");
                        self.at_end = true;
                        self.end_pending = true;
                    }
                }
                on_event(DecEvent::Seeked { gen });
                true
            }
        }
    }
}

fn open_media(
    open: &OpenFn,
    interrupt: Option<&Arc<Interrupt>>,
    allow_seek: Option<&Arc<AtomicBool>>,
    ext_hint: Option<&str>,
) -> Result<Opened, String> {
    // Symphonia's IsoMp4Reader::try_new scans every atom to EOF when
    // MediaSource::is_seekable() is true, forcing a full-file download on
    // YouTube's fragmented MP4 (DASH fMP4) streams before playback starts.
    // Opening with allow_seek=false stops immediately at sidx/moof/mdat after
    // reading ~2-4 KiB, then we re-enable seeking immediately once opened.
    let try_non_seekable =
        interrupt.is_some() && allow_seek.is_some() && matches!(ext_hint, Some("m4a") | None);

    if try_non_seekable {
        let flag = allow_seek.unwrap();
        flag.store(false, Ordering::Release);
        let src = open().map_err(|e| {
            flag.store(true, Ordering::Release);
            format!("open failed: {e}")
        })?;
        match Opened::open(src, ext_hint) {
            Ok(media) => {
                flag.store(true, Ordering::Release);
                return Ok(media);
            }
            Err(first_err) => {
                // Non-faststart MP4 (e.g. moov atom at EOF): retry with seeking enabled.
                log::debug!("non-seekable open failed ({first_err}); retrying seekable");
                flag.store(true, Ordering::Release);
            }
        }
    } else if let Some(flag) = allow_seek {
        flag.store(true, Ordering::Release);
    }

    let src = open().map_err(|e| format!("open failed: {e}"))?;
    Opened::open(src, ext_hint)
}

fn decode_loop(
    open: OpenFn,
    interrupt: Option<Arc<Interrupt>>,
    allow_seek: Option<Arc<AtomicBool>>,
    ext_hint: Option<String>,
    chunks: Sender<Chunk>,
    ctl: Receiver<DecCtl>,
    on_event: &dyn Fn(DecEvent),
) {
    let media = match open_media(&open, interrupt.as_ref(), allow_seek.as_ref(), ext_hint.as_deref()) {
        Ok(m) => m,
        Err(e) => {
            on_event(DecEvent::Error(e));
            return;
        }
    };
    let duration = media.duration();
    let rate = media.sample_rate.unwrap_or(44_100);
    let channels = media.channels.unwrap_or(2);
    let mut st = DecState { media, gen: 0, rate, skip_until: 0, at_end: false, end_pending: false, interrupt };
    let mut ready = false;
    let mut errors = 0u32;

    loop {
        // Out-of-range seek before the first packet was decoded: emit Ready
        // from container metadata so the engine never hangs in Loading forever.
        if st.at_end && !ready {
            ready = true;
            on_event(DecEvent::Ready { rate: st.rate, channels, duration });
        }
        // Control messages: block when idle at the end, poll otherwise.
        let msg = if st.at_end && st.end_pending {
            // Queue the end marker without becoming deaf to seeks.
            select! {
                send(chunks, Chunk::End { gen: st.gen }) -> r => {
                    if r.is_err() { return }
                    st.end_pending = false;
                    None
                },
                recv(ctl) -> m => match m { Ok(m) => Some(m), Err(_) => return },
            }
        } else if st.at_end {
            match ctl.recv() {
                Ok(m) => Some(m),
                Err(_) => return,
            }
        } else {
            match ctl.try_recv() {
                Ok(m) => Some(m),
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => return,
            }
        };
        if let Some(m) = msg {
            if !st.control(m, on_event) {
                return;
            }
            continue;
        }
        if st.at_end {
            continue;
        }

        let pcm = match st.media.next_step() {
            Ok(Step::Pcm(p)) => p,
            Ok(Step::Skip) => continue,
            Ok(Step::Eof) => {
                if !ready {
                    on_event(DecEvent::Error("no audio in file".into()));
                    return;
                }
                st.at_end = true;
                st.end_pending = true;
                continue;
            }
            Err(SymError::IoError(e)) if is_interrupted(&e) => continue,
            Err(e) => {
                errors += 1;
                if errors < 3 && !matches!(e, SymError::IoError(_)) {
                    continue;
                }
                on_event(DecEvent::Error(format!("decode error: {e}")));
                if !ready {
                    return;
                }
                st.at_end = true;
                st.end_pending = true;
                continue;
            }
        };
        errors = 0;
        if !ready {
            ready = true;
            st.rate = pcm.rate;
            on_event(DecEvent::Ready { rate: pcm.rate, channels: pcm.channels, duration });
        }
        let ch = pcm.channels.max(1) as usize;
        let n_frames = (pcm.samples.len() / ch) as u64;
        let mut start = pcm.start_frame;
        let mut samples = pcm.samples;
        if start + n_frames <= st.skip_until {
            continue;
        }
        if start < st.skip_until {
            samples.drain(..(st.skip_until - start) as usize * ch);
            start = st.skip_until;
        }
        let chunk = Chunk::Pcm { gen: st.gen, start_frame: start, samples };
        // Block on a full queue, but stay responsive to control messages
        // (the pending chunk is dropped then).
        select! {
            send(chunks, chunk) -> r => if r.is_err() { return },
            recv(ctl) -> m => match m {
                Ok(m) => if !st.control(m, on_event) { return },
                Err(_) => return,
            },
        }
    }
}

// ------------------------------------------------------------------ output

/// rodio `Source` fed by the decoder thread. Never blocks: on underrun it
/// plays silence; while paused it plays silence without consuming.
pub struct PcmSource {
    shared: Arc<TrackShared>,
    rx: Receiver<Chunk>,
    alive: Arc<AtomicBool>,
    channels: NonZero<u16>,
    rate: NonZero<u32>,
    cur: Vec<f32>,
    idx: usize,
    cur_gen: u64,
    cur_start: u64,
    eq: EqProcessor,
    fx: Arc<SharedFx>,
    reverb: StereoReverb,
    silence_det: SilenceDetector,
    meter: LevelMeter,
    /// Fade-in / fade-out length in frames (`0` disables crossfade envelope).
    fade_frames: u64,
    /// Total track length in frames when container duration is known.
    total_frames: Option<u64>,
    /// Resampler & per-frame output buffers (pre-allocated once for zero callback allocs).
    prev_frame: Vec<f32>,
    curr_frame: Vec<f32>,
    out_frame: Vec<f32>,
    out_ch: usize,
    has_curr: bool,
    resample_phase: f64,
    curr_frame_index: u64,
    curr_frame_gen: u64,
    frame_is_real: bool,
    /// Generation ended early by trailing silence detection.
    silence_ended_gen: Option<u64>,
}

impl PcmSource {
    pub fn new(shared: Arc<TrackShared>, rx: Receiver<Chunk>, rate: u32, channels: u16) -> Self {
        let rate_nz = NonZero::new(rate.max(1)).unwrap();
        let ch_nz = NonZero::new(channels.max(1)).unwrap();
        let ch = ch_nz.get() as usize;
        Self {
            shared,
            rx,
            alive: Arc::new(AtomicBool::new(true)),
            channels: ch_nz,
            rate: rate_nz,
            cur: Vec::new(),
            idx: 0,
            cur_gen: 0,
            cur_start: 0,
            eq: EqProcessor::new(Arc::new(EqState::new()), rate_nz.get()),
            fx: Arc::new(SharedFx::new()),
            reverb: StereoReverb::new(rate_nz.get()),
            silence_det: SilenceDetector::new(rate_nz.get()),
            meter: LevelMeter::new(rate_nz.get()),
            fade_frames: 0,
            total_frames: None,
            prev_frame: vec![0.0; ch],
            curr_frame: vec![0.0; ch],
            out_frame: vec![0.0; ch],
            out_ch: ch,
            has_curr: false,
            resample_phase: 0.0,
            curr_frame_index: 0,
            curr_frame_gen: 0,
            frame_is_real: false,
            silence_ended_gen: None,
        }
    }

    /// Attach a shared lock-free equalizer state to this source.
    pub fn with_eq(mut self, eq: Arc<EqState>) -> Self {
        self.eq = EqProcessor::new(eq, self.rate.get());
        self
    }

    /// Attach shared lock-free DSP effect parameters (playback rate/pitch,
    /// stereo reverb wet mix, and skip-silence) to this source.
    pub fn with_fx(mut self, fx: Arc<SharedFx>) -> Self {
        self.fx = fx;
        self
    }

    /// Provide the known track duration (in frames) for envelope & silence detection.
    pub fn with_duration(mut self, duration: Option<Duration>) -> Self {
        let rate = self.rate.get() as u64;
        self.total_frames = duration.map(|d| (d.as_secs_f64() * rate as f64).round() as u64);
        self
    }

    /// Configure smooth fade-in (at track start) and fade-out (near track end,
    /// when `duration` is known) in seconds (`0..=8`).
    pub fn with_crossfade(mut self, crossfade_secs: u8, duration: Option<Duration>) -> Self {
        let secs = crossfade_secs.min(8) as u64;
        let rate = self.rate.get() as u64;
        let total = duration.map(|d| (d.as_secs_f64() * rate as f64).round() as u64);
        let mut fade = secs.saturating_mul(rate);
        if let Some(t) = total {
            fade = fade.min(t / 2);
        }
        self.fade_frames = fade;
        self.total_frames = total;
        self
    }

    #[inline]
    fn crossfade_gain(&self, frame: u64) -> f32 {
        if self.fade_frames == 0 {
            return 1.0;
        }
        let mut fade = 1.0f32;
        if frame < self.fade_frames {
            let t = frame as f32 / self.fade_frames as f32;
            fade *= (t * std::f32::consts::FRAC_PI_2).sin();
        }
        if let Some(total) = self.total_frames {
            let rem = total.saturating_sub(frame);
            if rem < self.fade_frames {
                let t = rem as f32 / self.fade_frames as f32;
                fade *= (t * std::f32::consts::FRAC_PI_2).sin();
            }
        }
        fade
    }

    /// Flag that ends this source (returns `None`) when cleared.
    pub fn alive_flag(&self) -> Arc<AtomicBool> {
        self.alive.clone()
    }

    pub fn shared(&self) -> &Arc<TrackShared> {
        &self.shared
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::Relaxed)
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.rate.get()
    }

    pub fn channel_count(&self) -> u16 {
        self.channels.get()
    }

    #[inline]
    fn emit_silent_frame(&mut self) -> Option<f32> {
        self.out_frame.fill(0.0);
        self.frame_is_real = false;
        self.out_ch = 1;
        Some(0.0)
    }

    /// Pull the next decoded source frame of generation `gen` into `self.curr_frame`
    /// (shifting the previous `curr_frame` into `self.prev_frame` when `self.has_curr`
    /// is true). Applies leading-silence fast-skip and trailing-silence early-end.
    fn pull_next_source_frame(&mut self, gen: u64, skip_silence: bool) -> bool {
        let ch = self.channels.get() as usize;
        loop {
            while self.idx + ch > self.cur.len() {
                match self.rx.try_recv() {
                    Ok(Chunk::Pcm { gen: g, start_frame, samples }) => {
                        if g != gen || samples.len() < ch {
                            continue;
                        }
                        self.cur = samples;
                        self.idx = 0;
                        self.cur_start = start_frame;
                    }
                    Ok(Chunk::End { gen: g }) => {
                        if g == gen && !self.shared.ended.swap(true, Ordering::AcqRel) {
                            (self.shared.on_ended)();
                        }
                    }
                    Err(_) => return false, // underrun / ended
                }
            }

            let frame_idx = self.cur_start + (self.idx / ch) as u64;
            let raw = &self.cur[self.idx..self.idx + ch];
            self.idx += ch;

            if self.silence_det.should_skip_leading(frame_idx, raw, skip_silence) {
                continue;
            }
            if self
                .silence_det
                .observe_trailing(frame_idx, raw, self.total_frames, skip_silence)
            {
                self.silence_ended_gen = Some(gen);
                if !self.shared.ended.swap(true, Ordering::AcqRel) {
                    (self.shared.on_ended)();
                }
                return false;
            }

            if self.has_curr {
                self.prev_frame.copy_from_slice(&self.curr_frame);
            } else {
                self.prev_frame.copy_from_slice(raw);
            }
            self.curr_frame.copy_from_slice(raw);
            self.curr_frame_index = frame_idx;
            self.curr_frame_gen = gen;
            return true;
        }
    }

    /// Fill `out` (interleaved). Used by non-rodio outputs.
    pub fn fill(&mut self, out: &mut [f32]) -> usize {
        let mut n = 0;
        for s in out.iter_mut() {
            match self.next() {
                Some(v) => *s = v,
                None => break,
            }
            n += 1;
        }
        n
    }
}

impl Iterator for PcmSource {
    type Item = f32;

    #[inline]
    fn next(&mut self) -> Option<f32> {
        let ch = self.channels.get() as usize;
        // Frame boundary: the only place where we may terminate or switch to silence.
        if self.out_ch >= ch {
            if !self.alive.load(Ordering::Relaxed) {
                return None;
            }
            let gen = self.shared.generation.load(Ordering::Acquire);
            if self.cur_gen != gen {
                self.cur.clear();
                self.idx = 0;
                self.cur_gen = gen;
                self.has_curr = false;
                self.resample_phase = 0.0;
                self.prev_frame.fill(0.0);
                self.curr_frame.fill(0.0);
                self.silence_ended_gen = None;
                self.eq.reset();
                self.reverb.reset();
                self.silence_det.on_seek();
                self.meter.reset();
            }
            if self.shared.paused.load(Ordering::Relaxed) || self.silence_ended_gen == Some(gen) {
                return self.emit_silent_frame();
            }

            let skip_silence = self.fx.skip_silence();
            let eff_rate = self.fx.effective_rate() as f64;

            if !self.has_curr {
                if !self.pull_next_source_frame(gen, skip_silence) {
                    return self.emit_silent_frame();
                }
                self.has_curr = true;
                self.resample_phase = 1.0;
            } else {
                if self.resample_phase <= 1.0 {
                    self.resample_phase += eff_rate;
                }
                while self.resample_phase > 1.0 {
                    if !self.pull_next_source_frame(gen, skip_silence) {
                        return self.emit_silent_frame();
                    }
                    self.resample_phase -= 1.0;
                }
            }

            // Resample between prev_frame and curr_frame (exact bypass at phase == 1.0).
            if (self.resample_phase - 1.0).abs() < 1e-6 {
                self.out_frame.copy_from_slice(&self.curr_frame);
            } else {
                let t = self.resample_phase as f32;
                for c in 0..ch {
                    let a = self.prev_frame[c];
                    let b = self.curr_frame[c];
                    self.out_frame[c] = a + (b - a) * t;
                }
            }

            // 15-band peaking EQ.
            for c in 0..ch {
                self.out_frame[c] = self.eq.process_sample(c, self.out_frame[c]);
            }

            // Lush stereo reverb (zero-cost bypass when wet <= 0.001).
            let reverb_wet = self.fx.reverb_wet();
            self.reverb.process_frame(&mut self.out_frame, reverb_wet);

            // Crossfade envelope, real-time level/spectrum meter, and output gain.
            let gain = f32::from_bits(self.shared.gain.load(Ordering::Relaxed));
            let fade = self.crossfade_gain(self.curr_frame_index);
            for c in 0..ch {
                let post_fx = self.out_frame[c] * fade;
                self.meter.push(c, ch, post_fx);
                self.out_frame[c] = post_fx * gain;
            }

            self.frame_is_real = true;
            self.out_ch = 0;
        }

        let v = self.out_frame[self.out_ch];
        self.out_ch += 1;
        if self.out_ch == ch && self.frame_is_real
            && self.shared.generation.load(Ordering::Acquire) == self.curr_frame_gen
        {
            self.shared
                .pos_frames
                .store(self.curr_frame_index + 1, Ordering::Relaxed);
        }
        Some(v)
    }
}

impl rodio::Source for PcmSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> rodio::ChannelCount {
        self.channels
    }
    fn sample_rate(&self) -> rodio::SampleRate {
        self.rate
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

/// Perceptual volume curve: 0..=1 slider -> linear gain.
pub fn volume_to_gain(v: f32) -> f32 {
    let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 };
    v * v * v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{BufferReader, SharedBuffer};
    use crate::test_util::{fixture, wav};
    use std::io::Cursor;

    fn decode_all(m: &mut Opened) -> (u64, u32, u16) {
        let (mut frames, mut rate, mut ch) = (0, 0, 0);
        loop {
            match m.next_step().unwrap() {
                Step::Pcm(p) => {
                    frames += (p.samples.len() / p.channels as usize) as u64;
                    rate = p.rate;
                    ch = p.channels;
                }
                Step::Skip => {}
                Step::Eof => return (frames, rate, ch),
            }
        }
    }

    #[test]
    fn wav_decode_and_accurate_seek() {
        let bytes = wav(8000, 2, 16000, |i| ((i % 100) as f32 / 100.0) - 0.5);
        let mut m = Opened::open(Box::new(Cursor::new(bytes)), Some("wav")).unwrap();
        assert_eq!(m.duration(), Some(Duration::from_secs(2)));
        assert_eq!(decode_all(&mut m), (16000, 8000, 2));
        let f = m.seek(Duration::from_millis(1250), 8000).unwrap();
        assert_eq!(f, 10000);
    }

    /// The fixture (ftyp, free, mdat, moov) with a 512 KiB `free` atom
    /// inserted before `moov`, so the reader must skip far ahead (as with a
    /// real multi-MB track) to find the moov atom. Chunk offsets stay valid
    /// because mdat comes before the insertion.
    fn moov_far_at_end() -> Vec<u8> {
        let src = fixture("tone_moov_end.m4a");
        let moov = src.windows(4).position(|w| w == b"moov").unwrap() - 4;
        let pad = 512 * 1024u32;
        let mut out = src[..moov].to_vec();
        out.extend_from_slice(&pad.to_be_bytes());
        out.extend_from_slice(b"free");
        out.resize(out.len() + pad as usize - 8, 0);
        out.extend_from_slice(&src[moov..]);
        out
    }

    /// m4a with the moov atom at the end, streamed through a slow fake
    /// downloader (16 KiB per request, sequential unless a reader waits):
    /// opening is fast only because the reader's jump to the tail is
    /// fetched first, and the bytes in between are never needed.
    #[test]
    fn m4a_moov_at_end_through_sparse_buffer() {
        let data = moov_far_at_end();
        let len = data.len() as u64;
        let buf = SharedBuffer::new(Some(len));
        let b2 = buf.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let dl = std::thread::spawn(move || {
            let mut reqs = Vec::new();
            while let Some((s, e)) = b2.next_request(16 * 1024) {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                reqs.push(s);
                std::thread::sleep(Duration::from_millis(20));
                b2.write_at(s, &data[s as usize..e as usize]);
            }
            reqs
        });
        let t = std::time::Instant::now();
        let r = BufferReader::new(buf.clone(), Default::default()).unwrap();
        let mut m = Opened::open(Box::new(r), Some("m4a")).unwrap();
        let d = m.duration().unwrap();
        assert!((d.as_secs_f32() - 2.0).abs() < 0.05, "{d:?}");
        let (frames, rate, ch) = decode_all(&mut m);
        // Sequential download of 540 KiB would take ~700 ms.
        assert!(t.elapsed() < Duration::from_millis(600), "{:?}", t.elapsed());
        assert_eq!((rate, ch), (44100, 2));
        assert!((frames as i64 - 88200).abs() < 2048, "{frames}");
        let f = m.seek(Duration::from_secs(1), rate).unwrap();
        assert!((f as i64 - 44100).abs() <= 1, "{f}");
        stop.store(true, Ordering::SeqCst);
        let reqs = dl.join().unwrap();
        // The tail was requested out of order.
        assert!(reqs.windows(2).any(|w| w[1] < w[0]) || reqs.iter().any(|&s| s > 400_000), "{reqs:?}");
        assert!(!buf.is_complete());
    }

    /// Decoder thread blocked on a missing byte range (stalled network)
    /// still answers a seek: the engine's interrupt unblocks the read.
    #[test]
    fn seek_while_waiting_for_network() {
        // 3 s of 8 kHz stereo 16-bit = 96 KB; hole from ~1.5 s to ~2.8 s.
        let data = wav(8000, 2, 24000, |i| (i as f32 * 0.01).sin());
        let buf = SharedBuffer::new(Some(data.len() as u64));
        buf.write_at(0, &data[..48_000]);
        buf.write_at(90_000, &data[90_000..]);
        let interrupt = Arc::new(Interrupt::default());
        let (ctl_tx, ctl_rx) = crossbeam_channel::unbounded();
        let (chunk_tx, chunk_rx) = crossbeam_channel::unbounded();
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        let b2 = buf.clone();
        let i2 = interrupt.clone();
        let open: OpenFn = Box::new(move || Ok(Box::new(BufferReader::new(b2.clone(), i2.clone())?) as Box<dyn MediaSource>));
        let h = spawn_decoder(open, Some(interrupt.clone()), None, Some("wav".into()), chunk_tx, ctl_rx, move |e| {
            ev_tx.send(e).unwrap();
        });
        assert!(matches!(ev_rx.recv_timeout(Duration::from_secs(5)), Ok(DecEvent::Ready { rate: 8000, .. })));
        // Let it run into the hole.
        std::thread::sleep(Duration::from_millis(200));
        while chunk_rx.try_recv().is_ok() {}
        ctl_tx.send(DecCtl::Seek { pos: Duration::from_millis(200), gen: 1 }).unwrap();
        interrupt.request(1);
        buf.wake_readers();
        assert_eq!(ev_rx.recv_timeout(Duration::from_secs(2)), Ok(DecEvent::Seeked { gen: 1 }));
        match chunk_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Chunk::Pcm { gen, start_frame, .. }) => {
                assert_eq!(gen, 1);
                assert_eq!(start_frame, 1600); // 0.2 s, sample accurate
            }
            _ => panic!("no chunk after seek"),
        }
        ctl_tx.send(DecCtl::Stop).unwrap();
        buf.cancel();
        h.join().unwrap();
    }

    /// Multi-fragment YouTube-style DASH fMP4 (>2 MiB) opens and emits
    /// `DecEvent::Ready` with ONLY the first 256 KiB present in the buffer
    /// (never scanning to EOF during open), then supports forward and backward
    /// seeking once `allow_seek` is flipped back to `true`.
    #[test]
    fn dash_fmp4_opens_instantly_without_reading_tail() {
        let data = crate::test_util::dash_fmp4(20, 10);
        assert!(data.len() > 2 * 1024 * 1024, "expected >2 MiB fMP4, got {}", data.len());
        let buf = SharedBuffer::new(Some(data.len() as u64));
        // Only populate the first 256 KiB; if IsoMp4Reader scanned to EOF this would block forever.
        buf.write_at(0, &data[..256 * 1024]);

        let interrupt = Arc::new(Interrupt::default());
        let allow_seek = Arc::new(AtomicBool::new(true));
        let (ctl_tx, ctl_rx) = crossbeam_channel::unbounded();
        let (chunk_tx, chunk_rx) = crossbeam_channel::bounded(4);
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        let b2 = buf.clone();
        let i2 = interrupt.clone();
        let a2 = allow_seek.clone();
        let open: OpenFn = Box::new(move || {
            Ok(Box::new(BufferReader::with_seekable(b2.clone(), i2.clone(), a2.clone())?) as Box<dyn MediaSource>)
        });
        let h = spawn_decoder(
            open,
            Some(interrupt.clone()),
            Some(allow_seek.clone()),
            Some("m4a".into()),
            chunk_tx,
            ctl_rx,
            move |e| {
                let _ = ev_tx.send(e);
            },
        );
        match ev_rx.recv_timeout(Duration::from_secs(3)) {
            Ok(DecEvent::Ready { rate, channels, duration }) => {
                assert_eq!((rate, channels), (44100, 2));
                assert!(duration.is_some());
            }
            other => panic!("expected Ready without tail bytes, got {other:?}"),
        }
        // Seeking must be re-enabled immediately after open succeeded.
        assert!(allow_seek.load(Ordering::Acquire));
        assert!(
            buf.wanted().is_none_or(|w| w < 512 * 1024),
            "decoder requested tail bytes before Ready: {:?}",
            buf.wanted()
        );

        // Now supply the rest of the file and verify both forward & backward seek work.
        buf.write_at(256 * 1024, &data[256 * 1024..]);
        while chunk_rx.try_recv().is_ok() {}
        // Forward seek deep into the stream (~100s).
        ctl_tx.send(DecCtl::Seek { pos: Duration::from_secs(100), gen: 1 }).unwrap();
        assert_eq!(ev_rx.recv_timeout(Duration::from_secs(3)), Ok(DecEvent::Seeked { gen: 1 }));
        loop {
            match chunk_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
                Chunk::Pcm { gen: 1, start_frame, .. } => {
                    assert!((start_frame as i64 - 4_410_000).abs() <= 2048, "start_frame={start_frame}");
                    break;
                }
                Chunk::Pcm { gen: 0, .. } => continue,
                other => panic!("unexpected chunk after forward seek: {:?}", std::mem::discriminant(&other)),
            }
        }
        // Backward seek back to 1s.
        ctl_tx.send(DecCtl::Seek { pos: Duration::from_secs(1), gen: 2 }).unwrap();
        assert_eq!(ev_rx.recv_timeout(Duration::from_secs(3)), Ok(DecEvent::Seeked { gen: 2 }));
        loop {
            match chunk_rx.recv_timeout(Duration::from_secs(3)).unwrap() {
                Chunk::Pcm { gen: 2, start_frame, .. } => {
                    assert!((start_frame as i64 - 44_100).abs() <= 2048, "start_frame={start_frame}");
                    break;
                }
                Chunk::Pcm { gen: 0 | 1, .. } => continue,
                other => panic!("unexpected chunk after backward seek: {:?}", std::mem::discriminant(&other)),
            }
        }
        ctl_tx.send(DecCtl::Stop).unwrap();
        buf.cancel();
        h.join().unwrap();
    }

    /// Out-of-range seek queued before the first packet is decoded must still
    /// emit `DecEvent::Ready` and `Chunk::End` instead of hanging in `Loading`.
    #[test]
    fn out_of_range_seek_before_ready_does_not_hang() {
        let data = wav(8000, 2, 8000, |_| 0.0); // 1 s
        let (ctl_tx, ctl_rx) = crossbeam_channel::unbounded();
        let (chunk_tx, chunk_rx) = crossbeam_channel::unbounded();
        let (ev_tx, ev_rx) = crossbeam_channel::unbounded();
        // Queue an out-of-range seek BEFORE the decoder even starts.
        ctl_tx.send(DecCtl::Seek { pos: Duration::from_secs(60), gen: 1 }).unwrap();
        let open: OpenFn = Box::new(move || Ok(Box::new(Cursor::new(data.clone())) as Box<dyn MediaSource>));
        let h = spawn_decoder(open, None, None, Some("wav".into()), chunk_tx, ctl_rx, move |e| {
            let _ = ev_tx.send(e);
        });
        let mut saw_seeked = false;
        let mut saw_ready = false;
        for _ in 0..2 {
            match ev_rx.recv_timeout(Duration::from_secs(2)).unwrap() {
                DecEvent::Seeked { gen: 1 } => saw_seeked = true,
                DecEvent::Ready { rate: 8000, channels: 2, .. } => saw_ready = true,
                other => panic!("unexpected event: {other:?}"),
            }
        }
        assert!(saw_seeked && saw_ready);
        assert!(matches!(chunk_rx.recv_timeout(Duration::from_secs(2)), Ok(Chunk::End { gen: 1 })));
        ctl_tx.send(DecCtl::Stop).unwrap();
        h.join().unwrap();
    }

    #[test]
    fn faststart_m4a_decodes() {
        let mut m = Opened::open(Box::new(Cursor::new(fixture("tone_faststart.m4a"))), None).unwrap();
        let (frames, rate, _) = decode_all(&mut m);
        assert_eq!(rate, 44100);
        assert!(frames > 80000);
    }

    #[test]
    fn source_drops_stale_generations_and_signals_end() {
        let ended = Arc::new(AtomicBool::new(false));
        let e2 = ended.clone();
        let shared = TrackShared::new(Arc::new(AtomicU32::new(0.5f32.to_bits())), move || {
            e2.store(true, Ordering::SeqCst)
        });
        shared.paused.store(false, Ordering::SeqCst);
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut src = PcmSource::new(shared.clone(), rx, 100, 2);
        tx.send(Chunk::Pcm { gen: 0, start_frame: 0, samples: vec![1.0; 4] }).unwrap();
        tx.send(Chunk::Pcm { gen: 0, start_frame: 2, samples: vec![9.0; 4] }).unwrap();
        assert_eq!(src.next(), Some(0.5)); // gain applied
        assert_eq!(src.next(), Some(0.5));
        assert_eq!(shared.pos_frames.load(Ordering::SeqCst), 1);
        // Seek: generation 1. The rest of chunk 0 and chunk 1 are dropped.
        shared.generation.store(1, Ordering::SeqCst);
        tx.send(Chunk::Pcm { gen: 1, start_frame: 50, samples: vec![2.0; 2] }).unwrap();
        tx.send(Chunk::End { gen: 0 }).unwrap(); // stale end: ignored
        tx.send(Chunk::End { gen: 1 }).unwrap();
        assert_eq!(src.next(), Some(1.0));
        assert_eq!(src.next(), Some(1.0));
        assert_eq!(shared.pos_frames.load(Ordering::SeqCst), 51);
        assert!(!ended.load(Ordering::SeqCst));
        // Underrun / end: whole frames of silence.
        assert_eq!(src.next(), Some(0.0));
        assert!(ended.load(Ordering::SeqCst));
        assert_eq!(src.next(), Some(0.0));
        // Paused: silence, nothing consumed.
        shared.paused.store(true, Ordering::SeqCst);
        tx.send(Chunk::Pcm { gen: 1, start_frame: 52, samples: vec![3.0; 2] }).unwrap();
        assert_eq!(src.next(), Some(0.0));
        assert_eq!(src.next(), Some(0.0));
        shared.paused.store(false, Ordering::SeqCst);
        assert_eq!(src.next(), Some(1.5));
        src.alive_flag().store(false, Ordering::SeqCst);
        assert_eq!(src.next(), Some(1.5)); // finishes the frame
        assert_eq!(src.next(), None);
    }

    #[test]
    fn source_resampling_preserves_decoded_position() {
        let shared = TrackShared::new(Arc::new(AtomicU32::new(1.0f32.to_bits())), || {});
        shared.paused.store(false, Ordering::SeqCst);
        let fx = Arc::new(SharedFx::new());
        fx.set_playback_rate(2.0, 0.0);
        let (tx, rx) = crossbeam_channel::unbounded();
        // 10 mono frames: 0.0, 0.1, 0.2, ..., 0.9
        let samples: Vec<f32> = (0..10).map(|i| i as f32 * 0.1).collect();
        tx.send(Chunk::Pcm { gen: 0, start_frame: 0, samples }).unwrap();
        let mut src = PcmSource::new(shared.clone(), rx, 100, 1).with_fx(fx.clone());

        // At 2.0x, output frames sample indices 0, 2, 4, 6, 8.
        let mut out = [0.0f32; 5];
        assert_eq!(src.fill(&mut out), 5);
        for (k, &v) in out.iter().enumerate() {
            let expected = (k * 2) as f32 * 0.1;
            assert!((v - expected).abs() < 1e-5, "k={k} v={v} expected={expected}");
        }
        assert_eq!(shared.pos_frames.load(Ordering::SeqCst), 9);

        // At 0.5x on a fresh chunk (generation 1): interpolates midpoints 0.0, 0.5, 1.0, 1.5, 2.0.
        fx.set_playback_rate(0.5, 0.0);
        shared.generation.store(1, Ordering::SeqCst);
        tx.send(Chunk::Pcm { gen: 1, start_frame: 0, samples: vec![0.0, 1.0, 2.0] }).unwrap();
        let mut half = [0.0f32; 5];
        assert_eq!(src.fill(&mut half), 5);
        for (k, &v) in half.iter().enumerate() {
            let expected = k as f32 * 0.5;
            assert!((v - expected).abs() < 1e-5, "half k={k} v={v} expected={expected}");
        }
    }

    #[test]
    fn source_skip_silence_leading_and_trailing() {
        let rate = 1_000u32;
        let ended = Arc::new(AtomicBool::new(false));
        let e2 = ended.clone();
        let shared = TrackShared::new(Arc::new(AtomicU32::new(1.0f32.to_bits())), move || {
            e2.store(true, Ordering::SeqCst);
        });
        shared.paused.store(false, Ordering::SeqCst);
        let fx = Arc::new(SharedFx::new());
        fx.set_skip_silence(true);
        let (tx, rx) = crossbeam_channel::unbounded();

        // 10-second mono track: 1.5s leading digital silence, 5.5s audio (0.5), 3.0s trailing silence.
        let mut samples = vec![0.0f32; 1500];
        samples.extend(std::iter::repeat_n(0.5f32, 5500));
        samples.extend(std::iter::repeat_n(0.001f32, 3000));
        tx.send(Chunk::Pcm { gen: 0, start_frame: 0, samples }).unwrap();
        tx.send(Chunk::End { gen: 0 }).unwrap();

        let mut src = PcmSource::new(shared.clone(), rx, rate, 1)
            .with_fx(fx)
            .with_duration(Some(Duration::from_secs(10)));

        // First output sample immediately jumps past the 1.5s leading silence to audible audio!
        let first = src.next().unwrap();
        assert!((first - 0.5).abs() < 1e-5, "expected leading silence skipped, got {first}");
        assert_eq!(shared.pos_frames.load(Ordering::SeqCst), 1501);

        // Play until trailing silence fires ended early (past 75% = 7.5s + 1.2s = ~8.7s < 10s).
        let mut pulled = 1usize;
        while !ended.load(Ordering::SeqCst) && pulled < 10_000 {
            let _ = src.next();
            pulled += 1;
        }
        assert!(ended.load(Ordering::SeqCst), "trailing silence did not end track");
        let end_frame = shared.pos_frames.load(Ordering::SeqCst);
        assert!(
            (8600..9100).contains(&end_frame),
            "expected early end near ~8.7s (frame 8700), ended at frame {end_frame}"
        );
    }
}

