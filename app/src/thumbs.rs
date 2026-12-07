//! Thumbnail loader.
//!
//! Two worker threads download images with `ureq`, decode them with `image`
//! (jpeg/png/webp only), crop+resize them to the displayed size and hand a
//! `SharedPixelBuffer` back to the UI thread via `invoke_from_event_loop`.
//! The UI thread keeps a small LRU of ready `slint::Image`s and a list of
//! waiters per key, so a thumbnail is fetched only once even if several rows
//! show it. Nothing here ever decodes or blocks on the UI thread.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use crossbeam_channel::{unbounded, Receiver, Sender};
use slint::{Image, Model, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use ytm_core::Thumbnail;

use crate::{Card, TrackRow};

const CACHE_CAP: usize = 600;
const WORKERS: usize = 8;
const MAX_BYTES: u64 = 8 << 20;
/// Upper bound for the on-disk thumbnail cache (`<config>/thumbs`).
const DISK_CAP: u64 = 200 << 20;
/// When over the cap, the oldest files go until the cache is this small, so
/// the folder is not rescanned after every new download.
const DISK_TARGET: u64 = 150 << 20;
/// Files not used for this long are removed whatever the total size.
const DISK_MAX_AGE: Duration = Duration::from_secs(60 * 24 * 60 * 60);
/// Re-check the disk cache after this many new files.
const PRUNE_EVERY: usize = 400;

static WRITES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

type Key = (String, u32);
type Waiter = Box<dyn FnOnce(Image)>;

struct Job {
    /// cache key (original url)
    key: String,
    /// url actually fetched (possibly resized server side)
    fetch: String,
    px: u32,
}

#[derive(Default)]
struct State {
    tx: Option<Sender<Job>>,
    cache: HashMap<Key, (Image, u64)>,
    tick: u64,
    waiters: HashMap<Key, Vec<Waiter>>,
    scale: f32,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State { scale: 1.0, ..Default::default() });
}

fn thumb_cache_dir() -> Option<std::path::PathBuf> {
    let dir = crate::config::dir()?.join("thumbs");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir)
}

fn fnv1a_64(s: &str, px: u32) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for b in px.to_le_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Start the worker threads. Call once on the UI thread.
pub fn init(scale_factor: f32) {
    let (tx, rx) = unbounded::<Job>();
    let disk_dir = thumb_cache_dir();
    if let Some(dir) = disk_dir.clone() {
        spawn_prune(dir);
    }
    for i in 0..WORKERS {
        let rx = rx.clone();
        let disk_dir = disk_dir.clone();
        let _ = std::thread::Builder::new()
            .name(format!("thumbs-{i}"))
            .stack_size(256 * 1024)
            .spawn(move || worker(rx, disk_dir));
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        s.tx = Some(tx);
        s.scale = scale_factor.max(1.0);
    });
}

/// Ask for `url` at `logical` px (square). Returns the image right away when
/// cached, otherwise calls `on_ready` later on the UI thread (never on failure).
pub fn request(url: &str, logical: u32, on_ready: impl FnOnce(Image) + 'static) -> Option<Image> {
    if url.is_empty() {
        return None;
    }
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let px = ((logical as f32) * s.scale).round().clamp(16.0, 1024.0) as u32;
        let key = (url.to_string(), px);
        s.tick += 1;
        let tick = s.tick;
        if let Some((img, t)) = s.cache.get_mut(&key) {
            *t = tick;
            return Some(img.clone());
        }
        let first = !s.waiters.contains_key(&key);
        s.waiters.entry(key).or_default().push(Box::new(on_ready));
        if first {
            if let Some(tx) = &s.tx {
                let _ = tx.send(Job { key: url.to_string(), fetch: sized_url(url, px), px });
            }
        }
        None
    })
}

/// Choose the right thumbnail variant for a display size.
pub fn pick(thumbs: &[Thumbnail], logical: u32) -> Option<&str> {
    let scale = STATE.with(|s| s.borrow().scale);
    ytm_core::best_thumbnail(thumbs, (logical as f32 * scale) as u32).map(|t| t.url.as_str())
}

