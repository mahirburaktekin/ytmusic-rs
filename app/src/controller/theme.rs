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

    /// Settings toggle: open the window maximized on the next launch.
    pub(super) fn toggle_start_maximized(&mut self) {
        self.prefs.start_maximized = !self.prefs.start_maximized;
        let on = self.prefs.start_maximized;
        self.save_prefs();
        self.with_app(|a| a.set_start_maximized(on));
    }

    /// Window ambient tint and dynamic signature accent colour derived from the
    /// current cover art.
    pub(super) fn apply_tint(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let t = ui.global::<Theme>();
        let night = t.get_night();
        let tint = tint_color(self.cover_rgb, night);
        let (accent, accent_ink) = accent_color(self.cover_rgb, night);
        t.set_accent(accent);
        t.set_accent_ink(accent_ink);
        ui.global::<App>().set_tint(tint);
        crate::visualizer::set_palette(self.cover_rgb, night);
    }

    /// Push the music-reactive background settings to the UI and the effect.
    pub(super) fn apply_viz_settings(&mut self) {
        let p = &self.prefs;
        crate::visualizer::set_settings(crate::visualizer::Settings {
            enabled: p.viz_enabled,
            quality: crate::visualizer::Quality::parse(&p.viz_quality),
            intensity: crate::visualizer::intensity_factor(&p.viz_intensity),
        });
        let (on, q, i) = (p.viz_enabled, p.viz_quality.clone(), p.viz_intensity.clone());
        self.with_app(|a| {
            a.set_viz_enabled(on);
            a.set_viz_quality(q.into());
            a.set_viz_intensity(i.into());
        });
    }

    pub(super) fn toggle_viz(&mut self) {
        self.prefs.viz_enabled = !self.prefs.viz_enabled;
        self.save_prefs();
        self.apply_viz_settings();
    }

    pub(super) fn set_viz_quality(&mut self, q: String) {
        self.prefs.viz_quality = q;
        self.save_prefs();
        self.apply_viz_settings();
    }

    pub(super) fn set_viz_intensity(&mut self, i: String) {
        self.prefs.viz_intensity = i;
        self.save_prefs();
        self.apply_viz_settings();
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

fn rgb_to_hsl([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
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
    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    let c = (1.0 - (2.0 * l - 1.0_f32).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h.rem_euclid(360.0) as u32) / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [(r + m).clamp(0.0, 1.0), (g + m).clamp(0.0, 1.0), (b + m).clamp(0.0, 1.0)]
}

fn rgb_to_color([r, g, b]: [f32; 3]) -> slint::Color {
    let u = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    slint::Color::from_rgb_u8(u(r), u(g), u(b))
}

/// Muted, low-saturation ambient tint derived from a cover colour.
fn tint_color(rgb: Option<[f32; 3]>, night: bool) -> slint::Color {
    let (h, s) = match rgb {
        Some(c) => {
            let (h, s, _) = rgb_to_hsl(c);
            (h, (s * 0.45).min(0.32))
        }
        None => (42.0, 0.14),
    };
    let l = if night { 0.16 } else { 0.84 };
    rgb_to_color(hsl_to_rgb(h, s, l))
}

/// Dynamic signature accent colour and accessible foreground ink derived from
/// the current track's cover art.
pub(super) fn accent_color(rgb: Option<[f32; 3]>, night: bool) -> (slint::Color, slint::Color) {
    let fallback = || {
        if night {
            (slint::Color::from_rgb_u8(0xF5, 0xC8, 0x4C), slint::Color::from_rgb_u8(0x11, 0x12, 0x15))
        } else {
            (slint::Color::from_rgb_u8(0xD9, 0x9B, 0x00), slint::Color::from_rgb_u8(0xFF, 0xFF, 0xFF))
        }
    };
    let Some(c) = rgb else {
        return fallback();
    };
    let (h, s, l) = rgb_to_hsl(c);
    if s < 0.08 {
        return fallback();
    }
    let (s_out, l_out) = if night {
        (s.clamp(0.55, 0.85), l.clamp(0.58, 0.70))
    } else {
        (s.clamp(0.62, 0.85), l.clamp(0.38, 0.46))
    };
    let out = hsl_to_rgb(h, s_out, l_out);
    let lum = 0.2126 * out[0] + 0.7152 * out[1] + 0.0722 * out[2];
    let ink = if lum > 0.42 {
        slint::Color::from_rgb_u8(0x11, 0x12, 0x15)
    } else {
        slint::Color::from_rgb_u8(0xFF, 0xFF, 0xFF)
    };
    (rgb_to_color(out), ink)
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

    #[test]
    fn accent_color_fallbacks_and_contrast() {
        let dark_ink = slint::Color::from_rgb_u8(0x11, 0x12, 0x15);
        let light_ink = slint::Color::from_rgb_u8(0xFF, 0xFF, 0xFF);
        let gold_night = slint::Color::from_rgb_u8(0xF5, 0xC8, 0x4C);
        let gold_day = slint::Color::from_rgb_u8(0xD9, 0x9B, 0x00);

        // None and near-achromatic covers fall back to signature gold
        assert_eq!(accent_color(None, true), (gold_night, dark_ink));
        assert_eq!(accent_color(None, false), (gold_day, light_ink));
        assert_eq!(accent_color(Some([0.5, 0.5, 0.5]), true), (gold_night, dark_ink));
        assert_eq!(accent_color(Some([0.52, 0.50, 0.49]), false), (gold_day, light_ink));

        // Chromatic blue in day mode is deep -> white ink
        let (blue_day, blue_day_ink) = accent_color(Some([0.1, 0.2, 0.9]), false);
        assert_ne!(blue_day, gold_day);
        assert_eq!(blue_day_ink, light_ink);

        // Bright yellow-green in night mode has high luminance -> dark ink
        let (lime_night, lime_night_ink) = accent_color(Some([0.7, 0.95, 0.2]), true);
        assert_ne!(lime_night, gold_night);
        assert_eq!(lime_night_ink, dark_ink);
    }
}
