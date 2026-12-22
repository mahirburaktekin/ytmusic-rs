//! Audio engine of ytmusic-rs.
//!
//! One audio thread runs the command loop ([`engine`]); per track there is a
//! decoder thread (symphonia -> bounded PCM queue) and, for http(s) urls, a
//! downloader thread that fills a sparse in-memory buffer with Range requests
//! (one range for small known files, chunked otherwise). Output goes through
//! rodio's mixer (cpal). No async runtime.
//!
//! ```no_run
//! use ytm_core::PlayerCommand;
//! let (player, events) = ytm_player::Player::spawn(Default::default()).unwrap();
//! player.send(PlayerCommand::Load {
//!     url: "/tmp/song.flac".into(),
//!     content_length: None,
//!     autoplay: true,
//!     user_agent: None,
//!     loudness_db: None,
//!     load_id: 1,
//! });
//! for ev in events.iter() { println!("{ev:?}"); }
//! ```

pub mod buffer;
pub mod decoder;
pub mod download;
mod engine;
pub mod eq;
pub mod fx;
pub mod levels;
pub mod output;
pub mod waveform;

#[cfg(test)]
mod test_util;

use std::path::PathBuf;
use std::thread;

use crossbeam_channel::{unbounded, Receiver, Sender};
pub use ytm_core::{PlaybackState, PlayerCommand, PlayerEvent};

pub use output::{AudioOut, NullOut, OutputFactory, RodioOut};

#[derive(Clone, Debug)]
pub struct PlayerConfig {
    /// Reserved for an on-disk cache of downloaded tracks (not used yet).
    pub cache_dir: Option<PathBuf>,
    /// Background-downloaded tracks kept in memory (oldest evicted first).
    pub max_preloaded: usize,
    /// User-Agent for media requests.
    pub user_agent: String,
}

impl Default for PlayerConfig {
    fn default() -> Self {
        Self {
            cache_dir: None,
            max_preloaded: 5,
            user_agent: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) \
                         Chrome/131.0.0.0 Safari/537.36"
                .into(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PlayerError {
    #[error("failed to start the audio thread: {0}")]
    Thread(#[from] std::io::Error),
}

/// Cheap, cloneable command sender for the audio thread.
#[derive(Clone, Debug)]
pub struct PlayerHandle {
    tx: Sender<PlayerCommand>,
}

impl PlayerHandle {
    /// Never blocks. Commands sent after shutdown are ignored.
    pub fn send(&self, cmd: PlayerCommand) {
        let _ = self.tx.send(cmd);
    }
}

pub struct Player;

impl Player {
    /// Start the audio thread with the default (rodio/cpal) output. Events
    /// arrive on the returned receiver. The audio device is opened lazily on
    /// the first playback; if there is none, a `PlayerEvent::Error` is sent
    /// and the thread keeps serving commands.
    pub fn spawn(cfg: PlayerConfig) -> Result<(PlayerHandle, Receiver<PlayerEvent>), PlayerError> {
        Self::spawn_with_output(cfg, output::rodio_factory())
    }

    /// Like [`Player::spawn`] with a custom output (e.g. [`NullOut`]).
    pub fn spawn_with_output(
        cfg: PlayerConfig,
        output: OutputFactory,
    ) -> Result<(PlayerHandle, Receiver<PlayerEvent>), PlayerError> {
        let (cmd_tx, cmd_rx) = unbounded();
        let (evt_tx, evt_rx) = unbounded();
        Self::spawn_engine(cfg, cmd_rx, evt_tx, output)?;
        Ok((PlayerHandle { tx: cmd_tx }, evt_rx))
    }

    /// Run the audio thread on channels owned by the caller. The thread
    /// exits on `PlayerCommand::Shutdown` or when every command sender is
    /// dropped.
    pub fn spawn_with_channels(
        cfg: PlayerConfig,
        cmd_rx: Receiver<PlayerCommand>,
        evt_tx: Sender<PlayerEvent>,
    ) -> Result<thread::JoinHandle<()>, PlayerError> {
        Self::spawn_engine(cfg, cmd_rx, evt_tx, output::rodio_factory())
    }

    /// Fully explicit variant: caller-owned channels and output.
    pub fn spawn_engine(
        cfg: PlayerConfig,
        cmd_rx: Receiver<PlayerCommand>,
        evt_tx: Sender<PlayerEvent>,
        output: OutputFactory,
    ) -> Result<thread::JoinHandle<()>, PlayerError> {
        Ok(thread::Builder::new()
            .name("ytm-audio".into())
            .spawn(move || engine::Engine::new(&cfg, evt_tx, output).run(cmd_rx))?)
    }
}
