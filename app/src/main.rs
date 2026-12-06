// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use ytmusic_app::{mock, real, run_ui};

fn main() {
    // The real backend is the default; YTM_BACKEND=mock runs fully offline with fake data.
    let backend = if std::env::var("YTM_BACKEND").as_deref() == Ok("mock") {
        mock::spawn_mock()
    } else {
        match real::spawn_real() {
            Ok(b) => b,
            Err(e) => {
                eprintln!("ytmusic-rs: backend failed to start ({e}); using the mock backend.");
                mock::spawn_mock()
            }
        }
    };
    if let Err(e) = run_ui(backend) {
        eprintln!("ytmusic-rs: {e}");
        std::process::exit(1);
    }
}
