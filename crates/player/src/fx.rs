//! Real-time audio DSP effects: playback rate/pitch control, lush stereo
//! Schroeder/Freeverb reverb, and leading/trailing silence detection.
//!
//! Parameters are shared lock-free between the engine thread and [`crate::decoder::PcmSource`]
//! via [`SharedFx`]. All audio-callback processing is allocation-free and lock-free.

use std::f32::consts::FRAC_PI_2;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Minimum allowed playback speed multiplier.
pub const SPEED_MIN: f32 = 0.5;
/// Maximum allowed playback speed multiplier.
pub const SPEED_MAX: f32 = 2.0;
/// Minimum allowed pitch shift in semitones.
pub const PITCH_MIN_SEMITONES: f32 = -6.0;
/// Maximum allowed pitch shift in semitones.
pub const PITCH_MAX_SEMITONES: f32 = 6.0;
/// Minimum clamped effective playback rate (`speed * 2^(pitch / 12)`).
pub const EFFECTIVE_RATE_MIN: f32 = 0.5;
/// Maximum clamped effective playback rate (`speed * 2^(pitch / 12)`).
pub const EFFECTIVE_RATE_MAX: f32 = 2.2;
/// Wet mix at or below which [`StereoReverb`] performs a zero-cost unity bypass.
pub const REVERB_BYPASS_THRESHOLD: f32 = 0.001;

/// Peak amplitude below which leading frames are treated as pure digital silence.
pub const LEAD_SILENCE_PEAK: f32 = 0.002;
/// Maximum duration of leading silence skipped at the start of a track.
pub const LEAD_SILENCE_MAX_SECS: u64 = 3;
/// RMS amplitude threshold (~`-48 dBFS`) for trailing silence detection.
pub const TRAIL_SILENCE_RMS: f32 = 0.004;
/// Continuous trailing silence duration (seconds) before ending the track early.
pub const TRAIL_SILENCE_SECS: f64 = 1.2;
/// Minimum track position (seconds) for trailing silence detection when duration is unknown.
pub const TRAIL_SILENCE_FALLBACK_SECS: u64 = 20;

/// Sanitize and clamp playback speed to [`SPEED_MIN`]..=[`SPEED_MAX`].
#[inline]
pub fn clamp_speed(speed: f32) -> f32 {
    if speed.is_finite() {
        speed.clamp(SPEED_MIN, SPEED_MAX)
    } else {
        1.0
    }
}

/// Sanitize and clamp pitch shift to [`PITCH_MIN_SEMITONES`]..=[`PITCH_MAX_SEMITONES`].
#[inline]
pub fn clamp_pitch(pitch_semitones: f32) -> f32 {
    if pitch_semitones.is_finite() {
        pitch_semitones.clamp(PITCH_MIN_SEMITONES, PITCH_MAX_SEMITONES)
    } else {
        0.0
    }
}

/// Compute the effective resampling rate `speed * 2^(pitch_semitones / 12.0)`,
/// clamping `speed` to `0.5..=2.0`, `pitch_semitones` to `-6.0..=6.0`, and the
/// resulting rate to `0.5..=2.2`.
#[inline]
pub fn effective_playback_rate(speed: f32, pitch_semitones: f32) -> f32 {
    let s = clamp_speed(speed);
    let p = clamp_pitch(pitch_semitones);
    let raw = s * 2.0_f32.powf(p / 12.0);
    if raw.is_finite() {
        raw.clamp(EFFECTIVE_RATE_MIN, EFFECTIVE_RATE_MAX)
    } else {
        1.0
    }
}

/// Lock-free DSP effect parameters shared between the engine and audio sources.
pub struct SharedFx {
    speed: AtomicU32,
    pitch_semitones: AtomicU32,
    effective_rate: AtomicU32,
    reverb_wet: AtomicU32,
    skip_silence: AtomicBool,
}

impl Default for SharedFx {
    fn default() -> Self {
        Self::new()
    }
}

