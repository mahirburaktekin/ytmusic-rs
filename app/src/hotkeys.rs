//! Global media hotkeys (Windows Win32 `RegisterHotKey` FFI; zero-warning no-op stub elsewhere).
//!
//! Registered global shortcuts on Windows:
//! - `Ctrl+Alt+Space` -> [`HotkeyAction::PlayPause`]
//! - `Ctrl+Alt+Right` -> [`HotkeyAction::Next`]
//! - `Ctrl+Alt+Left`  -> [`HotkeyAction::Previous`]
//! - `Ctrl+Alt+L`     -> [`HotkeyAction::ToggleLike`]

use std::sync::atomic::{AtomicBool, Ordering};

/// Playback action triggered by a global hotkey.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub enum HotkeyAction {
    PlayPause,
    Next,
    Previous,
    ToggleLike,
}

const ID_PLAY_PAUSE: i32 = 1;
const ID_NEXT: i32 = 2;
const ID_PREVIOUS: i32 = 3;
const ID_TOGGLE_LIKE: i32 = 4;

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn action_from_id(id: i32) -> Option<HotkeyAction> {
    match id {
        ID_PLAY_PAUSE => Some(HotkeyAction::PlayPause),
        ID_NEXT => Some(HotkeyAction::Next),
        ID_PREVIOUS => Some(HotkeyAction::Previous),
        ID_TOGGLE_LIKE => Some(HotkeyAction::ToggleLike),
        _ => None,
    }
}

/// Bridge managing OS-level global media hotkeys.
///
/// On Windows, runs a dedicated Win32 message-pump thread that registers and
/// unregisters hotkeys dynamically via `RegisterHotKey` / `UnregisterHotKey`.
/// On Linux and macOS, acts as a clean no-op stub with identical API.
pub struct HotkeyBridge {
    enabled: AtomicBool,
    #[cfg(target_os = "windows")]
    thread_id: u32,
    #[cfg(target_os = "windows")]
    thread: Option<std::thread::JoinHandle<()>>,
}

impl HotkeyBridge {
    /// Create a global hotkey listener. When `enabled` is `true`, hotkeys are
    /// registered immediately on Windows.
    pub fn new(enabled: bool, on_action: impl Fn(HotkeyAction) + Send + 'static) -> Self {
        #[cfg(target_os = "windows")]
        {
            let (ready_tx, ready_rx) = crossbeam_channel::bounded::<u32>(1);
            let spawned = std::thread::Builder::new()
                .name("ytm-hotkeys".into())
                .spawn(move || win32::message_pump(enabled, on_action, ready_tx));

            match spawned {
                Ok(handle) => {
                    let thread_id = ready_rx.recv().unwrap_or(0);
                    Self {
                        enabled: AtomicBool::new(enabled),
                        thread_id,
                        thread: Some(handle),
                    }
                }
                Err(e) => {
                    log::warn!("failed to spawn global hotkeys thread: {e}");
                    Self {
                        enabled: AtomicBool::new(false),
                        thread_id: 0,
                        thread: None,
                    }
                }
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = on_action;
            Self { enabled: AtomicBool::new(enabled) }
        }
    }

    /// Enable or disable global hotkeys at runtime.
    pub fn set_enabled(&self, on: bool) {
        self.enabled.store(on, Ordering::Relaxed);
        #[cfg(target_os = "windows")]
        if self.thread_id != 0 {
            win32::post_set_enabled(self.thread_id, on);
        }
    }

    /// Whether global hotkeys are currently requested to be enabled.
    #[allow(dead_code)]
    pub fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }
}

#[cfg(target_os = "windows")]
impl Drop for HotkeyBridge {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            win32::post_shutdown(self.thread_id);
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(target_os = "windows")]
mod win32 {
    use std::ffi::c_void;
    use std::ptr;

    use crossbeam_channel::Sender;

    use super::{action_from_id, HotkeyAction, ID_NEXT, ID_PLAY_PAUSE, ID_PREVIOUS, ID_TOGGLE_LIKE};

    const MOD_ALT: u32 = 0x0001;
    const MOD_CONTROL: u32 = 0x0002;
    const MOD_NOREPEAT: u32 = 0x4000;
    const CTRL_ALT: u32 = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;

    const VK_SPACE: u32 = 0x20;
    const VK_LEFT: u32 = 0x25;
    const VK_RIGHT: u32 = 0x27;
    const VK_L: u32 = 0x4C;

    const WM_HOTKEY: u32 = 0x0312;
    const WM_USER: u32 = 0x0400;
    const WM_APP: u32 = 0x8000;
    const WM_SET_ENABLED: u32 = WM_APP + 1;
    const WM_SHUTDOWN: u32 = WM_APP + 2;
    const PM_NOREMOVE: u32 = 0x0000;

    const BINDINGS: &[(i32, u32, u32, &str)] = &[
        (ID_PLAY_PAUSE, CTRL_ALT, VK_SPACE, "Ctrl+Alt+Space"),
        (ID_NEXT, CTRL_ALT, VK_RIGHT, "Ctrl+Alt+Right"),
        (ID_PREVIOUS, CTRL_ALT, VK_LEFT, "Ctrl+Alt+Left"),
        (ID_TOGGLE_LIKE, CTRL_ALT, VK_L, "Ctrl+Alt+L"),
    ];

