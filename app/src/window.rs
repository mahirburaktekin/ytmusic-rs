//! Frameless window behaviour: drag, resize, minimize, maximize, close, and window icon.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::ComponentHandle;

use crate::{App, AppWindow};

const ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

fn load_app_icon() -> Option<winit::window::Icon> {
    let img = image::load_from_memory(ICON_PNG).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    winit::window::Icon::from_rgba(img.into_raw(), w, h).ok()
}

pub fn install(ui: &AppWindow) {
    let a = ui.global::<App>();
    a.set_maximized(ui.window().is_maximized());

    let app_icon = load_app_icon();
    let icon_applied = Arc::new(AtomicBool::new(false));
    if let Some(icon) = app_icon.clone() {
        if ui
            .window()
            .with_winit_window(|win: &winit::window::Window| {
                win.set_window_icon(Some(icon));
            })
            .is_some()
        {
            icon_applied.store(true, Ordering::Relaxed);
        }
    }

    let w = ui.as_weak();
    let icon_applied_ev = icon_applied.clone();
    ui.window().on_winit_window_event(move |win, event| {
        if !icon_applied_ev.load(Ordering::Relaxed) {
            if let Some(icon) = app_icon.clone() {
                if win
                    .with_winit_window(|winit_win| {
                        winit_win.set_window_icon(Some(icon));
                    })
                    .is_some()
                {
                    icon_applied_ev.store(true, Ordering::Relaxed);
                }
            }
        }
        use winit::event::WindowEvent;
        match event {
            WindowEvent::Occluded(hidden) => crate::visualizer::set_window_active(!*hidden),
            WindowEvent::Resized(size) => {
                let minimized = size.width == 0
                    || size.height == 0
                    || win.with_winit_window(|w| w.is_minimized()).flatten() == Some(true);
                crate::visualizer::set_window_active(!minimized);
            }
            WindowEvent::Focused(true) => crate::visualizer::set_window_active(true),
            _ => {}
        }
        if matches!(
            event,
            WindowEvent::Resized(_) | WindowEvent::Moved(_) | WindowEvent::Focused(_)
        ) && !win.is_minimized()
        {
            if let Some((minimized, max)) = win
                .with_winit_window(|winit_win| (winit_win.is_minimized(), winit_win.is_maximized()))
            {
                if minimized != Some(true) {
                    if let Some(ui) = w.upgrade() {
                        let app = ui.global::<App>();
                        if app.get_maximized() != max {
                            app.set_maximized(max);
                        }
                    }
                }
            }
        }
        EventResult::Propagate
    });

    let w = ui.as_weak();
    a.on_win_drag(move || {
        if let Some(ui) = w.upgrade() {
            ui.window().with_winit_window(|win: &winit::window::Window| {
                let _ = win.drag_window();
            });
        }
    });

    let w = ui.as_weak();
    a.on_win_resize(move |dir| {
        use winit::window::ResizeDirection as D;
        let d = match dir {
            0 => D::North,
            1 => D::South,
            2 => D::West,
            3 => D::East,
            4 => D::NorthWest,
            5 => D::NorthEast,
            6 => D::SouthWest,
            _ => D::SouthEast,
        };
        if let Some(ui) = w.upgrade() {
            ui.window().with_winit_window(|win: &winit::window::Window| {
                let _ = win.drag_resize_window(d);
            });
        }
    });

    let w = ui.as_weak();
    a.on_win_minimize(move || {
        if let Some(ui) = w.upgrade() {
            ui.window().set_minimized(true);
            crate::visualizer::set_window_active(false);
        }
    });

    let w = ui.as_weak();
    a.on_win_maximize(move || {
        if let Some(ui) = w.upgrade() {
            let max = !ui.window().is_maximized();
            log::info!("maximize -> {max}");
            ui.window().set_maximized(max);
            ui.global::<App>().set_maximized(max);
        }
    });

    let w = ui.as_weak();
    a.on_win_close(move || {
        if let Some(ui) = w.upgrade() {
            if ui.global::<App>().get_minimize_to_tray() {
                #[cfg(target_os = "windows")]
                {
                    ui.window().with_winit_window(|win: &winit::window::Window| {
                        win.set_visible(false);
                    });
                    crate::visualizer::set_window_active(false);
                }
                #[cfg(not(target_os = "windows"))]
                {
                    ui.window().set_minimized(true);
                }
                return;
            }
        }
        let _ = slint::quit_event_loop();
    });
}

