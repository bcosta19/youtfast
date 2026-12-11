//! Multi-select state and reducer for video listings.
//!
//! Kept in memory only (never persisted) and cleared on navigation, view or
//! filter changes, refreshes, and listing reloads. Membership checks use a
//! [`HashSet`] so drawing cards does zero per-frame allocations.

use std::collections::{HashMap, HashSet};

use youtfast_backend::Slot;
use youtfast_core::model::{ChannelTab, FeedFilter, Video, View};
use youtfast_youtube::innertube::SearchKind;

use super::{App, State};

/// Active multi-select state for the current video listing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    /// The view currently in selection mode, or `None` when inactive.
    pub view: Option<View>,
    /// Selected video IDs in order, without duplicates.
    pub ids: Vec<String>,
    /// O(1) membership index kept in lockstep with [`Self::ids`].
    set: HashSet<String>,
    /// Row index of the last clicked card, used as the Shift+click range anchor.
    pub anchor: Option<usize>,
}

impl Selection {
    /// Whether selection mode is currently active on any view.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.view.is_some()
    }

    /// Whether selection mode is currently active for `view`.
    #[must_use]
    pub fn is_active_for(&self, view: View) -> bool {
        self.view == Some(view)
    }

    /// O(1) membership check with zero allocations.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.set.contains(id)
    }

    /// Number of selected videos.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// Whether zero videos are currently selected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// Selected video IDs in order.
    #[must_use]
    pub fn ids(&self) -> &[String] {
        &self.ids
    }

    /// Enters selection mode for `view`, clearing any previous view's selection.
    pub fn enter(&mut self, view: View) {
        if self.view != Some(view) {
            self.clear();
            self.view = Some(view);
        }
    }

    /// Toggles selection mode for `view`.
    pub fn toggle_mode(&mut self, view: View) {
        if self.view == Some(view) {
            self.clear();
        } else {
            self.enter(view);
        }
    }

    /// Exits selection mode and clears all selected IDs and the range anchor.
    pub fn clear(&mut self) {
        self.view = None;
        self.ids.clear();
        self.set.clear();
        self.anchor = None;
    }

    /// Clears selected IDs and the anchor while staying in selection mode.
    pub fn clear_items(&mut self) {
        self.ids.clear();
        self.set.clear();
        self.anchor = None;
    }

    /// Toggles `id` at row `index` and updates the range anchor.
    pub fn toggle(&mut self, view: View, id: &str, index: usize) {
        self.enter(view);
        if self.set.remove(id) {
            self.ids.retain(|known| known != id);
        } else {
            let owned = id.to_owned();
            self.set.insert(owned.clone());
            self.ids.push(owned);
        }
        self.anchor = Some(index);
    }

    /// Selects the inclusive range between the previous anchor and `index`.
    /// Falls back to a single toggle when no valid anchor exists.
    pub fn select_range<'a>(
        &mut self,
        view: View,
        list_ids: impl IntoIterator<Item = &'a str>,
        index: usize,
    ) {
        self.enter(view);
        let items: Vec<&str> = list_ids.into_iter().collect();
        let Some(&target_id) = items.get(index) else {
            return;
        };
        let Some(anchor) = self.anchor.filter(|&a| a < items.len()) else {
            self.toggle(view, target_id, index);
            return;
        };
        let (start, end) = if anchor <= index {
            (anchor, index)
        } else {
            (index, anchor)
        };
        for &id in &items[start..=end] {
            if self.set.insert(id.to_owned()) {
                self.ids.push(id.to_owned());
            }
        }
        self.anchor = Some(index);
    }

    /// Selects every unique loaded row in `list_ids` in listing order.
    pub fn select_all<'a>(&mut self, view: View, list_ids: impl IntoIterator<Item = &'a str>) {
        self.enter(view);
        self.ids.clear();
        self.set.clear();
        for id in list_ids {
            if self.set.insert(id.to_owned()) {
                self.ids.push(id.to_owned());
            }
        }
        self.anchor = self.ids.len().checked_sub(1);
    }

    /// Reconciles selection membership and range anchor after a partial For you
    /// listing merges its final batch (keeping indices below `stable_head` in place).
    pub(crate) fn retain_after_partial_merge(&mut self, videos: &[Video], stable_head: usize) {
        if !self.is_active() {
            return;
        }
        let valid: HashSet<&str> = videos.iter().map(|video| video.id.as_str()).collect();
        self.ids.retain(|id| valid.contains(id.as_str()));
        self.set.retain(|id| valid.contains(id.as_str()));
        if self
            .anchor
            .is_some_and(|anchor| anchor >= stable_head || anchor >= videos.len())
        {
            self.anchor = None;
        }
    }
}

