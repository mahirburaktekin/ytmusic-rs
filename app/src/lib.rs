//! ytmusic-rs desktop UI (Slint).
//!
//! The UI talks to the rest of the app only through channels of the shared
//! `ytm-core` types (see [`Backend`]), so the real InnerTube client and audio
//! engine can be plugged in without touching the UI.

mod backdrop;
mod config;
pub use config::init_log;
mod bridge;
mod controller;
mod convert;
pub mod mock;
pub mod real;
mod thumbs;
mod window;

use slint::ComponentHandle;
use ytm_core::{Envelope, PlayerCommand, PlayerEvent, Request, Response};

slint::include_modules!();

/// The channel boundary between the UI and the backend workers.
pub struct Backend {
    pub req_tx: crossbeam_channel::Sender<Envelope<Request>>,
    pub resp_rx: crossbeam_channel::Receiver<Envelope<Response>>,
    pub player_tx: crossbeam_channel::Sender<PlayerCommand>,
    pub player_rx: crossbeam_channel::Receiver<PlayerEvent>,
}

/// Create the window, wire the controller and run the event loop (blocks
/// until the window is closed). Sends `PlayerCommand::Shutdown` on exit.
pub fn run_ui(backend: Backend) -> Result<(), slint::PlatformError> {
    let Backend { req_tx, resp_rx, player_tx, player_rx } = backend;
    let ui = AppWindow::new()?;
    ui.set_backdrop(backdrop::render());
    window::install(&ui);
    thumbs::init(ui.window().scale_factor());
    controller::install(&ui, req_tx.clone(), player_tx.clone());
    bridge::spawn(resp_rx, player_rx);
    let result = ui.run();
    controller::save_session_now();
    let _ = req_tx.send(Envelope { id: 0, body: Request::CancelSignIn });
    let _ = player_tx.send(PlayerCommand::Shutdown);
    result
}
