//! Real-time 15-band peaking biquad equalizer (Audio EQ Cookbook).
//!
//! Parameters are shared lock-free between the engine thread and the audio
//! callback via [`EqState`]. [`EqProcessor`] owns per-channel biquad filter
//! state and recomputes coefficients only when [`EqState`]'s version counter
//! or sample rate changes — zero locks and zero heap allocations in the audio
//! callback.

use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// Number of ISO 2/3-octave equalizer bands.
pub const EQ_BANDS: usize = 15;

/// Standard 15-band ISO center frequencies in Hz.
pub const EQ_FREQS_HZ: [f32; EQ_BANDS] = [
    25.0, 40.0, 63.0, 100.0, 160.0, 250.0, 400.0, 630.0, 1000.0, 1600.0, 2500.0, 4000.0, 6300.0,
    10000.0, 16000.0,
];

/// Minimum per-band gain in dB.
pub const EQ_MIN_DB: f32 = -12.0;
/// Maximum per-band gain in dB.
pub const EQ_MAX_DB: f32 = 12.0;

/// Quality factor `Q` for 1-octave peaking filters.
const EQ_Q: f64 = 1.41;

/// Maximum channels processed without heap allocation (covers mono, stereo, 5.1, 7.1).
const MAX_CHANNELS: usize = 8;

/// Lock-free equalizer settings shared between the command thread and audio sources.
pub struct EqState {
    enabled: AtomicBool,
    version: AtomicU64,
    bands_db: [AtomicU32; EQ_BANDS],
}

impl Default for EqState {
    fn default() -> Self {
        Self::new()
    }
}

impl EqState {
    /// Create a disabled flat (0 dB) equalizer state.
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
            version: AtomicU64::new(0),
            bands_db: std::array::from_fn(|_| AtomicU32::new(0.0f32.to_bits())),
        }
    }

    /// Update the enabled flag and all 15 band gains (clamped to `-12.0..=12.0` dB).
    pub fn set(&self, enabled: bool, bands_db: [f32; EQ_BANDS]) {
        for (slot, db) in self.bands_db.iter().zip(bands_db) {
            let clamped = if db.is_finite() {
                db.clamp(EQ_MIN_DB, EQ_MAX_DB)
            } else {
                0.0
            };
            slot.store(clamped.to_bits(), Ordering::Relaxed);
        }
        self.enabled.store(enabled, Ordering::Relaxed);
        self.version.fetch_add(1, Ordering::Release);
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub fn bands_db(&self) -> [f32; EQ_BANDS] {
        std::array::from_fn(|i| f32::from_bits(self.bands_db[i].load(Ordering::Relaxed)))
    }
}

/// Normalized biquad filter coefficients (`a0 = 1.0`).
#[derive(Clone, Copy, Debug)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl BiquadCoeffs {
    const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Audio EQ Cookbook peaking EQ biquad coefficients.
    fn peaking(freq_hz: f64, sample_rate: f64, gain_db: f64, q: f64) -> Self {
        if !gain_db.is_finite()
            || gain_db.abs() < 1e-4
            || sample_rate <= 0.0
            || freq_hz <= 0.0
            || freq_hz >= sample_rate * 0.495
        {
            return Self::IDENTITY;
        }
        let a = 10.0_f64.powf(gain_db / 40.0);
        let w0 = 2.0 * PI * freq_hz / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let b0 = 1.0 + alpha * a;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 - alpha * a;
        let a0 = 1.0 + alpha / a;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha / a;

        Self {
            b0: b0 / a0,
            b1: b1 / a0,
            b2: b2 / a0,
            a1: a1 / a0,
            a2: a2 / a0,
        }
    }
}

/// Direct Form II Transposed biquad state for a single channel and band.
#[derive(Clone, Copy, Debug, Default)]
struct BiquadState {
    z1: f64,
    z2: f64,
}

