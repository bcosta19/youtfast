//! Putting the backend's answers in place: lists, pages and channel tabs.

use super::{
    App, ChannelTab, Fetch, HashMap, HashSet, Listing, Page, PageItems, Payload, Request,
    STABLE_PARTIAL_HEAD, Slot, Source, Video, View, merge_feed_page, merge_partial_for_you,
    merge_shelf, util,
};

impl App {
    /// Puts a loaded list where its slot's view reads it.
    pub(crate) fn fill(&mut self, slot: Slot, result: Result<Payload, String>) {
        fn put<T>(listing: &mut Listing<T>, result: Result<Vec<T>, String>) {
            *listing = match result {
                Ok(items) => Listing::Ready(items),
                Err(error) => Listing::Failed(error),
            };
        }
        let state = &mut self.state;
        let is_continuation = matches!(result, Ok(Payload::More { .. }))
            || (slot == Slot::ForYou
                && state.for_you_partial
                && (matches!(
                    result,
                    Ok(Payload::ForYou {
                        partial: false,
                        from_account: false,
                        ..
                    })
                ) || (result.is_err() && !state.for_you.items().is_empty())));
        if !is_continuation && state.slot_replaces_selection(slot) {
            state.selection.clear();
        }
        let mut feed_page = None;
        match (slot, result) {
            (Slot::Search, result) => state.fill_search(result),
            (
                Slot::Page,
                Ok(Payload::PlaylistPage {
                    details,
                    items,
                    more,
                }),
            ) => {
                state.fill_playlist(*details, items, more);
            }
            (Slot::Feed, Ok(Payload::Feed { videos, more })) => {
                feed_page = Some(videos.clone());
                // Shorts leave the list for the shelf.
                let (shorts, videos): (Vec<Video>, Vec<Video>) =
                    videos.into_iter().partition(|video| video.short);
                if !shorts.is_empty() {
                    state.shorts = Listing::Ready(shorts);
                }
                state.feed_more = more;
                state.feed_more_state = Fetch::Idle;
                state.feed_shown = 40;
                put(&mut state.feed, Ok(videos));
                state.feed_loaded_at = Some(util::now());
                self.ask_shelf();
            }
            (Slot::Feed, Ok(Payload::More { items, more, .. })) => {
                state.feed_more = more;
                state.feed_more_state = Fetch::Idle;
                if let PageItems::Videos(videos) = items {
                    state.feed_shown +=
                        merge_feed_page(state.feed.items_mut(), state.shorts.items_mut(), videos);
                }
            }
            (Slot::Shorts, Ok(Payload::Videos(videos))) => {
                // RSS shorts leave the list and join the shelf, after the
                // account's, deduped.
                merge_shelf(state.shorts.items_mut(), videos);
                let on_shelf: HashMap<_, _> = state
                    .shorts
                    .items_mut()
                    .iter_mut()
                    .map(|video| (video.id.clone(), video))
                    .collect();
                if let Listing::Ready(rows) = &mut state.feed {
                    let mut on_shelf = on_shelf;
                    rows.retain(|video| {
                        if let Some(short) = on_shelf.get_mut(&video.id) {
                            short.complete_from(video);
                            false
                        } else {
                            true
                        }
                    });
                }
            }
            (Slot::WatchLater, Ok(Payload::VideoList { items, more })) => {
                state.watch_later_more = more;
                state.watch_later_more_state = Fetch::Idle;
                put(&mut state.account_watch_later, Ok(items));
            }
            (Slot::Liked, Ok(Payload::VideoList { items, more })) => {
                state.liked_more = more;
                state.liked_more_state = Fetch::Idle;
                put(&mut state.liked, Ok(items));
            }
            (Slot::Page, Ok(Payload::VideoList { items, more })) => {
                state.page_more = more;
                state.page_more_state = Fetch::Idle;
                put(&mut state.page_videos, Ok(items));
            }
            (
                Slot::Page,
                Ok(Payload::ChannelPage {
                    header,
                    items,
                    more,
                }),
            ) => {
                self.open_channel = Some(header.id.clone());
                state.fill_channel_page(*header, items, more);
            }
            (Slot::Page, Ok(Payload::About { header, about })) => {
                if let Some(header) = &header {
                    self.open_channel = Some(header.id.clone());
                }
                state.fill_channel_about(header.map(|header| *header), *about);
            }
            (Slot::Page, Ok(Payload::More { items, more, .. })) => {
                state.page_more = more;
                state.page_more_state = Fetch::Idle;
                match items {
                    PageItems::Videos(videos) => {
                        state.page_videos.items_mut().extend(videos);
                    }
                    PageItems::Playlists(items) => {
                        state.page_playlists.items_mut().extend(items);
                    }
                    _ => {}
                }
            }
            (
                Slot::Subscriptions,
                Ok(Payload::Channels {
                    items,
                    channel_meta,
                    more,
                }),
            ) => {
                state.merge_channel_metas(channel_meta);
                state.subscriptions_more = more;
                state.subscriptions_more_state = Fetch::Idle;
                put(&mut state.account_subscriptions, Ok(items));
            }
            (
                Slot::Subscriptions,
                Ok(Payload::More {
                    items,
                    channel_meta,
                    more,
                }),
            ) => {
                state.merge_channel_metas(channel_meta);
                state.subscriptions_more = more;
                state.subscriptions_more_state = Fetch::Idle;
                if let PageItems::Channels(channels) = items {
                    let subscriptions = state.account_subscriptions.items_mut();
                    subscriptions.extend(channels);
                    // The list stays by name over the added page.
                    subscriptions.sort_by_cached_key(|channel| channel.name.to_lowercase());
                }
            }
            (Slot::History, Ok(Payload::History { items, more })) => {
                let now = util::now();
                state.history_more = more;
                state.history_more_state = Fetch::Idle;
                state.history_refresh_in_flight = false;
                state.history_needs_refresh = false;
                state.history_requested_at = Some(now);
                state.history_refresh_at = Some(now);
                put(&mut state.account_history, Ok(items));
                state.account_history_generation += 1;
            }
            (Slot::History, Ok(Payload::More { items, more, .. })) => {
                state.history_more = more;
                state.history_more_state = Fetch::Idle;
                if let PageItems::History(rows) = items {
                    state.account_history.items_mut().extend(rows);
                    state.account_history_generation += 1;
                }
            }
            (Slot::WatchLater, Ok(Payload::More { items, more, .. })) => {
                state.watch_later_more = more;
                state.watch_later_more_state = Fetch::Idle;
                if let PageItems::Videos(videos) = items {
                    state.account_watch_later.items_mut().extend(videos);
                }
            }
            (Slot::Liked, Ok(Payload::More { items, more, .. })) => {
                state.liked_more = more;
                state.liked_more_state = Fetch::Idle;
                if let PageItems::Videos(videos) = items {
                    state.liked.items_mut().extend(videos);
                }
            }
            (Slot::Playlists, Ok(Payload::Playlists { items, more })) => {
                state.playlists_more = more;
                state.playlists_more_state = Fetch::Idle;
                put(&mut state.playlists, Ok(items));
            }
            (Slot::Playlists, Ok(Payload::More { items, more, .. })) => {
                state.playlists_more = more;
                state.playlists_more_state = Fetch::Idle;
                if let PageItems::Playlists(lists) = items {
                    state.playlists.items_mut().extend(lists);
                }
            }
            (Slot::Feed, Err(error)) => {
                // A continuation failing keeps the feed already shown.
                if matches!(state.feed_more_state, Fetch::Loading) {
                    state.feed_more_state = Fetch::Failed(error);
                } else {
                    put(&mut state.feed, Err(error));
                }
            }
            (Slot::Shorts, Err(_)) => {}
            (
                Slot::ForYou,
                Ok(Payload::ForYou {
                    videos,
                    more,
                    from_account,
                    partial,
                }),
            ) => {
                if partial {
                    state.for_you_partial = true;
                    state.for_you_source = Some(Source::Device);
                    put(&mut state.for_you, Ok(videos));
                } else {
                    let was_partial = std::mem::take(&mut state.for_you_partial);
                    let merged_partial =
                        was_partial && !from_account && !state.for_you.items().is_empty();
                    let videos = if merged_partial {
                        merge_partial_for_you(state.for_you.items(), videos)
                    } else {
                        videos
                    };
                    if merged_partial {
                        state
                            .selection
                            .retain_after_partial_merge(&videos, STABLE_PARTIAL_HEAD);
                    }
                    state.for_you_more = more;
                    state.for_you_more_state = Fetch::Idle;
                    state.for_you_source = Some(if from_account {
                        Source::Account
                    } else {
                        Source::Device
                    });
                    put(&mut state.for_you, Ok(videos));
                    if state.needs_deferred_home_feed() {
                        self.load_feed(false);
                    }
                }
            }
            (Slot::ForYou, Ok(Payload::More { items, more, .. })) => {
                state.for_you_more = more;
                state.for_you_more_state = Fetch::Idle;
                if let PageItems::Videos(videos) = items {
                    let list = state.for_you.items_mut();
                    let mut seen: std::collections::HashSet<String> =
                        list.iter().map(|known| known.id.clone()).collect();
                    for video in videos {
                        if !video.short && seen.insert(video.id.clone()) {
                            list.push(video);
                        }
                    }
                }
            }
            (Slot::ForYou, Err(error)) => {
                if matches!(state.for_you_more_state, Fetch::Loading) {
                    state.for_you_more_state = Fetch::Failed(error);
                } else if std::mem::take(&mut state.for_you_partial)
                    && !state.for_you.items().is_empty()
                {
                    if state.needs_deferred_home_feed() {
                        self.load_feed(false);
                    }
                } else {
                    put(&mut state.for_you, Err(error));
                    if state.needs_deferred_home_feed() {
                        self.load_feed(false);
                    }
                }
            }
            (Slot::Alerts, Ok(Payload::Feed { videos, .. })) => {
                feed_page = Some(videos);
            }
            (Slot::Alerts, Err(error)) => {
                log::warn!("the alerts check failed: {error}");
                state.alerts_failed(error);
            }
            // A continuation failing keeps the rows already shown; its
            // error lands on the continuation's own state.
            (Slot::WatchLater, Err(error)) => {
                if matches!(state.watch_later_more_state, Fetch::Loading) {
                    state.watch_later_more_state = Fetch::Failed(error);
                } else {
                    put(&mut state.account_watch_later, Err(error));
                }
            }
            (Slot::Liked, Err(error)) => {
                if matches!(state.liked_more_state, Fetch::Loading) {
                    state.liked_more_state = Fetch::Failed(error);
                } else {
                    put(&mut state.liked, Err(error));
                }
            }
            (Slot::Page, Err(error)) => {
                if matches!(state.page_more_state, Fetch::Loading) {
                    state.page_more_state = Fetch::Failed(error);
                } else if state.view == View::Playlist {
                    put(&mut state.page_videos, Err(error));
                } else {
                    match state.channel_tab {
                        ChannelTab::About => state.channel_about = Fetch::Failed(error),
                        ChannelTab::Playlists => put(&mut state.page_playlists, Err(error)),
                        _ => put(&mut state.page_videos, Err(error)),
                    }
                }
            }
            (Slot::Subscriptions, Err(error)) => {
                if matches!(state.subscriptions_more_state, Fetch::Loading) {
                    state.subscriptions_more_state = Fetch::Failed(error);
                } else {
                    put(&mut state.account_subscriptions, Err(error));
                }
            }
            (Slot::History, Err(error)) => {
                let was_background = std::mem::take(&mut state.history_refresh_in_flight);
                if matches!(state.history_more_state, Fetch::Loading) {
                    state.history_more_state = Fetch::Failed(error);
                } else if was_background && matches!(state.account_history, Listing::Ready(_)) {
                    state.history_refresh_at = None;
                } else {
                    state.history_refresh_at = None;
                    put(&mut state.account_history, Err(error));
                    state.account_history_generation += 1;
                }
            }
            (Slot::Playlists, Err(error)) => {
                if matches!(state.playlists_more_state, Fetch::Loading) {
                    state.playlists_more_state = Fetch::Failed(error);
                } else {
                    put(&mut state.playlists, Err(error));
                }
            }
            (slot, Ok(_)) => log::error!("{slot:?} received another kind of list"),
        }
        // The feed's own load doubles as a check, only while alerts are on.
        if let Some(videos) = feed_page {
            if self.state.settings.alerts {
                self.note_alerts(videos);
            } else {
                self.state.alerts_checking = false;
            }
        }
    }

