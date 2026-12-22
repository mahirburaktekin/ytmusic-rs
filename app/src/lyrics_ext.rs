//! LRCLib synced lyrics client + Enhanced LRC word-by-word karaoke parser.
//!
//! Fetches synced lyrics from `https://lrclib.net/api/get` (with `/api/search`
//! fallback), caches results in `lrclib-cache.json` under `crate::config::dir()`
//! (capped at 300 entries), parses standard `[mm:ss.xx]` and enhanced
//! `<mm:ss.xx>` word-level timestamps, and provides UTF-8-safe karaoke
//! splitting helpers for Slint rendering.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const LRCLIB_GET_URL: &str = "https://lrclib.net/api/get";
const LRCLIB_SEARCH_URL: &str = "https://lrclib.net/api/search";
const USER_AGENT: &str = "ytmusic-rs/0.1 (https://github.com/mahirburaktekin/ytmusic-rs)";
const CACHE_FILE: &str = "lrclib-cache.json";
const CACHE_MAX_ENTRIES: usize = 300;
const NEGATIVE_CACHE_TTL_SECS: u64 = 24 * 3600;
const DEFAULT_LAST_LINE_MS: u64 = 4_000;

/// Single word (or timed syllable/phrase) inside an enhanced LRC lyric line.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordTiming {
    pub text: String,
    pub start_ms: u64,
    pub end_ms: u64,
}

/// One time-synced lyric line, optionally carrying per-word timings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtLyricLine {
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub words: Vec<WordTiming>,
}

/// Synced lyrics returned from an external provider (e.g. LRCLib).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtLyrics {
    pub lines: Vec<ExtLyricLine>,
    pub source: String,
}

// ------------------------------------------------------------------ LRC parser

/// Parse a timestamp token (`mm:ss`, `mm:ss.xx`, `mm:ss.xxx`, or `mm:ss:xx`)
/// into milliseconds.
fn parse_timestamp_ms(token: &str) -> Option<u64> {
    let token = token.trim();
    let (min_str, rest) = token.split_once(':')?;
    if min_str.is_empty() || !min_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mins: u64 = min_str.parse().ok()?;

    let (sec_str, frac_str) = if let Some((s, f)) = rest.split_once('.') {
        (s, Some(f))
    } else if let Some((s, f)) = rest.split_once(':') {
        (s, Some(f))
    } else {
        (rest, None)
    };

    if sec_str.is_empty() || !sec_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let secs: u64 = sec_str.parse().ok()?;
    if secs >= 60 {
        return None;
    }

    let millis: u64 = match frac_str {
        None => 0,
        Some(f) => {
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            match f.len() {
                1 => f.parse::<u64>().ok()? * 100,
                2 => f.parse::<u64>().ok()? * 10,
                3 => f.parse::<u64>().ok()?,
                _ => f[..3].parse::<u64>().ok()?,
            }
        }
    };

    Some(mins.saturating_mul(60_000).saturating_add(secs * 1_000).saturating_add(millis))
}

fn apply_offset(ts_ms: u64, offset_ms: i64) -> u64 {
    if offset_ms >= 0 {
        ts_ms.saturating_sub(offset_ms as u64)
    } else {
        ts_ms.saturating_add(offset_ms.unsigned_abs())
    }
}

