//! Theme switching, cover-derived window tint and waveform helpers.

use slint::{ComponentHandle, Image};

use crate::convert::cover_index;
use crate::{App, Theme};

use super::{Controller, WAVE_BARS};

impl Controller {
    pub(super) fn toggle_night(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let t = ui.global::<Theme>();
        let night = !t.get_night();
        t.set_night(night);
        crate::config::save_night(night);
        self.apply_tint();
    }

    /// Window background: a muted version of the current cover's colour.
    pub(super) fn apply_tint(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let night = ui.global::<Theme>().get_night();
        let c = tint_color(self.cover_rgb, night);
        ui.global::<App>().set_tint(c);
    }
}

/// Average colour of an image, weighted towards saturated pixels.
pub(super) fn dominant_rgb(img: &Image) -> Option<[f32; 3]> {
    let buf = img.to_rgba8()?;
    let (mut acc, mut wsum) = ([0f32; 3], 0f32);
    for p in buf.as_slice().iter().step_by(7) {
        let (r, g, b) = (p.r as f32, p.g as f32, p.b as f32);
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        let w = 0.15 + (mx - mn) / 255.0;
        acc[0] += r * w;
        acc[1] += g * w;
        acc[2] += b * w;
        wsum += w;
    }
    (wsum > 0.0).then(|| acc.map(|v| v / wsum / 255.0))
}

/// Muted, low-saturation background derived from a cover colour.
fn tint_color(rgb: Option<[f32; 3]>, night: bool) -> slint::Color {
    let (h, s) = match rgb {
        Some([r, g, b]) => {
            let mx = r.max(g).max(b);
            let mn = r.min(g).min(b);
            let d = mx - mn;
            let l = (mx + mn) / 2.0;
            let s = if d == 0.0 { 0.0 } else { d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-3) };
            let h = if d == 0.0 {
                0.0
            } else if mx == r {
                60.0 * (((g - b) / d).rem_euclid(6.0))
            } else if mx == g {
                60.0 * ((b - r) / d + 2.0)
            } else {
                60.0 * ((r - g) / d + 4.0)
            };
            (h, (s * 0.45).min(0.30))
        }
        // the design's warm taupe
        None => (15.0, 0.08),
    };
    let l = if night { 0.13 } else { 0.68 };
    let c = (1.0 - (2.0 * l - 1.0_f32).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match h as u32 / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let u = |v: f32| ((v + m).clamp(0.0, 1.0) * 255.0).round() as u8;
    slint::Color::from_rgb_u8(u(r), u(g), u(b))
}

/// The design's bar heights (22%..100%), phase-shifted per track, used until
/// the player reports real peaks.
pub(super) fn placeholder_wave(id: &str) -> Vec<f32> {
    let phase = if id.is_empty() { 0.0 } else { (cover_index(id) as f32) * 1.3 };
    (0..WAVE_BARS)
        .map(|i| {
            let x = i as f32 + phase;
            let h = 22.0 + ((x * 1.7).sin() * 48.0 + (x * 0.45).sin() * 26.0).abs().round();
            h.min(100.0) / 100.0
        })
        .collect()
}

/// Peaks (any length) -> WAVE_BARS heights in 0.22..=1.0 (bucket averages,
/// which keep more contrast than bucket maxima).
pub(super) fn resample_wave(peaks: &[f32]) -> Vec<f32> {
    if peaks.is_empty() {
        return placeholder_wave("");
    }
    let n = peaks.len();
    let raw: Vec<f32> = (0..WAVE_BARS)
        .map(|b| {
            let s = (b * n / WAVE_BARS).min(n - 1);
            let e = ((b + 1) * n / WAVE_BARS).clamp(s + 1, n);
            peaks[s..e].iter().sum::<f32>() / (e - s) as f32
        })
        .collect();
    let max = raw.iter().copied().fold(0.0, f32::max).max(1e-3);
    raw.into_iter().map(|v| 0.22 + 0.78 * (v / max).clamp(0.0, 1.0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_shapes() {
        assert_eq!(placeholder_wave("x").len(), WAVE_BARS);
        let w = resample_wave(&[0.0, 1.0, 0.5]);
        assert_eq!(w.len(), WAVE_BARS);
        assert!(w.iter().all(|v| (0.22..=1.0).contains(v)));
    }
}
