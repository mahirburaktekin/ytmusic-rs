//! Chunked HTTP Range downloader that fills a [`SharedBuffer`].
//!
//! Fetch a short song in one streaming Range request when its size is known.
//! Larger files start with 512 KiB, followed by 2 MiB chunks. Between reads
//! the downloader checks whether a reader is blocked on a byte this request
//! will not deliver (e.g. symphonia seeking to a `moov` atom at the end); if
//! so it drops the request and fetches that region first.

use std::io::Read;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crate::buffer::{SharedBuffer, MAX_BUFFER_LEN};

/// Size of the very first Range request at offset 0: large enough (~20-30 s of
/// audio) that playback never stalls at second 1 while chunk #2 connects, while
/// `PIECE = 8 KiB` still wakes the decoder on the very first TCP packet.
pub const INITIAL_CHUNK: u64 = 512 * 1024;
/// Bytes per subsequent Range request.
pub const CHUNK: u64 = 2 * 1024 * 1024;
const SINGLE_RANGE_LIMIT: u64 = 6 * 1024 * 1024;
/// Bytes per socket read (and granularity of reader wake-ups / abort checks).
const PIECE: usize = 8 * 1024;
const MAX_RETRIES: u32 = 2;

#[derive(Clone, Debug, PartialEq)]
pub enum DownloadEvent {
    /// Download progress, 0..=1 (throttled to ~1 % steps).
    Progress(f32),
    /// Every byte is present.
    Done,
    /// Fatal failure; the buffer carries the same error.
    Error(String),
}

/// Build the HTTP agent shared by all downloads.
pub fn make_agent(user_agent: &str, use_env_proxy: bool) -> ureq::Agent {
    let mut b = ureq::Agent::config_builder()
        .user_agent(user_agent)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(8)))
        .timeout_per_read(Some(Duration::from_secs(10)))
        .http_status_as_error(true);
    if use_env_proxy {
        b = b.ip_family(ureq::config::IpFamily::Ipv4Only);
    } else {
        b = b.proxy(None);
    }
    b.build().into()
}

/// Start a downloader thread. It exits when the buffer is complete, failed
/// or cancelled ([`SharedBuffer::cancel`]).
pub fn spawn(
    agent: ureq::Agent,
    url: String,
    user_agent: Option<String>,
    buf: Arc<SharedBuffer>,
    on_event: impl Fn(DownloadEvent) + Send + 'static,
) -> thread::JoinHandle<()> {
    thread::Builder::new()
        .name("ytm-download".into())
        .spawn(move || run(&agent, &url, user_agent.as_deref(), &buf, &on_event))
        .expect("spawn download thread")
}

enum FetchErr {
    /// The reader wants another region (or the buffer was cancelled).
    Aborted,
    Retry(String),
    Fatal(String),
}

fn run(
    agent: &ureq::Agent,
    url: &str,
    user_agent: Option<&str>,
    buf: &SharedBuffer,
    on_event: &dyn Fn(DownloadEvent),
) {
    let mut failures = 0u32;
    let mut last_reported = -1.0f32;
    let mut first = true;
    loop {
        if buf.is_cancelled() {
            return;
        }
        let max_chunk = if first && !buf.contains(0) {
            buf.content_len().filter(|&len| len <= SINGLE_RANGE_LIMIT).unwrap_or(INITIAL_CHUNK)
        } else {
            CHUNK
        };
        let (start, end) = match buf.content_len() {
            None => (0, INITIAL_CHUNK),
            Some(_) => match buf.next_request(max_chunk) {
                Some(r) => r,
                None => {
                    on_event(DownloadEvent::Progress(1.0));
                    on_event(DownloadEvent::Done);
                    return;
                }
            },
        };
        match fetch(agent, url, user_agent, buf, start, end, &mut |f| {
            if f - last_reported >= 0.01 {
                last_reported = f;
                on_event(DownloadEvent::Progress(f));
            }
        }) {
            Ok(()) => {
                failures = 0;
                first = false;
            }
            Err(FetchErr::Aborted) => {
                if buf.contains(0) {
                    first = false;
                }
            }
            Err(FetchErr::Retry(msg)) => {
                failures += 1;
                log::warn!("download {start}-{end} failed ({failures}): {msg}");
                if failures > MAX_RETRIES {
                    fail(buf, on_event, msg);
                    return;
                }
                // Cancel-only back-off (ignores `wanted` so we never spin at 0 ms).
                buf.wait_cancel(Duration::from_millis(300 << failures));
            }
            Err(FetchErr::Fatal(msg)) => {
                log::warn!("stream range {start}..{end} rejected: {msg}");
                fail(buf, on_event, msg);
                return;
            }
        }
    }
}

