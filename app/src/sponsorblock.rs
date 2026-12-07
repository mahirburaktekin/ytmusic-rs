//! SponsorBlock: skip sponsor / intro / non-music parts of music videos.
//!
//! Segments come from the public SponsorBlock API using the privacy-friendly
//! hash-prefix endpoint: only the first 4 hex chars of `sha256(video_id)` are
//! sent, the matching video is picked locally. Results (also "no segments")
//! are cached on disk for [`CACHE_TTL_SECS`]. Any network error simply means
//! "no segments" for this play: nothing is shown and nothing is cached.
//!
//! All categories are fetched and cached; which ones are skipped is decided
//! at play time from the Settings, so changing them needs no refetch.

use std::collections::{HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{unbounded, Receiver, Sender};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const API: &str = "https://sponsor.ajay.app/api/skipSegments";
const CACHE_TTL_SECS: u64 = 6 * 3600;
const DISK_MAX: usize = 800;
const DISK_KEEP: usize = 600;
const MEM_MAX: usize = 64;

/// Categories offered in Settings: (API code, Turkish label).
pub const CATEGORIES: &[(&str, &str)] = &[
    ("music_offtopic", "Müzik dışı bölüm"),
    ("sponsor", "Sponsor"),
    ("selfpromo", "Kendi tanıtımı"),
    ("interaction", "Abone ol / beğen hatırlatması"),
    ("intro", "Giriş"),
    ("outro", "Kapanış"),
];

/// Categories skipped by default: the ones that never cut into the song.
pub fn default_categories() -> Vec<String> {
    ["music_offtopic", "sponsor", "selfpromo", "interaction"].iter().map(|s| s.to_string()).collect()
}

pub fn category_label(code: &str) -> &str {
    CATEGORIES.iter().find(|(c, _)| *c == code).map(|(_, l)| *l).unwrap_or(code)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Segment {
    pub category: String,
    pub start: f64,
    pub end: f64,
}

// ------------------------------------------------------------------ worker

struct Job {
    video_id: String,
    /// Deliver the result to the controller (false: only warm the cache).
    notify: bool,
}

static QUEUE: OnceLock<Sender<Job>> = OnceLock::new();

fn queue() -> &'static Sender<Job> {
    QUEUE.get_or_init(|| {
        let (tx, rx) = unbounded::<Job>();
        let cache_dir = crate::config::dir().map(|d| d.join("sponsorblock"));
        let spawned = std::thread::Builder::new()
            .name("ytm-sponsorblock".into())
            .spawn(move || worker(rx, cache_dir));
        if let Err(e) = spawned {
            log::error!("failed to spawn sponsorblock thread: {e}");
        }
        tx
    })
}

/// Fetch segments for the playing track; delivered on the UI thread to
/// `Controller::on_sponsor_segments`.
pub fn request(video_id: &str) {
    if valid_id(video_id) {
        let _ = queue().send(Job { video_id: video_id.to_string(), notify: true });
    }
}

/// Warm the cache for an upcoming track (no result is delivered).
pub fn prefetch(video_id: &str) {
    if valid_id(video_id) {
        let _ = queue().send(Job { video_id: video_id.to_string(), notify: false });
    }
}

fn valid_id(id: &str) -> bool {
    id.len() == 11 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn worker(rx: Receiver<Job>, cache_dir: Option<PathBuf>) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(10)))
        .http_status_as_error(false)
        .user_agent(concat!("ytmusic-rs/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut mem: VecDeque<(String, Vec<Segment>)> = VecDeque::new();
    while let Ok(first) = rx.recv() {
        // Drain: notifying jobs first (the track that is playing now).
        let mut jobs = vec![first];
        while let Ok(j) = rx.try_recv() {
            jobs.push(j);
        }
        jobs.sort_by_key(|j| !j.notify);
        let mut seen = HashSet::new();
        for job in jobs {
            if !seen.insert((job.video_id.clone(), job.notify)) {
                continue;
            }
            let segs = lookup(&agent, &job.video_id, cache_dir.as_deref(), &mut mem);
            if job.notify {
                let video_id = job.video_id;
                let segs = segs.unwrap_or_default();
                let _ = slint::invoke_from_event_loop(move || {
                    crate::controller::dispatch(move |c| c.on_sponsor_segments(video_id, segs))
                });
            }
        }
    }
}

/// Segments for `video_id` from memory, disk or the API. `None` on a
/// network / parse error (not cached, so the next play tries again).
fn lookup(
    agent: &ureq::Agent,
    video_id: &str,
    cache_dir: Option<&Path>,
    mem: &mut VecDeque<(String, Vec<Segment>)>,
) -> Option<Vec<Segment>> {
    if let Some((_, s)) = mem.iter().find(|(id, _)| id == video_id) {
        return Some(s.clone());
    }
    let now = unix_now();
    if let Some(e) = cache_dir.and_then(|d| read_disk(d, video_id)) {
        if now.saturating_sub(e.fetched) < CACHE_TTL_SECS {
            remember(mem, video_id, &e.segments);
            return Some(e.segments);
        }
    }
    let segs = match fetch(agent, video_id) {
        Ok(s) => s,
        Err(e) => {
            log::debug!("sponsorblock lookup for {video_id} failed: {e}");
            return None;
        }
    };
    if let Some(d) = cache_dir {
        write_disk(d, video_id, &DiskEntry { fetched: now, segments: segs.clone() });
    }
    remember(mem, video_id, &segs);
    Some(segs)
}

fn remember(mem: &mut VecDeque<(String, Vec<Segment>)>, id: &str, s: &[Segment]) {
    mem.retain(|(k, _)| k != id);
    if mem.len() >= MEM_MAX {
        mem.pop_front();
    }
    mem.push_back((id.to_string(), s.to_vec()));
}

fn fetch(agent: &ureq::Agent, video_id: &str) -> Result<Vec<Segment>, String> {
    let cats = serde_json::to_string(&CATEGORIES.iter().map(|(c, _)| *c).collect::<Vec<_>>())
        .map_err(|e| e.to_string())?;
    let url = format!("{API}/{}", hash_prefix(video_id));
    let mut resp = agent
        .get(&url)
        .query("categories", &cats)
        .query("actionTypes", r#"["skip"]"#)
        .call()
        .map_err(|e| e.to_string())?;
    match resp.status().as_u16() {
        // No segments for any video with this prefix.
        404 => Ok(Vec::new()),
        200 => {
            let body = resp.body_mut().read_to_string().map_err(|e| e.to_string())?;
            parse_response(&body, video_id)
        }
        s => Err(format!("HTTP {s}")),
    }
}

/// First 4 hex chars of `sha256(video_id)`.
pub fn hash_prefix(video_id: &str) -> String {
    let digest = Sha256::digest(video_id.as_bytes());
    digest.iter().take(2).map(|b| format!("{b:02x}")).collect()
}

#[derive(Deserialize)]
struct ApiVideo {
    #[serde(rename = "videoID")]
    video_id: String,
    #[serde(default)]
    segments: Vec<ApiSegment>,
}

#[derive(Deserialize)]
struct ApiSegment {
    category: String,
    #[serde(rename = "actionType", default)]
    action_type: Option<String>,
    segment: [f64; 2],
}

fn parse_response(body: &str, video_id: &str) -> Result<Vec<Segment>, String> {
    let videos: Vec<ApiVideo> = serde_json::from_str(body).map_err(|e| e.to_string())?;
    let mut out: Vec<Segment> = videos
        .into_iter()
        .filter(|v| v.video_id == video_id)
        .flat_map(|v| v.segments)
        .filter(|s| s.action_type.as_deref().is_none_or(|a| a == "skip"))
        .filter(|s| s.segment[0].is_finite() && s.segment[1].is_finite())
        .filter(|s| s.segment[1] - s.segment[0] >= 1.0)
        .map(|s| Segment { category: s.category, start: s.segment[0].max(0.0), end: s.segment[1] })
        .collect();
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    Ok(out)
}

// ------------------------------------------------------------------- skip

/// The segment to skip at `pos` (seconds), if any: an enabled category whose
/// range contains `pos`, at least 0.5 s before its end (so a seek that lands
/// right at the end never loops).
pub fn segment_at<'a>(segs: &'a [Segment], pos: f64, enabled: &[String]) -> Option<&'a Segment> {
    segs.iter()
        .filter(|s| enabled.contains(&s.category))
        .find(|s| pos >= s.start && pos < s.end - 0.5)
}

