//! System tray icon integration (Windows via `tray-icon`, no-op stub elsewhere).

#[cfg(target_os = "windows")]
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
#[cfg(target_os = "windows")]
use std::thread::{self, JoinHandle};
#[cfg(target_os = "windows")]
use std::time::Duration;

/// Action triggered from the system tray icon or its context menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub enum TrayAction {
    Show,
    PlayPause,
    Next,
    Previous,
    Quit,
}

/// Bridge to the OS system tray (Windows `tray-icon` on Windows, no-op stub elsewhere).
pub struct TrayBridge {
    #[cfg(target_os = "windows")]
    _tray: Option<tray_icon::TrayIcon>,
    #[cfg(target_os = "windows")]
    stop: Arc<AtomicBool>,
    #[cfg(target_os = "windows")]
    listener: Option<JoinHandle<()>>,
}

impl TrayBridge {
    /// Create a system tray icon from PNG bytes and start listening for user actions.
    ///
    /// On Windows, errors during icon decoding or tray creation are logged and
    /// ignored so the application continues without a tray icon.
    pub fn new(icon_png: &[u8], on_action: impl Fn(TrayAction) + Send + 'static) -> Self {
        #[cfg(target_os = "windows")]
        {
            use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
            use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

            let empty = || Self {
                _tray: None,
                stop: Arc::new(AtomicBool::new(true)),
                listener: None,
            };

            let rgba_img = match image::load_from_memory(icon_png) {
                Ok(img) => img.to_rgba8(),
                Err(e) => {
                    log::warn!("Tray icon PNG decode failed: {e}");
                    return empty();
                }
            };
            let (width, height) = rgba_img.dimensions();
            let icon = match Icon::from_rgba(rgba_img.into_raw(), width, height) {
                Ok(icon) => icon,
                Err(e) => {
                    log::warn!("Tray icon creation failed: {e}");
                    return empty();
                }
            };

            let menu = Menu::new();
            let item_show = MenuItem::new("Göster", true, None);
            let item_play_pause = MenuItem::new("Oynat / Duraklat", true, None);
            let item_next = MenuItem::new("Sonraki", true, None);
            let item_prev = MenuItem::new("Önceki", true, None);
            let separator = PredefinedMenuItem::separator();
            let item_quit = MenuItem::new("Çıkış", true, None);

            let id_show = item_show.id().clone();
            let id_play_pause = item_play_pause.id().clone();
            let id_next = item_next.id().clone();
            let id_prev = item_prev.id().clone();
            let id_quit = item_quit.id().clone();

            if let Err(e) = menu.append_items(&[
                &item_show,
                &item_play_pause,
                &item_next,
                &item_prev,
                &separator,
                &item_quit,
            ]) {
                log::warn!("Tray menu build failed: {e}");
                return empty();
            }

            let tray = match TrayIconBuilder::new()
                .with_tooltip("ytmusic-rs")
                .with_icon(icon)
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .build()
            {
                Ok(t) => t,
                Err(e) => {
                    log::warn!("Tray icon build failed: {e}");
                    return empty();
                }
            };

            let stop = Arc::new(AtomicBool::new(false));
            let stop_flag = Arc::clone(&stop);
            let listener = thread::Builder::new()
                .name("tray-events".into())
                .spawn(move || {
                    let menu_rx = MenuEvent::receiver();
                    let tray_rx = TrayIconEvent::receiver();
                    while !stop_flag.load(Ordering::Relaxed) {
                        while let Ok(event) = menu_rx.try_recv() {
                            let id = event.id();
                            if *id == id_show {
                                on_action(TrayAction::Show);
                            } else if *id == id_play_pause {
                                on_action(TrayAction::PlayPause);
                            } else if *id == id_next {
                                on_action(TrayAction::Next);
                            } else if *id == id_prev {
                                on_action(TrayAction::Previous);
                            } else if *id == id_quit {
                                on_action(TrayAction::Quit);
                            }
                        }
                        while let Ok(event) = tray_rx.try_recv() {
                            if let TrayIconEvent::Click {
                                button: MouseButton::Left,
                                button_state: MouseButtonState::Up,
                                ..
                            } = event
                            {
                                on_action(TrayAction::Show);
                            }
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                })
                .ok();

            Self {
                _tray: Some(tray),
                stop,
                listener,
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (icon_png, on_action);
            Self {}
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for TrayBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.listener.take() {
            let _ = handle.join();
        }
    }
}
