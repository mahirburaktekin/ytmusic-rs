//! The real backend: YouTube Music API workers + the audio engine.

use std::{path::PathBuf, sync::Arc};

use crossbeam_channel::unbounded;

use crate::Backend;

/// Optional raw `Cookie` header of a signed-in music.youtube.com session.
/// Read from `YTM_COOKIE`, else from `<config dir>/ytmusic-rs/cookie.txt`.
fn load_cookie() -> Option<String> {
    if let Ok(c) = std::env::var("YTM_COOKIE") {
        return Some(c.trim().to_owned()).filter(|c| !c.is_empty());
    }
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(PathBuf::from))
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    let text = std::fs::read_to_string(dir.join("ytmusic-rs").join("cookie.txt")).ok()?;
    Some(text.trim().to_owned()).filter(|c| !c.is_empty())
}

/// Start the API worker threads and the audio thread.
pub fn spawn_real() -> Result<Backend, String> {
    let cfg = ytm_api::Config {
        language: std::env::var("YTM_LANG").unwrap_or_else(|_| "tr".into()),
        region: std::env::var("YTM_REGION").unwrap_or_else(|_| "TR".into()),
        cookie: load_cookie(),
        yt_dlp_path: std::env::var_os("YTM_YT_DLP").map(PathBuf::from),
    };
    let api = Arc::new(ytm_api::YtMusic::new(cfg).map_err(|e| e.to_string())?);

    let (req_tx, req_rx) = unbounded();
    let (resp_tx, resp_rx) = unbounded();
    // 3 workers: enough to load a page, its thumbnails' metadata and a stream in parallel.
    ytm_api::spawn_workers(api, 3, req_rx, resp_tx);

    let (player_tx, cmd_rx) = unbounded();
    let (evt_tx, player_rx) = unbounded();
    ytm_player::Player::spawn_with_channels(ytm_player::PlayerConfig::default(), cmd_rx, evt_tx)
        .map_err(|e| e.to_string())?;

    Ok(Backend { req_tx, resp_rx, player_tx, player_rx })
}
