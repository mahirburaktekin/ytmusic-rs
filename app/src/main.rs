// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use ytmusic_app::{mock, run_ui};

fn main() {
    let backend = match std::env::var("YTM_BACKEND").as_deref() {
        Ok("real") => {
            eprintln!("ytmusic-rs: the real backend (ytm-api / ytm-player) is not wired in yet; using the mock backend.");
            mock::spawn_mock()
        }
        _ => mock::spawn_mock(),
    };
    if let Err(e) = run_ui(backend) {
        eprintln!("ytmusic-rs: {e}");
        std::process::exit(1);
    }
}