fn fail(buf: &SharedBuffer, on_event: &dyn Fn(DownloadEvent), msg: String) {
    if buf.is_cancelled() {
        return;
    }
    buf.set_error(msg.clone());
    on_event(DownloadEvent::Error(msg));
}

/// Parse `bytes START-END/TOTAL` (TOTAL may be `*`).
pub fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes")?.trim_start();
    let (range, total) = rest.split_once('/')?;
    let (s, _) = range.split_once('-')?;
    let start = s.trim().parse().ok()?;
    let total = total.trim().parse().ok();
    Some((start, total))
}

fn fetch(
    agent: &ureq::Agent,
    url: &str,
    user_agent: Option<&str>,
    buf: &SharedBuffer,
    start: u64,
    end: u64,
    progress: &mut dyn FnMut(f32),
) -> Result<(), FetchErr> {
    let mut req = agent
        .get(url)
        .header("Range", format!("bytes={}-{}", start, end - 1));
    if let Some(ua) = user_agent {
        req = req.header("User-Agent", ua);
    }
    let resp = req.call().map_err(|e| match e {
        ureq::Error::StatusCode(c) if c == 429 || c >= 500 => FetchErr::Retry(format!("HTTP {c}")),
        ureq::Error::StatusCode(c) => FetchErr::Fatal(format!("HTTP {c}")),
        e => FetchErr::Retry(e.to_string()),
    })?;
    let header = |name: &str| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_owned);
    let partial = resp.status().as_u16() == 206;
    let (mut offset, total) = if partial {
        header("content-range")
            .as_deref()
            .and_then(parse_content_range)
            .ok_or_else(|| FetchErr::Fatal("bad Content-Range".into()))?
    } else {
        // Server ignored Range: the body is the whole file.
        (0, header("content-length").and_then(|v| v.parse().ok()))
    };
    if buf.content_len().is_none() {
        match total {
            Some(t) => {
                if t > MAX_BUFFER_LEN {
                    return Err(FetchErr::Fatal(format!("content length too large: {t} bytes")));
                }
                buf.set_len(t);
            }
            None => return read_unknown_length(resp, buf),
        }
    }
    let mut reader = resp.into_body().into_reader();
    let mut piece = vec![0u8; PIECE];
    let req_end = if partial { end } else { u64::MAX };
    let mut written = 0u64;
    loop {
        if buf.is_cancelled() {
            return Err(FetchErr::Aborted);
        }
        let n = match reader.read(&mut piece) {
            Ok(0) => break,
            Ok(k) => k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(FetchErr::Retry(e.to_string())),
        };
        buf.write_at(offset, &piece[..n]);
        offset += n as u64;
        written += n as u64;
        progress(buf.fraction());
        if buf.is_cancelled() {
            return Err(FetchErr::Aborted);
        }
        // A seek to a distant byte should not wait behind a long sequential read.
        if partial {
            if let Some(w) = buf.wanted() {
                if w < offset || w >= req_end || w.saturating_sub(offset) > INITIAL_CHUNK {
                    return Err(FetchErr::Aborted);
                }
            }
        }
    }
    if buf.is_cancelled() {
        return Err(FetchErr::Aborted);
    }
    // Guard against empty or mismatched 206 responses causing an infinite loop.
    if !buf.is_complete() && (written == 0 || !buf.contains(start)) {
        return Err(FetchErr::Retry("no progress".into()));
    }
    Ok(())
}

