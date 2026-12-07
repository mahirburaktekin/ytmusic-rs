//! Shared sparse download buffer.
//!
//! A [`SharedBuffer`] is filled by one downloader thread (possibly out of
//! order, e.g. the `moov` atom at the end of an m4a first) and read by any
//! number of [`BufferReader`]s. A reader that hits a byte that is not there
//! yet records the position it wants ([`SharedBuffer::wanted`]), wakes the
//! downloader and blocks on a condvar until the bytes arrive, the download
//! fails, or the buffer/reader is cancelled.

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use symphonia::core::io::MediaSource;

/// Sanity upper bound on accepted content length (512 MiB) so a bogus
/// Content-Length header can never trigger an OOM panic.
pub const MAX_BUFFER_LEN: u64 = 512 * 1024 * 1024;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Lets the engine unblock a decoder that waits for network bytes when a
/// seek arrives. The engine calls [`Interrupt::request`] with the seek
/// generation *after* queueing the seek; reads fail with [`interrupted`]
/// until the decoder acknowledges that generation with
/// [`Interrupt::handled`]. No stale state: once handled, reads block again.
#[derive(Debug, Default)]
pub struct Interrupt {
    requested: AtomicU64,
    handled: AtomicU64,
}

impl Interrupt {
    pub fn request(&self, gen: u64) {
        self.requested.fetch_max(gen, Ordering::AcqRel);
    }
    pub fn handled(&self, gen: u64) {
        self.handled.fetch_max(gen, Ordering::AcqRel);
    }
    pub fn pending(&self) -> bool {
        self.requested.load(Ordering::Acquire) > self.handled.load(Ordering::Acquire)
    }
}

/// Sorted, non-overlapping, non-adjacent half-open byte intervals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RangeSet {
    ranges: Vec<(u64, u64)>,
}

impl RangeSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mark `[start, end)` as present, merging with neighbours.
    pub fn insert(&mut self, start: u64, end: u64) {
        if start >= end {
            return;
        }
        // First range whose end >= start (could merge with it).
        let i = self.ranges.partition_point(|&(_, e)| e < start);
        // Ranges i..j overlap or touch [start, end).
        let j = self.ranges.partition_point(|&(s, _)| s <= end);
        if i == j {
            self.ranges.insert(i, (start, end));
        } else {
            let s = self.ranges[i].0.min(start);
            let e = self.ranges[j - 1].1.max(end);
            self.ranges.drain(i + 1..j);
            self.ranges[i] = (s, e);
        }
    }

    /// If `pos` is present, the end of the interval that contains it.
    pub fn contiguous_end(&self, pos: u64) -> Option<u64> {
        let i = self.ranges.partition_point(|&(_, e)| e <= pos);
        match self.ranges.get(i) {
            Some(&(s, e)) if s <= pos => Some(e),
            _ => None,
        }
    }

    pub fn contains(&self, pos: u64) -> bool {
        self.contiguous_end(pos).is_some()
    }

    /// First missing interval at or after `from`, bounded by `len`.
    pub fn next_gap(&self, from: u64, len: u64) -> Option<(u64, u64)> {
        let mut pos = from;
        if pos >= len {
            return None;
        }
        if let Some(e) = self.contiguous_end(pos) {
            pos = e;
        }
        if pos >= len {
            return None;
        }
        let i = self.ranges.partition_point(|&(s, _)| s <= pos);
        let end = self.ranges.get(i).map_or(len, |&(s, _)| s.min(len));
        Some((pos, end))
    }

    /// Total number of bytes present.
    pub fn covered(&self) -> u64 {
        self.ranges.iter().map(|&(s, e)| e - s).sum()
    }

    pub fn is_complete(&self, len: u64) -> bool {
        len == 0 || self.ranges.first() == Some(&(0, len))
    }

    pub fn intervals(&self) -> &[(u64, u64)] {
        &self.ranges
    }
}

#[derive(Debug, Default)]
struct State {
    data: Vec<u8>,
    len: Option<u64>,
    ranges: RangeSet,
    /// Position a blocked reader is waiting for.
    wanted: Option<u64>,
    /// Position of the most recent read: the downloader continues from here.
    cursor: u64,
    error: Option<String>,
    cancelled: bool,
}

/// In-memory, sparsely filled copy of one remote file.
#[derive(Debug)]
pub struct SharedBuffer {
    id: u64,
    state: Mutex<State>,
    /// Signalled when data, length, error or cancel changes (readers wait here).
    data_cv: Condvar,
    /// Signalled when a reader wants a missing byte (the downloader waits here).
    want_cv: Condvar,
}

