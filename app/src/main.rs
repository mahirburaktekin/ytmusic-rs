// Hide the console window on Windows release builds.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use ytmusic_app::{init_log, mock, real, run_ui};

fn main() {
    init_log();
    // Use GPU (femtovg / OpenGL) by default so the fullscreen music-reactive
    // backdrop, Liquid Glass surfaces, and scrolling run at native refresh
    // rate without CPU rasterization lag. Set YTM_CPU=1 (or SLINT_BACKEND)
    // to opt into the ultra-low-RAM software renderer.
    if std::env::var_os("SLINT_BACKEND").is_none() && std::env::var_os("YTM_CPU").is_some() {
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