/// Extract enhanced `<mm:ss.xx>` word timings from a single line body.
/// Returns `(plain_text, words, optional_trailing_end_ms)`.
fn parse_enhanced_body(
    body: &str,
    line_start_ms: u64,
    offset_ms: i64,
) -> (String, Vec<WordTiming>, Option<u64>) {
    // Collect valid `<timestamp>` byte spans.
    let mut tags: Vec<(usize, usize, u64)> = Vec::new();
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            if let Some(rel_end) = body[i + 1..].find('>') {
                let close = i + 1 + rel_end;
                let inner = &body[i + 1..close];
                if let Some(ms) = parse_timestamp_ms(inner) {
                    tags.push((i, close + 1, apply_offset(ms, offset_ms)));
                    i = close + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    if tags.is_empty() {
        return (body.trim().to_owned(), Vec::new(), None);
    }

    let mut raw_words: Vec<(u64, String)> = Vec::new();
    let mut trailing_end_ms: Option<u64> = None;

    // Preserve any text appearing before the first `<...>` tag.
    let prefix = body[..tags[0].0].trim();
    if !prefix.is_empty() {
        raw_words.push((line_start_ms, prefix.to_owned()));
    }

    for idx in 0..tags.len() {
        let (_, content_start, ts) = tags[idx];
        let content_end = tags.get(idx + 1).map_or(body.len(), |t| t.0);
        let text = body[content_start..content_end].trim();
        if text.is_empty() {
            // Trailing `<mm:ss.xx>` with no text after it marks the end of the last word.
            if idx + 1 == tags.len() {
                trailing_end_ms = Some(ts);
            }
        } else {
            raw_words.push((ts, text.to_owned()));
        }
    }

    if raw_words.is_empty() {
        return (String::new(), Vec::new(), trailing_end_ms);
    }

    let mut words: Vec<WordTiming> = Vec::with_capacity(raw_words.len());
    for idx in 0..raw_words.len() {
        let (start_ms, ref text) = raw_words[idx];
        let end_ms = if let Some((next_start, _)) = raw_words.get(idx + 1) {
            (*next_start).max(start_ms)
        } else {
            trailing_end_ms.unwrap_or(start_ms).max(start_ms)
        };
        words.push(WordTiming { text: text.clone(), start_ms, end_ms });
    }

    let plain = words.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" ");
    (plain, words, trailing_end_ms)
}

struct RawLine {
    start_ms: u64,
    text: String,
    words: Vec<WordTiming>,
    trailing_end_ms: Option<u64>,
}

/// Parse standard LRC (`[mm:ss.xx]`, `[mm:ss.xxx]`, multi-timestamp lines)
/// and enhanced word-level LRC (`<mm:ss.xx>`) into sorted [`ExtLyricLine`] entries.
pub fn parse_lrc(lrc: &str) -> Vec<ExtLyricLine> {
    let mut offset_ms: i64 = 0;
    let mut raw: Vec<RawLine> = Vec::new();

    for line in lrc.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        // Parse `[offset:+/-ms]` metadata tag if present.
        if let Some(rest) = trimmed.strip_prefix("[offset:").and_then(|s| s.strip_suffix(']')) {
            if let Ok(v) = rest.trim().parse::<i64>() {
                offset_ms = v;
            }
            continue;
        }

        let mut timestamps: Vec<u64> = Vec::new();
        let mut cursor = trimmed;
        while cursor.starts_with('[') {
            let Some(close) = cursor.find(']') else {
                break;
            };
            let inside = &cursor[1..close];
            if let Some(ms) = parse_timestamp_ms(inside) {
                timestamps.push(apply_offset(ms, offset_ms));
                cursor = cursor[close + 1..].trim_start();
            } else {
                break;
            }
        }

        if timestamps.is_empty() {
            continue;
        }

        let first_ts = timestamps[0];
        let (text, base_words, base_trailing) = parse_enhanced_body(cursor, first_ts, offset_ms);

        for (idx, ts) in timestamps.into_iter().enumerate() {
            if idx == 0 {
                raw.push(RawLine {
                    start_ms: ts,
                    text: text.clone(),
                    words: base_words.clone(),
                    trailing_end_ms: base_trailing,
                });
            } else {
                // Shift inline word timings if a multi-timestamp line carried enhanced tags.
                let delta = ts as i64 - first_ts as i64;
                let shift = |ms: u64| -> u64 {
                    if delta >= 0 {
                        ms.saturating_add(delta as u64)
                    } else {
                        ms.saturating_sub(delta.unsigned_abs())
                    }
                };
                let words = base_words
                    .iter()
                    .map(|w| WordTiming {
                        text: w.text.clone(),
                        start_ms: shift(w.start_ms),
                        end_ms: shift(w.end_ms),
                    })
                    .collect();
                raw.push(RawLine {
                    start_ms: ts,
                    text: text.clone(),
                    words,
                    trailing_end_ms: base_trailing.map(shift),
                });
            }
        }
    }

    raw.sort_by_key(|r| r.start_ms);

    let mut out: Vec<ExtLyricLine> = Vec::with_capacity(raw.len());
    for i in 0..raw.len() {
        // Empty timestamp lines act only as explicit end-time markers for the prior line.
        if raw[i].text.is_empty() {
            continue;
        }

        let start_ms = raw[i].start_ms;
        let next_start = raw[i + 1..].iter().find(|r| r.start_ms > start_ms).map(|r| r.start_ms);

        let end_ms = match (raw[i].trailing_end_ms, next_start) {
            (Some(t), Some(n)) if t > start_ms => t.min(n),
            (Some(t), None) if t > start_ms => t,
            (_, Some(n)) => n,
            (_, None) => {
                if let Some(last_w) = raw[i].words.last() {
                    last_w.start_ms.saturating_add(1_000).max(start_ms + DEFAULT_LAST_LINE_MS)
                } else {
                    start_ms.saturating_add(DEFAULT_LAST_LINE_MS)
                }
            }
        };

        let mut words = raw[i].words.clone();
        if let Some(last) = words.last_mut() {
            if last.end_ms <= last.start_ms {
                last.end_ms = end_ms.max(last.start_ms);
            }
        }

        out.push(ExtLyricLine { start_ms, end_ms, text: raw[i].text.clone(), words });
    }

    out
}