impl State {
    /// Whether the current view shows a selectable list of videos.
    #[must_use]
    pub fn supports_selection_view(&self) -> bool {
        match self.view {
            View::Home
            | View::WatchLater
            | View::Liked
            | View::History
            | View::Playlist
            | View::Notifications => true,
            View::Results => self.search_options.kind == SearchKind::Videos,
            View::Channel => matches!(
                self.channel_tab,
                ChannelTab::Videos | ChannelTab::Shorts | ChannelTab::Live | ChannelTab::Search(_)
            ),
            _ => false,
        }
    }

    /// Whether selection mode is currently active on the visible video listing.
    #[must_use]
    pub fn is_selecting(&self) -> bool {
        self.selection.is_active_for(self.view) && self.supports_selection_view()
    }

    /// Whether a fresh reload on `slot` replaces the listing currently in selection mode.
    pub(super) fn slot_replaces_selection(&self, slot: Slot) -> bool {
        let Some(view) = self.selection.view else {
            return false;
        };
        match (view, slot) {
            (View::Results, Slot::Search) => true,
            (View::Home, Slot::ForYou) => self.feed_filter == FeedFilter::ForYou,
            (View::Home, Slot::Feed) => self.feed_filter != FeedFilter::ForYou,
            (View::History, Slot::History) => true,
            (View::WatchLater, Slot::WatchLater) => true,
            (View::Liked, Slot::Liked) => true,
            (View::Playlist | View::Channel, Slot::Page) => true,
            _ => false,
        }
    }

    /// All currently loaded videos shown by the active selectable listing.
    #[must_use]
    pub fn current_listing_videos(&self) -> Vec<Video> {
        match self.view {
            View::Home => self.visible_feed().into_iter().cloned().collect(),
            View::Results if self.search_options.kind == SearchKind::Videos => {
                self.results.items().to_vec()
            }
            View::WatchLater => self.visible_watch_later().into_iter().cloned().collect(),
            View::Liked => self.visible_liked().into_iter().cloned().collect(),
            View::History => self
                .history_rows()
                .into_iter()
                .map(|row| row.video.clone())
                .collect(),
            View::Playlist => self.page_videos.items().to_vec(),
            View::Channel
                if matches!(
                    self.channel_tab,
                    ChannelTab::Videos
                        | ChannelTab::Shorts
                        | ChannelTab::Live
                        | ChannelTab::Search(_)
                ) =>
            {
                self.page_videos.items().to_vec()
            }
            View::Notifications => self.alerts_visit.clone(),
            _ => Vec::new(),
        }
    }

    /// Resolves selected video IDs from the active listing, preserving selection order.
    #[must_use]
    pub fn selected_videos(&self) -> Vec<Video> {
        if self.selection.is_empty() || !self.is_selecting() {
            return Vec::new();
        }
        let mut by_id: HashMap<String, Video> = HashMap::new();
        for video in self.current_listing_videos() {
            by_id.entry(video.id.clone()).or_insert(video);
        }
        self.selection
            .ids()
            .iter()
            .filter_map(|id| by_id.remove(id))
            .collect()
    }

