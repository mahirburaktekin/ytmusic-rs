//! Signed-in cookie storage backed by the OS credential store.
//!
//! The cookie header (often 3-4 KB, more than Windows Credential Manager's
//! 2560-byte blob limit) is encrypted with ChaCha20-Poly1305 and written to
//! `cookie.enc` in the config dir. Only the random 32-byte key lives in the
//! credential store:
//!
//! * Windows: Credential Manager
//! * macOS: Keychain
//! * Linux / BSD: Secret Service (GNOME Keyring, KWallet...)
//!
//! A plain `cookie.txt` from older versions is moved into the encrypted file
//! on first start and then overwritten and deleted. When no credential store
//! is usable (e.g. a Linux box without a Secret Service), the cookie falls
//! back to a plain `cookie.txt` (mode 0600 on Unix) and [`insecure_fallback`]
//! turns true so the UI can warn about it.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{ChaCha20Poly1305, Key, Nonce};

const SERVICE: &str = "ytmusic-rs";
const KEY_USER: &str = "cookie-encryption-key";
const ENC_FILE: &str = "cookie.enc";
const PLAIN_FILE: &str = "cookie.txt";
const MAGIC: &[u8; 5] = b"YTMC1";
const AAD: &[u8] = b"ytmusic-rs signed-in cookie v1";
const NONCE_LEN: usize = 12;

/// Where the 32-byte encryption key is kept.
pub trait KeyStore: Send + Sync {
    /// `Ok(None)`: the store works but holds no key yet.
    fn get(&self) -> Result<Option<Vec<u8>>, String>;
    fn set(&self, key: &[u8]) -> Result<(), String>;
    fn delete(&self);
}

/// The platform credential store (via the `keyring` crate).
pub struct OsKeyring;

impl OsKeyring {
    fn entry() -> Result<keyring::Entry, String> {
        keyring::Entry::new(SERVICE, KEY_USER).map_err(|e| e.to_string())
    }
}