// ------------------------------------------------------------------ karaoke helpers

/// Compute normalized playback progress (`0.0..=1.0`) across a lyric line.
///
/// Uses exact [`WordTiming`] spans when available, falling back to linear
/// progression across `[line_start_ms, line_end_ms]`.
pub fn line_progress(
    line_start_ms: u64,
    line_end_ms: u64,
    words: &[WordTiming],
    pos_ms: u64,
) -> f32 {
    if pos_ms <= line_start_ms {
        return 0.0;
    }
    if line_end_ms <= line_start_ms {
        return 1.0;
    }
    if pos_ms >= line_end_ms {
        return 1.0;
    }

    if !words.is_empty() {
        let mut total_weight = 0.0f64;
        let mut done_weight = 0.0f64;
        for w in words {
            let weight = w.text.chars().count().max(1) as f64;
            total_weight += weight;
            if pos_ms >= w.end_ms && w.end_ms > w.start_ms {
                done_weight += weight;
            } else if pos_ms >= w.start_ms {
                let span = w.end_ms.saturating_sub(w.start_ms);
                if span > 0 {
                    let frac = (pos_ms - w.start_ms) as f64 / span as f64;
                    done_weight += weight * frac.clamp(0.0, 1.0);
                } else {
                    done_weight += weight;
                }
            }
        }
        if total_weight > 0.0 {
            return (done_weight / total_weight).clamp(0.0, 1.0) as f32;
        }
    }

    ((pos_ms - line_start_ms) as f64 / (line_end_ms - line_start_ms) as f64).clamp(0.0, 1.0) as f32
}

struct WordSpan {
    end_byte: usize,
    char_len: usize,
}

fn word_spans(line: &str) -> Vec<WordSpan> {
    let mut spans = Vec::new();
    let mut in_word = false;
    let mut char_len = 0usize;

    for (idx, ch) in line.char_indices() {
        if ch.is_whitespace() {
            if in_word {
                spans.push(WordSpan { end_byte: idx, char_len });
                in_word = false;
                char_len = 0;
            }
        } else {
            in_word = true;
            char_len += 1;
        }
    }
    if in_word {
        spans.push(WordSpan { end_byte: line.len(), char_len });
    }
    spans
}

