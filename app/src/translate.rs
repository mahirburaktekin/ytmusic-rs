//! Lyrics translation: one batched request per song, cached on disk.
//!
//! Sources (no API key needed):
//! 1. Google's keyless `translate_a/single?client=gtx` endpoint: whole lyrics
//!    in one POST, detects the source language, fast.
//! 2. MyMemory (`api.mymemory.translated.net`) as a fallback when Google
//!    fails (network error, captcha / rate limit). It takes at most 500 bytes
//!    per request, so the lyrics go in a few chunks.
//!
//! Lines are kept aligned with the original lyrics (index `i` of the result is
//! the translation of line `i`), so synced lyric timing is untouched. Lines
//! without letters (blank, "♪") are never sent and stay empty. If a service
//! returns a different number of lines than it was sent, the result is thrown
//! away rather than shown misaligned.
//!
//! All work happens on one background thread; only the newest queued job is
//! translated (older ones belong to songs that are no longer showing).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use crossbeam_channel::{unbounded, Receiver, Sender};
use serde::{Deserialize, Serialize};

/// Target languages offered in Settings: (code, label).
pub const LANGUAGES: &[(&str, &str)] = &[
    ("tr", "Türkçe"),
    ("en", "English"),
    ("de", "Deutsch"),
    ("fr", "Français"),
    ("es", "Español"),
    ("ru", "Русский"),
    ("ar", "العربية"),
    ("ja", "日本語"),
    ("ko", "한국어"),
];

/// Display name of a language code ("tr" → "Türkçe").
pub fn language_name(code: &str) -> &str {
    LANGUAGES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n).unwrap_or(code)
}

/// Normalised supported target code (unknown → "tr").
pub fn normalize_target(code: &str) -> &'static str {
    let c = code.trim().to_ascii_lowercase();
    LANGUAGES.iter().find(|(k, _)| *k == c).map(|(k, _)| *k).unwrap_or("tr")
}

/// Max files kept in the on-disk cache; pruned down to [`DISK_KEEP`].
const DISK_MAX: usize = 500;
const DISK_KEEP: usize = 400;
/// Translations kept in memory on the worker thread.
const MEM_MAX: usize = 16;
/// Lyrics larger than this are not translated (protects quotas / memory).
const MAX_CHARS: usize = 12_000;
/// MyMemory: max bytes of `q` per request, and max requests per song.
const MYMEMORY_CHUNK: usize = 450;
const MYMEMORY_MAX_CHUNKS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// One entry per input line ("" where there is nothing to show).
    Lines(Vec<String>),
    /// The lyrics are already in the target language.
    Same,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Job {
    pub video_id: String,
    pub target: String,
    pub lines: Vec<String>,
}

// ------------------------------------------------------------------ worker

static QUEUE: OnceLock<Sender<Job>> = OnceLock::new();

/// Queue a translation. The result is delivered on the UI thread to
/// `Controller::on_lyrics_translated`.
pub fn submit(job: Job) {
    let tx = QUEUE.get_or_init(|| {
        let (tx, rx) = unbounded::<Job>();
        let cache_dir = crate::config::dir().map(|d| d.join("lyrics-tr"));
        let spawned = std::thread::Builder::new()
            .name("ytm-translate".into())
            .spawn(move || worker(rx, cache_dir));
        if let Err(e) = spawned {
            log::error!("failed to spawn translate thread: {e}");
        }
        tx
    });
    let _ = tx.send(job);
}

fn worker(rx: Receiver<Job>, cache_dir: Option<PathBuf>) {
    let agent = agent();
    let mut mem: VecDeque<(String, Entry)> = VecDeque::new();
    while let Ok(mut job) = rx.recv() {
        // only the newest job matters
        while let Ok(newer) = rx.try_recv() {
            job = newer;
        }
        let outcome = translate_cached(&agent, &job, cache_dir.as_deref(), &mut mem);
        let Job { video_id, target, .. } = job;
        let _ = slint::invoke_from_event_loop(move || {
            crate::controller::dispatch(move |c| c.on_lyrics_translated(video_id, target, outcome))
        });
    }
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(8)))
        .timeout_global(Some(Duration::from_secs(20)))
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36")
        .build()
        .into()
}

// ------------------------------------------------------------------- cache

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Entry {
    /// Hash of the source lines: a changed lyric text invalidates the entry.
    src: u64,
    same: bool,
    lines: Vec<String>,
}

