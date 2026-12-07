//! OS media controls integration (Windows SMTC via `souvlaki`, no-op stub elsewhere).

use std::ffi::c_void;
use std::time::Duration;

/// Playback command triggered by OS media controls (media keys, SMTC overlay).
#[derive(Clone, Debug)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub enum MediaAction {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
    SeekTo(Duration),
}

/// Track metadata pushed to the OS media session.
#[derive(Clone, Debug, Default)]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub struct TrackMeta {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub cover_url: Option<String>,
    pub duration: Option<Duration>,
}

/// Bridge to the OS media controls (Windows SMTC on Windows, no-op stub on other platforms).
pub struct MediaBridge {
    #[cfg(target_os = "windows")]
    controls: Option<souvlaki::MediaControls>,
}

impl MediaBridge {
    /// Create and attach an OS media controls session.
    ///
    /// On Windows, `hwnd` should be the main window handle (`HWND`). Errors are
    /// logged and ignored so the application continues gracefully if SMTC is unavailable.
    pub fn new(
        hwnd: Option<*mut c_void>,
        on_action: impl Fn(MediaAction) + Send + 'static,
    ) -> Self {
        #[cfg(target_os = "windows")]
        {
            let Some(h) = hwnd else {
                return Self { controls: None };
            };
            let config = souvlaki::PlatformConfig {
                dbus_name: "ytmusic_rs",
                display_name: "ytmusic-rs",
                hwnd: Some(h),
            };
            let mut controls = match souvlaki::MediaControls::new(config) {
                Ok(c) => c,
                Err(e) => {
                    log::warn!("SMTC init failed: {e:?}");
                    return Self { controls: None };
                }
            };
            if let Err(e) = controls.attach(move |event| {
                let action = match event {
                    souvlaki::MediaControlEvent::Play => Some(MediaAction::Play),
                    souvlaki::MediaControlEvent::Pause => Some(MediaAction::Pause),
                    souvlaki::MediaControlEvent::Toggle => Some(MediaAction::Toggle),
                    souvlaki::MediaControlEvent::Next => Some(MediaAction::Next),
                    souvlaki::MediaControlEvent::Previous => Some(MediaAction::Previous),
                    souvlaki::MediaControlEvent::Stop => Some(MediaAction::Stop),
                    souvlaki::MediaControlEvent::SetPosition(souvlaki::MediaPosition(pos)) => {
                        Some(MediaAction::SeekTo(pos))
                    }
                    _ => None,
                };
                if let Some(action) = action {
                    on_action(action);
                }
            }) {
                log::warn!("SMTC attach failed: {e:?}");
            }
            Self {
                controls: Some(controls),
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (hwnd, on_action);
            Self {}
        }
    }

    /// Update the track metadata displayed in the OS media overlay.
    pub fn set_metadata(&mut self, meta: &TrackMeta) {
        #[cfg(target_os = "windows")]
        {
            let Some(controls) = self.controls.as_mut() else {
                return;
            };
            let metadata = souvlaki::MediaMetadata {
                title: (!meta.title.is_empty()).then_some(meta.title.as_str()),
                artist: (!meta.artist.is_empty()).then_some(meta.artist.as_str()),
                album: meta.album.as_deref().filter(|s| !s.is_empty()),
                cover_url: meta.cover_url.as_deref().filter(|s| !s.is_empty()),
                duration: meta.duration,
            };
            if let Err(e) = controls.set_metadata(metadata) {
                log::warn!("SMTC set_metadata failed: {e:?}");
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = meta;
        }
    }

    /// Update the playback state and optional position in the OS media overlay.
    pub fn set_playback(&mut self, playing: bool, stopped: bool, position: Option<Duration>) {
        #[cfg(target_os = "windows")]
        {
            let Some(controls) = self.controls.as_mut() else {
                return;
            };
            let progress = position.map(souvlaki::MediaPosition);
            let playback = if stopped {
                souvlaki::MediaPlayback::Stopped
            } else if playing {
                souvlaki::MediaPlayback::Playing { progress }
            } else {
                souvlaki::MediaPlayback::Paused { progress }
            };
            if let Err(e) = controls.set_playback(playback) {
                log::warn!("SMTC set_playback failed: {e:?}");
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (playing, stopped, position);
        }
    }
}