/// Split an active lyric line into `(sung, unsung)` strictly on word boundaries
/// (100% UTF-8 safe for Turkish and any Unicode text) so Slint can render
/// Apple Music–style word-by-word karaoke highlighting.
///
/// Uses exact `words` timings when non-empty; otherwise allocates the line
/// duration proportionally across words weighted by Unicode character length.
pub fn split_sung_unsung(
    line: &str,
    words: &[WordTiming],
    line_start_ms: u64,
    line_end_ms: u64,
    pos_ms: u64,
) -> (String, String) {
    if line.is_empty() {
        return (String::new(), String::new());
    }
    if pos_ms < line_start_ms {
        return (String::new(), line.to_owned());
    }
    if line_end_ms > line_start_ms && pos_ms >= line_end_ms {
        return (line.to_owned(), String::new());
    }

    if !words.is_empty() {
        let mut sung_count = 0usize;
        for (i, w) in words.iter().enumerate() {
            if pos_ms >= w.start_ms {
                sung_count = i + 1;
            }
        }
        if sung_count == 0 {
            return (String::new(), line.to_owned());
        }
        if sung_count >= words.len() {
            return (line.to_owned(), String::new());
        }
        let sung = words[..sung_count]
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let rest = words[sung_count..]
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        return (sung, format!(" {rest}"));
    }

    let spans = word_spans(line);
    if spans.is_empty() {
        return (String::new(), line.to_owned());
    }
    if line_end_ms <= line_start_ms {
        return (line.to_owned(), String::new());
    }

    let total_weight: f64 = spans.iter().map(|s| s.char_len.max(1) as f64).sum();
    let progress = ((pos_ms - line_start_ms) as f64 / (line_end_ms - line_start_ms) as f64)
        .clamp(0.0, 1.0);
    let target = progress * total_weight;

    let mut cum = 0.0f64;
    let mut sung_words = 0usize;
    for span in &spans {
        if cum <= target + 1e-9 {
            sung_words += 1;
        } else {
            break;
        }
        cum += span.char_len.max(1) as f64;
    }

    if sung_words == 0 {
        (String::new(), line.to_owned())
    } else if sung_words >= spans.len() {
        (line.to_owned(), String::new())
    } else {
        let split_at = spans[sung_words - 1].end_byte;
        (line[..split_at].to_owned(), line[split_at..].to_owned())
    }
}

// ------------------------------------------------------------------ LRCLib API

#[derive(Deserialize)]
struct LrcLibRecord {
    #[serde(rename = "trackName", default)]
    track_name: Option<String>,
    #[serde(rename = "artistName", default)]
    artist_name: Option<String>,
    #[serde(default)]
    duration: Option<f64>,
    #[serde(rename = "syncedLyrics", default)]
    synced_lyrics: Option<String>,
}

/// Strip common YouTube Music suffixes like `(Official Video)` or `[Lyrics]`
/// to improve LRCLib match rates.
fn clean_track_title(title: &str) -> String {
    let mut out = title.trim().to_owned();
    for (open, close) in [('(', ')'), ('[', ']')] {
        loop {
            let lower = out.to_ascii_lowercase();
            let mut removed = false;
            let mut search_from = 0usize;
            while let Some(rel_start) = lower[search_from..].find(open) {
                let start = search_from + rel_start;
                let Some(rel_end) = lower[start..].find(close) else {
                    break;
                };
                let end = start + rel_end;
                let inner = &lower[start + 1..end];
                let is_noise = inner.contains("official")
                    || inner.contains("lyric")
                    || inner.contains("audio")
                    || inner.contains("video")
                    || inner.contains("visualizer")
                    || inner.contains("mv")
                    || inner == "hd"
                    || inner == "4k";
                if is_noise {
                    out.replace_range(start..=end, "");
                    out = out.split_whitespace().collect::<Vec<_>>().join(" ");
                    removed = true;
                    break;
                }
                search_from = end + 1;
            }
            if !removed {
                break;
            }
        }
    }
    out.trim().to_owned()
}

fn build_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(6)))
        .timeout_global(Some(Duration::from_secs(12)))
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .build()
        .into()
}