impl Entry {
    fn outcome(&self) -> Outcome {
        if self.same {
            Outcome::Same
        } else {
            Outcome::Lines(self.lines.clone())
        }
    }
}

fn fnv1a(parts: &[&str]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.bytes().chain(std::iter::once(0u8)) {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn lines_hash(lines: &[String]) -> u64 {
    let v: Vec<&str> = lines.iter().map(String::as_str).collect();
    fnv1a(&v)
}

fn cache_key(video_id: &str, target: &str) -> String {
    format!("{:016x}-{}", fnv1a(&[video_id]), target)
}

fn read_disk(dir: &Path, key: &str) -> Option<Entry> {
    let text = std::fs::read_to_string(dir.join(format!("{key}.json"))).ok()?;
    serde_json::from_str(&text).ok()
}

fn write_disk(dir: &Path, key: &str, e: &Entry) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let Ok(json) = serde_json::to_string(e) else { return };
    let path = dir.join(format!("{key}.json"));
    let tmp = dir.join(format!("{key}.json.tmp"));
    if std::fs::write(&tmp, json).is_ok() && std::fs::rename(&tmp, &path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    prune_disk(dir, DISK_MAX, DISK_KEEP);
}

/// When `dir` holds more than `max` cache files, delete the oldest until `keep` remain.
fn prune_disk(dir: &Path, max: usize, keep: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = rd
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= max {
        return;
    }
    files.sort_by_key(|(t, _)| *t);
    let drop_n = files.len() - keep;
    for (_, p) in files.into_iter().take(drop_n) {
        let _ = std::fs::remove_file(p);
    }
}

fn translate_cached(
    agent: &ureq::Agent,
    job: &Job,
    cache_dir: Option<&Path>,
    mem: &mut VecDeque<(String, Entry)>,
) -> Outcome {
    let key = cache_key(&job.video_id, &job.target);
    let src = lines_hash(&job.lines);
    if let Some(pos) = mem.iter().position(|(k, e)| *k == key && e.src == src) {
        return mem[pos].1.outcome();
    }
    if let Some(e) = cache_dir.and_then(|d| read_disk(d, &key)).filter(|e| e.src == src) {
        let out = e.outcome();
        remember(mem, key, e);
        return out;
    }
    let out = translate_lines(agent, &job.lines, &job.target);
    let entry = match &out {
        Outcome::Lines(lines) => Entry { src, same: false, lines: lines.clone() },
        Outcome::Same => Entry { src, same: true, lines: Vec::new() },
        Outcome::Failed(_) => return out, // retried next time
    };
    if let Some(d) = cache_dir {
        write_disk(d, &key, &entry);
    }
    remember(mem, key, entry);
    out
}

fn remember(mem: &mut VecDeque<(String, Entry)>, key: String, e: Entry) {
    mem.retain(|(k, _)| *k != key);
    mem.push_back((key, e));
    while mem.len() > MEM_MAX {
        mem.pop_front();
    }
}

// --------------------------------------------------------------- services

/// Whether a line has anything worth translating.
fn has_words(s: &str) -> bool {
    s.chars().any(char::is_alphabetic)
}

/// Same base language ("en-GB" vs "en")?
fn same_lang(detected: &str, target: &str) -> bool {
    let base = |s: &str| s.split(['-', '_']).next().unwrap_or("").trim().to_ascii_lowercase();
    !detected.trim().is_empty() && base(detected) == base(target)
}

fn translate_lines(agent: &ureq::Agent, lines: &[String], target: &str) -> Outcome {
    // only lines with letters are sent, single-line (newlines inside a line would break alignment)
    let idx: Vec<usize> = (0..lines.len()).filter(|&i| has_words(&lines[i])).collect();
    if idx.is_empty() {
        return Outcome::Lines(vec![String::new(); lines.len()]);
    }
    let sent: Vec<String> = idx.iter().map(|&i| lines[i].replace(['\n', '\r'], " ").trim().to_owned()).collect();
    if sent.iter().map(|s| s.chars().count() + 1).sum::<usize>() > MAX_CHARS {
        return Outcome::Failed("söz çok uzun".into());
    }
    let res = match google(agent, &sent, target) {
        Ok(r) => Ok(r),
        Err(e) => {
            log::warn!("lyrics translate: google failed ({e}), trying MyMemory");
            mymemory(agent, &sent, target).map_err(|e2| format!("{e}; {e2}"))
        }
    };
    match res {
        Err(e) => {
            log::warn!("lyrics translate failed: {e}");
            Outcome::Failed(e)
        }
        Ok((detected, _)) if same_lang(&detected, target) => Outcome::Same,
        Ok((_, translated)) => {
            let mut out = vec![String::new(); lines.len()];
            for (&i, (orig, tr)) in idx.iter().zip(sent.iter().zip(translated)) {
                // identical text (names, "oh oh") adds nothing under the line
                if !tr.trim().eq_ignore_ascii_case(orig.trim()) {
                    out[i] = tr;
                }
            }
            Outcome::Lines(out)
        }
    }
}

/// Google keyless endpoint. Returns (detected source language, translated lines).
fn google(agent: &ureq::Agent, lines: &[String], target: &str) -> Result<(String, Vec<String>), String> {
    let text = lines.join("\n");
    let mut resp = agent
        .post("https://translate.googleapis.com/translate_a/single")
        .query("client", "gtx")
        .query("sl", "auto")
        .query("tl", target)
        .query("dt", "t")
        .send_form([("q", text.as_str())])
        .map_err(|e| format!("google: {e}"))?;
    let body = resp
        .body_mut()
        .with_config()
        .limit(2 * 1024 * 1024)
        .read_to_string()
        .map_err(|e| format!("google: {e}"))?;
    parse_google(&body, lines.len())
}

fn parse_google(body: &str, expected: usize) -> Result<(String, Vec<String>), String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|_| "google: beklenmeyen yanıt".to_string())?;
    let segs = v.get(0).and_then(|s| s.as_array()).ok_or("google: çeviri yok")?;
    let joined: String = segs.iter().filter_map(|s| s.get(0).and_then(|t| t.as_str())).collect();
    let detected = v.get(2).and_then(|d| d.as_str()).unwrap_or_default().to_owned();
    let out = split_aligned(&joined, expected).ok_or("google: satır sayısı tutmadı")?;
    Ok((detected, out))
}

