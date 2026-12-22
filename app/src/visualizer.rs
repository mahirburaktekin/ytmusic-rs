//! Music-reactive background: a soft, blurred-looking colour-blob gradient
//! behind the centre stage whose blobs breathe with the bass / mid / treble
//! levels published lock-free by the audio thread ([`ytm_player::levels`]).
//!
//! Budget, because the app uses Slint's software renderer and aims for low RAM:
//! * drawn into a tiny buffer (128x72 .. 256x144) that Slint stretches with
//!   smooth filtering, so the upscale itself is the blur; two buffers of at
//!   most 144 KB each, freed when the effect is turned off;
//! * a timer at 20 / 24 / 30 fps (low / medium / high) that runs only while
//!   the effect is on, the window is visible and a song plays; on pause the
//!   blobs ease to rest (~1 s) and the timer stops;
//! * on battery (Windows, Linux) the quality drops to "low" automatically.
//!
//! All state lives on the UI thread (thread-local), like the controller.

use std::cell::RefCell;
use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::{Duration, Instant};

use slint::{
    ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode,
    VecModel,
};
use ytm_player::levels::SPECTRUM_BANDS;

use crate::{App, AppWindow};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Low,
    Medium,
    High,
}

impl Quality {
    pub fn parse(s: &str) -> Self {
        match s {
            "low" => Self::Low,
            "high" => Self::High,
            _ => Self::Medium,
        }
    }
    /// (buffer width, height, frames per second, blob count)
    fn params(self) -> (usize, usize, u32, usize) {
        match self {
            Self::Low => (128, 72, 20, 4),
            Self::Medium => (192, 108, 24, 5),
            Self::High => (256, 144, 30, 5),
        }
    }
}

/// Reaction strength multiplier for the "Hareket" setting.
pub fn intensity_factor(s: &str) -> f32 {
    match s {
        "low" => 0.5,
        "high" => 1.6,
        _ => 1.0,
    }
}

struct Blob {
    /// rest centre, orbit radii (fractions of the canvas)
    bx: f32,
    by: f32,
    ox: f32,
    oy: f32,
    /// base radius (fraction of canvas height)
    r: f32,
    /// orbit speed (radians/s at full activity) and phase offset
    speed: f32,
    phase0: f32,
    /// band index driving this blob: 0 bass, 1 mid, 2 treble
    band: usize,
    /// hue offset from the cover hue, degrees
    hue_off: f32,
}

const BLOBS: [Blob; 5] = [
    Blob {
        bx: 0.22,
        by: 0.30,
        ox: 0.10,
        oy: 0.08,
        r: 0.95,
        speed: 0.21,
        phase0: 0.0,
        band: 0,
        hue_off: 0.0,
    },
    Blob {
        bx: 0.80,
        by: 0.70,
        ox: 0.09,
        oy: 0.10,
        r: 0.85,
        speed: 0.17,
        phase0: 2.1,
        band: 0,
        hue_off: -28.0,
    },
    Blob {
        bx: 0.62,
        by: 0.22,
        ox: 0.12,
        oy: 0.07,
        r: 0.65,
        speed: 0.29,
        phase0: 4.0,
        band: 1,
        hue_off: 32.0,
    },
    Blob {
        bx: 0.30,
        by: 0.82,
        ox: 0.11,
        oy: 0.06,
        r: 0.60,
        speed: 0.25,
        phase0: 1.2,
        band: 1,
        hue_off: 14.0,
    },
    Blob {
        bx: 0.52,
        by: 0.52,
        ox: 0.16,
        oy: 0.12,
        r: 0.42,
        speed: 0.37,
        phase0: 3.3,
        band: 2,
        hue_off: -12.0,
    },
];

/// User settings for the effect.
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub enabled: bool,
    pub quality: Quality,
    pub intensity: f32,
}

struct RenderJob {
    w: usize,
    h: usize,
    blobs: [RenderBlob; 5],
    count: usize,
}

/// Dedicated background renderer so full-quality 256×144 @ 30fps pixel math
/// never blocks the UI thread during scrolling or interaction.
struct RenderWorker {
    job_tx: crossbeam_channel::Sender<RenderJob>,
    done_rx: crossbeam_channel::Receiver<SharedPixelBuffer<Rgba8Pixel>>,
}

