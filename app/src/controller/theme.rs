//! Theme switching, cover-derived window tint and waveform helpers.

use slint::{ComponentHandle, Image};
use ytm_core::{PlaylistPrivacy, Request, SearchFilter, SearchResults, ShelfItem};

use crate::convert::cover_index;
use crate::{App, Theme};

use super::{dispatch, friendly_error, Controller, Pending, SpotifyImportState, WAVE_BARS};

pub(super) fn normalize_preset(preset: &str) -> &'static str {
    match preset.trim().to_ascii_lowercase().as_str() {
        "oled" => "oled",
        "midnight" => "midnight",
        "paper" => "paper",
        "rose" => "rose",
        _ => "apple",
    }
}

pub(super) fn preset_accent_color(preset: &str, night: bool) -> (slint::Color, slint::Color) {
    let white = slint::Color::from_rgb_u8(0xFF, 0xFF, 0xFF);
    match preset {
        "midnight" => (slint::Color::from_rgb_u8(0x5B, 0x9B, 0xFF), white),
        "rose" => (slint::Color::from_rgb_u8(0xFB, 0x56, 0x8C), white),
        _ => accent_color(None, night),
    }
}

impl Controller {
    pub(super) fn set_ui_lang(&mut self, code: String) {
        let lang = crate::i18n::normalize_lang(&code);
        self.prefs.ui_lang = lang.to_owned();
        self.save_prefs();
        self.with_app(|a| a.set_ui_lang(lang.into()));
        if let Some(ui) = self.ui.upgrade() {
            crate::i18n::apply_to_ui(&ui, lang);
        }
        self.toast(crate::i18n::language_name(lang));
    }

    pub(super) fn set_theme_preset(&mut self, preset: String) {
        let norm = normalize_preset(&preset);
        let night = norm != "paper";
        self.prefs.theme_preset = norm.to_owned();
        self.save_prefs();
        crate::config::save_night(night);
        if let Some(ui) = self.ui.upgrade() {
            let t = ui.global::<Theme>();
            t.set_preset(norm.into());
            t.set_night(night);
            ui.global::<App>().set_theme_preset(norm.into());
        }
        self.apply_tint();
    }

    pub(super) fn toggle_night(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let t = ui.global::<Theme>();
        let night = !t.get_night();
        let next_preset = if !night {
            "paper"
        } else if self.prefs.theme_preset == "paper" {
            "apple"
        } else {
            normalize_preset(&self.prefs.theme_preset)
        };
        self.prefs.theme_preset = next_preset.to_owned();
        self.save_prefs();
        crate::config::save_night(night);
        t.set_preset(next_preset.into());
        t.set_night(night);
        ui.global::<App>().set_theme_preset(next_preset.into());
        self.apply_tint();
    }

    /// Settings toggle: open the window maximized on the next launch.
    pub(super) fn toggle_start_maximized(&mut self) {
        self.prefs.start_maximized = !self.prefs.start_maximized;
        let on = self.prefs.start_maximized;
        self.save_prefs();
        self.with_app(|a| a.set_start_maximized(on));
    }

    /// Settings toggle: launch automatically when the operating system starts.
    pub(super) fn toggle_launch_at_startup(&mut self) {
        self.prefs.launch_at_startup = !self.prefs.launch_at_startup;
        let on = self.prefs.launch_at_startup;
        self.save_prefs();
        crate::autostart::sync(on);
        self.with_app(|a| a.set_launch_at_startup(on));
    }

    /// Persist user-dragged left sidebar width (clamped to a safe range).
    pub(super) fn save_sidebar_width(&mut self, width: f32) {
        let clamped = crate::config::clamp_sidebar_width(width);
        self.prefs.sidebar_width = clamped;
        self.save_prefs();
        self.with_app(|a| a.set_sidebar_width(clamped));
    }