/// Split a translated block back into lines; `None` when the count differs.
fn split_aligned(text: &str, expected: usize) -> Option<Vec<String>> {
    let out: Vec<String> = text.trim_end_matches(['\n', '\r']).split('\n').map(|l| l.trim().to_owned()).collect();
    (out.len() == expected).then_some(out)
}

/// MyMemory fallback: chunks of whole lines, each under 500 bytes.
fn mymemory(agent: &ureq::Agent, lines: &[String], target: &str) -> Result<(String, Vec<String>), String> {
    let chunks = chunk_lines(lines, MYMEMORY_CHUNK);
    if chunks.len() > MYMEMORY_MAX_CHUNKS {
        return Err("mymemory: söz çok uzun".into());
    }
    let pair = format!("autodetect|{target}");
    let mut detected = String::new();
    let mut out = Vec::with_capacity(lines.len());
    for chunk in chunks {
        let q = chunk.join("\n");
        let mut resp = agent
            .get("https://api.mymemory.translated.net/get")
            .query("q", &q)
            .query("langpair", &pair)
            .call()
            .map_err(|e| format!("mymemory: {e}"))?;
        let body = resp
            .body_mut()
            .with_config()
            .limit(1024 * 1024)
            .read_to_string()
            .map_err(|e| format!("mymemory: {e}"))?;
        let (det, part) = parse_mymemory(&body, chunk.len())?;
        if detected.is_empty() {
            detected = det;
        }
        out.extend(part);
    }
    Ok((detected, out))
}

fn parse_mymemory(body: &str, expected: usize) -> Result<(String, Vec<String>), String> {
    let v: serde_json::Value = serde_json::from_str(body).map_err(|_| "mymemory: beklenmeyen yanıt".to_string())?;
    let status = v.get("responseStatus").and_then(|s| s.as_u64().or_else(|| s.as_str()?.parse().ok())).unwrap_or(0);
    let data = v.get("responseData").ok_or("mymemory: çeviri yok")?;
    let text = data.get("translatedText").and_then(|t| t.as_str()).unwrap_or_default();
    if status != 200 || text.contains("MYMEMORY WARNING") {
        return Err(format!("mymemory: durum {status}"));
    }
    let detected = data.get("detectedLanguage").and_then(|d| d.as_str()).unwrap_or_default().to_owned();
    let out = split_aligned(text, expected).ok_or("mymemory: satır sayısı tutmadı")?;
    Ok((detected, out))
}