impl SharedFx {
    pub fn new() -> Self {
        Self {
            speed: AtomicU32::new(1.0_f32.to_bits()),
            pitch_semitones: AtomicU32::new(0.0_f32.to_bits()),
            effective_rate: AtomicU32::new(1.0_f32.to_bits()),
            reverb_wet: AtomicU32::new(0.0_f32.to_bits()),
            skip_silence: AtomicBool::new(false),
        }
    }

    /// Update speed (`0.5..=2.0`), pitch (`-6.0..=6.0`), and the precomputed
    /// effective playback rate (`0.5..=2.2`).
    pub fn set_playback_rate(&self, speed: f32, pitch_semitones: f32) {
        let s = clamp_speed(speed);
        let p = clamp_pitch(pitch_semitones);
        let rate = effective_playback_rate(s, p);
        self.speed.store(s.to_bits(), Ordering::Relaxed);
        self.pitch_semitones.store(p.to_bits(), Ordering::Relaxed);
        self.effective_rate.store(rate.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn speed(&self) -> f32 {
        f32::from_bits(self.speed.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn pitch_semitones(&self) -> f32 {
        f32::from_bits(self.pitch_semitones.load(Ordering::Relaxed))
    }

    #[inline]
    pub fn effective_rate(&self) -> f32 {
        f32::from_bits(self.effective_rate.load(Ordering::Relaxed))
    }

    /// Set reverb wet mix (`0.0..=1.0`, `0.0` = bypass).
    pub fn set_reverb_wet(&self, wet: f32) {
        let w = if wet.is_finite() { wet.clamp(0.0, 1.0) } else { 0.0 };
        self.reverb_wet.store(w.to_bits(), Ordering::Relaxed);
    }

    #[inline]
    pub fn reverb_wet(&self) -> f32 {
        f32::from_bits(self.reverb_wet.load(Ordering::Relaxed))
    }

    pub fn set_skip_silence(&self, enabled: bool) {
        self.skip_silence.store(enabled, Ordering::Relaxed);
    }

    #[inline]
    pub fn skip_silence(&self) -> bool {
        self.skip_silence.load(Ordering::Relaxed)
    }
}

// ------------------------------------------------------------------ reverb

/// Base comb filter delay lengths at 44.1 kHz (4 mutually spread Freeverb delays).
const COMB_TUNINGS_44K: [usize; 4] = [1116, 1356, 1491, 1617];
/// Base Schroeder allpass delay lengths at 44.1 kHz.
const ALLPASS_TUNINGS_44K: [usize; 2] = [556, 441];
/// Stereo delay offset (in 44.1 kHz samples) applied to the right channel.
const STEREO_SPREAD_44K: usize = 23;

const COMB_FEEDBACK: f32 = 0.84;
const COMB_DAMP: f32 = 0.35;
const ALLPASS_FEEDBACK: f32 = 0.5;
const REVERB_INPUT_GAIN: f32 = 0.22;

#[inline]
fn flush_denormal(x: f32) -> f32 {
    if x.abs() < 1e-20 { 0.0 } else { x }
}

/// Transparent soft-knee limiter above `0.90` that leaves signals `<= 0.90`
/// untouched while smoothly compressing peaks into `(-1.0, 1.0)`.
#[inline]
fn soft_limit(y: f32) -> f32 {
    if !y.is_finite() {
        return 0.0;
    }
    let a = y.abs();
    if a > 0.90 {
        y.signum() * (0.90 + 0.10 * ((a - 0.90) / 0.10).tanh())
    } else {
        y
    }
}

struct CombFilter {
    buf: Vec<f32>,
    idx: usize,
    filter_store: f32,
}

impl CombFilter {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], idx: 0, filter_store: 0.0 }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let out = self.buf[self.idx];
        self.filter_store =
            flush_denormal(out * (1.0 - COMB_DAMP) + self.filter_store * COMB_DAMP);
        self.buf[self.idx] = flush_denormal(input + self.filter_store * COMB_FEEDBACK);
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
        self.filter_store = 0.0;
    }
}

/// Exact unity-magnitude Schroeder allpass diffuser (`|H(e^jw)| = 1`).
struct AllpassFilter {
    buf: Vec<f32>,
    idx: usize,
}

impl AllpassFilter {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)], idx: 0 }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let delayed = self.buf[self.idx];
        let v = flush_denormal(input + delayed * ALLPASS_FEEDBACK);
        let out = delayed - ALLPASS_FEEDBACK * v;
        self.buf[self.idx] = v;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
    }
}