impl BiquadState {
    #[inline]
    fn process(&mut self, c: &BiquadCoeffs, x: f64) -> f64 {
        let y = c.b0 * x + self.z1;
        self.z1 = c.b1 * x - c.a1 * y + self.z2;
        self.z2 = c.b2 * x - c.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Per-source 15-band equalizer processor owned by [`crate::decoder::PcmSource`].
pub struct EqProcessor {
    state: Arc<EqState>,
    sample_rate: u32,
    last_version: u64,
    enabled: bool,
    any_active: bool,
    band_active: [bool; EQ_BANDS],
    coeffs: [BiquadCoeffs; EQ_BANDS],
    channels: [[BiquadState; EQ_BANDS]; MAX_CHANNELS],
}

impl EqProcessor {
    pub fn new(state: Arc<EqState>, sample_rate: u32) -> Self {
        let mut proc = Self {
            state,
            sample_rate,
            last_version: u64::MAX,
            enabled: false,
            any_active: false,
            band_active: [false; EQ_BANDS],
            coeffs: [BiquadCoeffs::IDENTITY; EQ_BANDS],
            channels: [[BiquadState::default(); EQ_BANDS]; MAX_CHANNELS],
        };
        proc.sync();
        proc
    }

    /// Update sample rate and recompute filter coefficients if it changed.
    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        if self.sample_rate != sample_rate {
            self.sample_rate = sample_rate;
            self.last_version = u64::MAX;
            self.reset();
            self.sync();
        }
    }

    /// Clear all biquad delay lines (e.g. after a seek).
    pub fn reset(&mut self) {
        for ch in &mut self.channels {
            for band in ch {
                band.reset();
            }
        }
    }

    /// Check the atomic version counter and recompute coefficients only if changed.
    #[inline]
    pub fn sync(&mut self) {
        let ver = self.state.version.load(Ordering::Acquire);
        if ver == self.last_version {
            return;
        }
        self.recompute(ver);
    }

    #[cold]
    fn recompute(&mut self, ver: u64) {
        let was_enabled = self.enabled;
        self.last_version = ver;
        self.enabled = self.state.enabled.load(Ordering::Relaxed);
        let fs = self.sample_rate as f64;
        let mut any = false;
        for i in 0..EQ_BANDS {
            let db = f32::from_bits(self.state.bands_db[i].load(Ordering::Relaxed)) as f64;
            let active = db.is_finite()
                && db.abs() >= 1e-4
                && fs > 0.0
                && (EQ_FREQS_HZ[i] as f64) < fs * 0.495;
            self.band_active[i] = active;
            self.coeffs[i] = if active {
                BiquadCoeffs::peaking(EQ_FREQS_HZ[i] as f64, fs, db, EQ_Q)
            } else {
                BiquadCoeffs::IDENTITY
            };
            any |= active;
        }
        self.any_active = any;
        if was_enabled && !self.enabled {
            self.reset();
        }
    }

    /// Process a single interleaved sample for `channel` (0 = left/mono, 1 = right, ...).
    #[inline]
    pub fn process_sample(&mut self, channel: usize, sample: f32) -> f32 {
        if channel == 0 {
            self.sync();
        }
        if !self.enabled {
            return sample;
        }
        if !sample.is_finite() {
            return 0.0;
        }
        if !self.any_active || channel >= MAX_CHANNELS {
            return sample.clamp(-1.0, 1.0);
        }
        let mut x = sample as f64;
        let ch_state = &mut self.channels[channel];
        for b in 0..EQ_BANDS {
            if self.band_active[b] {
                x = ch_state[b].process(&self.coeffs[b], x);
            }
        }
        if x.is_finite() {
            (x as f32).clamp(-1.0, 1.0)
        } else {
            self.reset();
            0.0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_rms(proc: &mut EqProcessor, freq_hz: f64, sample_rate: u32, frames: usize) -> f64 {
        let mut sum_sq = 0.0;
        let skip = frames / 2;
        let mut count = 0usize;
        for i in 0..frames {
            let s = (0.25 * (2.0 * PI * freq_hz * i as f64 / sample_rate as f64).sin()) as f32;
            let y = proc.process_sample(0, s) as f64;
            if i >= skip {
                sum_sq += y * y;
                count += 1;
            }
        }
        (sum_sq / count as f64).sqrt()
    }

    #[test]
    fn bypass_is_unity_gain() {
        let state = Arc::new(EqState::new());
        state.set(false, [6.0; EQ_BANDS]);
        let mut proc = EqProcessor::new(state.clone(), 48_000);

        for i in 0..256 {
            let x = ((i as f32) * 0.1).sin() * 0.5;
            assert_eq!(proc.process_sample(0, x), x);
            assert_eq!(proc.process_sample(1, x), x);
        }

        // Enabled with 0 dB across all bands is also unity gain.
        state.set(true, [0.0; EQ_BANDS]);
        for i in 0..256 {
            let x = ((i as f32) * 0.1).sin() * 0.5;
            assert_eq!(proc.process_sample(0, x), x);
        }
    }

    #[test]
    fn boost_and_cut_frequency_response() {
        let rate = 48_000;
        let frames = 4800; // 100 ms
        let state = Arc::new(EqState::new());
        let mut proc = EqProcessor::new(state.clone(), rate);

        // Baseline RMS of a 1 kHz sine wave (band index 8).
        let flat_rms = sine_rms(&mut proc, 1000.0, rate, frames);

        // +6 dB boost at 1 kHz should roughly double amplitude (+6 dB => ~1.995x).
        let mut boost = [0.0; EQ_BANDS];
        boost[8] = 6.0;
        state.set(true, boost);
        proc.reset();
        let boost_rms = sine_rms(&mut proc, 1000.0, rate, frames);
        let boost_db = 20.0 * (boost_rms / flat_rms).log10();
        assert!(
            (boost_db - 6.0).abs() < 0.5,
            "expected ~+6 dB at 1 kHz, got {boost_db:.2} dB"
        );

        // -6 dB cut at 1 kHz should roughly halve amplitude (-6 dB => ~0.501x).
        let mut cut = [0.0; EQ_BANDS];
        cut[8] = -6.0;
        state.set(true, cut);
        proc.reset();
        let cut_rms = sine_rms(&mut proc, 1000.0, rate, frames);
        let cut_db = 20.0 * (cut_rms / flat_rms).log10();
        assert!(
            (cut_db + 6.0).abs() < 0.5,
            "expected ~-6 dB at 1 kHz, got {cut_db:.2} dB"
        );

        // Boosting a distant band (63 Hz, index 2) should barely affect 1 kHz.
        let mut distant = [0.0; EQ_BANDS];
        distant[2] = 6.0;
        state.set(true, distant);
        proc.reset();
        let distant_rms = sine_rms(&mut proc, 1000.0, rate, frames);
        let distant_db = 20.0 * (distant_rms / flat_rms).log10();
        assert!(
            distant_db.abs() < 0.3,
            "expected ~0 dB at 1 kHz when boosting 63 Hz, got {distant_db:.2} dB"
        );
    }

    #[test]
    fn stereo_channels_are_independent() {
        let state = Arc::new(EqState::new());
        let mut bands = [0.0; EQ_BANDS];
        bands[8] = 9.0;
        state.set(true, bands);
        let mut proc = EqProcessor::new(state, 48_000);

        // Feed impulse on L and silence on R: R must stay strictly 0.
        let mut max_r = 0.0f32;
        for i in 0..512 {
            let l = if i == 0 { 0.5 } else { 0.0 };
            let _ = proc.process_sample(0, l);
            let r = proc.process_sample(1, 0.0);
            max_r = max_r.max(r.abs());
        }
        assert_eq!(max_r, 0.0);
    }

    #[test]
    fn zero_nan_stability_and_clamping() {
        let state = Arc::new(EqState::new());
        // Out-of-range values and NaN are clamped / sanitized.
        state.set(
            true,
            [
                24.0, -24.0, 12.0, -12.0, 12.0, -12.0, 12.0, -12.0, f32::NAN, 12.0, -12.0, 12.0,
                -12.0, 12.0, -12.0,
            ],
        );
        let clamped = state.bands_db();
        assert_eq!(clamped[0], 12.0);
        assert_eq!(clamped[1], -12.0);
        assert_eq!(clamped[8], 0.0);

        for &rate in &[8_000u32, 44_100, 48_000, 96_000] {
            let mut proc = EqProcessor::new(state.clone(), rate);
            for i in 0..2048 {
                let x = if i == 0 {
                    1.0
                } else if i == 100 {
                    f32::NAN
                } else {
                    ((i as f32) * 0.23).sin()
                };
                let y0 = proc.process_sample(0, x);
                let y1 = proc.process_sample(1, -x);
                assert!(y0.is_finite() && (-1.0..=1.0).contains(&y0), "rate={rate} y0={y0}");
                assert!(y1.is_finite() && (-1.0..=1.0).contains(&y1), "rate={rate} y1={y1}");
            }
        }
    }
}
