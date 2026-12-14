//! The listings' visible rows, kept until what they depend on changes.

use super::{
    Arc, Channel, FeedFilter, HashMap, HashSet, HistoryRow, PlaylistSummary, Source, State,
    SubscriptionSort, Video, util,
};

#[doc(hidden)]
#[derive(Default)]
pub struct AccountSubscriptionsIndex {
    ptr: usize,
    len: usize,
    first_id: String,
    last_id: String,
    ids: HashSet<String>,
}

impl AccountSubscriptionsIndex {
    fn ensure(&mut self, items: &[Channel]) {
        let ptr = items.as_ptr() as usize;
        let len = items.len();
        let first_id = items.first().map_or("", |c| c.id.as_str());
        let last_id = items.last().map_or("", |c| c.id.as_str());
        if self.ptr == ptr
            && self.len == len
            && self.first_id == first_id
            && self.last_id == last_id
        {
            return;
        }
        self.ptr = ptr;
        self.len = len;
        self.first_id.clear();
        self.first_id.push_str(first_id);
        self.last_id.clear();
        self.last_id.push_str(last_id);
        self.ids = items.iter().map(|channel| channel.id.clone()).collect();
    }
}

/// Per-channel activity indexed from the loaded feed and watch history.
#[derive(Clone, Copy, Debug, Default)]
pub struct ChannelActivity<'a> {
    pub recent_count: usize,
    pub latest_video: Option<&'a Video>,
    pub feed_rank: Option<usize>,
    pub watched_count: usize,
    pub last_watched: Option<&'a Video>,
    pub watch_rank: Option<usize>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct SliceTag {
    ptr: usize,
    len: usize,
    first: String,
    last: String,
}

impl SliceTag {
    fn of<T>(items: &[T], id: fn(&T) -> &str) -> Self {
        Self {
            ptr: items.as_ptr() as usize,
            len: items.len(),
            first: items.first().map(id).unwrap_or_default().to_owned(),
            last: items.last().map(id).unwrap_or_default().to_owned(),
        }
    }
}

#[derive(Clone, Copy)]
enum ActivityOrigin {
    Device,
    Account,
}

#[derive(Clone, Copy)]
enum ChannelIdSource {
    Feed(usize),
    DeviceHistory(usize),
    AccountHistory(usize),
}

struct CachedChannelActivity {
    channel: ChannelIdSource,
    recent_count: usize,
    feed_idx: Option<usize>,
    feed_rank: Option<usize>,
    watched_count: usize,
    watch_origin: Option<(ActivityOrigin, usize)>,
    watch_rank: Option<usize>,
}

#[derive(Clone, PartialEq, Eq)]
struct ActivityKey {
    feed: SliceTag,
    device_history_stamp: u64,
    device_history_len: usize,
    signed_in: bool,
    account_history_generation: u64,
    account_history: SliceTag,
    filters_stamp: u64,
    hide_watched: bool,
}

struct CachedActivity {
    key: ActivityKey,
    entries: Vec<CachedChannelActivity>,
}

#[derive(Clone, PartialEq, Eq)]
struct FeedKey {
    filter: FeedFilter,
    feed_shown: usize,
    slice: SliceTag,
    filters_stamp: u64,
    history_stamp: u64,
    hide_watched: bool,
    today_start: i64,
}

struct CachedVideoIndices<K> {
    key: K,
    indices: Vec<usize>,
}

#[derive(Clone, PartialEq, Eq)]
struct SubscriptionsVisibleKey {
    source: Source,
    list: SliceTag,
    subscriptions_stamp: u64,
    filters_stamp: u64,
    channel_info_generation: u64,
    channel_info_len: usize,
    query: String,
    sort: SubscriptionSort,
    activity: Option<(ActivityKey, usize)>,
}

#[derive(Clone, PartialEq, Eq)]
struct WatchLaterKey {
    source: Source,
    watch_later_stamp: u64,
    slice: SliceTag,
    query: String,
}

#[derive(Clone, PartialEq, Eq)]
struct LikedKey {
    slice: SliceTag,
    query: String,
}

#[derive(Clone, PartialEq, Eq)]
struct PlaylistsKey {
    playlists_stamp: u64,
    slice: SliceTag,
    query: String,
    language: youtfast_i18n::Locale,
}