fn record_to_lyrics(rec: &LrcLibRecord, duration_secs: Option<u32>) -> Option<ExtLyrics> {
    let synced = rec.synced_lyrics.as_deref()?.trim();
    if synced.is_empty() {
        return None;
    }
    let mut lines = parse_lrc(synced);
    if lines.is_empty() {
        return None;
    }
    // Clamp last line end time cleanly to known track duration if available.
    if let Some(dur) = duration_secs.filter(|&d| d > 0) {
        let dur_ms = (dur as u64) * 1_000;
        if let Some(last) = lines.last_mut() {
            if dur_ms > last.start_ms {
                last.end_ms = last.end_ms.min(dur_ms);
            }
        }
    }
    Some(ExtLyrics { lines, source: "LRCLib".to_owned() })
}

enum FetchResult {
    Found(ExtLyrics),
    NotFound,
    Error,
}

fn query_lrclib_get(
    agent: &ureq::Agent,
    title: &str,
    artist: &str,
    duration_secs: Option<u32>,
) -> FetchResult {
    let mut req = agent
        .get(LRCLIB_GET_URL)
        .query("track_name", title)
        .query("artist_name", artist);
    let dur_str;
    if let Some(d) = duration_secs.filter(|&d| d > 0) {
        dur_str = d.to_string();
        req = req.query("duration", &dur_str);
    }
    let mut resp = match req.call() {
        Ok(r) => r,
        Err(e) => {
            log::debug!("lrclib /api/get network error: {e}");
            return FetchResult::Error;
        }
    };
    match resp.status().as_u16() {
        200 => {
            let Ok(body) = resp.body_mut().with_config().limit(1024 * 1024).read_to_string() else {
                return FetchResult::Error;
            };
            match serde_json::from_str::<LrcLibRecord>(&body) {
                Ok(rec) => match record_to_lyrics(&rec, duration_secs) {
                    Some(l) => FetchResult::Found(l),
                    None => FetchResult::NotFound,
                },
                Err(_) => FetchResult::NotFound,
            }
        }
        404 => FetchResult::NotFound,
        s => {
            log::debug!("lrclib /api/get HTTP {s}");
            FetchResult::Error
        }
    }
}

fn pick_best_search_record<'a>(
    records: &'a [LrcLibRecord],
    title: &str,
    artist: &str,
    duration_secs: Option<u32>,
) -> Option<&'a LrcLibRecord> {
    let title_l = title.to_lowercase();
    let artist_l = artist.to_lowercase();

    records
        .iter()
        .filter(|r| r.synced_lyrics.as_deref().is_some_and(|s| !s.trim().is_empty()))
        .filter(|r| {
            // Reject wildly mismatched durations when duration is known.
            match (duration_secs.filter(|&d| d > 0), r.duration) {
                (Some(want), Some(got)) if got > 0.0 => (got - want as f64).abs() <= 20.0,
                _ => true,
            }
        })
        .min_by_key(|r| {
            let mut score: i64 = 0;
            if let (Some(want), Some(got)) = (duration_secs.filter(|&d| d > 0), r.duration) {
                score += ((got - want as f64).abs() * 10.0) as i64;
            }
            let rt = r.track_name.as_deref().unwrap_or("").to_lowercase();
            let ra = r.artist_name.as_deref().unwrap_or("").to_lowercase();
            if rt != title_l && !rt.contains(&title_l) && !title_l.contains(&rt) {
                score += 200;
            }
            if !artist_l.is_empty() && ra != artist_l && !ra.contains(&artist_l) && !artist_l.contains(&ra) {
                score += 150;
            }
            score
        })
}

fn query_lrclib_search(
    agent: &ureq::Agent,
    title: &str,
    artist: &str,
    duration_secs: Option<u32>,
) -> FetchResult {
    let q = if artist.is_empty() {
        title.to_owned()
    } else {
        format!("{artist} {title}")
    };
    let mut resp = match agent.get(LRCLIB_SEARCH_URL).query("q", &q).call() {
        Ok(r) => r,
        Err(e) => {
            log::debug!("lrclib /api/search network error: {e}");
            return FetchResult::Error;
        }
    };
    if resp.status().as_u16() != 200 {
        return FetchResult::Error;
    }
    let Ok(body) = resp.body_mut().with_config().limit(2 * 1024 * 1024).read_to_string() else {
        return FetchResult::Error;
    };
    let Ok(records) = serde_json::from_str::<Vec<LrcLibRecord>>(&body) else {
        return FetchResult::NotFound;
    };
    match pick_best_search_record(&records, title, artist, duration_secs)
        .and_then(|r| record_to_lyrics(r, duration_secs))
    {
        Some(lyrics) => FetchResult::Found(lyrics),
        None => FetchResult::NotFound,
    }
}