struct ReverbChannel {
    combs: [CombFilter; 4],
    allpasses: [AllpassFilter; 2],
}

impl ReverbChannel {
    fn new(scale: f64, spread: usize) -> Self {
        let scaled = |base: usize| (((base + spread) as f64) * scale).round().max(1.0) as usize;
        Self {
            combs: COMB_TUNINGS_44K.map(|t| CombFilter::new(scaled(t))),
            allpasses: ALLPASS_TUNINGS_44K.map(|t| AllpassFilter::new(scaled(t))),
        }
    }

    #[inline]
    fn process(&mut self, input: f32) -> f32 {
        let mut sum = 0.0f32;
        for c in &mut self.combs {
            sum += c.process(input);
        }
        let mut y = sum;
        for ap in &mut self.allpasses {
            y = ap.process(y);
        }
        y
    }

    fn reset(&mut self) {
        for c in &mut self.combs {
            c.reset();
        }
        for ap in &mut self.allpasses {
            ap.reset();
        }
    }
}

/// Lush stereo Freeverb/Schroeder reverb (4 parallel damped comb filters +
/// 2 series allpass diffusers per channel with stereo spread).
///
/// Allocates delay lines once in [`StereoReverb::new`]; audio-callback
/// processing performs zero heap allocations and bypasses cleanly at zero cost
/// when `wet <= 0.001`.
pub struct StereoReverb {
    left: ReverbChannel,
    right: ReverbChannel,
    active: bool,
}

impl StereoReverb {
    pub fn new(sample_rate: u32) -> Self {
        let scale = sample_rate.max(1) as f64 / 44_100.0;
        Self {
            left: ReverbChannel::new(scale, 0),
            right: ReverbChannel::new(scale, STEREO_SPREAD_44K),
            active: false,
        }
    }

    /// Clear all comb and allpass delay lines (e.g. on seek or bypass).
    pub fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
        self.active = false;
    }

    /// Process a stereo sample pair `(l, r)` with wet mix `wet` (`0.0..=1.0`).
    /// When `wet <= 0.001`, returns `(l, r)` untouched with zero filter cost.
    #[inline]
    pub fn process_stereo(&mut self, l: f32, r: f32, wet: f32) -> (f32, f32) {
        if !wet.is_finite() || wet <= REVERB_BYPASS_THRESHOLD {
            if self.active {
                self.reset();
            }
            return (l, r);
        }
        self.active = true;
        let w = wet.clamp(0.0, 1.0);
        let dry_l = if l.is_finite() { l } else { 0.0 };
        let dry_r = if r.is_finite() { r } else { 0.0 };

        // Gentle stereo cross-feed preserves stereo imaging while producing an enveloping tail.
        let in_l = (0.75 * dry_l + 0.25 * dry_r) * REVERB_INPUT_GAIN;
        let in_r = (0.75 * dry_r + 0.25 * dry_l) * REVERB_INPUT_GAIN;

        let wet_l = self.left.process(in_l);
        let wet_r = self.right.process(in_r);

        let angle = w * FRAC_PI_2;
        let dry_gain = angle.cos();
        let wet_gain = angle.sin();

        (
            soft_limit(dry_l * dry_gain + wet_l * wet_gain),
            soft_limit(dry_r * dry_gain + wet_r * wet_gain),
        )
    }

    /// Process an interleaved frame in-place (supports mono, stereo, and surround).
    #[inline]
    pub fn process_frame(&mut self, frame: &mut [f32], wet: f32) {
        if !wet.is_finite() || wet <= REVERB_BYPASS_THRESHOLD {
            if self.active {
                self.reset();
            }
            return;
        }
        match frame.len() {
            0 => {}
            1 => {
                let (ol, or) = self.process_stereo(frame[0], frame[0], wet);
                frame[0] = soft_limit(0.5 * (ol + or));
            }
            _ => {
                let (ol, or) = self.process_stereo(frame[0], frame[1], wet);
                frame[0] = ol;
                frame[1] = or;
            }
        }
    }
}