    /// Window ambient tint and dynamic signature accent colour derived from the
    /// current cover art & theme preset.
    pub(super) fn apply_tint(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let t = ui.global::<Theme>();
        let night = t.get_night();
        let preset = normalize_preset(&self.prefs.theme_preset);
        let tint = tint_color(self.cover_rgb, night);
        let (accent, accent_ink) = preset_accent_color(preset, night);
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

    pub(super) fn toggle_spectrum(&mut self) {
        self.prefs.spectrum_enabled = !self.prefs.spectrum_enabled;
        let on = self.prefs.spectrum_enabled;
        self.save_prefs();
        crate::visualizer::set_spectrum_enabled(on);
        self.with_app(|a| a.set_spectrum_enabled(on));
    }

    pub(super) fn toggle_discord(&mut self) {
        self.prefs.discord_rpc = !self.prefs.discord_rpc;
        let on = self.prefs.discord_rpc;
        self.save_prefs();
        self.discord.set_enabled(on);
        self.with_app(|a| a.set_discord_rpc(on));
        if on {
            self.sync_discord();
        }
    }

    pub(super) fn toggle_global_hotkeys(&mut self) {
        self.prefs.global_hotkeys = !self.prefs.global_hotkeys;
        let on = self.prefs.global_hotkeys;
        self.save_prefs();
        self.hotkeys.set_enabled(on);
        self.with_app(|a| a.set_global_hotkeys(on));
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn save_scrobble_settings(
        &mut self,
        lb_on: bool,
        lb_token: String,
        lb_server: String,
        lfm_on: bool,
        lfm_key: String,
        lfm_secret: String,
        lfm_session: String,
    ) {
        let server = lb_server.trim();
        let lb_server_norm = if server.is_empty() {
            crate::scrobble::DEFAULT_LB_SERVER.to_owned()
        } else {
            server.to_owned()
        };
        let cfg = crate::scrobble::ScrobbleConfig {
            lb_enabled: lb_on,
            lb_token: lb_token.trim().to_owned(),
            lb_server: lb_server_norm,
            lastfm_enabled: lfm_on,
            lastfm_api_key: lfm_key.trim().to_owned(),
            lastfm_api_secret: lfm_secret.trim().to_owned(),
            lastfm_session_key: lfm_session.trim().to_owned(),
        };
        self.prefs.scrobble = cfg.clone();
        self.save_prefs();
        self.scrobble.set_config(cfg.clone());
        self.with_app(|a| {
            a.set_lb_enabled(cfg.lb_enabled);
            a.set_lb_token(cfg.lb_token.as_str().into());
            a.set_lb_server(cfg.lb_server.as_str().into());
            a.set_lastfm_enabled(cfg.lastfm_enabled);
            a.set_lastfm_key(cfg.lastfm_api_key.as_str().into());
            a.set_lastfm_secret(cfg.lastfm_api_secret.as_str().into());
            a.set_lastfm_session(cfg.lastfm_session_key.as_str().into());
        });
        self.toast("Scrobble ayarları kaydedildi");
    }

    // ------------------------------------------------------------ Spotify public playlist import

    pub(super) fn import_spotify_playlist(&mut self, url: String) {
        let trimmed = url.trim().to_owned();
        if trimmed.is_empty() || self.spotify_import.is_some() {
            return;
        }
        if !self.signed_in {
            let msg = "Çalma listesi içe aktarmak için Google hesabınla giriş yap";
            self.with_app(|a| {
                a.set_spotify_busy(false);
                a.set_spotify_status(msg.into());
            });
            self.toast(msg);
            return;
        }
        self.spotify_import = Some(SpotifyImportState {
            name: String::new(),
            tracks: Vec::new(),
            next_idx: 0,
            matched_ids: Vec::new(),
        });
        self.with_app(|a| {
            a.set_spotify_busy(true);
            a.set_spotify_status("Spotify çalma listesi alınıyor…".into());
        });
        let _ = std::thread::Builder::new()
            .name("ytm-spotify-import".into())
            .spawn(move || {
                let res = crate::spotify_import::fetch_public_playlist(&trimmed);
                let _ = slint::invoke_from_event_loop(move || {
                    dispatch(move |c| c.on_spotify_playlist_fetched(res));
                });
            });
    }

    pub(super) fn on_spotify_playlist_fetched(
        &mut self,
        res: Result<crate::spotify_import::SpotifyPlaylist, String>,
    ) {
        match res {
            Err(e) => {
                self.spotify_import = None;
                self.with_app(|a| {
                    a.set_spotify_busy(false);
                    a.set_spotify_status(e.as_str().into());
                });
                self.toast(&e);
            }
            Ok(playlist) => {
                let tracks: Vec<_> = playlist.tracks.into_iter().take(40).collect();
                if tracks.is_empty() {
                    let msg = "Spotify çalma listesinde parça bulunamadı";
                    self.spotify_import = None;
                    self.with_app(|a| {
                        a.set_spotify_busy(false);
                        a.set_spotify_status(msg.into());
                    });
                    self.toast(msg);
                    return;
                }
                self.spotify_import = Some(SpotifyImportState {
                    name: playlist.name,
                    tracks,
                    next_idx: 0,
                    matched_ids: Vec::new(),
                });
                self.spotify_search_next();
            }
        }
    }

    fn spotify_search_next(&mut self) {
        let Some(state) = self.spotify_import.as_ref() else { return };
        let total = state.tracks.len();
        if state.next_idx < total {
            let idx = state.next_idx;
            let track = &state.tracks[idx];
            let query = if track.artist.trim().is_empty() {
                track.title.trim().to_owned()
            } else {
                format!("{} {}", track.title.trim(), track.artist.trim())
            };
            let matched = state.matched_ids.len();
            let status = format!("Eşleştiriliyor {}/{} ({} bulundu)…", idx + 1, total, matched);
            self.with_app(|a| a.set_spotify_status(status.into()));
            self.send(
                Request::Search {
                    query,
                    filter: SearchFilter::Songs,
                    continuation: None,
                },
                Pending::SpotifySearch { idx },
            );
        } else {
            let name = state.name.clone();
            let video_ids = state.matched_ids.clone();
            let matched = video_ids.len();
            if video_ids.is_empty() {
                let msg = "YouTube Music'te eşleşen parça bulunamadı.";
                self.spotify_import = None;
                self.with_app(|a| {
                    a.set_spotify_busy(false);
                    a.set_spotify_status(msg.into());
                });
                self.toast(msg);
                return;
            }
            let status = format!("\"{name}\" oluşturuluyor ({matched}/{total} parça)…");
            self.with_app(|a| a.set_spotify_status(status.into()));
            self.send(
                Request::CreatePlaylist {
                    title: name.clone(),
                    description: "Spotify'dan içe aktarıldı".to_owned(),
                    video_ids,
                    privacy: PlaylistPrivacy::Private,
                },
                Pending::SpotifyCreate { name, matched, total },
            );
        }
    }

    pub(super) fn on_spotify_search_result(&mut self, idx: usize, r: SearchResults) {
        let Some(state) = self.spotify_import.as_mut() else { return };
        if state.next_idx != idx {
            return;
        }
        let found_id = r
            .songs
            .first()
            .map(|t| t.video_id.clone())
            .or(match r.top_result {
                Some(ShelfItem::Track(t)) => Some(t.video_id),
                _ => None,
            })
            .or_else(|| r.videos.first().map(|t| t.video_id.clone()));
        if let Some(vid) = found_id {
            if !vid.is_empty() && !state.matched_ids.contains(&vid) {
                state.matched_ids.push(vid);
            }
        }
        state.next_idx = idx + 1;
        self.spotify_search_next();
    }

    pub(super) fn on_spotify_search_error(&mut self, idx: usize) {
        let Some(state) = self.spotify_import.as_mut() else { return };
        if state.next_idx != idx {
            return;
        }
        state.next_idx = idx + 1;
        self.spotify_search_next();
    }

    pub(super) fn on_spotify_created(&mut self, name: String, matched: usize, total: usize) {
        self.spotify_import = None;
        self.user_playlists.clear();
        self.user_playlists_loaded = false;
        self.fetch_sidebar_playlists();
        let msg = format!("İçe aktarıldı: \"{name}\" ({matched}/{total} parça)");
        self.with_app(|a| {
            a.set_spotify_busy(false);
            a.set_spotify_status(msg.as_str().into());
        });
        self.toast(&msg);
    }

    pub(super) fn on_spotify_create_error(&mut self, message: &str) {
        self.spotify_import = None;
        let msg = format!("Çalma listesi oluşturulamadı: {}", friendly_error(message));
        self.with_app(|a| {
            a.set_spotify_busy(false);
            a.set_spotify_status(msg.as_str().into());
        });
        self.toast(&msg);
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

/// Signature Apple Music red accent while the ambient visualizer background
/// continues to adapt dynamically to the current track's cover art.
pub(super) fn accent_color(_rgb: Option<[f32; 3]>, night: bool) -> (slint::Color, slint::Color) {
    if night {
        (slint::Color::from_rgb_u8(0xFA, 0x43, 0x5C), slint::Color::from_rgb_u8(0xFF, 0xFF, 0xFF))
    } else {
        (slint::Color::from_rgb_u8(0xD9, 0x23, 0x3D), slint::Color::from_rgb_u8(0xFF, 0xFF, 0xFF))
    }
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
        let light_ink = slint::Color::from_rgb_u8(0xFF, 0xFF, 0xFF);
        let red_night = slint::Color::from_rgb_u8(0xFA, 0x43, 0x5C);
        let red_day = slint::Color::from_rgb_u8(0xD9, 0x23, 0x3D);

        assert_eq!(accent_color(None, true), (red_night, light_ink));
        assert_eq!(accent_color(None, false), (red_day, light_ink));
        assert_eq!(accent_color(Some([0.5, 0.5, 0.5]), true), (red_night, light_ink));
        assert_eq!(accent_color(Some([0.1, 0.2, 0.9]), false), (red_day, light_ink));
        assert_eq!(accent_color(Some([0.7, 0.95, 0.2]), true), (red_night, light_ink));
    }
}