/// Fallback for a 200 response without Content-Length.
fn read_unknown_length(resp: ureq::http::Response<ureq::Body>, buf: &SharedBuffer) -> Result<(), FetchErr> {
    let mut reader = resp.into_body().into_reader();
    let mut all = Vec::new();
    let mut piece = vec![0u8; PIECE];
    loop {
        if buf.is_cancelled() {
            return Err(FetchErr::Aborted);
        }
        let n = match reader.read(&mut piece) {
            Ok(0) => break,
            Ok(k) => k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(FetchErr::Retry(e.to_string())),
        };
        if (all.len() + n) as u64 > MAX_BUFFER_LEN {
            return Err(FetchErr::Fatal(format!("content length exceeds limit ({MAX_BUFFER_LEN} bytes)")));
        }
        all.extend_from_slice(&piece[..n]);
    }
    if buf.is_cancelled() {
        return Err(FetchErr::Aborted);
    }
    buf.set_len(all.len() as u64);
    buf.write_at(0, &all);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::buffer::BufferReader;
    use std::io::{BufRead, BufReader, Seek, SeekFrom, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    #[test]
    fn content_range() {
        assert_eq!(parse_content_range("bytes 0-1023/4096"), Some((0, Some(4096))));
        assert_eq!(parse_content_range("bytes 100-199/*"), Some((100, None)));
        assert_eq!(parse_content_range("items 1-2/3"), None);
    }

    /// Minimal HTTP/1.1 server on localhost that honours `Range` and logs
    /// the requested ranges. `status` overrides every response (e.g. 403).
    pub(crate) fn serve(data: Vec<u8>, status: Option<u16>) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let log2 = log.clone();
        thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let data = data.clone();
                let log = log2.clone();
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    loop {
                        let mut range = None;
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        loop {
                            let mut h = String::new();
                            if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                                break;
                            }
                            if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                                let (a, b) = v.trim().split_once('-').unwrap();
                                range = Some((a.parse::<usize>().unwrap(), b.parse::<usize>().unwrap()));
                            }
                        }
                        if let Some(code) = status {
                            let _ = write!(s, "HTTP/1.1 {code} Nope\r\nContent-Length: 0\r\n\r\n");
                            continue;
                        }
                        let (a, b) = range.unwrap_or((0, data.len() - 1));
                        let b = b.min(data.len() - 1);
                        log.lock().unwrap().push(format!("{a}-{b}"));
                        let body = &data[a..=b];
                        let _ = write!(
                            s,
                            "HTTP/1.1 206 Partial\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\n\r\n",
                            body.len(),
                            data.len()
                        );
                        let _ = s.write_all(body);
                    }
                });
            }
        });
        (format!("http://{addr}/audio"), log)
    }

    #[test]
    fn known_short_song_streams_in_one_request() {
        let len = 3_046_896;
        let (url, log) = serve(vec![1; len], None);
        let buf = SharedBuffer::new(Some(len as u64));
        spawn(make_agent("test", false), url, None, buf.clone(), |_| {}).join().unwrap();
        assert!(buf.is_complete());
        assert_eq!(*log.lock().unwrap(), ["0-3046895"]);
    }

    #[test]
    fn downloads_in_chunks_and_jumps_to_tail() {
        let data: Vec<u8> = (0..7_500_000u32).map(|i| (i % 253) as u8).collect();
        let (url, log) = serve(data.clone(), None);
        let buf = SharedBuffer::new(None);
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev2 = events.clone();
        let h = spawn(make_agent("test", false), url, None, buf.clone(), move |e| {
            ev2.lock().unwrap().push(e);
        });
        let mut r = BufferReader::new(buf.clone(), Default::default()).unwrap();
        assert_eq!(buf.content_len(), Some(7_500_000));
        r.seek(SeekFrom::End(-10)).unwrap();
        let mut tail = [0u8; 10];
        r.read_exact(&mut tail).unwrap();
        assert_eq!(&tail[..], &data[data.len() - 10..]);
        h.join().unwrap();
        assert!(buf.is_complete());
        r.seek(SeekFrom::Start(0)).unwrap();
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(all, data);
        let log = log.lock().unwrap();
        assert_eq!(log[0], format!("0-{}", INITIAL_CHUNK - 1));
        // No request larger than one chunk.
        for r in log.iter() {
            let (a, b) = r.split_once('-').unwrap();
            assert!(b.parse::<u64>().unwrap() - a.parse::<u64>().unwrap() < CHUNK);
        }
        // The tail was requested before the file finished sequentially.
        let tail_at = log.iter().position(|r| r.starts_with("7499990-")).expect("tail range");
        assert!(tail_at <= 2, "{log:?}");
        let ev = events.lock().unwrap();
        assert_eq!(ev.last(), Some(&DownloadEvent::Done));
    }

    #[test]
    fn http_error_is_reported() {
        let (url, _) = serve(vec![0; 10], Some(403));
        let buf = SharedBuffer::new(Some(10));
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev2 = events.clone();
        spawn(make_agent("test", false), url, None, buf.clone(), move |e| {
            ev2.lock().unwrap().push(e);
        })
        .join()
        .unwrap();
        assert_eq!(events.lock().unwrap().as_slice(), &[DownloadEvent::Error("HTTP 403".into())]);
        let mut r = BufferReader::new(buf, Default::default()).unwrap();
        assert!(r.read(&mut [0; 4]).is_err());
    }

    #[test]
    fn per_download_user_agent_is_sent() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let seen_ua = Arc::new(Mutex::new(None::<String>));
        let seen_ua2 = seen_ua.clone();
        thread::spawn(move || {
            if let Ok((mut s, _)) = l.accept() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                let _ = r.read_line(&mut line);
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = h.split_once(':') {
                        if k.eq_ignore_ascii_case("user-agent") {
                            *seen_ua2.lock().unwrap() = Some(v.trim().to_string());
                        }
                    }
                }
                let body = b"hello";
                let _ = write!(
                    s,
                    "HTTP/1.1 206 Partial\r\nContent-Length: {}\r\nContent-Range: bytes 0-4/5\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(body);
            }
        });
        let buf = SharedBuffer::new(None);
        spawn(
            make_agent("default-ua", false),
            format!("http://{addr}/audio"),
            Some("custom-android-vr-ua".into()),
            buf.clone(),
            |_| {},
        )
        .join()
        .unwrap();
        assert!(buf.is_complete());
        assert_eq!(seen_ua.lock().unwrap().as_deref(), Some("custom-android-vr-ua"));
    }

    #[test]
    fn empty_206_does_not_infinite_loop() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        thread::spawn(move || {
            for s in l.incoming().take(5) {
                let Ok(mut s) = s else { continue };
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 {
                    continue;
                }
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                // 206 with 0-byte body for a 100-byte file -> must trigger no-progress retry & fail.
                let _ = write!(
                    s,
                    "HTTP/1.1 206 Partial\r\nContent-Length: 0\r\nContent-Range: bytes 0-99/100\r\nConnection: close\r\n\r\n"
                );
            }
        });
        let buf = SharedBuffer::new(Some(100));
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev2 = events.clone();
        spawn(
            make_agent("test", false),
            format!("http://{addr}/audio"),
            None,
            buf.clone(),
            move |e| ev2.lock().unwrap().push(e),
        )
        .join()
        .unwrap();
        assert_eq!(events.lock().unwrap().as_slice(), &[DownloadEvent::Error("no progress".into())]);
    }
}
