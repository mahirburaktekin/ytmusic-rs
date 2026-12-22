//! ytmusic-rs desktop UI (Slint).
//!
//! The UI talks to the rest of the app only through channels of the shared
//! `ytm-core` types (see [`Backend`]), so the real InnerTube client and audio
//! engine can be plugged in without touching the UI.

mod autostart;
mod backdrop;
mod config;
pub use config::init_log;
mod bridge;
mod controller;
mod convert;
mod discord;
mod download_mgr;
mod hotkeys;
mod i18n;
mod local;
mod lyrics_ext;
mod media_controls;
pub mod mock;
pub mod real;
mod remux;
mod scrobble;
mod secret_store;
mod sponsorblock;
mod spotify_import;
mod stats;
mod tags;
mod thumbs;
mod translate;
mod tray;
mod updater;
mod visualizer;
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
    window::apply_startup_maximized(&ui);
    thumbs::init(ui.window().scale_factor());
    visualizer::install(&ui);
    controller::install(&ui, req_tx.clone(), player_tx.clone());
    let ui_weak = ui.as_weak();
    let _tray = tray::TrayBridge::new(include_bytes!("../assets/icon.png"), move |action| {
        let w = ui_weak.clone();
        let _ = slint::invoke_from_event_loop(move || match action {
            tray::TrayAction::Show => {
                if let Some(ui) = w.upgrade() {
                    window::show_window(&ui);
                }
            }
            tray::TrayAction::PlayPause => controller::dispatch(|c| c.on_tray_play_pause()),
            tray::TrayAction::Next => controller::dispatch(|c| c.on_tray_next()),
            tray::TrayAction::Previous => controller::dispatch(|c| c.on_tray_previous()),
            tray::TrayAction::Quit => {
                controller::save_session_now();
                let _ = slint::quit_event_loop();
            }
        });
    });
    bridge::spawn(resp_rx, player_rx);
    let result = ui.run();
    controller::save_session_now();
    let _ = req_tx.send(Envelope { id: 0, body: Request::CancelSignIn });
    let _ = player_tx.send(PlayerCommand::Shutdown);
    result
}
