//! Offscreen comments reserve their measured height instead of laying out text and images.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use egui::{Context, Id};

const COMMENT_HEIGHT_LIMIT: usize = 2_048;

struct Measurement {
    width: u32,
    signature: u64,
    height: f32,
    last_pass: u64,
}

#[derive(Default)]
struct CommentHeightsCache {
    entries: HashMap<Id, Measurement>,
    order: VecDeque<Id>,
}

impl CommentHeightsCache {
    fn insert(&mut self, key: Id, value: Measurement) {
        if let Some(existing) = self.entries.get_mut(&key) {
            *existing = value;
            return;
        }
        if self.order.len() >= COMMENT_HEIGHT_LIMIT {
            let oldest = self.order[0];
            // A long sequential scan must not flush and remeasure the entire list every frame.
            if self.entries[&oldest].last_pass == value.last_pass {
                return;
            }
            self.order.pop_front();
            self.entries.remove(&oldest);
        }
        self.order.push_back(key);
        self.entries.insert(key, value);
    }
}

/// Shared by top-level comments and expanded replies. Never hold a lock during layout.
pub(super) struct Heights {
    cache: Arc<Mutex<CommentHeightsCache>>,
    pass: u64,
}

impl Heights {
    pub(super) fn for_pass(ctx: &Context) -> Self {
        let pass = ctx.cumulative_pass_nr();
        let cache = ctx.data_mut(|data| {
            let id = Id::unique("comment-heights");
            Arc::clone(data.get_temp_mut_or_default::<Arc<Mutex<CommentHeightsCache>>>(id))
        });
        Self { cache, pass }
    }

    pub(super) fn get(&self, key: Id, width: f32, signature: u64) -> Option<f32> {
        let mut cache = self.cache.lock().unwrap();
        let entry = cache.entries.get_mut(&key)?;
        if entry.width != width.to_bits() || entry.signature != signature {
            return None;
        }
        entry.last_pass = self.pass;
        Some(entry.height)
    }

    pub(super) fn record(&self, key: Id, width: f32, signature: u64, height: f32) {
        self.cache.lock().unwrap().insert(
            key,
            Measurement {
                width: width.to_bits(),
                signature,
                height,
                last_pass: self.pass,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_pass_keeps_measured_rows_and_a_new_page_reclaims_old_slots() {
        let mut heights = Heights::for_pass(&Context::default());
        for index in 0..=COMMENT_HEIGHT_LIMIT {
            heights.record(Id::unique(index), 500.0, 1, 40.0);
        }
        let first = Id::unique(0_usize);
        let extra = Id::unique(COMMENT_HEIGHT_LIMIT);
        assert_eq!(heights.get(extra, 500.0, 1), None);
        heights.pass += 1;
        assert_eq!(heights.get(first, 500.0, 1), Some(40.0));
        heights.record(extra, 500.0, 1, 50.0);
        assert_eq!(heights.get(first, 500.0, 1), Some(40.0));
        heights.pass += 1;
        heights.record(extra, 500.0, 1, 50.0);
        assert_eq!(heights.get(first, 500.0, 1), None);
        assert_eq!(heights.get(extra, 500.0, 1), Some(50.0));
        assert_eq!(
            heights.cache.lock().unwrap().entries.len(),
            COMMENT_HEIGHT_LIMIT
        );
    }

    #[test]
    fn remeasuring_replaces_one_slot_and_invalidates_old_layouts() {
        let ctx = Context::default();
        let heights = Heights::for_pass(&ctx);
        let key = Id::unique("comment");
        heights.record(key, 400.0, 1, 80.0);
        let replies = Heights::for_pass(&ctx);
        assert_eq!(replies.get(key, 400.0, 1), Some(80.0));
        replies.record(key, 500.0, 2, 64.0);
        assert_eq!(heights.get(key, 400.0, 2), None);
        assert_eq!(heights.get(key, 500.0, 1), None);
        assert_eq!(heights.get(key, 500.0, 2), Some(64.0));
        assert_eq!(heights.cache.lock().unwrap().order.len(), 1);
    }
}