/// Fetch synced lyrics for a track from LRCLib, consulting and updating the
/// on-disk cache (`lrclib-cache.json`, capped at 300 entries).
///
/// Returns `None` if no synced lyrics are found or if LRCLib is unreachable.
pub fn fetch_lrclib(title: &str, artist: &str, duration_secs: Option<u32>) -> Option<ExtLyrics> {
    let clean_title = clean_track_title(title);
    let clean_artist = artist.trim();
    if clean_title.is_empty() {
        return None;
    }

    let key = cache_key(&clean_title, clean_artist, duration_secs);
    let cache_path = crate::config::dir().map(|d| d.join(CACHE_FILE));
    let now = unix_now();

    if let Some(cached) = cache_lookup(cache_path.as_deref(), &key, now) {
        return cached;
    }

    let agent = build_agent();
    let res = if !clean_artist.is_empty() {
        match query_lrclib_get(&agent, &clean_title, clean_artist, duration_secs) {
            FetchResult::Found(l) => FetchResult::Found(l),
            FetchResult::NotFound => query_lrclib_search(&agent, &clean_title, clean_artist, duration_secs),
            FetchResult::Error => FetchResult::Error,
        }
    } else {
        query_lrclib_search(&agent, &clean_title, clean_artist, duration_secs)
    };

    match res {
        FetchResult::Found(lyrics) => {
            cache_store(cache_path.as_deref(), key, Some(lyrics.clone()), now);
            Some(lyrics)
        }
        FetchResult::NotFound => {
            cache_store(cache_path.as_deref(), key, None, now);
            None
        }
        FetchResult::Error => None,
    }
}

// ------------------------------------------------------------------ disk cache

#[derive(Clone, Serialize, Deserialize)]
struct CacheEntry {
    accessed_unix: u64,
    lyrics: Option<ExtLyrics>,
}

#[derive(Default, Serialize, Deserialize)]
struct DiskCache {
    entries: HashMap<String, CacheEntry>,
}

impl DiskCache {
    fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str::<DiskCache>(&s).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) {
        if let Some(parent) = path.parent() {
            if std::fs::create_dir_all(parent).is_err() {
                return;
            }
        }
        let Ok(json) = serde_json::to_string(self) else {
            return;
        };
        let tmp = PathBuf::from(format!("{}.tmp", path.display()));
        if std::fs::write(&tmp, &json).is_ok() && std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::write(path, &json);
            let _ = std::fs::remove_file(&tmp);
        }
    }

    fn insert_capped(&mut self, key: String, lyrics: Option<ExtLyrics>, now: u64, max: usize) {
        self.entries.insert(key, CacheEntry { accessed_unix: now, lyrics });
        if self.entries.len() > max {
            let mut order: Vec<(String, u64)> = self
                .entries
                .iter()
                .map(|(k, v)| (k.clone(), v.accessed_unix))
                .collect();
            order.sort_by_key(|(_, ts)| *ts);
            let remove_n = self.entries.len() - max;
            for (k, _) in order.into_iter().take(remove_n) {
                self.entries.remove(&k);
            }
        }
    }
}

static CACHE_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn cache_lock() -> &'static Mutex<()> {
    CACHE_LOCK.get_or_init(|| Mutex::new(()))
}

fn cache_key(title: &str, artist: &str, duration_secs: Option<u32>) -> String {
    format!(
        "{}|{}|{}",
        artist.trim().to_lowercase(),
        title.trim().to_lowercase(),
        duration_secs.unwrap_or(0)
    )
}

