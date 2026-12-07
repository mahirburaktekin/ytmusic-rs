//! Offline downloads: starting downloads at the best quality, the index of
//! downloaded files (video id -> file) used to play from disk, the
//! "İndirilenler" page, the download folder setting and the offline fallback.

use std::collections::HashMap;
use std::path::PathBuf;

use ytm_core::{Request, StreamInfo, Track};

use super::{dispatch, Controller, Pending, Route, V_INFO, V_LIST};

impl Controller {
    /// Current downloads directory (custom setting or `Music/ytmusic-rs`).
    pub(super) fn downloads_dir(&self) -> Option<PathBuf> {
        crate::local::downloads_dir(self.prefs.local_dir.as_deref())
    }

    /// Show the download folder in Settings.
    pub(super) fn sync_download_dir_ui(&self) {
        let text = self
            .downloads_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        let custom = self
            .prefs
            .local_dir
            .as_deref()
            .is_some_and(|d| !d.trim().is_empty());
        self.with_app(|a| {
            a.set_download_dir(text.into());
            a.set_download_dir_custom(custom);
        });
    }

    /// Rescan the downloads folder in the background and refresh the index
    /// (and the page, when it is open).
    pub(super) fn rescan_downloads(&mut self) {
        let dir = self.prefs.local_dir.clone();
        let _ = std::thread::Builder::new()
            .name("ytm-scan".into())
            .spawn(move || {
                let found = crate::local::scan_downloads(dir.as_deref());
                let _ = slint::invoke_from_event_loop(move || {
                    dispatch(move |c| c.apply_downloads_scan(found));
                });
            });
    }

    fn apply_downloads_scan(&mut self, found: Vec<crate::local::Downloaded>) {
        self.offline = found
            .iter()
            .filter(|d| !d.track.video_id.starts_with("file://"))
            .map(|d| (d.track.video_id.clone(), d.path.clone()))
            .collect::<HashMap<_, _>>();
        self.downloads_scanned = true;
        if matches!(self.route, Route::Downloads) {
            self.render_downloads(found.into_iter().map(|d| d.track).collect());
        }
    }

    /// `Route::Downloads`: show what is on disk (scan runs off the UI thread).
    pub(super) fn show_downloads(&mut self) {
        self.set_label("İndirilenler");
        self.with_app(|a| {
            a.set_list_title("İndirilenler".into());
            a.set_loading(true);
        });
        self.rescan_downloads();
    }

    fn render_downloads(&mut self, tracks: Vec<Track>) {
        self.with_app(|a| a.set_loading(false));
        let dir = self
            .downloads_dir()
            .map(|d| d.display().to_string())
            .unwrap_or_default();
        if tracks.is_empty() {
            self.with_app(|a| {
                a.set_list_title("İndirilenler".into());
                a.set_empty_text(
                    format!(
                        "Henüz indirilen şarkı yok.\nBir şarkının ⋮ menüsünden \"İndir\"i seç; internet yokken buradan çalabilirsin.\n\nİndirme klasörü: {dir}\n(Ayarlar > Oynatma'dan değiştirebilirsin)"
                    )
                    .into(),
                );
                a.set_empty_cta(false);
                a.set_view(V_INFO);
            });
            return;
        }
        self.clear_page("");
        let n = tracks.len();
        let m = self.track_model(super::S_PAGE_TRACKS, &tracks);
        self.page.tracks = tracks;
        self.with_app(|a| {
            a.set_list_title("İndirilenler".into());
            a.set_list_subtitle(format!("{n} şarkı · {dir}").into());
            a.set_page_tracks(m);
            a.set_view(V_LIST);
        });
    }

    /// Downloaded copy of `video_id`, if the file is still there.
    pub(super) fn offline_file(&self, video_id: &str) -> Option<String> {
        let p = self.offline.get(video_id)?;
        p.is_file().then(|| format!("file://{}", p.display()))
    }

    pub(super) fn start_download(&mut self, t: Track) {
        if t.video_id.starts_with("file://") {
            return;
        }
        if self.offline_file(&t.video_id).is_some() {
            self.toast("Bu şarkı zaten indirildi");
            return;
        }
        if !self.downloads_inflight.insert(t.video_id.clone()) {
            self.toast("Bu şarkı zaten indiriliyor");
            return;
        }
        self.toast("İndirme hazırlanıyor (en yüksek kalite)…");
        let id = t.video_id.clone();
        self.send(
            Request::DownloadStream { video_id: id },
            Pending::Download(t),
        );
    }

    pub(super) fn on_download_stream_error(&mut self, t: Track, message: &str) {
        self.downloads_inflight.remove(&t.video_id);
        self.toast(&format!(
            "İndirme başarısız: {}",
            super::friendly_error(message)
        ));
    }

