//! Lock-free bass / mid / treble level meter and 20-band real-time FFT spectrum
//! for the music-reactive background and spectrum visualizer.
//!
//! The audio callback splits the (post-EQ/FX, pre-volume) mono signal into three
//! bands with two one-pole low-pass filters (~250 Hz and ~2.5 kHz) and feeds a
//! rolling 1024-sample mono ring buffer. Roughly every 21 ms (~47×/sec) it
//! publishes the 3-band RMS ([`levels`]) and runs an allocation-free in-place
//! radix-2 FFT to publish 20 logarithmically spaced frequency bars (~45 Hz to
//! ~14 kHz) into process-wide atomics ([`spectrum`]). The UI reads them whenever
//! it wants without any lock or channel.
//!
//! Cost: when nobody listens ([`set_enabled`] `false`, the default) the audio
//! thread does one relaxed atomic load per frame. When enabled, a handful of
//! multiply-adds per frame plus one allocation-free FFT per ~21 ms window.
//! No heap allocation, no locks in the audio callback.

use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::LazyLock;

/// Number of logarithmically spaced frequency spectrum bars (~45 Hz .. ~14 kHz).
pub const SPECTRUM_BANDS: usize = 20;

const FFT_LOG2: usize = 10;
const FFT_SIZE: usize = 1 << FFT_LOG2; // 1024 samples (~21.3 ms at 48 kHz -> 46.9 Hz bins)
const FFT_HALF: usize = FFT_SIZE / 2;
const SPECTRUM_MIN_HZ: f64 = 45.0;
const SPECTRUM_MAX_HZ: f64 = 14_000.0;
/// Hann window coherent power correction: sum of normalized squared main-lobe bins.
const HANN_ENBW: f32 = 1.5;
/// Perceptual gain applied before sqrt compression into `0.0..=1.0`.
const SPECTRUM_GAIN: f32 = 1.8;

/// Published band levels (RMS of the band signal, linear, roughly `0..=1`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Levels {
    pub bass: f32,
    pub mid: f32,
    pub treble: f32,
}

struct Shared {
    enabled: AtomicBool,
    bass: AtomicU32,
    mid: AtomicU32,
    treble: AtomicU32,
    spectrum: [AtomicU32; SPECTRUM_BANDS],
}

static SHARED: Shared = Shared {
    enabled: AtomicBool::new(false),
    bass: AtomicU32::new(0),
    mid: AtomicU32::new(0),
    treble: AtomicU32::new(0),
    spectrum: [const { AtomicU32::new(0) }; SPECTRUM_BANDS],
};

/// Turn the meter on or off (off by default: the audio thread skips it).
pub fn set_enabled(on: bool) {
    SHARED.enabled.store(on, Ordering::Relaxed);
    if !on {
        publish(Levels::default());
        publish_spectrum(&[0.0; SPECTRUM_BANDS]);
    }
}

pub fn is_enabled() -> bool {
    SHARED.enabled.load(Ordering::Relaxed)
}

/// Latest published levels (all zero while disabled or silent).
pub fn levels() -> Levels {
    let ld = |a: &AtomicU32| f32::from_bits(a.load(Ordering::Relaxed));
    Levels {
        bass: ld(&SHARED.bass),
        mid: ld(&SHARED.mid),
        treble: ld(&SHARED.treble),
    }
}

/// Latest published 20-band logarithmic frequency spectrum (`0.0..=1.0`,
/// all zero while disabled or silent).
pub fn spectrum() -> [f32; SPECTRUM_BANDS] {
    std::array::from_fn(|i| f32::from_bits(SHARED.spectrum[i].load(Ordering::Relaxed)))
}

fn publish(l: Levels) {
    SHARED.bass.store(l.bass.to_bits(), Ordering::Relaxed);
    SHARED.mid.store(l.mid.to_bits(), Ordering::Relaxed);
    SHARED.treble.store(l.treble.to_bits(), Ordering::Relaxed);
}