    /// Applies a single click or Shift+click on row `index` (`id`) in the current listing.
    pub fn select_video(&mut self, id: &str, index: usize, range: bool) {
        if !self.supports_selection_view() {
            return;
        }
        if range {
            let videos = self.current_listing_videos();
            self.selection
                .select_range(self.view, videos.iter().map(|v| v.id.as_str()), index);
        } else {
            self.selection.toggle(self.view, id, index);
        }
    }

    /// Selects every loaded row of the current listing.
    pub fn select_all_videos(&mut self) {
        if !self.supports_selection_view() {
            return;
        }
        let videos = self.current_listing_videos();
        self.selection
            .select_all(self.view, videos.iter().map(|v| v.id.as_str()));
    }

    /// Enqueues the selected videos in selection order, deduplicating existing queue entries.
    pub fn enqueue_selected(&mut self) -> usize {
        let videos = self.selected_videos();
        let count = videos.len();
        if count == 0 {
            return 0;
        }
        for video in videos {
            self.queue.retain(|queued| queued.id != video.id);
            self.queue.push(video);
        }
        self.refresh_autoplay();
        self.notice = Some("Added to queue".to_owned());
        self.selection.clear();
        count
    }

    /// Adds the selected videos to this device's Watch later, skipping any already present.
    /// Returns whether the library changed.
    pub fn add_selected_to_watch_later(&mut self) -> bool {
        let videos = self.selected_videos();
        if videos.is_empty() {
            return false;
        }
        let mut changed = false;
        // Insert in reverse so Watch later's front-insertion keeps selection order.
        for video in videos.into_iter().rev() {
            if !self.library.in_watch_later(&video.id) {
                self.library.toggle_watch_later(video);
                changed = true;
            }
        }
        self.notice = Some("Added to Watch later".to_owned());
        self.selection.clear();
        changed
    }
    /// Prepares a bounded, deduplicated download batch from the currently selected videos,
    /// respecting the downloads enabled switch and skipping already downloaded/queued records.
    #[must_use]
    pub fn prepare_selected_download_batch(&self) -> Option<crate::PendingDownloadAll> {
        if !self.settings.downloads.enabled {
            return None;
        }
        let batch = self.prepare_download_batch(self.selected_videos(), None);
        (!batch.videos.is_empty()).then_some(batch)
    }
}

impl App {
    pub(super) fn enqueue_selected(&mut self) {
        self.state.enqueue_selected();
    }

    pub(super) fn add_selected_to_watch_later(&mut self) {
        if self.state.add_selected_to_watch_later() {
            self.save_library();
        }
    }