    pub(super) fn kick_off_download(&mut self, t: Track, info: StreamInfo) {
        let Some(dest_dir) = self.downloads_dir() else {
            self.downloads_inflight.remove(&t.video_id);
            self.toast("İndirme klasörü bulunamadı");
            return;
        };
        let kbps = info.bitrate / 1000;
        self.toast(&if kbps > 0 {
            format!("İndiriliyor… ({kbps} kbps)")
        } else {
            "İndiriliyor…".to_string()
        });
        let video_id = t.video_id.clone();
        let job = crate::download_mgr::DownloadJob {
            track: t,
            url: info.url,
            user_agent: info.user_agent,
            content_length: info.content_length,
            dest_dir,
        };
        crate::download_mgr::download_track(job, move |res| {
            let _ = slint::invoke_from_event_loop(move || {
                dispatch(move |c| {
                    c.downloads_inflight.remove(&video_id);
                    match res {
                        Ok(path) => {
                            let name = path
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| path.display().to_string());
                            c.offline.insert(video_id, path);
                            c.toast(&format!("İndirildi: {name}"));
                            if matches!(c.route, Route::Downloads) {
                                c.show_route();
                            }
                        }
                        Err(e) => c.toast(&format!("İndirme başarısız: {e}")),
                    }
                });
            });
        });
    }

    /// Delete a downloaded file (menu "İndirilenlerden sil").
    pub(super) fn delete_download(&mut self, video_id: String) {
        let Some(path) = self.offline.get(&video_id).cloned() else {
            return;
        };
        if self.current_id() == Some(video_id.as_str()) {
            self.toast("Çalan şarkı silinemez");
            return;
        }
        match std::fs::remove_file(&path) {
            Ok(()) => {
                self.offline.remove(&video_id);
                self.toast("İndirilenlerden silindi");
                if matches!(self.route, Route::Downloads) {
                    self.show_route();
                }
            }
            Err(e) => self.toast(&format!("Silinemedi: {e}")),
        }
    }

    /// Settings: pick another download folder (native dialog off the UI thread).
    pub(super) fn pick_download_dir(&mut self) {
        let start = self.downloads_dir();
        let _ = std::thread::Builder::new()
            .name("ytm-pick".into())
            .spawn(move || {
                let picked = pick_folder(start);
                let _ = slint::invoke_from_event_loop(move || {
                    dispatch(move |c| match picked {
                        Ok(Some(dir)) => c.set_download_dir(Some(dir.display().to_string())),
                        Ok(None) => {}
                        Err(e) => c.toast(&e),
                    });
                });
            });
    }

    /// Settings: `None` resets to the default `Music/ytmusic-rs`.
    pub(super) fn set_download_dir(&mut self, dir: Option<String>) {
        self.prefs.local_dir = dir.filter(|d| !d.trim().is_empty());
        self.save_prefs();
        self.sync_download_dir_ui();
        if let Some(d) = self.downloads_dir() {
            self.toast(&format!("İndirme klasörü: {}", d.display()));
        }
        self.offline.clear();
        self.rescan_downloads();
        if matches!(self.route, Route::Downloads | Route::Local) {
            self.show_route();
        }
    }

    pub(super) fn open_download_dir(&mut self) {
        let Some(dir) = self.downloads_dir() else {
            return;
        };
        let _ = std::fs::create_dir_all(&dir);
        if !super::menu::open_external_url(&dir.display().to_string()) {
            self.toast("Klasör açılamadı");
        }
    }

    /// The home feed could not load because there is no connection: go to
    /// the downloads so there is something to play.
    pub(super) fn on_offline_start(&mut self) {
        if self.offline_notice_shown {
            return;
        }
        self.offline_notice_shown = true;
        if matches!(self.route, Route::Home) {
            self.history.clear();
            self.go(Route::Downloads, false);
        }
        self.toast("İnternet bağlantısı yok: indirilenler gösteriliyor");
    }
}

#[cfg(target_os = "windows")]
fn pick_folder(start: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    let mut d = rfd::FileDialog::new().set_title("İndirme klasörünü seç");
    if let Some(s) = start.filter(|s| s.is_dir()) {
        d = d.set_directory(s);
    }
    Ok(d.pick_folder())
}

#[cfg(not(target_os = "windows"))]
fn pick_folder(start: Option<PathBuf>) -> Result<Option<PathBuf>, String> {
    use std::process::Command;
    let start = start
        .map(|s| format!("{}/", s.display()))
        .unwrap_or_default();
    let tries: [(&str, Vec<String>); 3] = [
        (
            "zenity",
            vec![
                "--file-selection".into(),
                "--directory".into(),
                format!("--filename={start}"),
            ],
        ),
        (
            "kdialog",
            vec!["--getexistingdirectory".into(), start.clone()],
        ),
        (
            "osascript",
            vec!["-e".into(), "POSIX path of (choose folder)".into()],
        ),
    ];
    for (exe, args) in tries {
        let Ok(out) = Command::new(exe).args(&args).output() else {
            continue;
        };
        if !out.status.success() {
            return Ok(None);
        }
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        return Ok((!p.is_empty()).then(|| PathBuf::from(p)));
    }
    Err("Klasör seçici bulunamadı (zenity veya kdialog gerekli)".into())
}
