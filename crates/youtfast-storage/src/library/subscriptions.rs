//! Subscribed channels on this device.

use std::sync::Arc;

use super::{Library, take_first};
use youtfast_core::model::Channel;

impl Library {
    /// Subscribed channels on this device.
    pub fn subscriptions(&self) -> &[Channel] {
        &self.subscriptions
    }

    /// Replaces the device subscriptions list and updates its $O(1)$ index.
    pub fn set_subscriptions(&mut self, channels: Vec<Channel>) {
        self.subscriptions = Arc::new(channels);
        self.reindex_subscriptions();
    }

    /// Appends a channel to device subscriptions and updates its $O(1)$ index.
    pub fn push_subscription(&mut self, channel: Channel) {
        Arc::make_mut(&mut self.subscribed_ids).insert(channel.id.clone());
        Arc::make_mut(&mut self.subscriptions).push(channel);
        self.touch_subscriptions();
    }

    pub(super) fn reindex_subscriptions(&mut self) {
        self.subscribed_ids = Arc::new(
            self.subscriptions
                .iter()
                .map(|channel| channel.id.clone())
                .collect(),
        );
        self.touch_subscriptions();
    }

    pub fn is_subscribed(&self, channel_id: &str) -> bool {
        self.subscribed_ids.contains(channel_id)
    }

    /// Subscribes, or unsubscribes when already subscribed. Returns whether
    /// the channel is subscribed now.
    pub fn toggle_subscription(&mut self, channel: Channel) -> bool {
        let now = youtfast_core::util::now();
        let removed = if self.subscribed_ids.contains(&channel.id) {
            take_first(Arc::make_mut(&mut self.subscriptions), |known| {
                known.id == channel.id
            })
        } else {
            None
        };
        if let Some(removed) = removed {
            Arc::make_mut(&mut self.subscribed_ids).remove(&removed.id);
            Arc::make_mut(&mut self.sync).mark_unsubscribed(&removed.id, now);
            self.touch_subscriptions();
            false
        } else {
            Arc::make_mut(&mut self.sync).mark_subscribed(&channel.id, now);
            Arc::make_mut(&mut self.subscribed_ids).insert(channel.id.clone());
            let subscriptions = Arc::make_mut(&mut self.subscriptions);
            subscriptions.push(channel);
            subscriptions.sort_by_cached_key(|channel| channel.name.to_lowercase());
            self.touch_subscriptions();
            true
        }
    }
}