    #[repr(C)]
    #[allow(dead_code)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct Msg {
        hwnd: *mut c_void,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
    }

    impl Msg {
        fn zeroed() -> Self {
            Self {
                hwnd: ptr::null_mut(),
                message: 0,
                wparam: 0,
                lparam: 0,
                time: 0,
                pt: Point { x: 0, y: 0 },
            }
        }
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterHotKey(hwnd: *mut c_void, id: i32, fs_modifiers: u32, vk: u32) -> i32;
        fn UnregisterHotKey(hwnd: *mut c_void, id: i32) -> i32;
        fn PeekMessageW(
            lp_msg: *mut Msg,
            hwnd: *mut c_void,
            msg_filter_min: u32,
            msg_filter_max: u32,
            remove_msg: u32,
        ) -> i32;
        fn GetMessageW(
            lp_msg: *mut Msg,
            hwnd: *mut c_void,
            msg_filter_min: u32,
            msg_filter_max: u32,
        ) -> i32;
        fn PostThreadMessageW(id_thread: u32, msg: u32, wparam: usize, lparam: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentThreadId() -> u32;
    }

    pub fn post_set_enabled(thread_id: u32, on: bool) {
        // SAFETY: `thread_id` belongs to our live message-pump thread whose queue
        // was initialized before `HotkeyBridge::new` returned.
        unsafe {
            let _ = PostThreadMessageW(thread_id, WM_SET_ENABLED, usize::from(on), 0);
        }
    }

    pub fn post_shutdown(thread_id: u32) {
        // SAFETY: `thread_id` belongs to our live message-pump thread.
        unsafe {
            let _ = PostThreadMessageW(thread_id, WM_SHUTDOWN, 0, 0);
        }
    }

    fn register_all(registered: &mut Vec<i32>) {
        if !registered.is_empty() {
            return;
        }
        for &(id, mods, vk, label) in BINDINGS {
            // SAFETY: NULL hwnd registers a thread-level hotkey delivered as WM_HOTKEY.
            let ok = unsafe { RegisterHotKey(ptr::null_mut(), id, mods, vk) };
            if ok != 0 {
                registered.push(id);
            } else {
                log::warn!("global hotkey registration failed for {label}");
            }
        }
    }

    fn unregister_all(registered: &mut Vec<i32>) {
        for id in registered.drain(..) {
            // SAFETY: `id` was registered on this thread with a NULL hwnd.
            unsafe {
                let _ = UnregisterHotKey(ptr::null_mut(), id);
            }
        }
    }

    pub fn message_pump(
        initial_enabled: bool,
        on_action: impl Fn(HotkeyAction) + Send + 'static,
        ready_tx: Sender<u32>,
    ) {
        let mut msg = Msg::zeroed();

        // Force creation of this thread's Win32 message queue before exposing our
        // thread ID so subsequent `PostThreadMessageW` calls never race.
        // SAFETY: Valid mutable pointer to `Msg`, NULL hwnd queries thread queue.
        unsafe {
            let _ = PeekMessageW(&mut msg, ptr::null_mut(), WM_USER, WM_USER, PM_NOREMOVE);
        }

        let mut registered: Vec<i32> = Vec::with_capacity(BINDINGS.len());
        let mut active = initial_enabled;
        if active {
            register_all(&mut registered);
        }

        // SAFETY: Pure query returning the current OS thread identifier.
        let tid = unsafe { GetCurrentThreadId() };
        let _ = ready_tx.send(tid);

        loop {
            // SAFETY: Valid mutable pointer to `Msg`; NULL hwnd reads thread messages.
            let status = unsafe { GetMessageW(&mut msg, ptr::null_mut(), 0, 0) };
            if status <= 0 {
                break;
            }
            match msg.message {
                WM_HOTKEY => {
                    if let Some(action) = action_from_id(msg.wparam as i32) {
                        on_action(action);
                    }
                }
                WM_SET_ENABLED => {
                    let want = msg.wparam != 0;
                    if want && !active {
                        register_all(&mut registered);
                        active = true;
                    } else if !want && active {
                        unregister_all(&mut registered);
                        active = false;
                    }
                }
                WM_SHUTDOWN => break,
                _ => {}
            }
        }

        unregister_all(&mut registered);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_id_mapping_covers_all_shortcuts() {
        assert_eq!(action_from_id(ID_PLAY_PAUSE), Some(HotkeyAction::PlayPause));
        assert_eq!(action_from_id(ID_NEXT), Some(HotkeyAction::Next));
        assert_eq!(action_from_id(ID_PREVIOUS), Some(HotkeyAction::Previous));
        assert_eq!(action_from_id(ID_TOGGLE_LIKE), Some(HotkeyAction::ToggleLike));
        assert_eq!(action_from_id(0), None);
        assert_eq!(action_from_id(99), None);
    }

    #[test]
    fn hotkey_bridge_lifecycle_and_toggle_do_not_panic() {
        {
            let bridge = HotkeyBridge::new(false, |_action| {});
            assert!(!bridge.is_enabled());
            bridge.set_enabled(true);
            assert!(bridge.is_enabled());
            bridge.set_enabled(false);
            assert!(!bridge.is_enabled());
        }

        {
            let enabled_bridge = HotkeyBridge::new(true, |_action| {});
            assert!(enabled_bridge.is_enabled());
        }
    }
}