impl KeyStore for OsKeyring {
    fn get(&self) -> Result<Option<Vec<u8>>, String> {
        match Self::entry()?.get_secret() {
            Ok(k) => Ok(Some(k)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }

    fn set(&self, key: &[u8]) -> Result<(), String> {
        Self::entry()?.set_secret(key).map_err(|e| e.to_string())
    }

    fn delete(&self) {
        if let Ok(e) = Self::entry() {
            let _ = e.delete_credential();
        }
    }
}

/// Encrypted cookie file + key in a [`KeyStore`].
pub struct CookieStore {
    dir: PathBuf,
    keys: Box<dyn KeyStore>,
    /// Key cached after the first store access (avoids repeated prompts).
    key: Mutex<Option<[u8; 32]>>,
    insecure: AtomicBool,
}

impl CookieStore {
    pub fn new(dir: PathBuf, keys: Box<dyn KeyStore>) -> Self {
        Self { dir, keys, key: Mutex::new(None), insecure: AtomicBool::new(false) }
    }

    /// True when the cookie currently sits in a plain file because the
    /// credential store could not be used.
    pub fn insecure_fallback(&self) -> bool {
        self.insecure.load(Ordering::Relaxed)
    }

    fn enc_path(&self) -> PathBuf {
        self.dir.join(ENC_FILE)
    }

    fn plain_path(&self) -> PathBuf {
        self.dir.join(PLAIN_FILE)
    }

    /// The existing key, if the store holds one.
    fn existing_key(&self) -> Result<Option<[u8; 32]>, String> {
        let mut cached = self.key.lock().map_err(|_| "key lock poisoned".to_string())?;
        if let Some(k) = *cached {
            return Ok(Some(k));
        }
        let Some(raw) = self.keys.get()? else { return Ok(None) };
        let k: [u8; 32] = raw.as_slice().try_into().map_err(|_| "stored key has wrong length".to_string())?;
        *cached = Some(k);
        Ok(Some(k))
    }

    /// The key, creating and storing a new one when there is none.
    fn key_or_create(&self) -> Result<[u8; 32], String> {
        if let Some(k) = self.existing_key()? {
            return Ok(k);
        }
        let mut k = [0u8; 32];
        getrandom::getrandom(&mut k).map_err(|e| e.to_string())?;
        self.keys.set(&k)?;
        // Read back: some stores accept a write they cannot serve later.
        match self.keys.get()? {
            Some(back) if back == k => {}
            _ => return Err("credential store did not keep the key".into()),
        }
        if let Ok(mut cached) = self.key.lock() {
            *cached = Some(k);
        }
        Ok(k)
    }

    /// Load the saved cookie, migrating a plain `cookie.txt` into the
    /// encrypted store when possible.
    pub fn load(&self) -> Option<String> {
        let enc = self.enc_path();
        if enc.exists() {
            match self.existing_key() {
                Ok(Some(k)) => match std::fs::read(&enc).ok().and_then(|b| decrypt(&k, &b)) {
                    Some(cookie) => {
                        self.insecure.store(false, Ordering::Relaxed);
                        // A leftover plain copy (e.g. a crash mid-migration).
                        wipe_file(&self.plain_path());
                        return Some(cookie);
                    }
                    None => {
                        log::warn!("encrypted cookie could not be decrypted; discarding it");
                        wipe_file(&enc);
                    }
                },
                Ok(None) => {
                    log::warn!("encrypted cookie found but its key is gone; discarding it");
                    wipe_file(&enc);
                }
                Err(e) => {
                    // Store temporarily locked / unavailable: keep the file
                    // for next time, start signed out now.
                    log::warn!("credential store unavailable, cannot read saved cookie: {e}");
                    return self.read_plain();
                }
            }
        }
        let cookie = self.read_plain()?;
        match self.write_encrypted(&cookie) {
            Ok(()) => {
                wipe_file(&self.plain_path());
                self.insecure.store(false, Ordering::Relaxed);
                log::info!("moved saved cookie from cookie.txt into the OS credential store");
            }
            Err(e) => {
                log::warn!("credential store unavailable, cookie stays in cookie.txt: {e}");
                self.insecure.store(true, Ordering::Relaxed);
            }
        }
        Some(cookie)
    }

    fn read_plain(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.plain_path()).ok()?;
        let t = text.trim();
        if t.is_empty() {
            return None;
        }
        self.insecure.store(true, Ordering::Relaxed);
        Some(t.to_owned())
    }

    /// Save (`Some`) or forget (`None`) the cookie.
    pub fn save(&self, cookie: Option<&str>) {
        match cookie.map(str::trim).filter(|c| !c.is_empty()) {
            None => {
                wipe_file(&self.enc_path());
                wipe_file(&self.plain_path());
                self.keys.delete();
                if let Ok(mut k) = self.key.lock() {
                    *k = None;
                }
                self.insecure.store(false, Ordering::Relaxed);
            }
            Some(c) => match self.write_encrypted(c) {
                Ok(()) => {
                    wipe_file(&self.plain_path());
                    self.insecure.store(false, Ordering::Relaxed);
                }
                Err(e) => {
                    log::warn!("credential store unavailable, saving cookie to cookie.txt: {e}");
                    wipe_file(&self.enc_path());
                    let _ = write_private(&self.plain_path(), c.as_bytes());
                    self.insecure.store(true, Ordering::Relaxed);
                }
            },
        }
    }

    fn write_encrypted(&self, cookie: &str) -> Result<(), String> {
        let k = self.key_or_create()?;
        let blob = encrypt(&k, cookie).ok_or("encryption failed")?;
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let path = self.enc_path();
        let tmp = self.dir.join(format!("{ENC_FILE}.tmp"));
        write_private(&tmp, &blob).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })
    }
}

fn encrypt(key: &[u8; 32], plain: &str) -> Option<Vec<u8>> {
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let mut nonce = [0u8; NONCE_LEN];
    getrandom::getrandom(&mut nonce).ok()?;
    let ct = cipher
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: plain.as_bytes(), aad: AAD })
        .ok()?;
    let mut out = Vec::with_capacity(MAGIC.len() + NONCE_LEN + ct.len());
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Some(out)
}

fn decrypt(key: &[u8; 32], blob: &[u8]) -> Option<String> {
    let rest = blob.strip_prefix(MAGIC.as_slice())?;
    if rest.len() <= NONCE_LEN {
        return None;
    }
    let (nonce, ct) = rest.split_at(NONCE_LEN);
    let cipher = ChaCha20Poly1305::new(Key::from_slice(key));
    let plain = cipher.decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: AAD }).ok()?;
    String::from_utf8(plain).ok().filter(|s| !s.trim().is_empty())
}

/// Write a file readable only by the current user (0600 on Unix; the
/// per-user config dir already restricts access on Windows).
pub fn write_private(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o600));
    }
    f.write_all(data)?;
    f.sync_all()
}

/// Overwrite a file with zeros before deleting it (best effort: SSDs and
/// copy-on-write file systems may still keep old blocks).
pub fn wipe_file(path: &Path) {
    let Ok(meta) = std::fs::metadata(path) else { return };
    if meta.is_file() {
        if let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(path) {
            let zeros = vec![0u8; meta.len().min(1 << 20) as usize];
            let _ = f.write_all(&zeros);
            let _ = f.sync_all();
        }
    }
    let _ = std::fs::remove_file(path);
}

static STORE: OnceLock<Option<CookieStore>> = OnceLock::new();