impl RenderWorker {
    fn spawn() -> Self {
        let (job_tx, job_rx) = crossbeam_channel::bounded::<RenderJob>(1);
        let (done_tx, done_rx) = crossbeam_channel::bounded::<SharedPixelBuffer<Rgba8Pixel>>(1);
        let _ = std::thread::Builder::new()
            .name("viz-render".into())
            .spawn(move || {
                let mut bufs: Vec<SharedPixelBuffer<Rgba8Pixel>> = Vec::new();
                let mut cur = 0usize;
                while let Ok(job) = job_rx.recv() {
                    if bufs
                        .first()
                        .is_none_or(|b| b.width() as usize != job.w || b.height() as usize != job.h)
                    {
                        bufs = vec![
                            SharedPixelBuffer::new(job.w as u32, job.h as u32),
                            SharedPixelBuffer::new(job.w as u32, job.h as u32),
                        ];
                    }
                    cur ^= 1;
                    let buf = &mut bufs[cur];
                    render(buf.make_mut_slice(), job.w, job.h, &job.blobs[..job.count]);
                    // Non-blocking send: if UI hasn't consumed the previous frame, skip cleanly.
                    let _ = done_tx.try_send(buf.clone());
                }
            });
        Self { job_tx, done_rx }
    }
}

struct Viz {
    ui: slint::Weak<AppWindow>,
    timer: Timer,
    settings: Settings,
    spectrum_enabled: bool,
    spectrum_model: Rc<VecModel<f32>>,
    spectrum_smooth: [f32; SPECTRUM_BANDS],
    /// quality in use (settings, or Low on battery)
    active_q: Option<Quality>,
    /// off-thread renderer (spawned lazily when enabled, dropped when disabled)
    worker: Option<RenderWorker>,
    has_frame: bool,
    colors: [[f32; 3]; 5],
    alpha: f32,
    playing: bool,
    window_ok: bool,
    /// 0..1, eases to 1 while playing and to 0 when paused
    activity: f32,
    smooth: [f32; 3],
    peak: [f32; 3],
    phase: [f32; 5],
    last: Option<Instant>,
    /// Brief 90 ms yield on GPU texture upload while wheel is actively spinning
    /// (background thread keeps advancing phases smoothly; zero visible freeze).
    pause_until: Option<Instant>,
    battery: bool,
    battery_checked: Option<Instant>,
    demo: bool,
    t0: Instant,
}

thread_local! {
    static VIZ: RefCell<Option<Viz>> = const { RefCell::new(None) };
}

fn with(f: impl FnOnce(&mut Viz)) {
    VIZ.with(|v| {
        if let Some(v) = v.borrow_mut().as_mut() {
            f(v)
        }
    });
}

/// Create the effect state. Call once, on the UI thread, before the controller.
pub fn install(ui: &AppWindow) {
    // YTM_VIZ_DEMO=1: synthetic levels and "always playing" (screenshots and
    // cost measurements without an audio device or network).
    let demo = std::env::var_os("YTM_VIZ_DEMO").is_some();
    let spectrum_model = Rc::new(VecModel::from(vec![0.0_f32; SPECTRUM_BANDS]));
    ui.global::<App>().set_spectrum(ModelRc::from(spectrum_model.clone()));
    let viz = Viz {
        ui: ui.as_weak(),
        timer: Timer::default(),
        settings: Settings {
            enabled: false,
            quality: Quality::Medium,
            intensity: 1.0,
        },
        spectrum_enabled: false,
        spectrum_model,
        spectrum_smooth: [0.0; SPECTRUM_BANDS],
        active_q: None,
        worker: None,
        has_frame: false,
        colors: palette(None, false).0,
        alpha: 0.8,
        playing: demo,
        window_ok: true,
        activity: 0.0,
        smooth: [0.0; 3],
        peak: [0.05; 3],
        phase: std::array::from_fn(|i| BLOBS[i].phase0),
        last: None,
        pause_until: None,
        battery: false,
        battery_checked: None,
        demo,
        t0: Instant::now(),
    };
    VIZ.with(|v| *v.borrow_mut() = Some(viz));
}

