//! Local listening statistics persisted to `stats.json` in the config directory.

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use ytm_core::Track;

use crate::config;

const STATS_FILE: &str = "stats.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackStat {
    pub video_id: String,
    pub title: String,
    pub artist: String,
    pub play_count: u32,
    pub listen_secs: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistStat {
    pub name: String,
    pub play_count: u32,
    pub listen_secs: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ListenStats {
    pub total_listen_secs: u64,
    pub total_plays: u32,
    pub tracks: HashMap<String, TrackStat>,
    pub artists: HashMap<String, ArtistStat>,
}

fn primary_artist(track: &Track) -> String {
    if let Some(first) = track.artists.first().map(|a| a.name.trim()).filter(|s| !s.is_empty()) {
        return first.to_owned();
    }
    let line = track.artist_line();
    let trimmed = line.trim();
    if trimmed.is_empty() {
        "Bilinmeyen Sanatçı".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn save_to_path(stats: &ListenStats, path: &Path) {
    let Ok(json) = serde_json::to_string_pretty(stats) else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &json).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::write(path, &json);
            let _ = std::fs::remove_file(&tmp);
        }
    }
}

impl ListenStats {
    pub fn load() -> Self {
        let Some(path) = config::dir().map(|d| d.join(STATS_FILE)) else {
            return Self::default();
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) {
        let Some(path) = config::dir().map(|d| d.join(STATS_FILE)) else { return };
        save_to_path(self, &path);
    }

    pub fn record_play(&mut self, track: &Track) {
        if track.video_id.trim().is_empty() {
            return;
        }
        let artist_name = primary_artist(track);
        let artist_line = {
            let line = track.artist_line();
            if line.trim().is_empty() { artist_name.clone() } else { line }
        };

        self.total_plays = self.total_plays.saturating_add(1);

        let entry = self.tracks.entry(track.video_id.clone()).or_insert_with(|| TrackStat {
            video_id: track.video_id.clone(),
            title: track.title.clone(),
            artist: artist_line.clone(),
            play_count: 0,
            listen_secs: 0,
        });
        if !track.title.trim().is_empty() {
            entry.title = track.title.clone();
        }
        if !artist_line.trim().is_empty() {
            entry.artist = artist_line;
        }
        entry.play_count = entry.play_count.saturating_add(1);

        let artist_entry = self.artists.entry(artist_name.clone()).or_insert_with(|| ArtistStat {
            name: artist_name,
            play_count: 0,
            listen_secs: 0,
        });
        artist_entry.play_count = artist_entry.play_count.saturating_add(1);
    }

    pub fn add_listen_secs(&mut self, track: &Track, secs: u64) {
        if secs == 0 || track.video_id.trim().is_empty() {
            return;
        }
        let artist_name = primary_artist(track);
        let artist_line = {
            let line = track.artist_line();
            if line.trim().is_empty() { artist_name.clone() } else { line }
        };

        self.total_listen_secs = self.total_listen_secs.saturating_add(secs);

        let entry = self.tracks.entry(track.video_id.clone()).or_insert_with(|| TrackStat {
            video_id: track.video_id.clone(),
            title: track.title.clone(),
            artist: artist_line.clone(),
            play_count: 0,
            listen_secs: 0,
        });
        if !track.title.trim().is_empty() {
            entry.title = track.title.clone();
        }
        if !artist_line.trim().is_empty() {
            entry.artist = artist_line;
        }
        entry.listen_secs = entry.listen_secs.saturating_add(secs);

        let artist_entry = self.artists.entry(artist_name.clone()).or_insert_with(|| ArtistStat {
            name: artist_name,
            play_count: 0,
            listen_secs: 0,
        });
        artist_entry.listen_secs = artist_entry.listen_secs.saturating_add(secs);
    }

    pub fn top_tracks(&self, n: usize) -> Vec<TrackStat> {
        let mut items: Vec<TrackStat> = self.tracks.values().cloned().collect();
        items.sort_by(|a, b| {
            b.play_count
                .cmp(&a.play_count)
                .then_with(|| b.listen_secs.cmp(&a.listen_secs))
                .then_with(|| a.title.cmp(&b.title))
        });
        items.truncate(n);
        items
    }

    pub fn top_artists(&self, n: usize) -> Vec<ArtistStat> {
        let mut items: Vec<ArtistStat> = self.artists.values().cloned().collect();
        items.sort_by(|a, b| {
            b.play_count
                .cmp(&a.play_count)
                .then_with(|| b.listen_secs.cmp(&a.listen_secs))
                .then_with(|| a.name.cmp(&b.name))
        });
        items.truncate(n);
        items
    }

    /// Aggregate a slice of YouTube Music history tracks (`FEmusic_history`) into [`ListenStats`].
    pub fn from_history(tracks: &[Track]) -> Self {
        let mut stats = Self::default();
        for track in tracks {
            if track.video_id.trim().is_empty() {
                continue;
            }
            stats.record_play(track);
            if let Some(secs) = track.duration_secs {
                if secs > 0 {
                    stats.add_listen_secs(track, secs as u64);
                }
            }
        }
        stats
    }

    pub fn clear(&mut self) {
        self.total_listen_secs = 0;
        self.total_plays = 0;
        self.tracks.clear();
        self.artists.clear();
    }
}

/// Format listening duration compactly in Turkish (e.g. `"2 sa 15 dk"`, `"42 dk"`, `"30 sn"`).
pub fn format_duration(secs: u64) -> String {
    if secs == 0 {
        return "0 dk".to_owned();
    }
    if secs < 60 {
        return format!("{secs} sn");
    }
    let hours = secs / 3600;
    let mins = (secs % 3600) / 60;
    if hours > 0 {
        if mins > 0 {
            format!("{hours} sa {mins} dk")
        } else {
            format!("{hours} sa")
        }
    } else {
        format!("{mins} dk")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ytm_core::ArtistRef;

    fn sample_track(id: &str, title: &str, artist: &str) -> Track {
        Track {
            video_id: id.into(),
            title: title.into(),
            artists: vec![ArtistRef { name: artist.into(), id: None }],
            ..Default::default()
        }
    }

    #[test]
    fn record_play_and_add_listen_secs_accumulate() {
        let mut stats = ListenStats::default();
        let t1 = sample_track("v1", "Song One", "Artist A");
        let t2 = sample_track("v2", "Song Two", "Artist A");
        let t3 = sample_track("v3", "Song Three", "Artist B");

        stats.record_play(&t1);
        stats.record_play(&t1);
        stats.add_listen_secs(&t1, 180);

        stats.record_play(&t2);
        stats.add_listen_secs(&t2, 95);

        stats.record_play(&t3);
        stats.add_listen_secs(&t3, 240);

        assert_eq!(stats.total_plays, 4);
        assert_eq!(stats.total_listen_secs, 515);
        assert_eq!(stats.tracks["v1"].play_count, 2);
        assert_eq!(stats.tracks["v1"].listen_secs, 180);
        assert_eq!(stats.artists["Artist A"].play_count, 3);
        assert_eq!(stats.artists["Artist A"].listen_secs, 275);
        assert_eq!(stats.artists["Artist B"].play_count, 1);
        assert_eq!(stats.artists["Artist B"].listen_secs, 240);
    }

    #[test]
    fn top_tracks_and_artists_sorted_and_truncated() {
        let mut stats = ListenStats::default();
        let a = sample_track("a", "Alpha", "Daft Punk");
        let b = sample_track("b", "Beta", "Radiohead");
        let c = sample_track("c", "Gamma", "Radiohead");

        stats.record_play(&a);
        stats.add_listen_secs(&a, 100);

        stats.record_play(&b);
        stats.record_play(&b);
        stats.add_listen_secs(&b, 300);

        stats.record_play(&c);
        stats.add_listen_secs(&c, 250);

        let top_t = stats.top_tracks(2);
        assert_eq!(top_t.len(), 2);
        assert_eq!(top_t[0].video_id, "b");
        assert_eq!(top_t[1].video_id, "c");

        let top_a = stats.top_artists(1);
        assert_eq!(top_a.len(), 1);
        assert_eq!(top_a[0].name, "Radiohead");
        assert_eq!(top_a[0].play_count, 3);
        assert_eq!(top_a[0].listen_secs, 550);
    }

    #[test]
    fn serde_round_trip_and_clear() {
        let mut stats = ListenStats::default();
        let t = sample_track("vid42", "Instant Crush", "Daft Punk");
        stats.record_play(&t);
        stats.add_listen_secs(&t, 337);

        let json = serde_json::to_string_pretty(&stats).expect("serialize ListenStats");
        let back: ListenStats = serde_json::from_str(&json).expect("deserialize ListenStats");
        assert_eq!(back, stats);

        let empty: ListenStats = serde_json::from_str("{}").expect("empty ListenStats");
        assert_eq!(empty, ListenStats::default());

        stats.clear();
        assert_eq!(stats, ListenStats::default());
    }

    #[test]
    fn format_duration_turkish() {
        assert_eq!(format_duration(0), "0 dk");
        assert_eq!(format_duration(45), "45 sn");
        assert_eq!(format_duration(60), "1 dk");
        assert_eq!(format_duration(2520), "42 dk");
        assert_eq!(format_duration(7200), "2 sa");
        assert_eq!(format_duration(8100), "2 sa 15 dk");
    }

    #[test]
    fn from_history_aggregates_plays_artists_and_durations() {
        let mut t1 = sample_track("v1", "Song One", "Artist A");
        t1.duration_secs = Some(200);
        let mut t2 = sample_track("v2", "Song Two", "Artist A");
        t2.duration_secs = Some(150);
        let mut t3 = sample_track("v3", "Song Three", "Artist B");
        t3.duration_secs = None;
        let empty = sample_track("", "Ignored", "Nobody");

        let stats = ListenStats::from_history(&[t1.clone(), t1, t2, t3, empty]);
        assert_eq!(stats.total_plays, 4);
        assert_eq!(stats.total_listen_secs, 550);
        assert_eq!(stats.tracks["v1"].play_count, 2);
        assert_eq!(stats.tracks["v1"].listen_secs, 400);
        assert_eq!(stats.tracks["v2"].play_count, 1);
        assert_eq!(stats.tracks["v2"].listen_secs, 150);
        assert_eq!(stats.tracks["v3"].play_count, 1);
        assert_eq!(stats.tracks["v3"].listen_secs, 0);
        assert_eq!(stats.artists["Artist A"].play_count, 3);
        assert_eq!(stats.artists["Artist A"].listen_secs, 550);
        assert_eq!(stats.artists["Artist B"].play_count, 1);
        assert_eq!(stats.artists.len(), 2);
    }
}