/// Returns `Some(cached_option)` on cache hit, `None` on cache miss.
fn cache_lookup(path: Option<&Path>, key: &str, now: u64) -> Option<Option<ExtLyrics>> {
    let path = path?;
    let _guard = cache_lock().lock().ok()?;
    let mut cache = DiskCache::load(path);
    let entry = cache.entries.get_mut(key)?;
    if entry.lyrics.is_none() && now.saturating_sub(entry.accessed_unix) >= NEGATIVE_CACHE_TTL_SECS {
        return None;
    }
    entry.accessed_unix = now;
    let out = entry.lyrics.clone();
    cache.save(path);
    Some(out)
}

fn cache_store(path: Option<&Path>, key: String, lyrics: Option<ExtLyrics>, now: u64) {
    let Some(path) = path else { return };
    let Ok(_guard) = cache_lock().lock() else { return };
    let mut cache = DiskCache::load(path);
    cache.insert_capped(key, lyrics, now, CACHE_MAX_ENTRIES);
    cache.save(path);
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_lrc_centiseconds_and_milliseconds() {
        let lrc = "\
[ar:Queen]
[ti:Bohemian Rhapsody]
[00:05.50] Is this the real life?
[00:08.125] Is this just fantasy?
[00:12.00]
[00:20.00] Caught in a landslide
";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 3);

        assert_eq!(lines[0].start_ms, 5_500);
        assert_eq!(lines[0].end_ms, 8_125);
        assert_eq!(lines[0].text, "Is this the real life?");
        assert!(lines[0].words.is_empty());

        // Empty [00:12.00] closes line 1 cleanly and is not emitted as a blank line.
        assert_eq!(lines[1].start_ms, 8_125);
        assert_eq!(lines[1].end_ms, 12_000);
        assert_eq!(lines[1].text, "Is this just fantasy?");

        assert_eq!(lines[2].start_ms, 20_000);
        assert_eq!(lines[2].end_ms, 24_000);
        assert_eq!(lines[2].text, "Caught in a landslide");
    }

    #[test]
    fn parses_multi_timestamp_lines_and_sorts_chronologically() {
        let lrc = "\
[00:30.00] Verse two
[00:12.00][01:04.50] Chorus line
[00:05.00] Intro
";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 4);
        assert_eq!(lines[0].start_ms, 5_000);
        assert_eq!(lines[0].text, "Intro");
        assert_eq!(lines[1].start_ms, 12_000);
        assert_eq!(lines[1].end_ms, 30_000);
        assert_eq!(lines[1].text, "Chorus line");
        assert_eq!(lines[2].start_ms, 30_000);
        assert_eq!(lines[2].text, "Verse two");
        assert_eq!(lines[3].start_ms, 64_500);
        assert_eq!(lines[3].text, "Chorus line");
    }

    #[test]
    fn parses_enhanced_word_level_lrc() {
        let lrc = "\
[00:12.00] <00:12.00> Hello <00:12.45> world <00:13.10> tonight <00:14.00>
[00:15.00] <00:15.00> Second <00:15.50> line
";
        let lines = parse_lrc(lrc);
        assert_eq!(lines.len(), 2);

        let l0 = &lines[0];
        assert_eq!(l0.start_ms, 12_000);
        assert_eq!(l0.end_ms, 14_000);
        assert_eq!(l0.text, "Hello world tonight");
        assert_eq!(
            l0.words,
            vec![
                WordTiming { text: "Hello".into(), start_ms: 12_000, end_ms: 12_450 },
                WordTiming { text: "world".into(), start_ms: 12_450, end_ms: 13_100 },
                WordTiming { text: "tonight".into(), start_ms: 13_100, end_ms: 14_000 },
            ]
        );

        let l1 = &lines[1];
        assert_eq!(l1.words.len(), 2);
        assert_eq!(l1.words[0], WordTiming { text: "Second".into(), start_ms: 15_000, end_ms: 15_500 });
        assert_eq!(l1.words[1].start_ms, 15_500);
        assert!(l1.words[1].end_ms > 15_500);
    }

    #[test]
    fn split_sung_unsung_uses_exact_word_timings() {
        let words = vec![
            WordTiming { text: "Hello".into(), start_ms: 12_000, end_ms: 12_450 },
            WordTiming { text: "world".into(), start_ms: 12_450, end_ms: 13_100 },
            WordTiming { text: "tonight".into(), start_ms: 13_100, end_ms: 14_000 },
        ];
        let line = "Hello world tonight";

        assert_eq!(
            split_sung_unsung(line, &words, 12_000, 14_000, 11_999),
            ("".into(), "Hello world tonight".into())
        );
        assert_eq!(
            split_sung_unsung(line, &words, 12_000, 14_000, 12_100),
            ("Hello".into(), " world tonight".into())
        );
        assert_eq!(
            split_sung_unsung(line, &words, 12_000, 14_000, 12_450),
            ("Hello world".into(), " tonight".into())
        );
        assert_eq!(
            split_sung_unsung(line, &words, 12_000, 14_000, 13_500),
            ("Hello world tonight".into(), "".into())
        );

        let p_mid = line_progress(12_000, 14_000, &words, 12_450);
        assert!(p_mid > 0.2 && p_mid < 0.5, "unexpected progress: {p_mid}");
        assert_eq!(line_progress(12_000, 14_000, &words, 11_000), 0.0);
        assert_eq!(line_progress(12_000, 14_000, &words, 14_000), 1.0);
    }

    #[test]
    fn split_sung_unsung_proportional_and_turkish_utf8_safe() {
        let line = "İstanbul'da yağmur yağıyor şimdi çok güzel";
        // Sweep every 50 ms across the line duration to verify UTF-8 boundary safety
        // and lossless reconstruction (`sung + unsung == line`).
        let mut prev_sung_len = 0usize;
        for pos in (9_500..=14_500).step_by(50) {
            let (sung, unsung) = split_sung_unsung(line, &[], 10_000, 14_000, pos);
            assert_eq!(format!("{sung}{unsung}"), line, "mismatch at pos={pos}");
            assert!(sung.len() >= prev_sung_len, "sung regressed at pos={pos}");
            prev_sung_len = sung.len();
        }

        // Before start -> nothing sung; at/after end -> full line sung.
        assert_eq!(
            split_sung_unsung(line, &[], 10_000, 14_000, 9_999),
            ("".into(), line.into())
        );
        assert_eq!(
            split_sung_unsung(line, &[], 10_000, 14_000, 14_000),
            (line.into(), "".into())
        );

        // Mid-line should split cleanly on a Turkish word boundary.
        let (sung_mid, unsung_mid) = split_sung_unsung(line, &[], 10_000, 14_000, 12_000);
        assert!(!sung_mid.is_empty() && !unsung_mid.is_empty());
        assert!(unsung_mid.starts_with(' '));
        assert_eq!(format!("{sung_mid}{unsung_mid}"), line);
    }

    #[test]
    fn clean_title_strips_youtube_video_suffixes() {
        assert_eq!(clean_track_title("Duman - Senden Daha Güzel (Official Video)"), "Duman - Senden Daha Güzel");
        assert_eq!(clean_track_title("Starboy [Official Audio] (4K)"), "Starboy");
        assert_eq!(clean_track_title("Bohemian Rhapsody (Remastered 2011)"), "Bohemian Rhapsody (Remastered 2011)");
    }

    #[test]
    fn disk_cache_round_trip_and_cap_pruning() {
        let mut cache = DiskCache::default();
        for i in 0..310u64 {
            cache.insert_capped(format!("k{i}"), None, 1_000 + i, CACHE_MAX_ENTRIES);
        }
        assert_eq!(cache.entries.len(), CACHE_MAX_ENTRIES);
        assert!(!cache.entries.contains_key("k0"), "oldest entries should be evicted");
        assert!(cache.entries.contains_key("k309"), "newest entries should be kept");

        let path = std::env::temp_dir().join(format!("ytm-lrclib-test-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        cache.save(&path);
        let loaded = DiskCache::load(&path);
        assert_eq!(loaded.entries.len(), CACHE_MAX_ENTRIES);
        let _ = std::fs::remove_file(&path);
    }
}
