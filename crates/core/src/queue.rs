//! Play queue with shuffle and repeat. Pure logic, no I/O.

use serde::{Deserialize, Serialize};

use crate::model::Track;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

impl RepeatMode {
    pub fn cycle(self) -> Self {
        match self {
            RepeatMode::Off => RepeatMode::All,
            RepeatMode::All => RepeatMode::One,
            RepeatMode::One => RepeatMode::Off,
        }
    }
}

/// The play queue. `order` maps play positions to indices in `tracks`;
/// it is the identity unless shuffle is on.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Queue {
    tracks: Vec<Track>,
    order: Vec<usize>,
    /// Position in `order` of the current track.
    pos: Option<usize>,
    shuffle: bool,
    pub repeat: RepeatMode,
    seed: u64,
}

impl Queue {
    pub fn new() -> Self {
        Self { seed: 0x9E37_79B9_7F4A_7C15, ..Default::default() }
    }

    /// Tracks in play order.
    pub fn tracks(&self) -> impl Iterator<Item = &Track> {
        self.order.iter().map(move |&i| &self.tracks[i])
    }
    pub fn len(&self) -> usize {
        self.tracks.len()
    }
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }
    /// Position of the current track in play order.
    pub fn position(&self) -> Option<usize> {
        self.pos
    }
    pub fn current(&self) -> Option<&Track> {
        self.pos.map(|p| &self.tracks[self.order[p]])
    }
    pub fn is_shuffled(&self) -> bool {
        self.shuffle
    }

    /// Replace the queue and start at `start` (index into `tracks`).
    pub fn set(&mut self, tracks: Vec<Track>, start: usize) {
        self.tracks = tracks;
        self.order = (0..self.tracks.len()).collect();
        self.pos = (!self.tracks.is_empty()).then(|| start.min(self.tracks.len() - 1));
        if self.shuffle {
            self.reshuffle_keep_current();
        }
    }

    pub fn clear(&mut self) {
        self.tracks.clear();
        self.order.clear();
        self.pos = None;
    }

    /// Append to the end of the queue.
    pub fn push_back(&mut self, tracks: impl IntoIterator<Item = Track>) {
        for t in tracks {
            self.tracks.push(t);
            self.order.push(self.tracks.len() - 1);
        }
        if self.pos.is_none() && !self.tracks.is_empty() {
            self.pos = Some(0);
        }
    }

    /// Insert right after the current track ("Play next").
    pub fn play_next(&mut self, tracks: impl IntoIterator<Item = Track>) {
        let start = self.pos.map_or(0, |p| p + 1);
        for (at, t) in (start..).zip(tracks) {
            self.tracks.push(t);
            self.order.insert(at, self.tracks.len() - 1);
        }
        if self.pos.is_none() && !self.tracks.is_empty() {
            self.pos = Some(0);
        }
    }

    /// Remove the track at play position `p`.
    pub fn remove(&mut self, p: usize) -> Option<Track> {
        if p >= self.order.len() {
            return None;
        }
        let idx = self.order.remove(p);
        let track = self.tracks.remove(idx);
        for o in &mut self.order {
            if *o > idx {
                *o -= 1;
            }
        }
        self.pos = match self.pos {
            _ if self.order.is_empty() => None,
            Some(c) if p < c => Some(c - 1),
            Some(c) if c >= self.order.len() => Some(self.order.len() - 1),
            other => other,
        };
        Some(track)
    }

    /// Move the track at play position `from` to `to`.
    pub fn move_item(&mut self, from: usize, to: usize) {
        if from >= self.order.len() || to >= self.order.len() || from == to {
            return;
        }
        let v = self.order.remove(from);
        self.order.insert(to, v);
        if let Some(c) = self.pos {
            self.pos = Some(if c == from {
                to
            } else if from < c && to >= c {
                c - 1
            } else if from > c && to <= c {
                c + 1
            } else {
                c
            });
        }
    }

    /// Jump to play position `p`.
    pub fn jump(&mut self, p: usize) -> Option<&Track> {
        if p < self.order.len() {
            self.pos = Some(p);
        }
        self.current()
    }

    /// Position of the track that would play after the current one.
    pub fn peek_next(&self) -> Option<usize> {
        let p = self.pos?;
        match self.repeat {
            RepeatMode::One => Some(p),
            _ if p + 1 < self.order.len() => Some(p + 1),
            RepeatMode::All if !self.order.is_empty() => Some(0),
            _ => None,
        }
    }

    /// Advance after a track ended (honours repeat). Returns the new current track.
    pub fn advance(&mut self) -> Option<&Track> {
        let n = self.peek_next()?;
        self.pos = Some(n);
        self.current()
    }

    /// User pressed "next": like `advance` but repeat-one does not stick.
    #[allow(clippy::should_implement_trait)] // a cursor move, not an iterator
    pub fn next(&mut self) -> Option<&Track> {
        let p = self.pos?;
        let n = if p + 1 < self.order.len() {
            p + 1
        } else if self.repeat != RepeatMode::Off {
            0
        } else {
            return None;
        };
        self.pos = Some(n);
        self.current()
    }

    pub fn previous(&mut self) -> Option<&Track> {
        let p = self.pos?;
        let n = if p > 0 {
            p - 1
        } else if self.repeat != RepeatMode::Off {
            self.order.len() - 1
        } else {
            0
        };
        self.pos = Some(n);
        self.current()
    }

    pub fn set_shuffle(&mut self, on: bool) {
        if on == self.shuffle {
            return;
        }
        self.shuffle = on;
        if on {
            self.reshuffle_keep_current();
        } else {
            let cur = self.pos.map(|p| self.order[p]);
            self.order = (0..self.tracks.len()).collect();
            self.pos = cur;
        }
    }

    fn next_rand(&mut self) -> u64 {
        // xorshift64*
        let mut x = self.seed;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.seed = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Shuffle everything but keep the current track first.
    fn reshuffle_keep_current(&mut self) {
        let cur = self.pos.map(|p| self.order[p]);
        let mut rest: Vec<usize> = (0..self.tracks.len()).filter(|i| Some(*i) != cur).collect();
        for i in (1..rest.len()).rev() {
            let j = (self.next_rand() % (i as u64 + 1)) as usize;
            rest.swap(i, j);
        }
        self.order = cur.into_iter().chain(rest).collect();
        self.pos = cur.map(|_| 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: &str) -> Track {
        Track { video_id: id.into(), title: id.into(), ..Default::default() }
    }
    fn ids(q: &Queue) -> Vec<String> {
        q.tracks().map(|t| t.video_id.clone()).collect()
    }

    #[test]
    fn next_prev_and_repeat() {
        let mut q = Queue::new();
        q.set(vec![t("a"), t("b"), t("c")], 0);
        assert_eq!(q.next().unwrap().video_id, "b");
        assert_eq!(q.next().unwrap().video_id, "c");
        assert!(q.next().is_none());
        q.repeat = RepeatMode::All;
        assert_eq!(q.next().unwrap().video_id, "a");
        q.repeat = RepeatMode::One;
        assert_eq!(q.advance().unwrap().video_id, "a");
        assert_eq!(q.previous().unwrap().video_id, "c");
    }

    #[test]
    fn play_next_and_remove() {
        let mut q = Queue::new();
        q.set(vec![t("a"), t("b")], 0);
        q.play_next([t("x")]);
        assert_eq!(ids(&q), ["a", "x", "b"]);
        q.jump(2);
        q.remove(0);
        assert_eq!(ids(&q), ["x", "b"]);
        assert_eq!(q.current().unwrap().video_id, "b");
    }

    #[test]
    fn move_keeps_current() {
        let mut q = Queue::new();
        q.set(vec![t("a"), t("b"), t("c"), t("d")], 1);
        q.move_item(0, 3);
        assert_eq!(ids(&q), ["b", "c", "d", "a"]);
        assert_eq!(q.current().unwrap().video_id, "b");
    }

    #[test]
    fn shuffle_keeps_current_and_all_items() {
        let mut q = Queue::new();
        q.set((0..20).map(|i| t(&i.to_string())).collect(), 5);
        q.set_shuffle(true);
        assert_eq!(q.position(), Some(0));
        assert_eq!(q.current().unwrap().video_id, "5");
        let mut v = ids(&q);
        v.sort();
        assert_eq!(v.len(), 20);
        q.set_shuffle(false);
        assert_eq!(q.current().unwrap().video_id, "5");
        assert_eq!(q.position(), Some(5));
    }
}