impl SharedBuffer {
    pub fn new(len: Option<u64>) -> Arc<Self> {
        let buf = Arc::new(Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            state: Mutex::new(State::default()),
            data_cv: Condvar::new(),
            want_cv: Condvar::new(),
        });
        if let Some(len) = len {
            buf.set_len(len);
        }
        buf
    }

    /// A buffer that already holds the whole file (tests, disk cache).
    pub fn from_bytes(bytes: Vec<u8>) -> Arc<Self> {
        let buf = Self::new(None);
        {
            let mut st = buf.lock();
            let n = bytes.len() as u64;
            st.data = bytes;
            st.len = Some(n);
            st.ranges.insert(0, n);
        }
        buf
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Set the total length (once known). Allocates the backing storage; the
    /// zeroed allocation is lazily committed by the OS, so untouched regions
    /// cost no RAM. Lengths above [`MAX_BUFFER_LEN`] are rejected as an error.
    pub fn set_len(&self, len: u64) {
        let mut st = self.lock();
        if st.len.is_some() {
            return;
        }
        if len > MAX_BUFFER_LEN {
            st.error = Some(format!("content length too large: {len} bytes"));
            drop(st);
            self.data_cv.notify_all();
            self.want_cv.notify_all();
            return;
        }
        st.len = Some(len);
        st.data = vec![0u8; len as usize];
        drop(st);
        self.data_cv.notify_all();
    }

    pub fn content_len(&self) -> Option<u64> {
        self.lock().len
    }

    pub fn contains(&self, pos: u64) -> bool {
        self.lock().ranges.contains(pos)
    }

    /// Store downloaded bytes at `offset` (clamped to the length).
    pub fn write_at(&self, offset: u64, bytes: &[u8]) {
        let mut st = self.lock();
        let Some(len) = st.len else { return };
        if offset >= len {
            return;
        }
        let n = bytes.len().min((len - offset) as usize);
        let o = offset as usize;
        st.data[o..o + n].copy_from_slice(&bytes[..n]);
        st.ranges.insert(offset, offset + n as u64);
        if let Some(w) = st.wanted {
            if st.ranges.contains(w) {
                st.wanted = None;
            }
        }
        drop(st);
        self.data_cv.notify_all();
    }

    /// Fail the download: blocked and future reads of missing bytes error out.
    pub fn set_error(&self, msg: impl Into<String>) {
        self.lock().error = Some(msg.into());
        self.data_cv.notify_all();
        self.want_cv.notify_all();
    }

    pub fn error(&self) -> Option<String> {
        self.lock().error.clone()
    }

    /// Stop everything: the downloader exits, readers get an error.
    pub fn cancel(&self) {
        self.lock().cancelled = true;
        self.data_cv.notify_all();
        self.want_cv.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        self.lock().cancelled
    }

    pub fn is_complete(&self) -> bool {
        let st = self.lock();
        st.len.is_some_and(|l| st.ranges.is_complete(l))
    }

    /// Fraction of the file downloaded, 0..=1.
    pub fn fraction(&self) -> f32 {
        let st = self.lock();
        match st.len {
            Some(0) => 1.0,
            Some(l) => (st.ranges.covered() as f64 / l as f64) as f32,
            None => 0.0,
        }
    }

    pub fn wanted(&self) -> Option<u64> {
        self.lock().wanted
    }

    pub fn intervals(&self) -> Vec<(u64, u64)> {
        self.lock().ranges.intervals().to_vec()
    }

    /// Next range the downloader should fetch (at most `max_chunk` bytes):
    /// a wanted position first, then the gap after the read cursor, then any
    /// remaining gap from the start. `None` when complete or length unknown.
    pub fn next_request(&self, max_chunk: u64) -> Option<(u64, u64)> {
        let st = self.lock();
        let len = st.len?;
        let gap = st
            .wanted
            .and_then(|w| st.ranges.next_gap(w, len).filter(|g| g.0 == w))
            .or_else(|| st.ranges.next_gap(st.cursor, len))
            .or_else(|| st.ranges.next_gap(0, len))?;
        Some((gap.0, gap.1.min(gap.0 + max_chunk)))
    }

    /// Downloader side: block until a reader wants something, the buffer is
    /// cancelled, or `timeout` passes.
    pub fn wait_for_want(&self, timeout: Duration) {
        let st = self.lock();
        if st.wanted.is_some() || st.cancelled {
            return;
        }
        let _ = self.want_cv.wait_timeout(st, timeout);
    }

    /// Downloader side: sleep for `timeout`, waking early ONLY when the buffer
    /// is cancelled (ignores `wanted` wake-ups so retry backoff never spins).
    pub fn wait_cancel(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut st = self.lock();
        while !st.cancelled {
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                break;
            };
            if rem.is_zero() {
                break;
            }
            let (guard, res) = self
                .want_cv
                .wait_timeout(st, rem)
                .unwrap_or_else(|e| e.into_inner());
            st = guard;
            if res.timed_out() {
                break;
            }
        }
    }

    /// Wait until the total length is known. Errors if cancelled or failed.
    pub fn wait_len(&self, interrupt: Option<&Interrupt>) -> io::Result<u64> {
        let mut st = self.lock();
        loop {
            if st.cancelled {
                return Err(cancelled());
            }
            if let Some(l) = st.len {
                return Ok(l);
            }
            if let Some(e) = &st.error {
                return Err(io::Error::other(e.clone()));
            }
            if interrupt.is_some_and(Interrupt::pending) {
                return Err(interrupted());
            }
            st = self
                .data_cv
                .wait_timeout(st, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Wake every blocked reader (used to deliver an interrupt).
    pub fn wake_readers(&self) {
        // Acquire state mutex first to avoid a lost wakeup with readers that
        // checked `interrupt.pending()` just before sleeping on `data_cv`.
        let _st = self.lock();
        self.data_cv.notify_all();
    }

    /// Blocking read at `pos`. Returns 0 at end of file.
    fn read_at(&self, pos: u64, out: &mut [u8], interrupt: &Interrupt) -> io::Result<usize> {
        let mut st = self.lock();
        loop {
            if st.cancelled {
                return Err(cancelled());
            }
            if let Some(len) = st.len {
                if pos >= len || out.is_empty() {
                    return Ok(0);
                }
                if let Some(end) = st.ranges.contiguous_end(pos) {
                    let n = out.len().min((end - pos) as usize);
                    let p = pos as usize;
                    out[..n].copy_from_slice(&st.data[p..p + n]);
                    st.cursor = pos + n as u64;
                    return Ok(n);
                }
                if st.wanted != Some(pos) {
                    st.wanted = Some(pos);
                    st.cursor = pos;
                    self.want_cv.notify_all();
                }
            }
            if let Some(e) = &st.error {
                return Err(io::Error::other(e.clone()));
            }
            if interrupt.pending() {
                return Err(interrupted());
            }
            st = self
                .data_cv
                .wait_timeout(st, Duration::from_millis(50))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::ConnectionAborted, "download cancelled")
}

/// Error returned by a read that was interrupted on purpose (e.g. a seek
/// request while the decoder waits for network data). Deliberately not
/// `ErrorKind::Interrupted`, which `read_exact` would silently retry.
pub fn interrupted() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, INTERRUPTED_MSG)
}

const INTERRUPTED_MSG: &str = "read interrupted";

pub fn is_interrupted(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::TimedOut && e.to_string() == INTERRUPTED_MSG
}

/// `Read + Seek` view of a [`SharedBuffer`]; symphonia `MediaSource`.
pub struct BufferReader {
    buf: Arc<SharedBuffer>,
    pos: u64,
    len: u64,
    interrupt: Arc<Interrupt>,
    allow_seek: Arc<AtomicBool>,
}

impl BufferReader {
    /// Blocks until the length is known. Defaults to seekable (`allow_seek = true`).
    pub fn new(buf: Arc<SharedBuffer>, interrupt: Arc<Interrupt>) -> io::Result<Self> {
        Self::with_seekable(buf, interrupt, Arc::new(AtomicBool::new(true)))
    }

    /// Blocks until the length is known, using `allow_seek` to dynamically
    /// control [`MediaSource::is_seekable`].
    pub fn with_seekable(
        buf: Arc<SharedBuffer>,
        interrupt: Arc<Interrupt>,
        allow_seek: Arc<AtomicBool>,
    ) -> io::Result<Self> {
        let len = buf.wait_len(Some(&interrupt))?;
        Ok(Self { buf, pos: 0, len, interrupt, allow_seek })
    }

    pub fn position(&self) -> u64 {
        self.pos
    }
}

impl Read for BufferReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.buf.read_at(self.pos, out, &self.interrupt)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for BufferReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let new = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
        };
        match new {
            Some(p) => {
                self.pos = p;
                Ok(p)
            }
            None => Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before start")),
        }
    }
}

