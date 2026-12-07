//! Frameless window behaviour: drag, resize, minimize, maximize, close.

use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::ComponentHandle;

use crate::{App, AppWindow};

pub fn install(ui: &AppWindow) {
    let a = ui.global::<App>();
    a.set_maximized(ui.window().is_maximized());

    let w = ui.as_weak();
    ui.window().on_winit_window_event(move |win, event| {
        use winit::event::WindowEvent;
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

    a.on_win_close(|| {
        let _ = slint::quit_event_loop();
    });
}