/// googleusercontent / ggpht urls can be resized server side: ask for what we show.
fn sized_url(url: &str, px: u32) -> String {
    if url.contains("googleusercontent.com") || url.contains("ggpht.com") {
        if let Some(eq) = url.rfind('=') {
            let tail = &url[eq + 1..];
            if tail.starts_with('w') || tail.starts_with('s') {
                return format!("{}=w{px}-h{px}-l90-rj", &url[..eq]);
            }
        }
    }
    url.to_string()
}

fn deliver(key: Key, buf: Option<SharedPixelBuffer<Rgba8Pixel>>) {
    let ready: Vec<(Waiter, Image)> = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let waiters = s.waiters.remove(&key).unwrap_or_default();
        let Some(buf) = buf else { return Vec::new() };
        let img = Image::from_rgba8(buf);
        s.tick += 1;
        let tick = s.tick;
        if s.cache.len() >= CACHE_CAP {
            if let Some(old) = s.cache.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| k.clone()) {
                s.cache.remove(&old);
            }
        }
        s.cache.insert(key, (img.clone(), tick));
        waiters.into_iter().map(|w| (w, img.clone())).collect()
    });
    for (w, img) in ready {
        w(img);
    }
}

fn worker(rx: Receiver<Job>, disk_dir: Option<std::path::PathBuf>) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) ytmusic-rs")
        .build()
        .into();
    for job in rx {
        let buf = fetch_decode(&agent, disk_dir.as_deref(), &job.fetch, job.px)
            .map_err(|e| log::debug!("thumbnail {}: {e}", job.fetch))
            .ok();
        let key = (job.key, job.px);
        if slint::invoke_from_event_loop(move || deliver(key, buf)).is_err() {
            break;
        }
    }
}

fn fetch_decode(
    agent: &ureq::Agent,
    disk_dir: Option<&std::path::Path>,
    url: &str,
    px: u32,
) -> Result<SharedPixelBuffer<Rgba8Pixel>, String> {
    let cache_path = disk_dir.map(|d| d.join(format!("{:016x}.img", fnv1a_64(url, px))));
    let bytes = if let Some(path) = url.strip_prefix(crate::local::COVER_SCHEME) {
        // Embedded cover of a downloaded file (works offline).
        crate::tags::cover(std::path::Path::new(path)).ok_or("no embedded cover")?
    } else if let Some(ref p) = cache_path {
        if let Ok(b) = std::fs::read(p) {
            touch(p);
            b
        } else {
            let b = download_bytes(agent, url)?;
            if std::fs::write(p, &b).is_ok()
                && WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % PRUNE_EVERY
                    == PRUNE_EVERY - 1
            {
                if let Some(dir) = p.parent() {
                    spawn_prune(dir.to_path_buf());
                }
            }
            b
        }
    } else {
        download_bytes(agent, url)?
    };
    let img = image::load_from_memory(&bytes).map_err(|e| e.to_string())?;
    let rgba = if img.width() == px && img.height() == px {
        img.into_rgba8()
    } else {
        img.resize_to_fill(px, px, image::imageops::FilterType::Triangle).into_rgba8()
    };
    let (w, h) = rgba.dimensions();
    Ok(SharedPixelBuffer::clone_from_slice(rgba.as_raw(), w, h))
}

/// Mark a cached file as just used (its mtime drives the pruning order;
/// access times are unreliable on Windows).
fn touch(p: &std::path::Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(p) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
}

fn spawn_prune(dir: std::path::PathBuf) {
    let _ = std::thread::Builder::new()
        .name("thumbs-prune".into())
        .stack_size(128 * 1024)
        .spawn(move || {
            let (n, freed) = prune_disk_cache(&dir, DISK_CAP, DISK_TARGET, DISK_MAX_AGE);
            if n > 0 {
                log::info!("thumbnail cache: removed {n} files ({} KiB)", freed >> 10);
            }
        });
}