fn publish_spectrum(bars: &[f32; SPECTRUM_BANDS]) {
    for (slot, &val) in SHARED.spectrum.iter().zip(bars.iter()) {
        slot.store(val.to_bits(), Ordering::Relaxed);
    }
}

struct FftTables {
    hann: [f32; FFT_SIZE],
    bit_rev: [u16; FFT_SIZE],
    cos: [f32; FFT_HALF],
    sin: [f32; FFT_HALF],
}

static FFT_TABLES: LazyLock<FftTables> = LazyLock::new(|| {
    let mut hann = [0.0f32; FFT_SIZE];
    for (i, slot) in hann.iter_mut().enumerate() {
        *slot = 0.5 * (1.0 - (2.0 * PI * i as f32 / FFT_SIZE as f32).cos());
    }
    let mut bit_rev = [0u16; FFT_SIZE];
    for (i, slot) in bit_rev.iter_mut().enumerate() {
        *slot = ((i as u32).reverse_bits() >> (32 - FFT_LOG2)) as u16;
    }
    let mut cos = [0.0f32; FFT_HALF];
    let mut sin = [0.0f32; FFT_HALF];
    for k in 0..FFT_HALF {
        let angle = 2.0 * std::f64::consts::PI * k as f64 / FFT_SIZE as f64;
        cos[k] = angle.cos() as f32;
        sin[k] = -(angle.sin() as f32);
    }
    FftTables { hann, bit_rev, cos, sin }
});

#[derive(Clone, Copy)]
struct BandMap {
    lo: usize,
    hi: usize,
    center: f32,
    above_nyquist: bool,
}

fn build_band_maps(rate: u32) -> [BandMap; SPECTRUM_BANDS] {
    let fs = rate.max(1) as f64;
    let nyquist = fs * 0.5;
    let df = fs / FFT_SIZE as f64;
    let ratio = (SPECTRUM_MAX_HZ / SPECTRUM_MIN_HZ).powf(1.0 / (SPECTRUM_BANDS - 1) as f64);
    let half_step = ratio.sqrt();
    let max_bin = FFT_HALF - 1;

    std::array::from_fn(|b| {
        let fc = SPECTRUM_MIN_HZ * ratio.powi(b as i32);
        let fl = fc / half_step;
        let fh = fc * half_step;
        if fl >= nyquist {
            return BandMap { lo: 1, hi: 0, center: 1.0, above_nyquist: true };
        }
        let lo = ((fl / df).ceil() as usize).clamp(1, max_bin);
        let hi = ((fh / df).floor() as usize).min(max_bin);
        let center = (fc / df).clamp(1.0, max_bin as f64) as f32;
        BandMap { lo, hi, center, above_nyquist: false }
    })
}

/// Per-source meter state, owned by [`crate::decoder::PcmSource`].
pub struct LevelMeter {
    a_low: f32,
    a_high: f32,
    lp_low: f32,
    lp_high: f32,
    mono: f32,
    acc: [f32; 3],
    n: u32,
    window: u32,
    ring: Box<[f32; FFT_SIZE]>,
    ring_pos: usize,
    fft_re: Box<[f32; FFT_SIZE]>,
    fft_im: Box<[f32; FFT_SIZE]>,
    bands: [BandMap; SPECTRUM_BANDS],
}

/// One-pole low-pass coefficient for cutoff `fc` at `rate`.
fn one_pole(fc: f32, rate: u32) -> f32 {
    1.0 - (-2.0 * PI * fc / rate.max(1) as f32).exp()
}

impl LevelMeter {
    pub fn new(rate: u32) -> Self {
        // Ensure static FFT tables are initialized off the hot path if possible.
        let _ = &*FFT_TABLES;
        Self {
            a_low: one_pole(250.0, rate),
            a_high: one_pole(2500.0, rate),
            lp_low: 0.0,
            lp_high: 0.0,
            mono: 0.0,
            acc: [0.0; 3],
            n: 0,
            // ~21 ms windows (1021 frames at 48 kHz)
            window: (rate / 47).max(64),
            ring: Box::new([0.0; FFT_SIZE]),
            ring_pos: 0,
            fft_re: Box::new([0.0; FFT_SIZE]),
            fft_im: Box::new([0.0; FFT_SIZE]),
            bands: build_band_maps(rate),
        }
    }