impl MediaSource for BufferReader {
    fn is_seekable(&self) -> bool {
        self.allow_seek.load(Ordering::Acquire)
    }
    fn byte_len(&self) -> Option<u64> {
        Some(self.len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use std::time::Instant;

    fn data(n: usize) -> Vec<u8> {
        (0..n).map(|i| (i * 7 % 251) as u8).collect()
    }

    #[test]
    fn rangeset_merge_and_gaps() {
        let mut r = RangeSet::new();
        r.insert(10, 20);
        r.insert(30, 40);
        assert_eq!(r.intervals(), &[(10, 20), (30, 40)]);
        r.insert(20, 25); // touches -> merge
        assert_eq!(r.intervals(), &[(10, 25), (30, 40)]);
        r.insert(5, 35); // spans both
        assert_eq!(r.intervals(), &[(5, 40)]);
        r.insert(50, 60);
        r.insert(0, 1);
        assert_eq!(r.intervals(), &[(0, 1), (5, 40), (50, 60)]);
        assert_eq!(r.covered(), 1 + 35 + 10);
        assert!(r.contains(0) && !r.contains(1) && r.contains(39) && !r.contains(40));
        assert_eq!(r.contiguous_end(7), Some(40));
        assert_eq!(r.next_gap(0, 100), Some((1, 5)));
        assert_eq!(r.next_gap(6, 100), Some((40, 50)));
        assert_eq!(r.next_gap(55, 100), Some((60, 100)));
        assert_eq!(r.next_gap(55, 60), None);
        assert!(!r.is_complete(60));
        r.insert(0, 60);
        assert!(r.is_complete(60));
        r.insert(60, 60); // empty: no-op
        assert_eq!(r.intervals(), &[(0, 60)]);
    }

    #[test]
    fn next_request_priorities() {
        let b = SharedBuffer::new(Some(100));
        assert_eq!(b.next_request(30), Some((0, 30)));
        b.write_at(0, &[1; 30]);
        assert_eq!(b.next_request(30), Some((30, 60)));
        // A reader asks for byte 90 (e.g. moov at the end).
        b.lock().wanted = Some(90);
        assert_eq!(b.next_request(30), Some((90, 100)));
        b.write_at(90, &[1; 10]);
        assert_eq!(b.wanted(), None);
        // Cursor stays where it was; continue there.
        assert_eq!(b.next_request(30), Some((30, 60)));
        b.write_at(30, &[1; 60]);
        assert!(b.is_complete());
        assert_eq!(b.next_request(30), None);
        assert_eq!(b.fraction(), 1.0);
    }

    /// Fake downloader: serves `next_request` ranges with a small delay.
    fn fake_downloader(buf: Arc<SharedBuffer>, src: Vec<u8>, chunk: u64) -> thread::JoinHandle<Vec<(u64, u64)>> {
        thread::spawn(move || {
            let mut log = Vec::new();
            thread::sleep(Duration::from_millis(20));
            buf.set_len(src.len() as u64);
            while !buf.is_cancelled() {
                let Some((s, e)) = buf.next_request(chunk) else { break };
                log.push((s, e));
                thread::sleep(Duration::from_millis(2));
                buf.write_at(s, &src[s as usize..e as usize]);
            }
            log
        })
    }

    #[test]
    fn blocking_read_matches_source() {
        let src = data(200_000);
        let buf = SharedBuffer::new(None);
        let dl = fake_downloader(buf.clone(), src.clone(), 16 * 1024);
        let mut r = BufferReader::new(buf.clone(), Default::default()).unwrap();
        assert_eq!(r.byte_len(), Some(200_000));
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, src);
        dl.join().unwrap();
        assert!(buf.is_complete());
    }

    #[test]
    fn seek_to_end_fetches_tail_first() {
        let src = data(1_000_000);
        let buf = SharedBuffer::new(Some(src.len() as u64));
        let mut r = BufferReader::new(buf.clone(), Default::default()).unwrap();
        // Download slowly from the start; reader jumps to the tail.
        let b2 = buf.clone();
        let s2 = src.clone();
        let dl = thread::spawn(move || {
            let mut log = Vec::new();
            while let Some((s, e)) = b2.next_request(64 * 1024) {
                log.push(s);
                thread::sleep(Duration::from_millis(5));
                b2.write_at(s, &s2[s as usize..e as usize]);
            }
            log
        });
        r.seek(SeekFrom::End(-100)).unwrap();
        let mut tail = [0u8; 100];
        let t = Instant::now();
        r.read_exact(&mut tail).unwrap();
        assert_eq!(&tail[..], &src[src.len() - 100..]);
        assert!(t.elapsed() < Duration::from_millis(500));
        // Back to the start and read everything.
        r.seek(SeekFrom::Start(0)).unwrap();
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(all, src);
        let log = dl.join().unwrap();
        // The tail was fetched early, not after the whole head.
        let tail_idx = log.iter().position(|&s| s == src.len() as u64 - 100).expect("tail requested");
        assert!(tail_idx < 4, "tail fetched late: {log:?}");
        assert!(buf.is_complete());
    }

    #[test]
    fn error_and_cancel_unblock_reader() {
        let buf = SharedBuffer::new(Some(1000));
        let mut r = BufferReader::new(buf.clone(), Default::default()).unwrap();
        let b2 = buf.clone();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            b2.set_error("HTTP 403");
        });
        let err = r.read(&mut [0; 10]).unwrap_err();
        assert!(err.to_string().contains("403"));
        h.join().unwrap();

