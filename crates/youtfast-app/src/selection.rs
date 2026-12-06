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
}
