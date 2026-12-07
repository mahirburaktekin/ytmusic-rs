//! SponsorBlock: fetch segments for the playing track and skip them.

use std::time::Duration;

use slint::{ModelRc, VecModel};

use super::Controller;
use crate::sponsorblock::{self, Segment};
use crate::SbCategory;

/// Treat a segment that ends this close to the track end as "skip to next".
const END_SLACK_SECS: f64 = 1.5;

impl Controller {
    pub(super) fn request_sponsor_segments(&self, video_id: &str) {
        if self.prefs.sponsorblock && !video_id.starts_with("file://") {
            sponsorblock::request(video_id);
        }
    }

    pub(super) fn prefetch_sponsor_segments(&self, video_id: &str) {
        if self.prefs.sponsorblock && !video_id.starts_with("file://") {
            sponsorblock::prefetch(video_id);
        }
    }

    pub(crate) fn on_sponsor_segments(&mut self, video_id: String, segs: Vec<Segment>) {
        if self.current_id() != Some(video_id.as_str()) {
            return;
        }
        if !segs.is_empty() {
            log::info!("sponsorblock: {} segment(s) for {video_id}", segs.len());
        }
        self.sponsor_segments = Some((video_id, segs));
        self.check_sponsor_skip();
    }

    /// Called on every position update: jump over an enabled segment.
    pub(super) fn check_sponsor_skip(&mut self) {
        if !self.prefs.sponsorblock || !self.playing || self.restored_paused || self.want_play.is_some() {
            return;
        }
        let Some((id, segs)) = &self.sponsor_segments else { return };
        if self.current_id() != Some(id.as_str()) {
            return;
        }
        let pos = self.position.as_secs_f64();
        let Some(seg) = sponsorblock::segment_at(segs, pos, &self.prefs.sponsorblock_categories) else {
            return;
        };
        let (end, label) = (seg.end, sponsorblock::category_label(&seg.category).to_owned());
        log::info!("sponsorblock: skipping {label} {:.1}-{end:.1}s", seg.start);
        let to_end = self.duration.is_some_and(|d| end >= d.as_secs_f64() - END_SLACK_SECS);
        if to_end {
            self.toast(&format!("SponsorBlock: {label} atlandı"));
            self.on_ended();
        } else {
            self.seek_to(Duration::from_secs_f64(end));
            self.toast(&format!("SponsorBlock: {label} atlandı"));
        }
    }

    /// The category chips, split into two rows.
    pub(super) fn sb_categories_model(&self) -> (ModelRc<SbCategory>, ModelRc<SbCategory>) {
        let mut items: Vec<SbCategory> = sponsorblock::CATEGORIES
            .iter()
            .map(|(code, label)| SbCategory {
                code: (*code).into(),
                label: (*label).into(),
                on: self.prefs.sponsorblock_categories.iter().any(|c| c == code),
            })
            .collect();
        let second = items.split_off(items.len().min(3));
        (ModelRc::new(VecModel::from(items)), ModelRc::new(VecModel::from(second)))
    }

    pub(super) fn toggle_sponsorblock(&mut self) {
        self.prefs.sponsorblock = !self.prefs.sponsorblock;
        let on = self.prefs.sponsorblock;
        self.save_prefs();
        self.with_app(|a| a.set_sponsorblock(on));
        if on {
            if let Some(id) = self.current_id().map(str::to_string) {
                self.request_sponsor_segments(&id);
            }
        }
    }

    pub(super) fn toggle_sb_category(&mut self, code: String) {
        if !sponsorblock::CATEGORIES.iter().any(|(c, _)| *c == code) {
            return;
        }
        let cats = &mut self.prefs.sponsorblock_categories;
        if let Some(i) = cats.iter().position(|c| *c == code) {
            cats.remove(i);
        } else {
            cats.push(code);
        }
        self.save_prefs();
        let (m1, m2) = self.sb_categories_model();
        self.with_app(|a| {
            a.set_sb_categories(m1);
            a.set_sb_categories_2(m2);
        });
    }
}
