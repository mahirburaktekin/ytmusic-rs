//! Home feed (`FEmusic_home`) and its continuations / mood chips.

use serde_json::Value;
use ytm_core::{HomeFeed, MoodChip};

use super::common::*;
use crate::nav::{arr, text};

/// Mood chips from a section list header (`chipCloudRenderer`).
pub fn parse_chips(section_list: &Value) -> Vec<MoodChip> {
    arr(nav!(section_list, "header", "chipCloudRenderer", "chips"))
        .iter()
        .filter_map(|c| {
            let c = c.get("chipCloudChipRenderer")?;
            let params = crate::nav_str!(c, "navigationEndpoint", "browseEndpoint", "params")?;
            Some(MoodChip {
                title: text(c.get("text"))?,
                params,
            })
        })
        .collect()
}

/// Parse a home response: either the first page or a continuation page.
pub fn parse_home(resp: &Value) -> HomeFeed {
    if let Some(cont) = nav!(resp, "continuationContents", "sectionListContinuation") {
        let contents = arr(cont.get("contents"));
        return HomeFeed {
            chips: Vec::new(),
            shelves: parse_shelves(contents),
            continuation: next_continuation(cont).or_else(|| item_continuation(contents)),
        };
    }
    if let Some(items) = nav!(
        resp,
        "onResponseReceivedActions",
        0,
        "appendContinuationItemsAction",
        "continuationItems"
    ) {
        let items = arr(Some(items));
        return HomeFeed {
            chips: Vec::new(),
            shelves: parse_shelves(items),
            continuation: item_continuation(items),
        };
    }
    let Some(sl) = single_column_section_list(resp) else {
        return HomeFeed::default();
    };
    let contents = arr(sl.get("contents"));
    HomeFeed {
        chips: parse_chips(sl),
        shelves: parse_shelves(contents),
        continuation: next_continuation(sl).or_else(|| item_continuation(contents)),
    }
}