        let buf = SharedBuffer::new(None);
        let b2 = buf.clone();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            b2.cancel();
        });
        assert!(BufferReader::new(buf, Default::default()).is_err());
        h.join().unwrap();
    }

    #[test]
    fn interrupt_unblocks_once() {
        let buf = SharedBuffer::new(Some(1000));
        let flag = Arc::new(Interrupt::default());
        let mut r = BufferReader::new(buf.clone(), flag.clone()).unwrap();
        let b2 = buf.clone();
        let f2 = flag.clone();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            f2.request(1);
            b2.wake_readers();
        });
        let e = r.read(&mut [0; 4]).unwrap_err();
        assert!(is_interrupted(&e));
        assert!(is_interrupted(&r.read(&mut [0; 4]).unwrap_err())); // until handled
        flag.handled(1);
        h.join().unwrap();
        buf.write_at(0, &[9; 1000]);
        let mut x = [0; 4];
        r.read_exact(&mut x).unwrap();
        assert_eq!(x, [9; 4]);
        // EOF
        r.seek(SeekFrom::Start(1000)).unwrap();
        assert_eq!(r.read(&mut x).unwrap(), 0);
    }

    #[test]
    fn sparse_reads_partial_until_gap() {
        let buf = SharedBuffer::new(Some(100));
        buf.write_at(0, &[1; 10]);
        buf.write_at(20, &[2; 10]);
        let mut r = BufferReader::new(buf.clone(), Default::default()).unwrap();
        let mut out = [0u8; 50];
        assert_eq!(r.read(&mut out).unwrap(), 10); // stops at the gap
        r.seek(SeekFrom::Start(25)).unwrap();
        assert_eq!(r.read(&mut out).unwrap(), 5);
        assert_eq!(buf.intervals(), vec![(0, 10), (20, 30)]);
        assert!((buf.fraction() - 0.2).abs() < 1e-6);
    }

    #[test]
    fn set_len_rejects_excessive_length() {
        let buf = SharedBuffer::new(Some(MAX_BUFFER_LEN + 1));
        assert_eq!(buf.content_len(), None);
        assert!(buf.error().is_some_and(|e| e.contains("too large")));
        assert!(BufferReader::new(buf, Default::default()).is_err());
    }

    #[test]
    fn wait_cancel_ignores_wanted_and_wakes_on_cancel() {
        let buf = SharedBuffer::new(Some(100));
        // Even with a wanted byte set, wait_cancel must sleep the full duration.
        buf.lock().wanted = Some(50);
        let t = Instant::now();
        buf.wait_cancel(Duration::from_millis(80));
        assert!(t.elapsed() >= Duration::from_millis(70), "returned too early: {:?}", t.elapsed());

        // Cancelling wakes wait_cancel promptly.
        let b2 = buf.clone();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(25));
            b2.cancel();
        });
        let t = Instant::now();
        buf.wait_cancel(Duration::from_secs(2));
        assert!(t.elapsed() < Duration::from_millis(500), "did not wake on cancel: {:?}", t.elapsed());
        h.join().unwrap();
    }

    #[test]
    fn with_seekable_toggles_dynamically() {
        let buf = SharedBuffer::from_bytes(vec![0; 16]);
        let allow = Arc::new(AtomicBool::new(false));
        let r = BufferReader::with_seekable(buf, Default::default(), allow.clone()).unwrap();
        assert!(!r.is_seekable());
        allow.store(true, Ordering::Release);
        assert!(r.is_seekable());
    }
}