// ------------------------------------------------------------------- cache

#[derive(Serialize, Deserialize)]
struct DiskEntry {
    fetched: u64,
    segments: Vec<Segment>,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn read_disk(dir: &Path, video_id: &str) -> Option<DiskEntry> {
    let text = std::fs::read_to_string(dir.join(format!("{video_id}.json"))).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_disk(dir: &Path, video_id: &str, e: &DiskEntry) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(json) = serde_json::to_string(e) else { return };
    let path = dir.join(format!("{video_id}.json"));
    let tmp = dir.join(format!("{video_id}.json.tmp"));
    if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    prune_disk(dir);
}

fn prune_disk(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(SystemTime, PathBuf)> = rd
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= DISK_MAX {
        return;
    }
    files.sort_by_key(|(t, _)| *t);
    let n = files.len() - DISK_KEEP;
    for (_, p) in files.into_iter().take(n) {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_prefix_is_first_four_hex_chars_of_sha256() {
        let full: String = Sha256::digest(b"dQw4w9WgXcQ").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hash_prefix("dQw4w9WgXcQ"), full[..4]);
        assert_eq!(hash_prefix("dQw4w9WgXcQ").len(), 4);
    }

    #[test]
    fn parses_only_the_matching_video_and_skip_actions() {
        let body = r#"[
          {"videoID":"other123456","segments":[{"category":"sponsor","actionType":"skip","segment":[1,20]}]},
          {"videoID":"abcdefghijk","hash":"x","segments":[
            {"category":"outro","actionType":"skip","segment":[200.5,230.0],"UUID":"u2"},
            {"category":"music_offtopic","actionType":"skip","segment":[0,12.25],"UUID":"u1"},
            {"category":"sponsor","actionType":"mute","segment":[50,60]},
            {"category":"intro","actionType":"skip","segment":[70,70.4]}
          ]}
        ]"#;
        let segs = parse_response(body, "abcdefghijk").unwrap();
        assert_eq!(
            segs,
            vec![
                Segment { category: "music_offtopic".into(), start: 0.0, end: 12.25 },
                Segment { category: "outro".into(), start: 200.5, end: 230.0 },
            ]
        );
        assert!(parse_response("not json", "abcdefghijk").is_err());
    }

