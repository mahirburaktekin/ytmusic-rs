//! Lock-free bass / mid / treble level meter for the music-reactive background.
//!
//! The audio callback splits the (post-EQ, pre-volume) mono signal into three
//! bands with two one-pole low-pass filters (~250 Hz and ~2.5 kHz), accumulates
//! the band energies and publishes their RMS roughly every 20 ms into
//! process-wide atomics ([`levels`]). The UI reads them whenever it wants
//! without any lock or channel.
//!
//! Cost: when nobody listens ([`set_enabled`] `false`, the default) the audio
//! thread does one relaxed atomic load per frame. When enabled, a handful of
//! multiply-adds per frame. No allocation, no locks.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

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
}

static SHARED: Shared = Shared {
    enabled: AtomicBool::new(false),
    bass: AtomicU32::new(0),
    mid: AtomicU32::new(0),
    treble: AtomicU32::new(0),
};

/// Turn the meter on or off (off by default: the audio thread skips it).
pub fn set_enabled(on: bool) {
    SHARED.enabled.store(on, Ordering::Relaxed);
    if !on {
        publish(Levels::default());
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

fn publish(l: Levels) {
    SHARED.bass.store(l.bass.to_bits(), Ordering::Relaxed);
    SHARED.mid.store(l.mid.to_bits(), Ordering::Relaxed);
    SHARED.treble.store(l.treble.to_bits(), Ordering::Relaxed);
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
}

/// One-pole low-pass coefficient for cutoff `fc` at `rate`.
fn one_pole(fc: f32, rate: u32) -> f32 {
    1.0 - (-2.0 * std::f32::consts::PI * fc / rate.max(1) as f32).exp()
}

impl LevelMeter {
    pub fn new(rate: u32) -> Self {
        Self {
            a_low: one_pole(250.0, rate),
            a_high: one_pole(2500.0, rate),
            lp_low: 0.0,
            lp_high: 0.0,
            mono: 0.0,
            acc: [0.0; 3],
            n: 0,
            // ~21 ms windows (1024 frames at 48 kHz)
            window: (rate / 47).max(64),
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
            self.acc = [0.0; 3];
            self.n = 0;
        }
    }

    pub fn reset(&mut self) {
        self.lp_low = 0.0;
        self.lp_high = 0.0;
        self.mono = 0.0;
        self.acc = [0.0; 3];
        self.n = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_sine(freq: f32) -> Levels {
        let rate = 48_000;
        let mut m = LevelMeter::new(rate);
        set_enabled(true);
        for i in 0..rate {
            let v = 0.5 * (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin();
            m.push(0, 2, v);
            m.push(1, 2, v);
        }
        levels()
    }

    #[test]
    fn bands_follow_frequency() {
        // One test so the process-wide atomics are not raced by parallel tests.
        let low = run_sine(60.0);
        assert!(low.bass > low.mid && low.bass > low.treble, "{low:?}");
        let mid = run_sine(900.0);
        assert!(mid.mid > mid.bass && mid.mid > mid.treble, "{mid:?}");
        let high = run_sine(9000.0);
        assert!(
            high.treble > high.bass && high.treble > high.mid,
            "{high:?}"
        );
        set_enabled(false);
        assert_eq!(levels(), Levels::default());
    }
}