/// Called from scrollable views on scroll movement. Under the CPU software
/// renderer, briefly yield texture uploads to scroll frames; under GPU
/// (`femtovg`) rendering, texture uploads are sub-millisecond so keep flowing.
pub fn notify_scroll() {
    let software = std::env::var("SLINT_BACKEND")
        .map(|v| v.contains("software"))
        .unwrap_or(false);
    if !software {
        return;
    }
    with(|v| {
        v.pause_until = Some(Instant::now() + Duration::from_millis(120));
    });
}

pub fn set_settings(s: Settings) {
    with(|v| {
        if v.settings != s {
            v.settings = s;
            v.active_q = None;
            v.update();
        }
    });
}

pub fn set_spectrum_enabled(on: bool) {
    with(|v| {
        if v.spectrum_enabled != on {
            v.spectrum_enabled = on;
            v.update();
        }
    });
}

pub fn set_playing(playing: bool) {
    with(|v| {
        if !v.demo && v.playing != playing {
            v.playing = playing;
            v.update();
        }
    });
}

/// Window minimized / hidden / fully covered => stop drawing.
pub fn set_window_active(active: bool) {
    with(|v| {
        if v.window_ok != active {
            v.window_ok = active;
            v.update();
        }
    });
}

/// Blob colours from the cover's dominant colour, muted / pastel.
pub fn set_palette(cover_rgb: Option<[f32; 3]>, night: bool) {
    with(|v| {
        let (c, a) = palette(cover_rgb, night);
        v.colors = c;
        v.alpha = a;
        // repaint the resting frame with the new colours
        if v.settings.enabled && !v.timer.running() && v.has_frame {
            v.draw_sync();
        }
    });
}

fn palette(cover: Option<[f32; 3]>, night: bool) -> ([[f32; 3]; 5], f32) {
    let (h, s) = match cover {
        Some(c) => {
            let (h, s, _) = rgb_to_hsl(c);
            (h, (s * 0.55).clamp(0.10, 0.36))
        }
        None => (30.0, 0.12),
    };
    let ls: [f32; 5] = if night {
        [0.30, 0.26, 0.34, 0.28, 0.40]
    } else {
        [0.76, 0.70, 0.80, 0.73, 0.86]
    };
    let cols = std::array::from_fn(|i| hsl_to_rgb(h + BLOBS[i].hue_off, s, ls[i]));
    (cols, if night { 0.85 } else { 0.75 })
}

impl Viz {
    fn should_run(&self) -> bool {
        (self.settings.enabled || self.spectrum_enabled)
            && self.window_ok
            && (self.playing || self.activity > 0.01)
    }

    fn zero_spectrum(&mut self) {
        for i in 0..SPECTRUM_BANDS {
            if self.spectrum_smooth[i] != 0.0 {
                self.spectrum_smooth[i] = 0.0;
                self.spectrum_model.set_row_data(i, 0.0);
            }
        }
    }

    fn quality(&mut self) -> Quality {
        let now = Instant::now();
        if self
            .battery_checked
            .is_none_or(|t| now.duration_since(t) > Duration::from_secs(30))
        {
            self.battery_checked = Some(now);
            self.battery = on_battery();
        }
        if self.battery {
            Quality::Low
        } else {
            self.settings.quality
        }
    }

    /// Start / stop the timer and show / hide the layer to match the state.
    fn update(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        if !self.settings.enabled {
            ui.global::<App>().set_viz_on(false);
            ui.global::<App>().set_viz(Image::default());
            self.worker = None; // shut down background worker & free its buffers
            self.has_frame = false;
        } else {
            if self.worker.is_none() {
                self.worker = Some(RenderWorker::spawn());
            }
            if !self.has_frame {
                // first frame (also when paused): a calm resting gradient
                let q = self.quality();
                self.active_q = Some(q);
                self.draw_sync();
            }
            ui.global::<App>().set_viz_on(true);
        }

        let any_enabled = self.settings.enabled || self.spectrum_enabled;
        ytm_player::levels::set_enabled(any_enabled && self.playing && self.window_ok);

        if !any_enabled {
            self.timer.stop();
            self.active_q = None;
            self.activity = 0.0;
            self.last = None;
            self.zero_spectrum();
            return;
        }

        if self.should_run() {
            let q = self.quality();
            if self.active_q != Some(q) || !self.timer.running() {
                self.start(q);
            }
        } else {
            self.timer.stop();
            self.last = None;
            if !self.spectrum_enabled {
                self.zero_spectrum();
            }
        }
    }