/// Group lines so each group's `\n`-joined text stays within `max_bytes`
/// (a single longer line becomes its own group).
fn chunk_lines(lines: &[String], max_bytes: usize) -> Vec<Vec<String>> {
    let mut chunks: Vec<Vec<String>> = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let mut size = 0;
    for l in lines {
        let add = l.len() + usize::from(!cur.is_empty());
        if !cur.is_empty() && size + add > max_bytes {
            chunks.push(std::mem::take(&mut cur));
            size = 0;
        }
        size += l.len() + usize::from(!cur.is_empty());
        cur.push(l.clone());
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_google_response_and_keeps_alignment() {
        let body = r#"[[["Merhaba karanlık\n","Hello darkness\n",null,null,10],["eski dostum","my old friend",null,null,10]],null,"en",null,null,null,1.0]"#;
        let (det, lines) = parse_google(body, 2).unwrap();
        assert_eq!(det, "en");
        assert_eq!(lines, s(&["Merhaba karanlık", "eski dostum"]));
        assert!(parse_google(body, 3).is_err(), "line count mismatch is rejected");
        assert!(parse_google("<html>captcha</html>", 2).is_err());
    }

    #[test]
    fn parses_mymemory_and_quota_warning() {
        let ok = r#"{"responseData":{"translatedText":"bir\niki","detectedLanguage":"en-GB"},"responseStatus":200}"#;
        assert_eq!(parse_mymemory(ok, 2).unwrap(), ("en-GB".into(), s(&["bir", "iki"])));
        let quota = r#"{"responseData":{"translatedText":"MYMEMORY WARNING: YOU USED ALL AVAILABLE FREE TRANSLATIONS FOR TODAY"},"responseStatus":429}"#;
        assert!(parse_mymemory(quota, 1).is_err());
    }

    #[test]
    fn chunks_respect_byte_limit() {
        let lines: Vec<String> = (0..30).map(|i| format!("line number {i} with some words")).collect();
        let chunks = chunk_lines(&lines, 120);
        assert!(chunks.len() > 1);
        assert_eq!(chunks.concat(), lines);
        for c in &chunks {
            assert!(c.join("\n").len() <= 120);
        }
        let long = vec!["x".repeat(600)];
        assert_eq!(chunk_lines(&long, 120).len(), 1);
    }

    #[test]
    fn language_helpers() {
        assert!(same_lang("en-GB", "en"));
        assert!(same_lang("TR", "tr"));
        assert!(!same_lang("", "tr"));
        assert!(!same_lang("en", "tr"));
        assert_eq!(normalize_target("DE"), "de");
        assert_eq!(normalize_target("xx"), "tr");
        assert_eq!(language_name("tr"), "Türkçe");
        assert!(!has_words("♪ ♪"));
        assert!(has_words("Ağla"));
    }

    #[test]
    fn disk_cache_roundtrip_and_prune() {
        let dir = std::env::temp_dir().join(format!("ytm-tr-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let e = Entry { src: 7, same: false, lines: s(&["a", ""]) };
        let key = cache_key("abc", "tr");
        write_disk(&dir, &key, &e);
        assert_eq!(read_disk(&dir, &key), Some(e));
        for i in 0..12 {
            std::fs::write(dir.join(format!("f{i}.json")), "{}").unwrap();
        }
        prune_disk(&dir, 10, 5);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cached_entry_skips_network_and_detects_changed_lyrics() {
        let dir = std::env::temp_dir().join(format!("ytm-tr-test2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lines = s(&["Hello", "World"]);
        let job = Job { video_id: "vid".into(), target: "tr".into(), lines: lines.clone() };
        let key = cache_key("vid", "tr");
        write_disk(&dir, &key, &Entry { src: lines_hash(&lines), same: false, lines: s(&["Merhaba", "Dünya"]) });
        let mut mem = VecDeque::new();
        // an agent pointed nowhere: a cache hit must not need the network
        let out = translate_cached(&agent(), &job, Some(&dir), &mut mem);
        assert_eq!(out, Outcome::Lines(s(&["Merhaba", "Dünya"])));
        assert_eq!(mem.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