    pub(super) fn download_selected(&mut self) {
        let videos = self.state.selected_videos();
        self.request_download_all(videos, None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::navigation::Location;
    use youtfast_core::model::Listing;

    fn sample_videos(n: usize) -> Vec<Video> {
        (0..n)
            .map(|i| {
                let mut v = Video::from_id(format!("vid{i:08}"));
                v.title = format!("Video {i}");
                v
            })
            .collect()
    }

    #[test]
    fn toggle_selects_and_deselects_preserving_order_and_set_invariant() {
        let mut sel = Selection::default();
        assert!(!sel.is_active());
        sel.toggle(View::Results, "a", 0);
        sel.toggle(View::Results, "c", 2);
        sel.toggle(View::Results, "b", 1);
        assert!(sel.is_active_for(View::Results));
        assert_eq!(sel.ids(), ["a", "c", "b"]);
        assert!(sel.contains("a") && sel.contains("b") && sel.contains("c"));
        assert_eq!(sel.anchor, Some(1));

        sel.toggle(View::Results, "c", 2);
        assert_eq!(sel.ids(), ["a", "b"]);
        assert!(!sel.contains("c"));
        assert_eq!(sel.len(), 2);
        assert_eq!(sel.anchor, Some(2));
    }

    #[test]
    fn shift_range_selects_forward_and_backward_from_anchor() {
        let ids = ["v0", "v1", "v2", "v3", "v4", "v5"];
        let mut sel = Selection::default();

        // Forward range: 1..=4
        sel.toggle(View::Playlist, "v1", 1);
        sel.select_range(View::Playlist, ids, 4);
        assert_eq!(sel.ids(), ["v1", "v2", "v3", "v4"]);
        assert_eq!(sel.anchor, Some(4));

        // Backward range from new anchor (4) to 0 adds v0 without duplicating 1..=4
        sel.select_range(View::Playlist, ids, 0);
        assert_eq!(sel.ids(), ["v1", "v2", "v3", "v4", "v0"]);
        assert_eq!(sel.len(), 5);
        assert_eq!(sel.anchor, Some(0));
    }

    #[test]
    fn shift_range_without_valid_anchor_falls_back_to_single_toggle() {
        let ids = ["v0", "v1", "v2"];
        let mut sel = Selection::default();
        sel.select_range(View::Results, ids, 2);
        assert_eq!(sel.ids(), ["v2"]);
        assert_eq!(sel.anchor, Some(2));

        // Stale anchor past the shortened list end falls back to single toggle
        sel.anchor = Some(10);
        sel.select_range(View::Results, ids, 0);
        assert_eq!(sel.ids(), ["v2", "v0"]);
        assert_eq!(sel.anchor, Some(0));
    }

    #[test]
    fn select_all_selects_every_loaded_row_without_duplicates() {
        let mut state = State {
            view: View::Results,
            results: Listing::Ready(vec![
                Video::from_id("aaa00000001".into()),
                Video::from_id("bbb00000002".into()),
                Video::from_id("aaa00000001".into()),
                Video::from_id("ccc00000003".into()),
            ]),
            ..State::default()
        };
        state.select_all_videos();
        assert!(state.is_selecting());
        assert_eq!(
            state.selection.ids(),
            ["aaa00000001", "bbb00000002", "ccc00000003"]
        );
        assert_eq!(state.selected_videos().len(), 3);
    }

    #[test]
    fn clear_items_keeps_mode_and_clear_exits_mode() {
        let mut sel = Selection::default();
        sel.toggle(View::WatchLater, "v1", 0);
        sel.clear_items();
        assert!(sel.is_active_for(View::WatchLater));
        assert!(sel.is_empty());
        assert_eq!(sel.anchor, None);

        sel.toggle(View::WatchLater, "v2", 1);
        sel.clear();
        assert!(!sel.is_active());
        assert!(sel.is_empty());
        assert_eq!(sel.anchor, None);
    }

    #[test]
    fn selection_clears_on_view_switch_and_location_restore() {
        let mut state = State {
            view: View::Results,
            results: Listing::Ready(sample_videos(3)),
            ..State::default()
        };
        state.select_video("vid00000000", 0, false);
        assert!(state.is_selecting());

        let loc = Location::capture(&state);
        state.view = View::Home;
        assert!(!state.is_selecting(), "view change deactivates selection");

        // Restoring the previous Location must not bring selection back.
        state.view = View::Results;
        assert!(state.is_selecting());
        loc.restore(&mut state);
        assert!(!state.selection.is_active());
        assert!(state.selection.is_empty());
    }

    #[test]
    fn enqueue_and_watch_later_bulk_actions_preserve_order_and_deduplicate() {
        let videos = sample_videos(4);
        let mut state = State {
            view: View::Playlist,
            page_videos: Listing::Ready(videos.clone()),
            ..State::default()
        };
        // Pre-populate queue and Watch later with vid1 so deduplication is exercised.
        state.queue.push(videos[1].clone());
        state.library.toggle_watch_later(videos[1].clone());

        state.select_video(&videos[2].id, 2, false);
        state.select_video(&videos[1].id, 1, false);
        state.select_video(&videos[0].id, 0, false);
        assert_eq!(state.enqueue_selected(), 3);
        let queue_ids: Vec<&str> = state.queue.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(queue_ids, ["vid00000002", "vid00000001", "vid00000000"]);
        assert!(!state.selection.is_active());

        state.select_video(&videos[0].id, 0, false);
        state.select_video(&videos[1].id, 1, false);
        state.select_video(&videos[3].id, 3, false);
        assert!(state.add_selected_to_watch_later());
        assert!(!state.selection.is_active());
        // vid1 was already in Watch later and must remain (not be toggled off).
        assert!(state.library.in_watch_later(&videos[0].id));
        assert!(state.library.in_watch_later(&videos[1].id));
        assert!(state.library.in_watch_later(&videos[3].id));
        let wl_ids: Vec<&str> = state
            .library
            .watch_later()
            .iter()
            .map(|v| v.id.as_str())
            .collect();
        assert_eq!(wl_ids, ["vid00000000", "vid00000003", "vid00000001"]);
    }

    #[test]
    fn slot_replaces_selection_only_for_matching_view() {
        let mut state = State {
            view: View::WatchLater,
            ..State::default()
        };
        state.selection.enter(View::WatchLater);
        assert!(state.slot_replaces_selection(Slot::WatchLater));
        assert!(!state.slot_replaces_selection(Slot::Alerts));
        assert!(!state.slot_replaces_selection(Slot::Feed));

        state.view = View::Home;
        state.feed_filter = FeedFilter::ForYou;
        state.selection.enter(View::Home);
        assert!(state.slot_replaces_selection(Slot::ForYou));
        assert!(!state.slot_replaces_selection(Slot::Feed));

        state.feed_filter = FeedFilter::All;
        assert!(state.slot_replaces_selection(Slot::Feed));
        assert!(!state.slot_replaces_selection(Slot::ForYou));
    }

    #[test]
    fn bulk_download_from_selection_respects_enabled_bound_and_skips_existing() {
        use std::path::PathBuf;
        use youtfast_core::download::DownloadQuality;
        use youtfast_storage::downloads::{DownloadRecord, DownloadState};

        let videos = sample_videos(230);
        let mut state = State {
            view: View::Playlist,
            page_videos: Listing::Ready(videos.clone()),
            ..State::default()
        };
        // Mark video 0 as Finished and video 1 as Queued.
        state.downloads.insert(DownloadRecord {
            id: videos[0].id.clone(),
            video: videos[0].clone(),
            quality: DownloadQuality::Video(1080),
            added_at: 1,
            state: DownloadState::Finished {
                path: PathBuf::from("done.mp4"),
                bytes: 100,
                finished_at: 2,
            },
            meta: None,
            thumbnail: None,
            subtitles: Vec::new(),
            deletion_retry_files: Vec::new(),
        });
        state.downloads.insert(DownloadRecord {
            id: videos[1].id.clone(),
            video: videos[1].clone(),
            quality: DownloadQuality::Video(1080),
            added_at: 2,
            state: DownloadState::Queued,
            meta: None,
            thumbnail: None,
            subtitles: Vec::new(),
            deletion_retry_files: Vec::new(),
        });
        state.select_all_videos();

        // Downloads disabled by default -> no batch prepared.
        assert!(state.prepare_selected_download_batch().is_none());

        // Enable downloads -> skips Finished & Queued and caps at MAX_BATCH_DOWNLOAD (200).
        state.settings.downloads.notice_accepted = true;
        state.settings.downloads.enabled = true;
        let batch = state.prepare_selected_download_batch().unwrap();
        assert_eq!(batch.videos.len(), crate::MAX_BATCH_DOWNLOAD);
        assert_eq!(batch.videos[0].id, videos[2].id);
        assert!(!batch.videos.iter().any(|v| v.id == videos[0].id));
        assert!(!batch.videos.iter().any(|v| v.id == videos[1].id));
    }
}