    fn start(&mut self, q: Quality) {
        self.active_q = Some(q);
        let fps = q.params().2;
        self.last = None;
        self.timer.start(
            TimerMode::Repeated,
            Duration::from_millis(1000 / fps as u64),
            || {
                with(Viz::tick);
            },
        );
    }

    fn build_blobs(&self, count: usize) -> [RenderBlob; 5] {
        let level: [f32; 3] =
            std::array::from_fn(|b| self.smooth[b] * self.activity * self.settings.intensity);
        std::array::from_fn(|i| {
            let b = &BLOBS[i];
            let ph = self.phase[i];
            let l = if i < count { level[b.band] } else { 0.0 };
            RenderBlob {
                x: b.bx + b.ox * ph.sin(),
                y: b.by + b.oy * (ph * 1.3 + 0.7).cos(),
                r: b.r * (1.0 + 0.22 * l),
                a: (self.alpha * (0.72 + 0.28 * l)).min(1.0),
                color: lighten(self.colors[i], 0.10 * l),
            }
        })
    }

    fn tick(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            self.timer.stop();
            return;
        };
        if ui.window().is_minimized() || !ui.window().is_visible() {
            self.window_ok = false;
            self.update();
            return;
        }
        let now = Instant::now();
        let dt = self
            .last
            .map_or(0.0, |l| now.duration_since(l).as_secs_f32())
            .min(0.2);
        self.last = Some(now);

        // battery state may have changed: switch quality (re-starts the timer)
        let q = self.quality();
        if self.active_q != Some(q) {
            self.start(q);
        }

        let target_act = if self.playing { 1.0 } else { 0.0 };
        self.activity += (target_act - self.activity) * ease(dt, 0.35);

        if self.settings.enabled {
            let raw = if self.demo {
                demo_levels(self.t0.elapsed().as_secs_f32())
            } else if self.playing {
                let l = ytm_player::levels::levels();
                [l.bass, l.mid, l.treble]
            } else {
                [0.0; 3]
            };
            #[allow(clippy::needless_range_loop)] // three parallel arrays
            for b in 0..3 {
                // auto gain: slowly decaying peak (≈3 s), with a floor against noise
                self.peak[b] = (self.peak[b] * (-dt / 3.0).exp()).max(raw[b]).max(0.02);
                let norm = (raw[b] / self.peak[b]).clamp(0.0, 1.0);
                let tau = if norm > self.smooth[b] { 0.07 } else { 0.30 };
                self.smooth[b] += (norm - self.smooth[b]) * ease(dt, tau);
            }
            let energy = (self.smooth[0] + self.smooth[1] + self.smooth[2]) / 3.0;
            for (i, p) in self.phase.iter_mut().enumerate() {
                let k = 0.35 + 0.65 * self.activity + 0.8 * energy * self.settings.intensity;
                *p = (*p + dt * BLOBS[i].speed * k * self.activity.max(0.05)) % TAU;
            }

            let scrolling = self.pause_until.is_some_and(|until| now < until);
            if let Some(worker) = &self.worker {
                // 1. Present the most recent off-thread frame (unless actively mid-scroll).
                if !scrolling {
                    if let Ok(buf) = worker.done_rx.try_recv() {
                        ui.global::<App>().set_viz(Image::from_rgba8(buf));
                        self.has_frame = true;
                    }
                }
                // 2. Kick off the next full-quality frame on the background CPU core.
                let (w, h, _, n) = q.params();
                let _ = worker.job_tx.try_send(RenderJob {
                    w,
                    h,
                    blobs: self.build_blobs(n),
                    count: n,
                });
            }
        }

        // Update persistent 20-band spectrum model in-place (zero per-frame allocations).
        let raw_spec = if self.spectrum_enabled && self.playing {
            if self.demo {
                demo_spectrum(self.t0.elapsed().as_secs_f32())
            } else {
                ytm_player::levels::spectrum()
            }
        } else {
            [0.0; SPECTRUM_BANDS]
        };
        for (i, &target) in raw_spec.iter().enumerate() {
            let cur = self.spectrum_smooth[i];
            let tau = if target > cur { 0.045 } else { 0.16 };
            let mut next = cur + (target - cur) * ease(dt, tau);
            if next < 0.002 {
                next = 0.0;
            }
            if (next - cur).abs() > 0.001 || (next == 0.0 && cur != 0.0) {
                self.spectrum_smooth[i] = next;
                self.spectrum_model.set_row_data(i, next);
            }
        }

