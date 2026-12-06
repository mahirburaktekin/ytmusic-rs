//! Frameless window behaviour: drag, resize, minimize, maximize, close.

use slint::winit_030::{winit, WinitWindowAccessor};
use slint::ComponentHandle;

use crate::{App, AppWindow};

pub fn install(ui: &AppWindow) {
    let a = ui.global::<App>();

    let w = ui.as_weak();
    // drag_window() hands the mouse to the OS move loop, which eats the
    // second click, so Slint never sees a double click on the title bar:
    // detect it here from two quick presses instead.
    let last_down = std::cell::Cell::new(None::<std::time::Instant>);
    a.on_win_drag(move || {
        if let Some(ui) = w.upgrade() {
            let now = std::time::Instant::now();
            if last_down
                .replace(Some(now))
                .is_some_and(|t| now.duration_since(t) < std::time::Duration::from_millis(450))
            {
                last_down.set(None);
                let max = !ui.window().is_maximized();
                ui.window().set_maximized(max);
                ui.global::<App>().set_maximized(max);
                return;
            }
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
        }
    });

    let w = ui.as_weak();
    a.on_win_maximize(move || {
        if let Some(ui) = w.upgrade() {
            let max = !ui.window().is_maximized();
            ui.window().set_maximized(max);
            ui.global::<App>().set_maximized(max);
        }
    });

    a.on_win_close(|| {
        let _ = slint::quit_event_loop();
    });
}