    /// Feed one sample of channel `ch_idx` out of `channels`. The frame is
    /// processed once its last channel arrives.
    #[inline]
    pub fn push(&mut self, ch_idx: usize, channels: usize, x: f32) {
        self.mono += x;
        if ch_idx + 1 < channels {
            return;
        }
        let m = self.mono / channels as f32;
        self.mono = 0.0;
        if !SHARED.enabled.load(Ordering::Relaxed) {
            return;
        }
        let m = if m.is_finite() { m } else { 0.0 };
        self.ring[self.ring_pos] = m;
        self.ring_pos = (self.ring_pos + 1) & (FFT_SIZE - 1);

        self.lp_low += self.a_low * (m - self.lp_low);
        self.lp_high += self.a_high * (m - self.lp_high);
        let bass = self.lp_low;
        let mid = self.lp_high - self.lp_low;
        let treble = m - self.lp_high;
        self.acc[0] += bass * bass;
        self.acc[1] += mid * mid;
        self.acc[2] += treble * treble;
        self.n += 1;
        if self.n >= self.window {
            let k = 1.0 / self.n as f32;
            let r = |e: f32| (e * k).sqrt();
            publish(Levels {
                bass: r(self.acc[0]),
                mid: r(self.acc[1]),
                treble: r(self.acc[2]),
            });
            self.compute_and_publish_spectrum();
            self.acc = [0.0; 3];
            self.n = 0;
        }
    }

    /// Run an allocation-free in-place radix-2 Cooley-Tukey FFT on the rolling
    /// 1024-sample mono buffer and publish the 20 log-spaced spectrum bars.
    fn compute_and_publish_spectrum(&mut self) {
        let tbl = &*FFT_TABLES;
        let re = &mut *self.fft_re;
        let im = &mut *self.fft_im;
        let ring = &*self.ring;
        let start = self.ring_pos;

        // Unwrap ring buffer chronologically, apply Hann window, and bit-reverse in one pass.
        for i in 0..FFT_SIZE {
            let sample = ring[(start + i) & (FFT_SIZE - 1)];
            let rev = tbl.bit_rev[i] as usize;
            re[rev] = sample * tbl.hann[i];
            im[rev] = 0.0;
        }

        // Iterative radix-2 DIT butterflies.
        for stage in 0..FFT_LOG2 {
            let half = 1usize << stage;
            let step = half << 1;
            let tw_stride = FFT_SIZE / step;
            let mut base = 0;
            while base < FFT_SIZE {
                for j in 0..half {
                    let tw = j * tw_stride;
                    let wr = tbl.cos[tw];
                    let wi = tbl.sin[tw];
                    let i0 = base + j;
                    let i1 = i0 + half;
                    let u_re = re[i0];
                    let u_im = im[i0];
                    let v_re = re[i1];
                    let v_im = im[i1];
                    let t_re = wr * v_re - wi * v_im;
                    let t_im = wr * v_im + wi * v_re;
                    re[i0] = u_re + t_re;
                    im[i0] = u_im + t_im;
                    re[i1] = u_re - t_re;
                    im[i1] = u_im - t_im;
                }
                base += step;
            }
        }

        // Normalize coherent Hann-windowed bin amplitudes (full-scale sine -> 1.0).
        let scale = 4.0 / FFT_SIZE as f32;
        let bin_amp = |k: usize| (re[k] * re[k] + im[k] * im[k]).sqrt() * scale;

        let mut bars = [0.0f32; SPECTRUM_BANDS];
        for (slot, band) in bars.iter_mut().zip(self.bands.iter()) {
            if band.above_nyquist {
                *slot = 0.0;
                continue;
            }
            let mag = if band.lo <= band.hi {
                let mut energy = 0.0f32;
                for k in band.lo..=band.hi {
                    let a = bin_amp(k);
                    energy += a * a;
                }
                (energy / HANN_ENBW).sqrt()
            } else {
                let k0 = (band.center.floor() as usize).clamp(1, FFT_HALF - 1);
                let k1 = (k0 + 1).min(FFT_HALF - 1);
                let frac = band.center - k0 as f32;
                bin_amp(k0) * (1.0 - frac) + bin_amp(k1) * frac
            };
            let v = (mag * SPECTRUM_GAIN).sqrt();
            *slot = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        }

        publish_spectrum(&bars);
    }