        if !self.playing && self.activity <= 0.01 {
            // eased to rest: keep the last frame, zero spectrum, stop the timer
            self.activity = 0.0;
            self.smooth = [0.0; 3];
            self.zero_spectrum();
            self.timer.stop();
            self.last = None;
        }
    }

    /// Synchronous single-frame paint used only for the initial resting frame
    /// or cover-palette change while paused.
    fn draw_sync(&mut self) {
        let Some(ui) = self.ui.upgrade() else { return };
        let q = self.active_q.unwrap_or(self.settings.quality);
        let (w, h, _, n) = q.params();
        let blobs = self.build_blobs(n);
        let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w as u32, h as u32);
        render(buf.make_mut_slice(), w, h, &blobs[..n]);
        ui.global::<App>().set_viz(Image::from_rgba8(buf));
        self.has_frame = true;
    }
}

fn ease(dt: f32, tau: f32) -> f32 {
    1.0 - (-dt / tau).exp()
}

fn lighten(c: [f32; 3], k: f32) -> [f32; 3] {
    c.map(|v| v + (1.0 - v) * k)
}

fn demo_levels(t: f32) -> [f32; 3] {
    let beat = (t * TAU * 2.0).sin().max(0.0).powi(4);
    [
        0.1 + 0.4 * beat,
        0.15 + 0.1 * (t * 3.1).sin().abs(),
        0.05 + 0.04 * (t * 7.3).sin().abs(),
    ]
}

fn demo_spectrum(t: f32) -> [f32; SPECTRUM_BANDS] {
    std::array::from_fn(|i| {
        let f = i as f32 / SPECTRUM_BANDS as f32;
        let wave = (t * (3.0 + f * 5.0) + i as f32 * 0.45).sin().abs();
        (0.15 + 0.75 * wave * (1.0 - 0.35 * f)).clamp(0.0, 1.0)
    })
}

#[derive(Clone, Copy)]
struct RenderBlob {
    x: f32,
    y: f32,
    /// radius, fraction of the canvas height
    r: f32,
    a: f32,
    color: [f32; 3],
}

/// Paint soft blobs on transparent: colour is the weight-averaged blob colour,
/// alpha is their combined coverage. Falloff `(1 - d²/r²)²` is smooth enough
/// that the stretched result looks blurred.
fn render(px: &mut [Rgba8Pixel], w: usize, h: usize, blobs: &[RenderBlob]) {
    let aspect = w as f32 / h as f32;
    let inv_h = 1.0 / h as f32;
    let mut prep = [(0f32, 0f32, 0f32, 0f32, [0f32; 3]); 5];
    let n = blobs.len().min(5);
    for (dst, b) in prep.iter_mut().zip(blobs.iter()) {
        *dst = (b.x * aspect, b.y, 1.0 / (b.r * b.r), b.a, b.color);
    }
    let active = &prep[..n];
    for y in 0..h {
        let v = (y as f32 + 0.5) * inv_h;
        let row = &mut px[y * w..(y + 1) * w];
        // Precompute vertical distance² * inv_r² once per scanline.
        let mut dy2 = [0f32; 5];
        for (i, &( _, by, inv_r2, _, _)) in active.iter().enumerate() {
            let d = v - by;
            dy2[i] = d * d * inv_r2;
        }
        for (x, p) in row.iter_mut().enumerate() {
            let u = (x as f32 + 0.5) * inv_h;
            let (mut cr, mut cg, mut cb, mut wsum, mut clear) = (0f32, 0f32, 0f32, 0f32, 1f32);
            for (i, &(bx, _, inv_r2, a, c)) in active.iter().enumerate() {
                let dx = u - bx;
                let t = dx * dx * inv_r2 + dy2[i];
                if t >= 1.0 {
                    continue;
                }
                let one_minus_t = 1.0 - t;
                let f = one_minus_t * one_minus_t * a;
                cr += c[0] * f;
                cg += c[1] * f;
                cb += c[2] * f;
                wsum += f;
                clear *= 1.0 - f;
            }
            *p = if wsum > 0.0 {
                let k = 255.0 / wsum;
                Rgba8Pixel {
                    r: (cr * k) as u8,
                    g: (cg * k) as u8,
                    b: (cb * k) as u8,
                    a: ((1.0 - clear) * 255.0) as u8,
                }
            } else {
                Rgba8Pixel {
                    r: 0,
                    g: 0,
                    b: 0,
                    a: 0,
                }
            };
        }
    }
}