    /// While Home shows it, ask the Shorts tabs of the device
    /// subscriptions the feed shows (up to 12, ordered by their newest
    /// video), once per feed load, for the shelf.
    pub(super) fn ask_shelf(&mut self) {
        if self.shelf_asked || self.state.view != View::Home {
            return;
        }
        let mut seen: HashSet<String> = HashSet::new();
        let channels: Vec<String> = self
            .state
            .feed
            .items()
            .iter()
            .filter_map(|video| video.channel_id.clone())
            .filter(|id| self.state.library.is_subscribed(id))
            .filter(|id| seen.insert(id.clone()))
            .take(12)
            .collect();
        if channels.is_empty() {
            return;
        }
        self.shelf_asked = true;
        // The shelf keeps what the feed already put there.
        self.send_request(Slot::Shorts, Request::Shorts { channels });
    }

    pub(crate) fn open_page(&mut self, ctx: &egui::Context, view: View, mut page: Page) {
        if let Page::Channel(channel) = &mut page
            && channel.name.is_empty()
            && let Some(known) = self
                .state
                .library
                .subscriptions()
                .iter()
                .find(|subscribed| subscribed.id == channel.id)
        {
            channel.name = known.name.clone();
            channel.avatar = known.avatar.clone();
        }
        if self.state.view != view || self.state.page.as_ref() != Some(&page) {
            self.push_location();
        }
        if self.state.page.as_ref() != Some(&page) {
            self.state.playlist_details = None;
            self.state.page_videos = Listing::Idle;
            self.state.page_more = None;
            self.state.page_more_state = Fetch::Idle;
        }
        // Another channel restarts its page: tabs, header, search field.
        let channel_id = match &page {
            Page::Channel(channel) => Some(channel.id.clone()),
            _ => None,
        };
        if view == View::Channel && self.open_channel.as_deref() != channel_id.as_deref() {
            self.state.channel_header = None;
            self.state.channel_tab = ChannelTab::default();
            self.state.page_playlists = Listing::Idle;
            self.state.channel_about = Fetch::Idle;
            self.state.channel_query.clear();
        }
        self.open_channel = channel_id;
        self.leave_video(ctx);
        self.state.page = Some(page);
        self.state.view = view;
        self.state.selection.clear();
        self.load(view, false);
    }

    /// Switches the channel page's tab and loads the tab's list.
    pub(crate) fn set_channel_tab(&mut self, tab: ChannelTab) {
        if self.state.channel_tab == tab {
            return;
        }
        self.state.channel_tab = tab;
        self.state.selection.clear();
        self.state.page_more = None;
        self.state.page_more_state = Fetch::Idle;
        // The current tab's list reloads; the other tab keeps what
        // it has but draws nothing until picked.
        match &self.state.channel_tab {
            ChannelTab::About => self.state.channel_about = Fetch::Loading,
            ChannelTab::Playlists => self.state.page_playlists = Listing::Loading,
            _ => self.state.page_videos = Listing::Loading,
        }
        if let Some(Page::Channel(channel)) = &self.state.page {
            let request = match &self.state.channel_tab {
                ChannelTab::About => self.state.channel_about_request(channel.id.clone()),
                tab => Request::ChannelTab {
                    id: channel.id.clone(),
                    tab: tab.clone(),
                    order: self.state.channel_order,
                },
            };
            self.send_request(Slot::Page, request);
        }
    }
}