/// Delete `*.img` files in `dir` older than `max_age`, then the least recently
/// used ones until the total is at most `target` (only when it exceeds `cap`).
/// Returns (files removed, bytes freed).
fn prune_disk_cache(dir: &std::path::Path, cap: u64, target: u64, max_age: Duration) -> (usize, u64) {
    let Ok(rd) = std::fs::read_dir(dir) else { return (0, 0) };
    let now = std::time::SystemTime::now();
    let mut files: Vec<(std::time::SystemTime, u64, std::path::PathBuf)> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "img"))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.is_file().then(|| (m.modified().unwrap_or(now), m.len(), e.path()))
        })
        .collect();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    let (mut removed, mut freed) = (0, 0);
    // oldest first
    files.sort_by_key(|f| f.0);
    let over = total > cap;
    for (mtime, len, path) in files {
        let stale = now.duration_since(mtime).is_ok_and(|age| age > max_age);
        if !stale && !(over && total > target) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            total -= len;
            removed += 1;
            freed += len;
        }
    }
    (removed, freed)
}

fn download_bytes(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, String> {
    let mut resp = agent.get(url).call().map_err(|e| e.to_string())?;
    resp.body_mut()
        .with_config()
        .limit(MAX_BYTES)
        .read_to_vec()
        .map_err(|e| e.to_string())
}

// ------------------------------------------------------------ model helpers

pub trait HasArt: Clone + 'static {
    fn key(&self) -> &SharedString;
    fn set_art(&mut self, img: Image);
}

impl HasArt for TrackRow {
    fn key(&self) -> &SharedString {
        &self.id
    }
    fn set_art(&mut self, img: Image) {
        self.art = img;
        self.has_art = true;
    }
}

impl HasArt for Card {
    fn key(&self) -> &SharedString {
        &self.id
    }
    fn set_art(&mut self, img: Image) {
        self.art = img;
        self.has_art = true;
    }
}

/// Load the thumbnail for row `idx` of `model` and patch the row when ready.
pub fn load_row<T: HasArt>(model: &Rc<VecModel<T>>, idx: usize, thumbs: &[Thumbnail], logical: u32) {
    let Some(url) = pick(thumbs, logical) else { return };
    let Some(row) = model.row_data(idx) else { return };
    let id = row.key().clone();
    let weak = Rc::downgrade(model);
    let now = request(url, logical, move |img| {
        let Some(m) = weak.upgrade() else { return };
        if let Some(mut r) = m.row_data(idx) {
            if *r.key() == id {
                r.set_art(img);
                m.set_row_data(idx, r);
            }
        }
    });
    if let Some(img) = now {
        let mut r = row;
        r.set_art(img);
        model.set_row_data(idx, r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn write(dir: &std::path::Path, name: &str, len: usize, age_secs: u64) {
        let p = dir.join(name);
        std::fs::write(&p, vec![0u8; len]).unwrap();
        let f = std::fs::OpenOptions::new().write(true).open(&p).unwrap();
        f.set_modified(SystemTime::now() - Duration::from_secs(age_secs)).unwrap();
    }

    #[test]
    fn prune_removes_stale_then_oldest_until_target() {
        let dir = std::env::temp_dir().join(format!("ytm-thumbs-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        write(&dir, "a.img", 100, 400); // oldest
        write(&dir, "b.img", 100, 300);
        write(&dir, "c.img", 100, 200);
        write(&dir, "d.img", 100, 100); // newest
        write(&dir, "keep.txt", 1000, 1000); // not ours
        // Under the cap: nothing goes.
        assert_eq!(prune_disk_cache(&dir, 1000, 200, Duration::from_secs(10_000)), (0, 0));
        // Over the cap: oldest go until <= target.
        assert_eq!(prune_disk_cache(&dir, 350, 200, Duration::from_secs(10_000)), (2, 200));
        assert!(!dir.join("a.img").exists() && !dir.join("b.img").exists());
        assert!(dir.join("c.img").exists() && dir.join("d.img").exists());
        // Stale files go even under the cap.
        assert_eq!(prune_disk_cache(&dir, 1000, 500, Duration::from_secs(150)), (1, 100));
        assert!(!dir.join("c.img").exists() && dir.join("d.img").exists());
        assert!(dir.join("keep.txt").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