/// The app-wide store in the config dir (None without a config dir).
pub fn global() -> Option<&'static CookieStore> {
    STORE
        .get_or_init(|| crate::config::dir().map(|d| CookieStore::new(d, Box::new(OsKeyring))))
        .as_ref()
}

/// True when the saved cookie sits in a plain file (no credential store).
pub fn insecure_fallback() -> bool {
    global().is_some_and(CookieStore::insecure_fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[derive(Default)]
    struct MemKeys {
        key: Mutex<Option<Vec<u8>>>,
        broken: bool,
    }

    impl KeyStore for Arc<MemKeys> {
        fn get(&self) -> Result<Option<Vec<u8>>, String> {
            if self.broken {
                return Err("no secret service".into());
            }
            Ok(self.key.lock().unwrap().clone())
        }
        fn set(&self, key: &[u8]) -> Result<(), String> {
            if self.broken {
                return Err("no secret service".into());
            }
            *self.key.lock().unwrap() = Some(key.to_vec());
            Ok(())
        }
        fn delete(&self) {
            *self.key.lock().unwrap() = None;
        }
    }

    fn tmp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ytm-secret-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    // Long like a real YouTube cookie header (over the Windows 2560-byte limit).
    fn long_cookie() -> String {
        let mut c = String::from("SAPISID=abc/def; ");
        for i in 0..120 {
            c.push_str(&format!("__Secure-X{i}=0123456789abcdef0123456789; "));
        }
        c
    }

    #[test]
    fn round_trip_encrypts_and_never_writes_plain_text() {
        let dir = tmp_dir("rt");
        let keys = Arc::new(MemKeys::default());
        let store = CookieStore::new(dir.clone(), Box::new(keys.clone()));
        let cookie = long_cookie();
        assert!(cookie.len() > 2560);
        store.save(Some(&cookie));
        assert!(!dir.join(PLAIN_FILE).exists());
        let raw = std::fs::read(dir.join(ENC_FILE)).unwrap();
        assert!(!String::from_utf8_lossy(&raw).contains("SAPISID"));
        assert!(!store.insecure_fallback());

        // A fresh process (no cached key) reads it back via the key store.
        let store2 = CookieStore::new(dir.clone(), Box::new(keys.clone()));
        assert_eq!(store2.load().as_deref(), Some(cookie.trim()));

        store2.save(None);
        assert!(!dir.join(ENC_FILE).exists());
        assert!(keys.key.lock().unwrap().is_none());
        assert_eq!(CookieStore::new(dir.clone(), Box::new(keys)).load(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn migrates_plain_cookie_txt_and_deletes_it() {
        let dir = tmp_dir("mig");
        std::fs::write(dir.join(PLAIN_FILE), "SAPISID=old; SID=x\n").unwrap();
        let keys = Arc::new(MemKeys::default());
        let store = CookieStore::new(dir.clone(), Box::new(keys.clone()));
        assert_eq!(store.load().as_deref(), Some("SAPISID=old; SID=x"));
        assert!(!dir.join(PLAIN_FILE).exists());
        assert!(dir.join(ENC_FILE).exists());
        assert!(!store.insecure_fallback());
        let again = CookieStore::new(dir.clone(), Box::new(keys));
        assert_eq!(again.load().as_deref(), Some("SAPISID=old; SID=x"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn falls_back_to_plain_file_without_a_credential_store() {
        let dir = tmp_dir("fb");
        let keys = Arc::new(MemKeys { broken: true, ..Default::default() });
        let store = CookieStore::new(dir.clone(), Box::new(keys.clone()));
        store.save(Some("SAPISID=a; SID=b"));
        assert!(store.insecure_fallback());
        assert!(!dir.join(ENC_FILE).exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(PLAIN_FILE)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let again = CookieStore::new(dir.clone(), Box::new(keys));
        assert_eq!(again.load().as_deref(), Some("SAPISID=a; SID=b"));
        assert!(again.insecure_fallback());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lost_key_discards_the_encrypted_file() {
        let dir = tmp_dir("lost");
        let keys = Arc::new(MemKeys::default());
        CookieStore::new(dir.clone(), Box::new(keys.clone())).save(Some("SAPISID=a"));
        keys.delete();
        let store = CookieStore::new(dir.clone(), Box::new(keys));
        assert_eq!(store.load(), None);
        assert!(!dir.join(ENC_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let k = [7u8; 32];
        let mut blob = encrypt(&k, "SAPISID=a").unwrap();
        assert_eq!(decrypt(&k, &blob).as_deref(), Some("SAPISID=a"));
        let last = blob.len() - 1;
        blob[last] ^= 1;
        assert_eq!(decrypt(&k, &blob), None);
        assert_eq!(decrypt(&[8u8; 32], &encrypt(&k, "x").unwrap()), None);
    }
}