struct CachedPlaylists {
    key: PlaylistsKey,
    items: Arc<[PlaylistSummary]>,
}

#[doc(hidden)]
#[derive(Default)]
pub struct ListingCaches {
    feed: Option<CachedVideoIndices<FeedKey>>,
    activity: Option<CachedActivity>,
    subscriptions: Option<CachedVideoIndices<SubscriptionsVisibleKey>>,
    watch_later: Option<CachedVideoIndices<WatchLaterKey>>,
    liked: Option<CachedVideoIndices<LikedKey>>,
    playlists: Option<CachedPlaylists>,
}

impl State {
    /// The feed's videos home shows: For you's, or the first
    /// `feed_shown` of the feed through the chip.
    pub fn visible_feed(&self) -> Vec<&Video> {
        let items = if self.feed_filter == FeedFilter::ForYou {
            self.for_you.items()
        } else {
            let videos = self.feed.items();
            &videos[..videos.len().min(self.feed_shown)]
        };
        let need_history = self.settings.hide_watched || self.feed_filter == FeedFilter::Unwatched;
        let today = (self.feed_filter != FeedFilter::ForYou
            && !matches!(self.feed_filter, FeedFilter::All | FeedFilter::Unwatched))
        .then(|| util::Today::at(util::now()));
        let key = FeedKey {
            filter: self.feed_filter,
            feed_shown: if self.feed_filter == FeedFilter::ForYou {
                0
            } else {
                self.feed_shown
            },
            slice: SliceTag::of(items, |v| v.id.as_str()),
            filters_stamp: self.library.filters_stamp(),
            history_stamp: if need_history {
                self.library.history_stamp()
            } else {
                0
            },
            hide_watched: self.settings.hide_watched,
            today_start: today.map_or(0, |t| t.today_start()),
        };
        if let Some(cached) = &self.listing_caches.borrow().feed
            && cached.key == key
        {
            return cached.indices.iter().map(|&i| &items[i]).collect();
        }
        let indices: Vec<usize> = if self.feed_filter == FeedFilter::ForYou {
            items
                .iter()
                .enumerate()
                .filter_map(|(i, video)| self.shows_feed_video(video).then_some(i))
                .collect()
        } else {
            let today = today.unwrap_or_else(|| util::Today::at(util::now()));
            items
                .iter()
                .enumerate()
                .filter_map(|(i, video)| {
                    (self.shows_feed_video(video)
                        && self
                            .feed_filter
                            .keeps(video, self.library.watched(&video.id), &today))
                    .then_some(i)
                })
                .collect()
        };
        let visible = indices.iter().map(|&i| &items[i]).collect();
        self.listing_caches.borrow_mut().feed = Some(CachedVideoIndices { key, indices });
        visible
    }

    /// Whether the account (when its list is known) or this device
    /// subscribes to the channel.
    pub fn subscribed_in_account(&self, channel_id: &str) -> bool {
        let items = self.account_subscriptions.items();
        let mut index = self.account_subscriptions_index.borrow_mut();
        index.ensure(items);
        index.ids.contains(channel_id)
    }

    /// The library's subscriptions the account does not have; the feed and
    /// the alerts check read these by RSS.
    pub fn device_only_subscriptions(&self) -> Vec<Channel> {
        let items = self.account_subscriptions.items();
        let mut index = self.account_subscriptions_index.borrow_mut();
        index.ensure(items);
        self.library
            .subscriptions()
            .iter()
            .filter(|channel| !index.ids.contains(&channel.id))
            .cloned()
            .collect()
    }

    /// Subscriptions for the currently selected source tab.
    pub fn subscription_list(&self) -> &[Channel] {
        match self.source() {
            Source::Account => self.account_subscriptions.items(),
            Source::Device => self.library.subscriptions(),
        }
    }

    fn activity_key(&self) -> ActivityKey {
        let account_history: &[HistoryRow] = if self.signed_in() {
            self.account_history.items()
        } else {
            &[]
        };
        ActivityKey {
            feed: SliceTag::of(self.feed.items(), |v| v.id.as_str()),
            device_history_stamp: self.library.history_stamp(),
            device_history_len: self.library.history().len(),
            signed_in: self.signed_in(),
            account_history_generation: self.account_history_generation,
            account_history: SliceTag::of(account_history, |r| r.video.id.as_str()),
            filters_stamp: self.library.filters_stamp(),
            hide_watched: self.settings.hide_watched,
        }
    }

