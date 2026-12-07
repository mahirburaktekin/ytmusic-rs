// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use ytmusic_app::{init_log, mock, real, run_ui};

fn main() {
    init_log();
    // The software renderer uses ~50 MB instead of ~300 MB for the GL one
    // (driver overhead) and idles just as quietly. YTM_GPU=1 opts back in.
    if std::env::var_os("SLINT_BACKEND").is_none() && std::env::var_os("YTM_GPU").is_none() {
        std::env::set_var("SLINT_BACKEND", "winit-software");
    }
    // The real backend is the default; YTM_BACKEND=mock runs fully offline with fake data.
    let backend = if std::env::var("YTM_BACKEND").as_deref() == Ok("mock") {
        mock::spawn_mock()
    } else {
        match real::spawn_real() {
            Ok(b) => b,
            Err(e) => {
                log::error!("backend failed to start ({e}); falling back to mock backend");
                eprintln!("ytmusic-rs: backend failed to start ({e}); using the mock backend.");
                mock::spawn_mock()
            }
        }
    };
    if let Err(e) = run_ui(backend) {
        log::error!("UI error: {e}");
        eprintln!("ytmusic-rs: {e}");
        std::process::exit(1);
    }
}
