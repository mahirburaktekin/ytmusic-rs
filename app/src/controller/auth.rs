//! Google / browser / cookie sign-in, sign-out and session expiry handling.

use slint::SharedString;
use ytm_core::{Request, UserAccount};

use super::{friendly_error, Controller, Pending, Route};

impl Controller {
    pub(super) fn apply_account(&mut self, acc: &UserAccount) {
        self.signed_in = true;
        let name = acc.name.clone();
        self.with_app(|a| {
            a.set_signed_in(true);
            a.set_account_name(name.into());
        });
        self.single_image(&acc.thumbnails, 38, |ui, img| {
            ui.set_avatar(img);
            ui.set_has_avatar(true);
        });
    }

    /// Reload everything that depends on the signed-in account.
    pub(super) fn refresh_after_auth(&mut self) {
        self.send(Request::Home { continuation: None }, Pending::Home);
        self.send(Request::History, Pending::HomeRecent);
        if self.signed_in {
            self.fetch_sidebar_playlists();
        }
        self.show_route();
    }

    pub(super) fn set_session_expired(&mut self, on: bool) {
        self.with_app(|a| a.set_session_expired(on));
    }

    /// The banner's "Yeniden giriş yap": straight into the Google (CDP) sign-in.
    pub(super) fn relogin(&mut self) {
        self.set_session_expired(false);
        self.sign_in_google();
    }

    pub(super) fn sign_in_google(&mut self) {
        self.with_app(|a| {
            a.set_signin_busy(true);
            a.set_signin_status(
                "Açılan tarayıcıda Google hesabına giriş yap, YouTube Music açılınca pencereyi kapat…".into(),
            );
        });
        self.send(Request::SignInGoogle, Pending::SignIn);
    }

    pub(super) fn cancel_sign_in(&mut self) {
        self.with_app(|a| a.set_signin_status("Giriş iptal ediliyor…".into()));
        self.send(Request::CancelSignIn, Pending::Silent);
    }

    pub(super) fn sign_in(&mut self, browser: Option<String>, cookie: Option<String>) {
        if browser.is_none() && cookie.as_deref().is_none_or(|c| c.trim().is_empty()) {
            self.with_app(|a| a.set_signin_status("Önce Cookie başlığını yapıştır".into()));
            return;
        }
        self.with_app(|a| {
            a.set_signin_busy(true);
            a.set_signin_status(SharedString::new());
        });
        self.send(Request::SignIn { browser, cookie }, Pending::SignIn);
    }

    pub(super) fn sign_out(&mut self) {
        self.send(Request::SignOut, Pending::SignOut);
    }

    /// After startup: warn in Settings when the cookie is in a plain file.
    pub(super) fn show_cookie_storage_warning(&mut self) {
        if self.signed_in && crate::secret_store::insecure_fallback() && !crate::config::cookie_from_env() {
            self.with_app(|a| a.set_signin_status(INSECURE_COOKIE_NOTE.into()));
            self.toast("Uyarı: güvenli kasa yok, oturum çerezi düz dosyada");
        }
    }

    pub(super) fn on_signed_in(&mut self, account: Option<UserAccount>, cookie: String) {
        crate::config::save_cookie(Some(&cookie));
        self.set_session_expired(false);
        self.signed_in = true;
        self.had_startup_cookie = false;
        self.user_playlists.clear();
        self.user_playlists_loaded = false;
        let status = if crate::secret_store::insecure_fallback() {
            INSECURE_COOKIE_NOTE
        } else {
            "Giriş yapıldı · oturum çerezi sistemin güvenli kasasında"
        };
        self.with_app(|a| {
            a.set_signin_busy(false);
            a.set_signin_status(status.into());
        });
        if let Some(acc) = account {
            let name = acc.name.clone();
            self.apply_account(&acc);
            if !name.trim().is_empty() {
                self.toast(&format!("Hoş geldin, {name}"));
            } else {
                self.toast("Google hesabıyla giriş yapıldı");
            }
        } else {
            self.with_app(|a| a.set_signed_in(true));
            self.toast("Google hesabıyla giriş yapıldı");
        }
        self.refresh_after_auth();
    }

    pub(super) fn on_signed_out(&mut self) {
        crate::config::save_cookie(None);
        self.set_session_expired(false);
        self.signed_in = false;
        self.had_startup_cookie = false;
        self.user_playlists.clear();
        self.user_playlists_loaded = false;
        self.yt_stats.clear();
        self.yt_stats_loaded = false;
        self.clear_sidebar_playlists();
        if let Some(ui) = self.ui.upgrade() {
            ui.set_has_avatar(false);
        }
        self.with_app(|a| {
            a.set_signed_in(false);
            a.set_account_name(SharedString::new());
            a.set_signin_status("Çıkış yapıldı".into());
        });
        self.refresh_after_auth();
    }

    pub(super) fn on_sign_in_error(&mut self, message: &str) {
        let msg = friendly_signin_error(message);
        self.with_app(|a| {
            a.set_signin_busy(false);
            a.set_signin_status(msg.as_str().into());
        });
        self.toast(&msg);
    }

    pub(super) fn handle_expired_session(&mut self) {
        self.had_startup_cookie = false;
        self.signed_in = false;
        self.user_playlists.clear();
        self.user_playlists_loaded = false;
        self.yt_stats.clear();
        self.yt_stats_loaded = false;
        self.clear_sidebar_playlists();
        crate::config::save_cookie(None);
        self.send(Request::SignOut, Pending::Silent);
        if let Some(ui) = self.ui.upgrade() {
            ui.set_has_avatar(false);
        }
        self.with_app(|a| {
            a.set_signed_in(false);
            a.set_account_name(SharedString::new());
        });
        // A banner with a re-login button, not a 2.6 s toast that is easy to miss.
        self.set_session_expired(true);
        if matches!(self.route, Route::Library(_) | Route::Stats) {
            self.show_route();
        }
    }
}

fn friendly_signin_error(message: &str) -> String {
    let m = message.to_lowercase();
    if m.contains("cancel") || m.contains("iptal") {
        "Giriş iptal edildi".into()
    } else if m.contains("no supported browser") || m.contains("tarayıcı bulunamadı") {
        "Desteklenen tarayıcı bulunamadı (Chrome, Edge veya Chromium gerekli)".into()
    } else if m.contains("timed out") || m.contains("timeout") || m.contains("closed") {
        "Giriş penceresi kapatıldı veya zaman aşımına uğradı".into()
    } else if (m.contains("yt-dlp") && m.contains("not found")) || m.contains("ytdlpmissing") {
        "yt-dlp bulunamadı".into()
    } else if m.contains("dpapi") || m.contains("app-bound") || m.contains("could not copy") || m.contains("decrypt") {
        "Bu tarayıcının çerezleri okunamadı (tarayıcıyı kapatıp tekrar dene ya da Firefox kullan)".into()
    } else if m.contains("sapisid") || m.contains("bulunamadı") {
        "Bu tarayıcıda music.youtube.com oturumu bulunamadı".into()
    } else {
        format!("Giriş başarısız: {}", friendly_error(message))
    }
}

/// Shown when no OS credential store was usable for the session cookie.
pub(super) const INSECURE_COOKIE_NOTE: &str = "Uyarı: sistemin güvenli kasasına (Credential Manager / Keychain / Secret Service) erişilemedi; oturum çerezi yalnızca senin okuyabileceğin düz bir dosyada (cookie.txt) duruyor.";