    /// Indexes feed recency and watch counts once per cache epoch for O(1) card lookup.
    pub fn subscription_activity(&self) -> HashMap<&str, ChannelActivity<'_>> {
        let key = self.activity_key();
        let feed_items = self.feed.items();
        let dev_history = self.library.history();
        let account_history: &[HistoryRow] = if self.signed_in() {
            self.account_history.items()
        } else {
            &[]
        };
        let resolve = |entries: &[CachedChannelActivity]| -> HashMap<&str, ChannelActivity<'_>> {
            let mut out: HashMap<&str, ChannelActivity<'_>> = HashMap::with_capacity(entries.len());
            for entry in entries {
                let channel_id = match entry.channel {
                    ChannelIdSource::Feed(i) => feed_items[i].channel_id.as_deref(),
                    ChannelIdSource::DeviceHistory(i) => dev_history[i].video.channel_id.as_deref(),
                    ChannelIdSource::AccountHistory(i) => {
                        account_history[i].video.channel_id.as_deref()
                    }
                }
                .unwrap_or_default();
                out.insert(
                    channel_id,
                    ChannelActivity {
                        recent_count: entry.recent_count,
                        latest_video: entry.feed_idx.map(|i| &feed_items[i]),
                        feed_rank: entry.feed_rank,
                        watched_count: entry.watched_count,
                        last_watched: entry.watch_origin.map(|(orig, i)| match orig {
                            ActivityOrigin::Device => &dev_history[i].video,
                            ActivityOrigin::Account => &account_history[i].video,
                        }),
                        watch_rank: entry.watch_rank,
                    },
                );
            }
            out
        };
        if let Some(cached) = &self.listing_caches.borrow().activity
            && cached.key == key
        {
            return resolve(&cached.entries);
        }

        let mut map: HashMap<&str, CachedChannelActivity> = HashMap::new();
        for (rank, video) in feed_items.iter().enumerate() {
            if !self.shows_feed_video(video) {
                continue;
            }
            let Some(channel_id) = video.channel_id.as_deref() else {
                continue;
            };
            let entry = map.entry(channel_id).or_insert(CachedChannelActivity {
                channel: ChannelIdSource::Feed(rank),
                recent_count: 0,
                feed_idx: None,
                feed_rank: None,
                watched_count: 0,
                watch_origin: None,
                watch_rank: None,
            });
            entry.recent_count += 1;
            if entry.feed_idx.is_none() {
                entry.feed_idx = Some(rank);
                entry.feed_rank = Some(rank);
            }
        }
        let mut seen_videos: HashSet<&str> = HashSet::new();
        for (rank, (origin, video)) in dev_history
            .iter()
            .enumerate()
            .map(|(i, watched)| ((ActivityOrigin::Device, i), &watched.video))
            .chain(
                account_history
                    .iter()
                    .enumerate()
                    .map(|(i, row)| ((ActivityOrigin::Account, i), &row.video)),
            )
            .enumerate()
        {
            if !seen_videos.insert(video.id.as_str()) {
                continue;
            }
            let Some(channel_id) = video.channel_id.as_deref() else {
                continue;
            };
            let source = match origin {
                (ActivityOrigin::Device, i) => ChannelIdSource::DeviceHistory(i),
                (ActivityOrigin::Account, i) => ChannelIdSource::AccountHistory(i),
            };
            let entry = map.entry(channel_id).or_insert(CachedChannelActivity {
                channel: source,
                recent_count: 0,
                feed_idx: None,
                feed_rank: None,
                watched_count: 0,
                watch_origin: None,
                watch_rank: None,
            });
            entry.watched_count += 1;
            if !self.library.is_hidden(video) && entry.watch_origin.is_none() {
                entry.watch_origin = Some(origin);
                entry.watch_rank = Some(rank);
            }
        }
        let entries: Vec<CachedChannelActivity> = map.into_values().collect();
        let out = resolve(&entries);
        self.listing_caches.borrow_mut().activity = Some(CachedActivity { key, entries });
        out
    }

    /// Channels shown in the Subscriptions grid after applying the query filter
    /// and sort order.
    pub fn visible_subscriptions_with_activity<'a>(
        &'a self,
        activity: &HashMap<&str, ChannelActivity<'a>>,
    ) -> Vec<&'a Channel> {
        let list = self.subscription_list();
        let activity_tag = (self.subscriptions_sort != SubscriptionSort::Name)
            .then(|| (self.activity_key(), activity.len()));
        let key = SubscriptionsVisibleKey {
            source: self.source(),
            list: SliceTag::of(list, |c| c.id.as_str()),
            subscriptions_stamp: if self.source() == Source::Device {
                self.library.subscriptions_stamp()
            } else {
                0
            },
            filters_stamp: self.library.filters_stamp(),
            channel_info_generation: self.channel_info_generation,
            channel_info_len: self.channel_info.len(),
            query: self.subscriptions_query.clone(),
            sort: self.subscriptions_sort,
            activity: activity_tag,
        };
        if let Some(cached) = &self.listing_caches.borrow().subscriptions
            && cached.key == key
        {
            return cached.indices.iter().map(|&i| &list[i]).collect();
        }

        let query = self.subscriptions_query.trim().to_lowercase();
        let indices: Vec<usize> = list
            .iter()
            .enumerate()
            .filter_map(|(i, channel)| {
                if self.library.is_channel_blocked(&channel.id) {
                    return None;
                }
                if query.is_empty() {
                    return Some(i);
                }
                if channel.name.to_lowercase().contains(&query) {
                    return Some(i);
                }
                self.channel_info
                    .get(&channel.id)
                    .is_some_and(|meta| {
                        meta.handle
                            .as_deref()
                            .is_some_and(|handle| handle.to_lowercase().contains(&query))
                            || meta
                                .description
                                .as_deref()
                                .is_some_and(|desc| desc.to_lowercase().contains(&query))
                    })
                    .then_some(i)
            })
            .collect();

        let lower_names: Vec<String> = indices
            .iter()
            .map(|&i| list[i].name.to_lowercase())
            .collect();
        let mut pos_by_idx: Vec<usize> = (0..indices.len()).collect();
        let cmp_name = |a_pos: usize, b_pos: usize| {
            let ia = indices[a_pos];
            let ib = indices[b_pos];
            lower_names[a_pos]
                .cmp(&lower_names[b_pos])
                .then_with(|| list[ia].id.cmp(&list[ib].id))
        };

        match self.subscriptions_sort {
            SubscriptionSort::Name => pos_by_idx.sort_by(|&a, &b| cmp_name(a, b)),
            SubscriptionSort::Recent => pos_by_idx.sort_by(|&a, &b| {
                let ca = &list[indices[a]];
                let cb = &list[indices[b]];
                let ra = activity.get(ca.id.as_str()).and_then(|act| act.feed_rank);
                let rb = activity.get(cb.id.as_str()).and_then(|act| act.feed_rank);
                match (ra, rb) {
                    (Some(ra), Some(rb)) => ra.cmp(&rb),
                    (Some(_), None) => std::cmp::Ordering::Less,
                    (None, Some(_)) => std::cmp::Ordering::Greater,
                    (None, None) => std::cmp::Ordering::Equal,
                }
                .then_with(|| cmp_name(a, b))
            }),
            SubscriptionSort::Watched => pos_by_idx.sort_by(|&a, &b| {
                let ca = &list[indices[a]];
                let cb = &list[indices[b]];
                let wa = activity
                    .get(ca.id.as_str())
                    .map_or(0, |act| act.watched_count);
                let wb = activity
                    .get(cb.id.as_str())
                    .map_or(0, |act| act.watched_count);
                wb.cmp(&wa)
                    .then_with(|| {
                        let ra = activity
                            .get(ca.id.as_str())
                            .and_then(|act| act.watch_rank)
                            .unwrap_or(usize::MAX);
                        let rb = activity
                            .get(cb.id.as_str())
                            .and_then(|act| act.watch_rank)
                            .unwrap_or(usize::MAX);
                        ra.cmp(&rb)
                    })
                    .then_with(|| cmp_name(a, b))
            }),
        }
        let sorted_indices: Vec<usize> = pos_by_idx.into_iter().map(|pos| indices[pos]).collect();
        let visible = sorted_indices.iter().map(|&i| &list[i]).collect();
        self.listing_caches.borrow_mut().subscriptions = Some(CachedVideoIndices {
            key,
            indices: sorted_indices,
        });
        visible
    }

    pub fn visible_subscriptions(&self) -> Vec<&Channel> {
        let activity = self.subscription_activity();
        self.visible_subscriptions_with_activity(&activity)
    }

    /// Watch later list for the currently selected source tab.
    pub fn watch_later_list(&self) -> &[Video] {
        match self.source() {
            Source::Account => self.account_watch_later.items(),
            Source::Device => self.library.watch_later(),
        }
    }

    /// Videos in Watch later matching `watch_later_query`.
    pub fn visible_watch_later(&self) -> Vec<&Video> {
        let list = self.watch_later_list();
        let key = WatchLaterKey {
            source: self.source(),
            watch_later_stamp: if self.source() == Source::Device {
                self.library.watch_later_stamp()
            } else {
                0
            },
            slice: SliceTag::of(list, |v| v.id.as_str()),
            query: self.watch_later_query.clone(),
        };
        if let Some(cached) = &self.listing_caches.borrow().watch_later
            && cached.key == key
        {
            return cached.indices.iter().map(|&i| &list[i]).collect();
        }
        let indices = filter_video_indices(list, &self.watch_later_query);
        let visible = indices.iter().map(|&i| &list[i]).collect();
        self.listing_caches.borrow_mut().watch_later = Some(CachedVideoIndices { key, indices });
        visible
    }

    /// Liked videos matching `liked_query`.
    pub fn visible_liked(&self) -> Vec<&Video> {
        let list = self.liked.items();
        let key = LikedKey {
            slice: SliceTag::of(list, |v| v.id.as_str()),
            query: self.liked_query.clone(),
        };
        if let Some(cached) = &self.listing_caches.borrow().liked
            && cached.key == key
        {
            return cached.indices.iter().map(|&i| &list[i]).collect();
        }
        let indices = filter_video_indices(list, &self.liked_query);
        let visible = indices.iter().map(|&i| &list[i]).collect();
        self.listing_caches.borrow_mut().liked = Some(CachedVideoIndices { key, indices });
        visible
    }

    /// Device playlists followed by account playlists, matching `playlists_query`.
    pub fn visible_playlists(&self) -> Arc<[PlaylistSummary]> {
        let account_items = self.playlists.items();
        let key = PlaylistsKey {
            playlists_stamp: self.library.playlists_stamp(),
            slice: SliceTag::of(account_items, |p| p.id.as_str()),
            query: self.playlists_query.clone(),
            language: self.settings.language,
        };
        if let Some(cached) = &self.listing_caches.borrow().playlists
            && cached.key == key
        {
            return cached.items.clone();
        }
        let query = self.playlists_query.trim().to_lowercase();
        let on_device = youtfast_i18n::gettext(self.settings.language, "On this device");
        let matches = |playlist: &PlaylistSummary| {
            query.is_empty()
                || playlist.name.to_lowercase().contains(&query)
                || playlist
                    .channel
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&query)
        };
        let local = self.library.playlists().map(|playlist| PlaylistSummary {
            id: playlist.id.clone(),
            name: playlist.name.clone(),
            thumbnail: playlist.videos.first().map(Video::thumbnail),
            channel: Some(on_device.clone().into_owned()),
            videos: Some(playlist.videos.len() as u64),
        });
        let items: Arc<[PlaylistSummary]> = local
            .chain(account_items.iter().cloned())
            .filter(matches)
            .collect();
        self.listing_caches.borrow_mut().playlists = Some(CachedPlaylists {
            key,
            items: items.clone(),
        });
        items
    }
}

fn filter_video_indices(videos: &[Video], raw_query: &str) -> Vec<usize> {
    let query = raw_query.trim().to_lowercase();
    if query.is_empty() {
        return (0..videos.len()).collect();
    }
    videos
        .iter()
        .enumerate()
        .filter_map(|(i, video)| {
            (video.title.to_lowercase().contains(&query)
                || video
                    .channel
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&query))
            .then_some(i)
        })
        .collect()
}
