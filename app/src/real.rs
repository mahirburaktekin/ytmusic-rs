//! The real backend: YouTube Music API workers + the audio engine.

use std::{path::PathBuf, sync::Arc};

use crossbeam_channel::unbounded;

use crate::Backend;

/// Start the API worker threads and the audio thread.
pub fn spawn_real() -> Result<Backend, String> {
    let env_cookie = crate::config::cookie_from_env();
    let cfg = ytm_api::Config {
        language: std::env::var("YTM_LANG").unwrap_or_else(|_| "tr".into()),
        region: std::env::var("YTM_REGION").unwrap_or_else(|_| "TR".into()),
        cookie: crate::config::load_cookie(),
        yt_dlp_path: std::env::var_os("YTM_YT_DLP").map(PathBuf::from),
    };
    let mut api = match ytm_api::YtMusic::new(cfg.clone()) {
        Ok(api) => api,
        Err(e) if cfg.cookie.is_some() => {
            log::warn!("saved cookie is invalid ({e}); clearing cookie and starting signed out");
            if !env_cookie {
                crate::config::save_cookie(None);
            }
            ytm_api::YtMusic::new(ytm_api::Config { cookie: None, ..cfg }).map_err(|e| e.to_string())?
        }
        Err(e) => return Err(e.to_string()),
    };
    ytm_api::auth::sweep_stale_cookie_files(&std::env::temp_dir());
    if let Some(dir) = crate::config::dir() {
        let _ = std::fs::create_dir_all(&dir);
        ytm_api::auth::sweep_stale_cookie_files(&dir);
        api = api.with_stream_cache(dir.join("streams-v4.json")).with_auth_dir(dir.clone());
        if !env_cookie {
            // Rotated cookies go back into the OS credential store.
            api = api.with_cookie_sink(Arc::new(|header: &str| crate::config::save_cookie(Some(header))));
        }
    }
    let api = Arc::new(api);
    {
        let api = api.clone();
        let _ = std::thread::Builder::new()
            .name("ytm-prewarm".into())
            .spawn(move || {
                api.prewarm_streams();
                // Then stop idle warm yt_dlp workers now and then. A weak
                // handle, so this thread never keeps the API alive.
                let weak = Arc::downgrade(&api);
                drop(api);
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(30));
                    let Some(api) = weak.upgrade() else { break };
                    api.reap_idle_streams();
                }
            });
    }

    let (req_tx, req_rx) = unbounded();
    let (resp_tx, resp_rx) = unbounded();
    // 4 workers: a page, its metadata, the current stream and the next one
    // (each yt-dlp run takes seconds) never wait on each other.
    ytm_api::spawn_workers(api, 4, req_rx, resp_tx);

    let (player_tx, cmd_rx) = unbounded();
    let (evt_tx, player_rx) = unbounded();
    ytm_player::Player::spawn_with_channels(ytm_player::PlayerConfig::default(), cmd_rx, evt_tx)
        .map_err(|e| e.to_string())?;

    Ok(Backend { req_tx, resp_rx, player_tx, player_rx })
}