    pub fn reset(&mut self) {
        self.lp_low = 0.0;
        self.lp_high = 0.0;
        self.mono = 0.0;
        self.acc = [0.0; 3];
        self.n = 0;
        self.ring.fill(0.0);
        self.ring_pos = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Serialize tests that read/write the process-wide `SHARED` atomics.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn run_sine(freq: f32) -> (Levels, [f32; SPECTRUM_BANDS]) {
        let rate = 48_000;
        let mut m = LevelMeter::new(rate);
        set_enabled(true);
        for i in 0..rate {
            let v = 0.5 * (2.0 * PI * freq * i as f32 / rate as f32).sin();
            m.push(0, 2, v);
            m.push(1, 2, v);
        }
        (levels(), spectrum())
    }

    #[test]
    fn bands_follow_frequency() {
        let _guard = TEST_LOCK.lock().unwrap();
        let (low, _) = run_sine(60.0);
        assert!(low.bass > low.mid && low.bass > low.treble, "{low:?}");
        let (mid, _) = run_sine(900.0);
        assert!(mid.mid > mid.bass && mid.mid > mid.treble, "{mid:?}");
        let (high, _) = run_sine(9000.0);
        assert!(
            high.treble > high.bass && high.treble > high.mid,
            "{high:?}"
        );
        set_enabled(false);
        assert_eq!(levels(), Levels::default());
        assert_eq!(spectrum(), [0.0; SPECTRUM_BANDS]);
    }

    #[test]
    fn spectrum_tracks_low_mid_high_frequencies() {
        let _guard = TEST_LOCK.lock().unwrap();

        let (_, low) = run_sine(80.0);
        assert!(low.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        let low_peak = low[0..4].iter().copied().fold(0.0f32, f32::max);
        let low_mid = low[8..13].iter().copied().fold(0.0f32, f32::max);
        let low_high = low[15..20].iter().copied().fold(0.0f32, f32::max);
        assert!(
            low_peak > 0.5 && low_peak > low_mid * 4.0 && low_peak > low_high * 4.0,
            "80 Hz spectrum should light low bins: {low:?}"
        );

        let (_, mid) = run_sine(1000.0);
        assert!(mid.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        let mid_low = mid[0..5].iter().copied().fold(0.0f32, f32::max);
        let mid_peak = mid[8..13].iter().copied().fold(0.0f32, f32::max);
        let mid_high = mid[16..20].iter().copied().fold(0.0f32, f32::max);
        assert!(
            mid_peak > 0.5 && mid_peak > mid_low * 4.0 && mid_peak > mid_high * 4.0,
            "1000 Hz spectrum should light mid bins: {mid:?}"
        );

        let (_, high) = run_sine(9000.0);
        assert!(high.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        let high_low = high[0..6].iter().copied().fold(0.0f32, f32::max);
        let high_mid = high[7..13].iter().copied().fold(0.0f32, f32::max);
        let high_peak = high[16..20].iter().copied().fold(0.0f32, f32::max);
        assert!(
            high_peak > 0.5 && high_peak > high_low * 4.0 && high_peak > high_mid * 4.0,
            "9000 Hz spectrum should light high bins: {high:?}"
        );

        set_enabled(false);
        assert_eq!(spectrum(), [0.0; SPECTRUM_BANDS]);
    }
}