    #[test]
    fn segment_at_respects_categories_and_end_margin() {
        let segs = vec![
            Segment { category: "intro".into(), start: 0.0, end: 10.0 },
            Segment { category: "sponsor".into(), start: 30.0, end: 40.0 },
        ];
        let on = vec!["sponsor".to_string()];
        assert!(segment_at(&segs, 5.0, &on).is_none(), "intro disabled");
        assert_eq!(segment_at(&segs, 30.0, &on).map(|s| s.end), Some(40.0));
        assert_eq!(segment_at(&segs, 39.0, &on).map(|s| s.end), Some(40.0));
        assert!(segment_at(&segs, 39.6, &on).is_none(), "too close to the end");
        assert!(segment_at(&segs, 41.0, &on).is_none());
    }

    #[test]
    fn disk_cache_round_trip() {
        let dir = std::env::temp_dir().join(format!("ytm-sb-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let e = DiskEntry { fetched: 42, segments: vec![Segment { category: "sponsor".into(), start: 1.0, end: 5.0 }] };
        write_disk(&dir, "abcdefghijk", &e);
        let back = read_disk(&dir, "abcdefghijk").unwrap();
        assert_eq!(back.fetched, 42);
        assert_eq!(back.segments, e.segments);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_youtube_ids_are_looked_up() {
        assert!(valid_id("dQw4w9WgXcQ"));
        assert!(!valid_id("file:///x.mp3"));
        assert!(!valid_id("../../etc/pa"));
    }
}