/// Open the window maximized on launch when the "Açılışta tam ekran" setting
/// is on (default). Uses the same maximize state as the title-bar button and
/// double click, so both still toggle back to a normal window.
pub fn apply_startup_maximized(ui: &AppWindow) {
    if !crate::config::load_prefs().start_maximized {
        return;
    }
    // Before the native window exists this becomes a creation attribute.
    ui.window().set_maximized(true);
    ui.global::<App>().set_maximized(true);
    // Re-apply once the event loop runs, in case the platform ignored it
    // while the window was not shown yet.
    let w = ui.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(0), move || {
        if let Some(ui) = w.upgrade() {
            if !ui.window().is_maximized() {
                ui.window().set_maximized(true);
            }
            ui.global::<App>().set_maximized(ui.window().is_maximized());
        }
    });
}

/// Extract the native Win32 `HWND` on Windows (returns `None` on other platforms).
pub fn window_hwnd(ui: &AppWindow) -> Option<*mut std::ffi::c_void> {
    #[cfg(target_os = "windows")]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        ui.window()
            .with_winit_window(|win: &winit::window::Window| {
                win.window_handle().ok().and_then(|h| match h.as_raw() {
                    RawWindowHandle::Win32(handle) => Some(handle.hwnd.get() as *mut std::ffi::c_void),
                    _ => None,
                })
            })
            .flatten()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = ui;
        None
    }
}

/// Restore and focus the main window (e.g. from the system tray).
pub fn show_window(ui: &AppWindow) {
    ui.window().set_minimized(false);
    ui.window().with_winit_window(|win: &winit::window::Window| {
        win.set_visible(true);
        win.set_minimized(false);
        win.focus_window();
    });
    crate::visualizer::set_window_active(true);
}

thread_local! {
    /// Saved `(was_maximized, logical_width, logical_height)` before entering mini mode.
    static PREV_WINDOW_STATE: std::cell::RefCell<Option<(bool, f64, f64)>> =
        const { std::cell::RefCell::new(None) };
}

/// Toggle compact Apple Liquid Glass mini-player window mode (`396×96`, min `340×88`),
/// saving and restoring the previous logical window size and maximized state.
pub fn set_mini_mode(ui: &AppWindow, on: bool) {
    let app = ui.global::<App>();
    if app.get_mini_mode() == on {
        return;
    }
    if on {
        let saved = ui
            .window()
            .with_winit_window(|win: &winit::window::Window| {
                let was_max = win.is_maximized();
                let sf = win.scale_factor().max(0.5);
                let sz = win.inner_size().to_logical::<f64>(sf);
                let (w, h) = if !was_max && sz.width >= 600.0 && sz.height >= 400.0 {
                    (sz.width, sz.height)
                } else {
                    (1280.0, 780.0)
                };
                (was_max, w, h)
            })
            .unwrap_or((ui.window().is_maximized(), 1280.0, 780.0));
        PREV_WINDOW_STATE.with(|cell| *cell.borrow_mut() = Some(saved));

        app.set_mini_mode(true);
        ui.window().set_maximized(false);
        app.set_maximized(false);
        ui.window().with_winit_window(|win: &winit::window::Window| {
            win.set_maximized(false);
            win.set_min_inner_size(Some(winit::dpi::LogicalSize::new(340.0_f64, 88.0_f64)));
            let _ = win.request_inner_size(winit::dpi::LogicalSize::new(396.0_f64, 96.0_f64));
        });
    } else {
        let (was_max, prev_w, prev_h) = PREV_WINDOW_STATE
            .with(|cell| cell.borrow_mut().take())
            .unwrap_or((false, 1280.0, 780.0));
        let restore_w = prev_w.max(960.0);
        let restore_h = prev_h.max(600.0);

        app.set_mini_mode(false);
        ui.window().with_winit_window(|win: &winit::window::Window| {
            win.set_min_inner_size(Some(winit::dpi::LogicalSize::new(960.0_f64, 600.0_f64)));
            let _ = win.request_inner_size(winit::dpi::LogicalSize::new(restore_w, restore_h));
            if was_max {
                win.set_maximized(true);
            }
        });
        if was_max {
            ui.window().set_maximized(true);
            app.set_maximized(true);
        }
    }
}

/// Pin or unpin the window above other desktop windows.
pub fn set_always_on_top(ui: &AppWindow, on: bool) {
    let level = if on {
        winit::window::WindowLevel::AlwaysOnTop
    } else {
        winit::window::WindowLevel::Normal
    };
    ui.window().with_winit_window(|win: &winit::window::Window| {
        win.set_window_level(level);
    });
    ui.global::<App>().set_always_on_top(on);
}


