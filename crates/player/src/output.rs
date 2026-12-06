//! Audio output abstraction: rodio/cpal for real playback, a null output
//! for tests and headless use.
//!
//! Pause, volume and position live in [`PcmSource`] itself, so an output
//! only has to pull samples from it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::decoder::PcmSource;

pub trait AudioOut {
    /// Play `src` (replacing any previous source). Opens the device if
    /// needed.
    fn attach(&mut self, src: PcmSource) -> Result<(), String>;
    /// Stop pulling from the current source.
    fn detach(&mut self);
    /// Nothing will play for a while: close the device so the OS audio
    /// callback stops waking the CPU. The next `attach` reopens it.
    fn release(&mut self) {
        self.detach();
    }
}

/// Creates the output on the audio thread (cpal streams are not `Send` on
/// every platform).
pub type OutputFactory = Box<dyn FnMut() -> Result<Box<dyn AudioOut>, String> + Send>;

pub fn rodio_factory() -> OutputFactory {
    Box::new(|| Ok(Box::new(RodioOut::default()) as Box<dyn AudioOut>))
}

/// Output through rodio's mixer on the default cpal device.
#[derive(Default)]
pub struct RodioOut {
    sink: Option<rodio::MixerDeviceSink>,
    alive: Option<Arc<AtomicBool>>,
}

impl AudioOut for RodioOut {
    fn attach(&mut self, src: PcmSource) -> Result<(), String> {
        self.detach();
        if self.sink.is_none() {
            let mut sink = rodio::DeviceSinkBuilder::open_default_sink()
                .map_err(|e| format!("audio output unavailable: {e}"))?;
            sink.log_on_drop(false);
            self.sink = Some(sink);
        }
        self.alive = Some(src.alive_flag());
        if let Some(s) = &self.sink {
            s.mixer().add(src);
        }
        Ok(())
    }

    fn detach(&mut self) {
        if let Some(a) = self.alive.take() {
            a.store(false, Ordering::Relaxed);
        }
    }

    fn release(&mut self) {
        self.detach();
        self.sink = None;
    }
}

/// Discards audio, pulling it at `speed` x real time on its own thread.
/// `speed = 0.0` pulls as fast as the decoder delivers.
pub struct NullOut {
    speed: f32,
    alive: Option<Arc<AtomicBool>>,
}

impl NullOut {
    pub fn new(speed: f32) -> Self {
        Self { speed, alive: None }
    }

    pub fn factory(speed: f32) -> OutputFactory {
        Box::new(move || Ok(Box::new(NullOut::new(speed)) as Box<dyn AudioOut>))
    }
}

impl AudioOut for NullOut {
    fn attach(&mut self, mut src: PcmSource) -> Result<(), String> {
        self.detach();
        let alive = src.alive_flag();
        self.alive = Some(alive.clone());
        let speed = self.speed;
        thread::Builder::new()
            .name("ytm-null-out".into())
            .spawn(move || {
                let frames = 1024usize;
                let mut buf = vec![0f32; frames * src.channel_count() as usize];
                let period = Duration::from_secs_f64(frames as f64 / src.sample_rate_hz() as f64);
                while alive.load(Ordering::Relaxed) {
                    if src.is_paused() {
                        thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    if src.fill(&mut buf) < buf.len() {
                        break;
                    }
                    if speed > 0.0 {
                        thread::sleep(period.div_f32(speed));
                    } else {
                        thread::sleep(Duration::from_micros(50));
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    fn detach(&mut self) {
        if let Some(a) = self.alive.take() {
            a.store(false, Ordering::Relaxed);
        }
    }
}