/// True when running on battery power (unknown => false).
fn on_battery() -> bool {
    #[cfg(target_os = "windows")]
    {
        #[repr(C)]
        struct SystemPowerStatus {
            ac_line_status: u8,
            battery_flag: u8,
            battery_life_percent: u8,
            system_status_flag: u8,
            battery_life_time: u32,
            battery_full_life_time: u32,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetSystemPowerStatus(status: *mut SystemPowerStatus) -> i32;
        }
        let mut s = SystemPowerStatus {
            ac_line_status: 255,
            battery_flag: 0,
            battery_life_percent: 0,
            system_status_flag: 0,
            battery_life_time: 0,
            battery_full_life_time: 0,
        };
        // SAFETY: plain out-parameter struct with the documented layout.
        let ok = unsafe { GetSystemPowerStatus(&mut s) } != 0;
        ok && s.ac_line_status == 0
    }
    #[cfg(target_os = "linux")]
    {
        let Ok(dir) = std::fs::read_dir("/sys/class/power_supply") else {
            return false;
        };
        dir.flatten().any(|e| {
            let p = e.path();
            let read = |f: &str| std::fs::read_to_string(p.join(f)).unwrap_or_default();
            read("type").trim() == "Battery" && read("status").trim() == "Discharging"
        })
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        false
    }
}

fn rgb_to_hsl([r, g, b]: [f32; 3]) -> (f32, f32, f32) {
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let l = (mx + mn) / 2.0;
    let s = if d == 0.0 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs()).max(1e-3)
    };
    let h = if d == 0.0 {
        0.0
    } else if mx == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if mx == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [f32; 3] {
    let c = (1.0 - (2.0 * l - 1.0_f32).abs()) * s;
    let hh = h.rem_euclid(360.0);
    let x = c * (1.0 - ((hh / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (hh as u32) / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        (r + m).clamp(0.0, 1.0),
        (g + m).clamp(0.0, 1.0),
        (b + m).clamp(0.0, 1.0),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palette_stays_muted() {
        // a fully saturated red cover must not give neon blobs
        let (cols, _) = palette(Some([1.0, 0.0, 0.0]), false);
        for c in cols {
            let (_, s, _) = rgb_to_hsl(c);
            assert!(s <= 0.37, "too saturated: {c:?} s={s}");
        }
        let (night, _) = palette(Some([1.0, 0.0, 0.0]), true);
        assert!(
            night.iter().all(|c| c.iter().all(|v| *v < 0.6)),
            "{night:?}"
        );
    }

    #[test]
    fn render_fills_and_fades_out() {
        let (w, h) = (64, 36);
        let mut px = vec![
            Rgba8Pixel {
                r: 0,
                g: 0,
                b: 0,
                a: 0
            };
            w * h
        ];
        let blobs = [RenderBlob {
            x: 0.5,
            y: 0.5,
            r: 0.3,
            a: 0.8,
            color: [0.5, 0.4, 0.3],
        }];
        render(&mut px, w, h, &blobs);
        let centre = px[(h / 2) * w + w / 2];
        assert!(centre.a > 180 && centre.r > 120, "{centre:?}");
        assert_eq!(px[0].a, 0, "corner outside the blob stays transparent");
    }

    #[test]
    fn quality_params_are_bounded() {
        for q in [Quality::Low, Quality::Medium, Quality::High] {
            let (w, h, fps, n) = q.params();
            assert!(w * h * 4 <= 256 * 144 * 4);
            assert!((12..=30).contains(&fps));
            assert!(n <= BLOBS.len());
        }
        assert_eq!(Quality::parse("x"), Quality::Medium);
    }
}
