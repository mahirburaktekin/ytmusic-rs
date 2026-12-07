//! Waveform overview: decode a fully downloaded track (no output) and
//! reduce it to [`BUCKETS`] loudness values.
//!
//! Each bucket is the RMS level of its slice of the track, normalised so the
//! loudest bucket is 1.0 (RMS gives a far more readable shape than raw
//! peaks, which sit near 1.0 everywhere in mastered music).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use symphonia::core::io::MediaSource;

use crate::decoder::{OpenFn, Opened, StepRef};

pub const BUCKETS: usize = 64;
/// Tracks longer than this get no waveform (mixes, podcasts).
pub const MAX_DURATION: Duration = Duration::from_secs(20 * 60);
/// Frames per accumulation block.
const BLOCK: u64 = 1024;
/// Yield the waveform thread every N packets so audio and UI threads win CPU.
const YIELD_EVERY_PACKETS: u32 = 64;

/// Decode `src` and compute the waveform. `Ok(None)` when skipped (too
/// long, or cancelled).
pub fn compute(src: Box<dyn MediaSource>, ext_hint: Option<&str>, cancel: &AtomicBool) -> Result<Option<Vec<f32>>, String> {
    let mut media = Opened::open(src, ext_hint)?;
    if media.duration().is_some_and(|d| d > MAX_DURATION) {
        return Ok(None);
    }
    // (sum of squares, frames) per block of BLOCK frames.
    let mut blocks: Vec<(f64, u32)> = Vec::new();
    let mut acc = (0f64, 0u32);
    let mut max_frames = u64::MAX;
    let mut frames_total = 0u64;
    let mut packets = 0u32;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Ok(None);
        }
        let (rate, channels, samples) = match media.next_step_ref() {
            Ok(StepRef::Pcm { rate, channels, samples, .. }) => (rate, channels, samples),
            Ok(StepRef::Skip) => continue,
            Ok(StepRef::Eof) => break,
            Err(e) => {
                if blocks.is_empty() {
                    return Err(format!("waveform decode failed: {e}"));
                }
                break; // use what we have
            }
        };
        if max_frames == u64::MAX {
            max_frames = MAX_DURATION.as_secs() * rate as u64;
        }
        let ch = channels.max(1) as usize;
        for frame in samples.chunks_exact(ch) {
            let sq: f32 = frame.iter().map(|s| s * s).sum::<f32>() / ch as f32;
            acc.0 += sq as f64;
            acc.1 += 1;
            if acc.1 as u64 == BLOCK {
                blocks.push(acc);
                acc = (0.0, 0);
            }
        }
        frames_total += (samples.len() / ch) as u64;
        if frames_total > max_frames {
            return Ok(None);
        }
        packets += 1;
        if packets.is_multiple_of(YIELD_EVERY_PACKETS) {
            thread::yield_now();
        }
    }
    if acc.1 > 0 {
        blocks.push(acc);
    }
    Ok(Some(reduce(&blocks)))
}

/// Merge blocks into BUCKETS normalised RMS values.
fn reduce(blocks: &[(f64, u32)]) -> Vec<f32> {
    let n = blocks.len();
    let mut out = vec![0f32; BUCKETS];
    if n == 0 {
        return out;
    }
    for (i, v) in out.iter_mut().enumerate() {
        let a = i * n / BUCKETS;
        let b = ((i + 1) * n / BUCKETS).max(a + 1).min(n);
        let (sum, cnt) = blocks[a..b].iter().fold((0f64, 0u64), |(s, c), &(x, k)| (s + x, c + k as u64));
        *v = if cnt > 0 { (sum / cnt as f64).sqrt() as f32 } else { 0.0 };
    }
    let max = out.iter().cloned().fold(0f32, f32::max);
    if max > 0.0 {
        out.iter_mut().for_each(|v| *v = (*v / max).clamp(0.0, 1.0));
    }
    out
}

/// Compute on a helper thread; `done` gets `None` when skipped or failed.
pub fn spawn(
    open: OpenFn,
    ext_hint: Option<String>,
    cancel: Arc<AtomicBool>,
    done: impl FnOnce(Option<Vec<f32>>) + Send + 'static,
) {
    let r = thread::Builder::new().name("ytm-waveform".into()).spawn(move || {
        lower_priority();
        let res = open()
            .map_err(|e| e.to_string())
            .and_then(|src| compute(src, ext_hint.as_deref(), &cancel));
        match res {
            Ok(w) => done(w),
            Err(e) => {
                log::debug!("waveform: {e}");
                done(None)
            }
        }
    });
    if let Err(e) = r {
        log::warn!("waveform thread: {e}");
    }
}

/// Best effort: let the audio and UI threads win the CPU.
fn lower_priority() {
    // No libc dependency for a nice(2) call; yielding at start is enough for
    // a job that takes ~100 ms on a 4-minute AAC track.
    thread::yield_now();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::wav;
    use std::io::Cursor;

    #[test]
    fn waveform_follows_amplitude_ramp() {
        // 2 s stereo, amplitude rising linearly from 0 to 1.
        let rate = 8000;
        let n = rate * 2;
        let bytes = wav(rate, 2, n, |i| (i as f32 / n as f32) * (i as f32 * 0.3).sin());
        let w = compute(Box::new(Cursor::new(bytes)), Some("wav"), &AtomicBool::new(false))
            .unwrap()
            .unwrap();
        assert_eq!(w.len(), BUCKETS);
        assert!(w.iter().all(|v| (0.0..=1.0).contains(v)));
        assert!((w.iter().cloned().fold(0.0, f32::max) - 1.0).abs() < 1e-6);
        assert!(w[0] < 0.1, "{w:?}");
        assert!(w[63] > 0.9, "{w:?}");
        // Mostly increasing.
        let ups = w.windows(2).filter(|p| p[1] >= p[0] * 0.95).count();
        assert!(ups >= 60, "{w:?}");
    }

    #[test]
    fn waveform_skips_long_tracks() {
        // 21 min of 1 kHz mono silence.
        let rate = 1000u32;
        let frames = rate * 60 * 21;
        let bytes = wav(rate, 1, frames, |_| 0.0);
        let w = compute(Box::new(Cursor::new(bytes)), Some("wav"), &AtomicBool::new(false)).unwrap();
        assert!(w.is_none());
    }

    #[test]
    fn reduce_short_input() {
        let w = reduce(&[(1.0, 1), (4.0, 1)]);
        assert_eq!(w.len(), BUCKETS);
        assert!((w[63] - 1.0).abs() < 1e-6 && (w[0] - 0.5).abs() < 1e-6);
    }
}
