//! Parsing YouTube watch-history responses and per-item resume offsets.

use std::collections::HashMap;

use serde_json::Value;

use super::super::edit::{Lookup as _, collect_listed, find, text};
use super::{UnrecognisedItems, extract_ctoken, video_from_value};
use youtfast_core::model::{HistoryRow, RESUME_MARGIN};

/// Where the account left a history item: its explicit `startTimeSeconds`, else
/// the progress-bar percentage times `duration`. Returns `Some(0.0)` when the
/// video is finished, or `None` when the item carries no usable progress.
fn left_at(item: &Value, duration: Option<f64>) -> Option<f64> {
    let duration = duration.filter(|d| d.is_finite() && *d > 0.0);
    let start = find(item, &|value| {
        value
            .at("/watchEndpoint/startTimeSeconds")
            .and_then(Value::as_f64)
            .filter(|s| s.is_finite() && *s > 0.0)
    });
    let left = match start {
        Some(seconds) => seconds,
        None => {
            let percent = find(item, &|value| {
                value
                    .at("/thumbnailOverlayResumePlaybackRenderer/percentDurationWatched")
                    .or_else(|| value.at("/thumbnailOverlayProgressBarViewModel/startPercent"))
                    .and_then(Value::as_f64)
                    .filter(|p| p.is_finite() && *p > 0.0 && *p <= 100.0)
            })?;
            if percent >= 99.5 {
                return Some(0.0);
            }
            duration? * (percent / 100.0)
        }
    };
    if duration.is_some_and(|d| left >= d - RESUME_MARGIN) {
        Some(0.0)
    } else {
        Some(left)
    }
}

/// Collects history rows (`itemSectionRenderer` grouped by day header, or flat
/// continuation items) and the next continuation token.
pub fn collect_history_and_ctoken(page: &Value) -> (Vec<HistoryRow>, Option<String>) {
    let mut rows: Vec<HistoryRow> = Vec::new();
    let mut ctoken = None;
    let mut current_day: Option<String> = None;
    let mut unknown = UnrecognisedItems::default();
    collect_listed(page, &mut |value, listed| {
        unknown.note(value, listed);
        if let Some(section) = value.get("itemSectionRenderer") {
            let section_day = section
                .at("/header/itemSectionHeaderRenderer/title")
                .and_then(|t| {
                    text(Some(t)).or_else(|| {
                        t.at("/runs/0/text")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                });
            if section_day.is_some() {
                current_day = section_day;
            }
            if let Some(contents) = section.get("contents").and_then(Value::as_array) {
                for item in contents {
                    if let Some(video) = video_from_value(item)
                        && !rows.iter().any(|r| r.video.id == video.id)
                    {
                        let left = (!video.live)
                            .then(|| left_at(item, video.duration))
                            .flatten();
                        rows.push(HistoryRow {
                            video,
                            when: current_day.clone(),
                            left,
                        });
                    } else if ctoken.is_none() {
                        ctoken = extract_ctoken(item);
                    }
                }
            }
        } else if ctoken.is_none() {
            ctoken = extract_ctoken(value);
        }
    });
    if rows.is_empty() {
        let mut seen: HashMap<String, usize> = HashMap::new();
        let mut flat_unknown = UnrecognisedItems::default();
        collect_listed(page, &mut |value, listed| {
            flat_unknown.note(value, listed);
            if let Some(video) = video_from_value(value) {
                let left = (!video.live)
                    .then(|| left_at(value, video.duration))
                    .flatten();
                if let Some(&idx) = seen.get(&video.id) {
                    let existing = &mut rows[idx];
                    existing.video.complete_from(&video);
                    existing.video.short |= video.short;
                    existing.left = existing.left.or(left);
                } else {
                    seen.insert(video.id.clone(), rows.len());
                    rows.push(HistoryRow {
                        video,
                        when: None,
                        left,
                    });
                }
            } else if ctoken.is_none() {
                ctoken = extract_ctoken(value);
            }
        });
        flat_unknown.report("history rows", rows.len());
    } else {
        unknown.report("history rows", rows.len());
    }
    (rows, ctoken)
}