// ------------------------------------------------------------------ silence

/// Detects leading pure digital silence (fast-skip up to 3 s) and trailing
/// low-level silence (`< -48 dBFS` / `0.004` RMS for `> 1.2 s` after 75% of
/// known duration or `> 20 s` when unknown).
pub struct SilenceDetector {
    max_lead_frames: u64,
    rms_block_frames: u64,
    trail_threshold_frames: u64,
    fallback_after_frames: u64,
    leading_done: bool,
    sum_sq: f32,
    block_frames: u64,
    silent_frames: u64,
}

impl SilenceDetector {
    pub fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as u64;
        Self {
            max_lead_frames: rate.saturating_mul(LEAD_SILENCE_MAX_SECS),
            rms_block_frames: (rate / 50).max(16), // ~20 ms blocks
            trail_threshold_frames: ((rate as f64) * TRAIL_SILENCE_SECS).round().max(1.0) as u64,
            fallback_after_frames: rate.saturating_mul(TRAIL_SILENCE_FALLBACK_SECS),
            leading_done: false,
            sum_sq: 0.0,
            block_frames: 0,
            silent_frames: 0,
        }
    }

    /// Reset trailing accumulators after a seek and disable leading-silence skip
    /// so seeking into quiet sections never fast-forwards unexpectedly.
    pub fn on_seek(&mut self) {
        self.leading_done = true;
        self.sum_sq = 0.0;
        self.block_frames = 0;
        self.silent_frames = 0;
    }

    /// Returns `true` if this leading frame is pure digital silence (`abs < 0.002`)
    /// within the first 3 seconds of the track and should be fast-skipped.
    #[inline]
    pub fn should_skip_leading(&mut self, frame_idx: u64, samples: &[f32], enabled: bool) -> bool {
        if self.leading_done {
            return false;
        }
        let mut peak = 0.0f32;
        for &s in samples {
            if s.is_finite() {
                peak = peak.max(s.abs());
            }
        }
        if frame_idx >= self.max_lead_frames || peak >= LEAD_SILENCE_PEAK {
            self.leading_done = true;
            return false;
        }
        enabled
    }

    /// Observe one pre-volume, pre-reverb source frame. Returns `true` once
    /// trailing silence (`RMS < 0.004`) has persisted for `> 1.2 s` while past
    /// 75% of known duration (or `> 20 s` when duration is unknown).
    #[inline]
    pub fn observe_trailing(
        &mut self,
        frame_idx: u64,
        samples: &[f32],
        total_frames: Option<u64>,
        enabled: bool,
    ) -> bool {
        if !enabled {
            self.sum_sq = 0.0;
            self.block_frames = 0;
            self.silent_frames = 0;
            return false;
        }
        let eligible = match total_frames {
            Some(total) => frame_idx >= (total.saturating_mul(3)) / 4,
            None => frame_idx >= self.fallback_after_frames,
        };
        if !eligible {
            self.sum_sq = 0.0;
            self.block_frames = 0;
            self.silent_frames = 0;
            return false;
        }
        let ch = samples.len().max(1);
        let mut mono = 0.0f32;
        for &s in samples {
            if s.is_finite() {
                mono += s;
            }
        }
        mono /= ch as f32;
        self.sum_sq += mono * mono;
        self.block_frames += 1;
        if self.block_frames >= self.rms_block_frames {
            let rms = (self.sum_sq / self.block_frames as f32).sqrt();
            if rms < TRAIL_SILENCE_RMS {
                self.silent_frames = self.silent_frames.saturating_add(self.block_frames);
            } else {
                self.silent_frames = 0;
            }
            self.sum_sq = 0.0;
            self.block_frames = 0;
            if self.silent_frames > self.trail_threshold_frames {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_playback_rate_clamping_and_math() {
        assert!((effective_playback_rate(1.0, 0.0) - 1.0).abs() < 1e-6);
        // Slowed + reverb: 0.85x speed, -2 semitones.
        let expected_slowed = 0.85 * 2.0_f32.powf(-2.0 / 12.0);
        assert!((effective_playback_rate(0.85, -2.0) - expected_slowed).abs() < 1e-6);
        // Nightcore: 1.25x speed, +2 semitones.
        let expected_nc = 1.25 * 2.0_f32.powf(2.0 / 12.0);
        assert!((effective_playback_rate(1.25, 2.0) - expected_nc).abs() < 1e-6);
        // Upper clamp: 2.0 * 2^(6/12) = 2.828 -> clamped to 2.2.
        assert_eq!(effective_playback_rate(2.0, 6.0), EFFECTIVE_RATE_MAX);
        assert_eq!(effective_playback_rate(10.0, 24.0), EFFECTIVE_RATE_MAX);
        // Lower clamp: 0.5 * 2^(-6/12) = 0.353 -> clamped to 0.5.
        assert_eq!(effective_playback_rate(0.5, -6.0), EFFECTIVE_RATE_MIN);
        assert_eq!(effective_playback_rate(0.1, -24.0), EFFECTIVE_RATE_MIN);
        // Pitch clamped individually before combining.
        let max_pitch_rate = 2.0_f32.powf(6.0 / 12.0);
        assert!((effective_playback_rate(1.0, 12.0) - max_pitch_rate).abs() < 1e-6);
        // Non-finite inputs fall back safely to unity.
        assert_eq!(effective_playback_rate(f32::NAN, f32::INFINITY), 1.0);
    }

    #[test]
    fn shared_fx_atomics_clamp_values() {
        let fx = SharedFx::new();
        assert_eq!(fx.speed(), 1.0);
        assert_eq!(fx.pitch_semitones(), 0.0);
        assert_eq!(fx.effective_rate(), 1.0);
        assert_eq!(fx.reverb_wet(), 0.0);
        assert!(!fx.skip_silence());

        fx.set_playback_rate(3.5, 9.0);
        assert_eq!(fx.speed(), SPEED_MAX);
        assert_eq!(fx.pitch_semitones(), PITCH_MAX_SEMITONES);
        assert_eq!(fx.effective_rate(), EFFECTIVE_RATE_MAX);

        fx.set_playback_rate(f32::NAN, -9.0);
        assert_eq!(fx.speed(), 1.0);
        assert_eq!(fx.pitch_semitones(), PITCH_MIN_SEMITONES);

        fx.set_reverb_wet(1.5);
        assert_eq!(fx.reverb_wet(), 1.0);
        fx.set_reverb_wet(-0.5);
        assert_eq!(fx.reverb_wet(), 0.0);
        fx.set_reverb_wet(f32::NAN);
        assert_eq!(fx.reverb_wet(), 0.0);

        fx.set_skip_silence(true);
        assert!(fx.skip_silence());
    }

    #[test]
    fn stereo_reverb_bypass_is_unity() {
        let mut rev = StereoReverb::new(48_000);
        for i in 0..512 {
            let l = ((i as f32) * 0.13).sin() * 0.6;
            let r = ((i as f32) * 0.19).cos() * 0.4;
            assert_eq!(rev.process_stereo(l, r, 0.0), (l, r));
            assert_eq!(rev.process_stereo(l, r, 0.0005), (l, r));
        }
    }

    #[test]
    fn stereo_reverb_produces_smooth_decaying_tail_without_nan_or_clipping() {
        for &rate in &[8_000u32, 44_100, 48_000, 96_000] {
            let mut rev = StereoReverb::new(rate);
            let total = (rate as usize) * 2;
            let mut early_energy = 0.0f64;
            let mut late_energy = 0.0f64;
            let mut stereo_diff = 0.0f64;

            for i in 0..total {
                // Short impulse burst at start, then silence to observe the reverb tail.
                let (in_l, in_r) = if i < 16 { (0.8, 0.8) } else { (0.0, 0.0) };
                let (ol, or) = rev.process_stereo(in_l, in_r, 0.5);
                assert!(
                    ol.is_finite() && or.is_finite() && (-1.0..=1.0).contains(&ol) && (-1.0..=1.0).contains(&or),
                    "rate={rate} i={i} ol={ol} or={or}"
                );
                if i >= 64 && i < rate as usize / 2 {
                    early_energy += (ol as f64).powi(2) + (or as f64).powi(2);
                    stereo_diff += ((ol - or).abs()) as f64;
                } else if i >= (rate as usize * 3) / 2 {
                    late_energy += (ol as f64).powi(2) + (or as f64).powi(2);
                }
            }

            assert!(early_energy > 1e-3, "rate={rate} missing reverb tail: {early_energy}");
            assert!(
                late_energy < early_energy * 0.25,
                "rate={rate} tail did not decay smoothly: early={early_energy} late={late_energy}"
            );
            assert!(stereo_diff > 1e-3, "rate={rate} expected stereo spread between L and R");
        }

        // Sustained hot signal + NaN resilience: never clips or goes non-finite.
        let mut rev = StereoReverb::new(48_000);
        for i in 0..8192 {
            let l = if i == 100 { f32::NAN } else { ((i as f32) * 0.07).sin() * 1.5 };
            let r = if i == 101 { f32::INFINITY } else { -((i as f32) * 0.09).cos() * 1.5 };
            let (ol, or) = rev.process_stereo(l, r, 0.85);
            assert!(ol.is_finite() && (-1.0..=1.0).contains(&ol));
            assert!(or.is_finite() && (-1.0..=1.0).contains(&or));
        }

        // Returning to bypass resets state and restores exact unity.
        assert_eq!(rev.process_stereo(0.25, -0.35, 0.0), (0.25, -0.35));
    }

    #[test]
    fn silence_detector_skips_leading_and_triggers_on_trailing() {
        let rate = 8_000u32;
        // Leading silence: skips pure silence up to 3s max, stops immediately on audio.
        let mut det = SilenceDetector::new(rate);
        for f in 0..rate as u64 {
            assert!(det.should_skip_leading(f, &[0.0, 0.001], true));
        }
        assert!(!det.should_skip_leading(rate as u64, &[0.05, 0.05], true));
        // Once audio was heard, even silence within first 3s is NOT skipped.
        assert!(!det.should_skip_leading(rate as u64 + 1, &[0.0, 0.0], true));

        // Leading silence caps at 3 seconds.
        let mut det_cap = SilenceDetector::new(rate);
        assert!(det_cap.should_skip_leading(0, &[0.0, 0.0], true));
        assert!(!det_cap.should_skip_leading(rate as u64 * LEAD_SILENCE_MAX_SECS, &[0.0, 0.0], true));

        // Trailing silence: ignored before 75% of known duration, triggers after >1.2s past 75%.
        let total = rate as u64 * 8; // 8 s track -> 75% is 6 s
        let mut det_trail = SilenceDetector::new(rate);
        // 2 s of silence at 2..4 s (before 75%) must NOT trigger.
        for f in (rate as u64 * 2)..(rate as u64 * 4) {
            assert!(!det_trail.observe_trailing(f, &[0.001, 0.001], Some(total), true));
        }
        // Past 75% (6 s): triggers shortly after 1.2 s of silence (~7.2 s).
        let mut triggered_at = None;
        for f in (rate as u64 * 6)..total {
            if det_trail.observe_trailing(f, &[0.001, -0.001], Some(total), true) {
                triggered_at = Some(f);
                break;
            }
        }
        let at = triggered_at.expect("expected trailing silence trigger");
        let silent_secs = (at - rate as u64 * 6) as f64 / rate as f64;
        assert!(
            (1.2..=1.3).contains(&silent_secs),
            "triggered after {silent_secs:.3}s of trailing silence"
        );
    }
}
