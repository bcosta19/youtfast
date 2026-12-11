//! Lists: asking the backend for them, and putting their answers in place.

use super::*;

impl State {
    fn search_request(&self) -> Option<Request> {
        (!self.search_query.trim().is_empty()).then(|| Request::Search {
            query: self.search_query.clone(),
            options: self.search_options,
        })
    }

    fn start_search(&mut self) {
        self.results = Listing::Idle;
        self.results_channels = Listing::Idle;
        self.results_playlists = Listing::Idle;
        match self.search_options.kind {
            innertube::SearchKind::Videos => self.results = Listing::Loading,
            innertube::SearchKind::Channels => self.results_channels = Listing::Loading,
            innertube::SearchKind::Playlists => self.results_playlists = Listing::Loading,
        }
        self.results_more = None;
        self.results_more_state = Fetch::Idle;
    }

    fn search_continuation(&self) -> Option<(Slot, Request)> {
        self.results_more
            .clone()
            .filter(|_| !matches!(self.results_more_state, Fetch::Loading))
            .map(|more| {
                (
                    Slot::Search,
                    Request::MoreSearch {
                        more,
                        kind: self.search_options.kind,
                    },
                )
            })
    }

    fn fill_search(&mut self, result: Result<Payload, String>) {
        match result {
            Ok(Payload::Search {
                items,
                channel_meta,
                more,
            }) => {
                self.merge_channel_metas(channel_meta);
                self.results_more = more;
                self.results_more_state = Fetch::Idle;
                match items {
                    PageItems::Videos(items) => self.results = Listing::Ready(items),
                    PageItems::Channels(items) => self.results_channels = Listing::Ready(items),
                    PageItems::Playlists(items) => self.results_playlists = Listing::Ready(items),
                    _ => {}
                }
            }
            Ok(Payload::More {
                items,
                channel_meta,
                more,
            }) => {
                self.merge_channel_metas(channel_meta);
                self.results_more = more;
                self.results_more_state = Fetch::Idle;
                match items {
                    PageItems::Videos(items) => self.results.items_mut().extend(items),
                    PageItems::Channels(items) => self.results_channels.items_mut().extend(items),
                    PageItems::Playlists(items) => self.results_playlists.items_mut().extend(items),
                    _ => {}
                }
            }
            Err(error) if matches!(self.results_more_state, Fetch::Loading) => {
                self.results_more_state = Fetch::Failed(error)
            }
            Err(error) => match self.search_options.kind {
                innertube::SearchKind::Videos => self.results = Listing::Failed(error),
                innertube::SearchKind::Channels => self.results_channels = Listing::Failed(error),
                innertube::SearchKind::Playlists => self.results_playlists = Listing::Failed(error),
            },
            _ => {}
        }
    }

    fn fill_playlist(
        &mut self,
        details: innertube::PlaylistDetails,
        items: Vec<Video>,
        more: Option<innertube::More>,
    ) {
        self.playlist_details = Some(details);
        self.page_more = more;
        self.page_more_state = Fetch::Idle;
        self.page_videos = Listing::Ready(items);
    }

    fn fill_channel_page(
        &mut self,
        header: ChannelHeader,
        items: PageItems,
        more: Option<innertube::More>,
    ) {
        self.fill_channel_header(header);
        self.page_more = more;
        self.page_more_state = Fetch::Idle;
        match items {
            PageItems::Videos(videos) => self.page_videos = Listing::Ready(videos),
            PageItems::Playlists(items) => self.page_playlists = Listing::Ready(items),
            _ => {}
        }
    }

    fn channel_about_request(&self, id: String) -> Request {
        Request::ChannelAbout {
            id,
            needs_header: self.channel_header.is_none(),
        }
    }

    fn fill_channel_about(&mut self, header: Option<ChannelHeader>, about: ChannelAbout) {
        if let Some(header) = header {
            self.fill_channel_header(header);
        }
        if let Some(Page::Channel(channel)) = &self.page {
            let description = about
                .description
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            self.merge_channel_meta(
                channel.id.clone(),
                youtfast_core::model::ChannelMeta {
                    subscribers: about.subscribers,
                    videos: about.videos,
                    description: (!description.is_empty()).then_some(description),
                    ..Default::default()
                },
            );
        }
        self.channel_about = Fetch::Ready(about);
    }

    fn fill_channel_header(&mut self, header: ChannelHeader) {
        // A channel opened from a link only gets its UC… id, real name and
        // avatar once the header arrives, including through About.
        if let Some(Page::Channel(channel)) = &mut self.page {
            channel.id = header.id.clone();
            channel.name = header.name.clone();
            if header.avatar.is_some() {
                channel.avatar = header.avatar.clone();
            }
        }
        self.merge_channel_meta(
            header.id.clone(),
            youtfast_core::model::ChannelMeta {
                handle: header.handle.clone(),
                subscribers: header.subscribers,
                videos: header.videos,
                ..Default::default()
            },
        );
        self.channel_header = Some(header);
    }

    fn import_is_current(&mut self, revision: u64, current: u64) -> bool {
        if revision == current {
            return true;
        }
        self.notice = Some(
            "The library changed while importing. Retry the import to keep your latest changes."
                .into(),
        );
        false
    }

    fn prepare_import(
        &mut self,
        result: Result<Import, String>,
        revision: u64,
        current: u64,
    ) -> Option<Command> {
        if !self.import_is_current(revision, current) {
            return None;
        }

        match result {
            Ok(import) => Some(Command::MergeImport {
                library: Box::new(self.library.clone()),
                import: Box::new(import),
                revision,
            }),
            Err(error) => {
                self.notice = Some(error);
                None
            }
        }
    }

    fn accept_import(
        &mut self,
        library: Library,
        (subscriptions, history, watch_later): (usize, usize, usize),
        revision: u64,
        current: u64,
        generations: &mut HashMap<Slot, u64>,
    ) -> bool {
        if !self.import_is_current(revision, current) {
            return false;
        }
        self.library = library;
        self.feed = Listing::Idle;
        self.invalidate_local_for_you(generations);
        let subs_str = subscriptions.to_string();
        let hist_str = history.to_string();
        let wl_str = watch_later.to_string();
        self.notice = Some(if watch_later > 0 {
            youtfast_i18n::format(
                self.settings.language,
                "Imported {subscriptions} new subscriptions, {history} new videos of history, and {watch_later} Watch later videos.",
                &[
                    ("subscriptions", subs_str.as_str()),
                    ("history", hist_str.as_str()),
                    ("watch_later", wl_str.as_str()),
                ],
            )
        } else {
            youtfast_i18n::format(
                self.settings.language,
                "Imported {subscriptions} new subscriptions and {history} new videos of history.",
                &[
                    ("subscriptions", subs_str.as_str()),
                    ("history", hist_str.as_str()),
                ],
            )
        });
        true
    }

    fn recommendation_edit_is_ranking_only(
        &self,
        preferences: &youtfast_storage::settings::Recommendations,
    ) -> bool {
        use youtfast_storage::settings::RecommendationPriority::Recent;

        let previous = &self.settings.recommendations;
        let has_history = youtfast_logic::recommend::has_eligible_history(&self.library);
        previous.prefer_local == preferences.prefer_local
            && previous.duration == preferences.duration
            && (previous.priority == Recent) == (preferences.priority == Recent)
            && previous.topics == preferences.topics
            && previous.topic_queries(has_history) == preferences.topic_queries(has_history)
    }

    fn should_request_account_for_you(&self, force: bool) -> bool {
        self.signed_in()
            && !self.settings.recommendations.prefer_local
            && (force || self.for_you_source != Some(Source::Device))
    }

    /// Defers signed-out Home loads while an account sign-in or startup
    /// restore is still in flight, keeping the active tab in a loading state
    /// until `Event::SignedIn` or `Event::SignedOut` triggers the real load.
    pub(super) fn defer_home_load_for_sign_in(&mut self) -> bool {
        if self.account != AccountState::SigningIn {
            return false;
        }
        if self.feed_filter == FeedFilter::ForYou && matches!(self.for_you, Listing::Idle) {
            self.for_you = Listing::Loading;
        } else if self.feed_filter != FeedFilter::ForYou && matches!(self.feed, Listing::Idle) {
            self.feed = Listing::Loading;
        }
        true
    }

    /// Holds off on starting the subscription feed while the visible For you
    /// tab is still loading so startup RSS/Shorts traffic does not compete
    /// with recommendations.
    fn should_defer_home_feed(&self) -> bool {
        self.feed_filter == FeedFilter::ForYou
            && (matches!(self.for_you, Listing::Loading) || self.for_you_partial)
    }

    /// Whether Home still needs its background subscription feed once For you
    /// has settled.
    fn needs_deferred_home_feed(&self) -> bool {
        self.view == View::Home
            && self.account != AccountState::SigningIn
            && matches!(self.feed, Listing::Idle)
    }

    /// Account recommendations are filtered at display time. Keep their
    /// rows and generation together so an in-flight continuation can land.
    pub(super) fn invalidate_local_for_you(&mut self, generations: &mut HashMap<Slot, u64>) {
        if self.for_you_source == Some(Source::Account) && matches!(self.for_you, Listing::Ready(_))
        {
            return;
        }
        self.for_you = Listing::Idle;
        self.for_you_more = None;
        self.for_you_more_state = Fetch::Idle;
        self.for_you_partial = false;
        generations.remove(&Slot::ForYou);
    }

    /// A change in eligible-history state supersedes the current local feed.
    pub(super) fn record_watch_for_feed(
        &mut self,
        video: Video,
        now: i64,
        generations: &mut HashMap<Slot, u64>,
    ) {
        use youtfast_logic::recommend::has_eligible_history;

        let had_eligible_history = has_eligible_history(&self.library);
        self.library.record_watch(video, now);
        if had_eligible_history != has_eligible_history(&self.library) {
            self.invalidate_local_for_you(generations);
        }
    }

    pub(super) fn accepts_loaded_slot(&self, slot: Slot) -> bool {
        // Device playlists own the page rows and never request a remote page.
        slot != Slot::Page
            || !matches!(&self.page, Some(Page::Playlist { id, .. }) if DevicePlaylist::is_local_id(id))
    }

    /// Marks a slot's list as loading its first page: a fresh first page
    /// drops the list's continuation too.
    fn begin_listing(&mut self, slot: Slot) {
        let state = self;
        if state.slot_replaces_selection(slot) {
            state.selection.clear();
        }
        // A fresh first page drops the list's continuation too.
        match slot {
            Slot::Search => {
                state.start_search();
            }
            Slot::Feed => state.feed = Listing::Loading,
            Slot::Subscriptions => {
                state.account_subscriptions = Listing::Loading;
                state.subscriptions_more = None;
                state.subscriptions_more_state = Fetch::Idle;
            }
            Slot::History => {
                state.account_history = Listing::Loading;
                state.account_history_generation += 1;
                state.history_more = None;
                state.history_more_state = Fetch::Idle;
            }
            Slot::WatchLater => {
                state.account_watch_later = Listing::Loading;
                state.watch_later_more = None;
                state.watch_later_more_state = Fetch::Idle;
            }
            Slot::Liked => {
                state.liked = Listing::Loading;
                state.liked_more = None;
                state.liked_more_state = Fetch::Idle;
            }
            Slot::Playlists => {
                state.playlists = Listing::Loading;
                state.playlists_more = None;
                state.playlists_more_state = Fetch::Idle;
            }
            Slot::Page => {
                state.page_videos = Listing::Loading;
                state.page_more = None;
                state.page_more_state = Fetch::Idle;
            }
            Slot::Shorts => state.shorts = Listing::Loading,
            Slot::Alerts => {}
            Slot::ForYou => {
                state.for_you = Listing::Loading;
                state.for_you_more = None;
                state.for_you_more_state = Fetch::Idle;
                state.for_you_partial = false;
            }
        }
    }

    /// The continuation of the list the page on screen shows: the slot
    /// its next page fills, and the request that asks for it. `None`
    /// when the page's list is not paged or its next page is already on
    /// its way.
    fn continuation(&self) -> Option<(Slot, Request)> {
        let in_flight = |fetch: &Fetch<()>| !matches!(fetch, Fetch::Loading);
        let state = self;
        // The channel page's tabs and a playlist's page all continue
        // through the page slot: the playlists tab asks for playlists,
        // every other list videos.
        let page = match state.view {
            View::Channel => Some(matches!(state.channel_tab, ChannelTab::Playlists)),
            View::Playlist => Some(false),
            _ => None,
        };
        if let Some(playlists) = page {
            return state
                .page_more
                .clone()
                .filter(|_| in_flight(&state.page_more_state))
                .map(|more| (Slot::Page, Request::More { more, playlists }));
        }
        match state.view {
            View::Results => state.search_continuation(),
            View::Subscriptions => state
                .subscriptions_more
                .clone()
                .filter(|_| in_flight(&state.subscriptions_more_state))
                .map(|more| (Slot::Subscriptions, Request::MoreSubscriptions(more))),
            View::History if state.history_source() != Some(Source::Device) => state
                .history_more
                .clone()
                .filter(|_| in_flight(&state.history_more_state))
                .map(|more| (Slot::History, Request::MoreHistory(more))),
            View::WatchLater if state.source() == Source::Account => state
                .watch_later_more
                .clone()
                .filter(|_| in_flight(&state.watch_later_more_state))
                .map(|more| (Slot::WatchLater, Request::MoreVideos(more))),
            View::Liked => state
                .liked_more
                .clone()
                .filter(|_| in_flight(&state.liked_more_state))
                .map(|more| (Slot::Liked, Request::MoreVideos(more))),
            View::Playlists => state
                .playlists_more
                .clone()
                .filter(|_| in_flight(&state.playlists_more_state))
                .map(|more| (Slot::Playlists, Request::MorePlaylists(more))),
            _ => None,
        }
    }

    /// What [`App::load_more`] asks for: the next page of Home's feed or of
    /// the page's list, marked on its way so that a double click cannot
    /// send it twice. Draws more of Home's rows first when they are here.
    /// `can_request` is whether YouTube may be asked now.
    fn next_page(&mut self, can_request: bool) -> Option<(Slot, Request)> {
        if self.view == View::Home && self.feed_filter == FeedFilter::ForYou {
            if can_request
                && !matches!(self.for_you_more_state, Fetch::Loading)
                && let Some(more) = self.for_you_more.clone()
            {
                self.for_you_more_state = Fetch::Loading;
                return Some((Slot::ForYou, Request::MoreVideos(more)));
            }
            return None;
        }
        if self.view == View::Home {
            let len = self.feed.items().len();
            if self.feed_shown < len {
                // More rows are already here; draw them.
                self.feed_shown += 40;
            } else if can_request
                && !matches!(self.feed_more_state, Fetch::Loading)
                && let Some(more) = self.feed_more.clone()
            {
                self.feed_more_state = Fetch::Loading;
                return Some((Slot::Feed, Request::MoreFeed(more)));
            }
            return None;
        }
        if !can_request {
            return None;
        }
        let (slot, request) = self.continuation()?;
        let state = match slot {
            Slot::Search => &mut self.results_more_state,
            Slot::Subscriptions => &mut self.subscriptions_more_state,
            Slot::History => &mut self.history_more_state,
            Slot::WatchLater => &mut self.watch_later_more_state,
            Slot::Liked => &mut self.liked_more_state,
            Slot::Playlists => &mut self.playlists_more_state,
            Slot::Page => &mut self.page_more_state,
            _ => return None,
        };
        *state = Fetch::Loading;
        Some((slot, request))
    }
}

#[derive(Default)]
pub(super) struct ForYouTopicSearch(Option<(bool, TopicSearchConsent)>);

impl ForYouTopicSearch {
    fn grant(&mut self, has_eligible_history: bool) -> TopicSearchConsent {
        let consent = TopicSearchConsent::granted();
        self.0 = Some((has_eligible_history, consent.clone()));
        consent
    }

    fn revoke(&mut self) {
        if let Some((_, consent)) = self.0.take() {
            consent.revoke();
        }
    }

    fn recheck_history(&mut self, library: &Library) -> bool {
        let changed = self.0.as_ref().is_some_and(|(had_history, _)| {
            *had_history != youtfast_logic::recommend::has_eligible_history(library)
        });
        if changed {
            self.revoke();
        }
        changed
    }
}

#[derive(Default)]
pub(super) struct ForYouRefresh {
    deadline: Option<f64>,
    cache_only: Option<bool>,
}

impl ForYouRefresh {
    const DELAY: Duration = Duration::from_millis(600);

    fn schedule(&mut self, now: f64, cache_only: bool) {
        self.deadline = Some(now + Self::DELAY.as_secs_f64());
        self.cache_only = Some(self.cache_only.unwrap_or(true) && cache_only);
    }

    fn pending(&self) -> bool {
        self.deadline.is_some()
    }

    fn remaining(&mut self, now: f64) -> Option<Duration> {
        let seconds = self.deadline? - now;
        if seconds <= 0.0 {
            self.deadline = None;
            return Some(Duration::ZERO);
        }
        Some(Duration::from_secs_f64(seconds))
    }
}

impl App {
    /// Loads what a view shows: always when `force`d (Refresh, a new
    /// sign-in), otherwise only what is not there yet or failed.
    pub(super) fn load(&mut self, view: View, force: bool) {
        self.load_with_intent(view, force, false);
    }

    pub(super) fn load_explicitly(&mut self, view: View) {
        self.load_with_intent(view, true, true);
    }

    fn load_with_intent(&mut self, view: View, force: bool, allow_probe: bool) {
        fn stale<T>(listing: &Listing<T>) -> bool {
            matches!(listing, Listing::Idle | Listing::Failed(_))
        }
        fn stale_fetch<T>(fetch: &Fetch<T>) -> bool {
            matches!(fetch, Fetch::Idle | Fetch::Failed(_))
        }
        let account = self.state.source() == Source::Account;
        let state = &self.state;
        match view {
            View::Results
                if force
                    || match state.search_options.kind {
                        innertube::SearchKind::Videos => stale(&state.results),
                        innertube::SearchKind::Channels => stale(&state.results_channels),
                        innertube::SearchKind::Playlists => stale(&state.results_playlists),
                    } =>
            {
                if let Some(request) = state.search_request() {
                    self.request_with_intent(allow_probe, Slot::Search, request);
                }
            }
            View::Home if force || stale(&state.feed) || stale(&state.for_you) => {
                if self.state.defer_home_load_for_sign_in() {
                    return;
                }
                if (force && self.state.feed_filter == FeedFilter::ForYou)
                    || (!self.for_you_refresh.pending() && stale(&self.state.for_you))
                {
                    self.load_for_you(
                        force,
                        allow_probe && self.state.feed_filter == FeedFilter::ForYou,
                    );
                }
                if self.state.should_defer_home_feed() {
                    return;
                }
                if (!force || self.state.feed_filter == FeedFilter::ForYou)
                    && !stale(&self.state.feed)
                {
                    self.ask_shelf();
                    return;
                }
                self.load_feed(allow_probe && self.state.feed_filter != FeedFilter::ForYou);
            }
            View::Subscriptions => {
                if account && (force || stale(&state.account_subscriptions)) {
                    self.request_with_intent(
                        allow_probe,
                        Slot::Subscriptions,
                        Request::Subscriptions,
                    );
                }
                if force || stale(&self.state.feed) {
                    self.load_feed(allow_probe && !account);
                }
            }
            View::History
                if state.history_source() != Some(Source::Device)
                    && (force || state.history_needs_refresh || stale(&state.account_history)) =>
            {
                self.state.history_needs_refresh = false;
                self.state.history_requested_at = Some(util::now());
                self.request_with_intent(allow_probe, Slot::History, Request::History);
            }
            View::WatchLater if account && (force || stale(&state.account_watch_later)) => {
                self.request_with_intent(allow_probe, Slot::WatchLater, Request::WatchLater);
            }
            View::Liked if force || stale(&state.liked) => {
                self.request_with_intent(allow_probe, Slot::Liked, Request::Liked)
            }
            View::Playlists if self.state.signed_in() && (force || stale(&state.playlists)) => {
                self.request_with_intent(allow_probe, Slot::Playlists, Request::Playlists);
            }
            View::Playlist => {
                if let Some(Page::Playlist { id, .. }) = &state.page {
                    if DevicePlaylist::is_local_id(id) {
                        let id = id.clone();
                        self.sync_local_playlist_page(&id);
                    } else if force || stale(&state.page_videos) {
                        let request = Request::Playlist(id.clone());
                        self.request_with_intent(allow_probe, Slot::Page, request);
                    }
                }
            }
            View::Channel => {
                let Some(Page::Channel(channel)) = &state.page else {
                    return;
                };
                let id = channel.id.clone();
                match &self.state.channel_tab {
                    // The About pane has no rows to refresh.
                    ChannelTab::About => {
                        if force || stale_fetch(&self.state.channel_about) {
                            self.state.channel_about = Fetch::Loading;
                            let request = self.state.channel_about_request(id);
                            self.send_request_with_intent(allow_probe, Slot::Page, request);
                        }
                    }
                    ChannelTab::Playlists => {
                        if force || stale(&self.state.page_playlists) {
                            self.state.page_playlists = Listing::Loading;
                            self.send_request_with_intent(
                                allow_probe,
                                Slot::Page,
                                Request::ChannelTab {
                                    id,
                                    tab: ChannelTab::Playlists,
                                    order: self.state.channel_order,
                                },
                            );
                        }
                    }
                    tab if force || stale(&self.state.page_videos) => {
                        self.request_with_intent(
                            allow_probe,
                            Slot::Page,
                            Request::ChannelTab {
                                id,
                                tab: tab.clone(),
                                order: self.state.channel_order,
                            },
                        );
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        // Back on Home with the feed already here, its shelf is due.
        self.ask_shelf();
    }

    /// Populates `View::Playlist` directly from a device-local playlist without network requests.
    pub(super) fn sync_local_playlist_page(&mut self, id: &str) {
        if let Some(playlist) = self.state.library.playlist(id).cloned() {
            let thumbnail = playlist.videos.first().map(Video::thumbnail);
            let count = playlist.videos.len() as u64;
            self.state.page = Some(Page::Playlist {
                id: playlist.id,
                name: playlist.name.clone(),
            });
            self.state.playlist_details = Some(innertube::PlaylistDetails {
                name: playlist.name,
                thumbnail,
                channel: Some(
                    youtfast_i18n::gettext(self.state.settings.language, "On this device")
                        .into_owned(),
                ),
                description: String::new(),
                videos: Some(count),
            });
            self.state.page_more = None;
            self.state.page_more_state = Fetch::Idle;
            self.state.page_videos = Listing::Ready(playlist.videos);
        } else {
            self.state.page = None;
            self.state.playlist_details = None;
            self.state.page_videos = Listing::Idle;
            self.state.page_more = None;
            self.state.page_more_state = Fetch::Idle;
            if self.state.view == View::Playlist {
                self.state.view = View::Playlists;
                self.load(View::Playlists, false);
            }
        }
    }

    /// Loads the combined account + RSS feed for Home and Subscriptions activity.
    fn load_feed(&mut self, allow_probe: bool) {
        let state = &self.state;
        let signed_in = state.signed_in();
        let channels = state.device_only_subscriptions();
        self.state.feed_shown = 40;
        self.state.feed_more = None;
        self.state.feed_more_state = Fetch::Idle;
        self.state.shorts = Listing::Idle;
        if channels.is_empty() && !signed_in {
            self.state.feed = Listing::Ready(Vec::new());
        } else {
            self.request_with_intent(
                allow_probe,
                Slot::Feed,
                Request::Feed {
                    channels,
                    account: signed_in,
                },
            );
        }
    }

    /// Asks for Home's For you: the account's when signed in, with this
    /// computer's history as the seeds either way, in case it has none.
    fn load_for_you(&mut self, force: bool, allow_probe: bool) {
        let refresh = std::mem::take(&mut self.for_you_refresh);
        let cache_mode = if !force && refresh.cache_only == Some(true) {
            RecommendationCacheMode::CacheOnly
        } else if force && allow_probe {
            RecommendationCacheMode::Refresh
        } else {
            RecommendationCacheMode::PreferCache
        };
        self.revoke_topic_search();
        let state = &self.state;
        let preferences = state.settings.recommendations.clone();
        let account = cache_mode != RecommendationCacheMode::CacheOnly
            && state.should_request_account_for_you(force);
        let seeds = youtfast_logic::recommend::seeds_for_library(&state.library);
        if seeds.is_empty() && !account && preferences.topic_queries(false).is_empty() {
            self.generations.remove(&Slot::ForYou);
            self.state.for_you = Listing::Ready(Vec::new());
            self.state.for_you_more = None;
            self.state.for_you_more_state = Fetch::Idle;
            self.state.for_you_source = Some(Source::Device);
            self.state.for_you_partial = false;
            return;
        }
        let taste = youtfast_logic::recommend::taste_for_library(&state.library);
        let topic_search_consent = self.topic_search.grant(!seeds.is_empty());
        self.request_with_intent(
            allow_probe,
            Slot::ForYou,
            Request::ForYou(Box::new(ForYouRequest {
                account,
                cache_mode,
                seeds,
                taste,
                preferences,
                topic_search_consent,
            })),
        );
    }

    pub(super) fn revoke_topic_search(&mut self) {
        self.topic_search.revoke();
    }

    pub(super) fn recheck_topic_search_history(&mut self) {
        if self.topic_search.recheck_history(&self.state.library) {
            self.state.invalidate_local_for_you(&mut self.generations);
        }
    }

    pub(super) fn set_recommendations(
        &mut self,
        ctx: &egui::Context,
        preferences: youtfast_storage::settings::Recommendations,
    ) {
        let preferences = preferences.sanitized();
        if self.state.settings.recommendations == preferences {
            return;
        }
        let source_changed =
            self.state.settings.recommendations.prefer_local != preferences.prefer_local;
        let cache_only = !self.state.for_you_partial
            && (self.for_you_refresh.cache_only.is_some() || self.state.for_you_source.is_some())
            && self.state.recommendation_edit_is_ranking_only(&preferences);
        self.revoke_topic_search();
        self.state.settings.recommendations = preferences;
        if self.state.view == View::Home && self.state.feed_filter == FeedFilter::ForYou {
            self.state.selection.clear();
        }
        self.save_settings();
        // A source switch must discard even a ready account feed. Other edits
        // only affect device candidates, not the account's rows or continuation.
        if source_changed {
            self.state.for_you_source = None;
        }
        self.state.invalidate_local_for_you(&mut self.generations);
        if matches!(self.state.for_you, Listing::Ready(_)) {
            return;
        }
        self.for_you_refresh
            .schedule(ctx.input(|input| input.time), cache_only);
        ctx.request_repaint_after(ForYouRefresh::DELAY);
    }

    pub(super) fn tick_for_you_refresh(&mut self, ctx: &egui::Context) {
        match self
            .for_you_refresh
            .remaining(ctx.input(|input| input.time))
        {
            Some(Duration::ZERO) => self.load_visible_for_you(),
            Some(delay) => ctx.request_repaint_after(delay),
            None => {}
        }
    }

    pub(super) fn save_feed_filters(&mut self) {
        self.recheck_topic_search_history();
        self.save_library();
        self.state.invalidate_local_for_you(&mut self.generations);
        self.load_visible_for_you();
    }

    pub(super) fn load_visible_for_you(&mut self) {
        if !self.for_you_refresh.pending()
            && self.state.account != AccountState::SigningIn
            && self.state.view == View::Home
            && self.state.feed_filter == FeedFilter::ForYou
            && matches!(self.state.for_you, Listing::Idle)
        {
            self.load_for_you(false, false);
        }
    }

    pub(super) fn load_visible_home_feed(&mut self) {
        if self.state.view == View::Home
            && self.state.feed_filter != FeedFilter::ForYou
            && matches!(self.state.feed, Listing::Idle)
            && self.state.account != AccountState::SigningIn
        {
            self.load_feed(false);
        }
    }

    /// Asks the backend for a list, marking it loading.
    pub(super) fn request(&mut self, slot: Slot, request: Request) {
        self.request_with_intent(false, slot, request);
    }

    fn request_with_intent(&mut self, allow_probe: bool, slot: Slot, request: Request) {
        self.state.begin_listing(slot);
        if matches!(slot, Slot::Feed) {
            self.shelf_asked = false;
        }
        self.send_request_with_intent(allow_probe, slot, request);
    }

    /// `request` without touching the listing: a request whose answer
    /// augments what is already shown (the shelf's shorts).
    pub(super) fn send_request(&mut self, slot: Slot, request: Request) {
        self.send_request_with_intent(false, slot, request);
    }

    fn send_request_with_intent(&mut self, allow_probe: bool, slot: Slot, request: Request) {
        self.generation += 1;
        self.generations.insert(slot, self.generation);
        self.backend.send(Command::Load {
            slot,
            generation: self.generation,
            request,
            allow_probe,
        });
    }

    /// Asks for the next page of what a slot shows.
    fn send_continuation(&mut self, slot: Slot, request: Request, allow_probe: bool) {
        // The slot's generation, not the latest anywhere: a request on
        // another slot must not strand this one.
        let generation = self.generations.get(&slot).copied().unwrap_or(0);
        self.backend.send(Command::Load {
            slot,
            generation,
            request,
            allow_probe,
        });
    }

    /// Shows more of Home's feed or of the page's list, asking for the
    /// next page when the rows here run out.
    pub(super) fn load_more(&mut self, allow_probe: bool) {
        let can_request = allow_probe
            || self.backend.youtube_gate().status().allows(
                youtfast_youtube::backoff::RequestIntent::Background,
                Instant::now(),
            );
        if let Some((slot, request)) = self.state.next_page(can_request) {
            self.send_continuation(slot, request, allow_probe);
        }
    }

    /// Queues a parsed import only if the library has not changed since it was requested.
    pub(super) fn on_imported(&mut self, result: Result<Import, String>, revision: u64) {
        if let Some(command) =
            self.state
                .prepare_import(result, revision, self.library_revision.get())
        {
            self.backend.send(command);
        }
    }

    pub(super) fn on_import_merged(
        &mut self,
        library: Library,
        counts: (usize, usize, usize),
        revision: u64,
    ) {
        if !self.state.accept_import(
            library,
            counts,
            revision,
            self.library_revision.get(),
            &mut self.generations,
        ) {
            return;
        }
        self.recheck_topic_search_history();
        self.save_library();
        self.load(self.state.view, false);
    }

    /// Puts a loaded list where its slot's view reads it.
    pub(super) fn fill(&mut self, slot: Slot, result: Result<Payload, String>) {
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
                state.history_more = more;
                state.history_more_state = Fetch::Idle;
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
                if matches!(state.history_more_state, Fetch::Loading) {
                    state.history_more_state = Fetch::Failed(error);
                } else {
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
    fn ask_shelf(&mut self) {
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

    pub(super) fn open_page(&mut self, ctx: &egui::Context, view: View, mut page: Page) {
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
    pub(super) fn set_channel_tab(&mut self, tab: ChannelTab) {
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

/// A feed continuation page: shorts to the shelf, the rest appended
/// without repeats. Returns how many rows landed in the feed.
fn merge_feed_page(feed: &mut Vec<Video>, shorts: &mut Vec<Video>, page: Vec<Video>) -> usize {
    let (shelf, rest): (Vec<Video>, Vec<Video>) = page.into_iter().partition(|video| video.short);
    merge_shelf(shorts, shelf);
    let known: HashSet<String> = feed.iter().map(|video| video.id.clone()).collect();
    let fresh: Vec<Video> = rest
        .into_iter()
        .filter(|video| !known.contains(&video.id))
        .collect();
    let landed = fresh.len();
    feed.extend(fresh);
    landed
}

/// Keeps the first shelf card and fills in details from later copies.
fn merge_shelf(shorts: &mut Vec<Video>, incoming: Vec<Video>) {
    let mut positions: HashMap<_, _> = shorts
        .iter()
        .enumerate()
        .map(|(index, short)| (short.id.clone(), index))
        .collect();
    for short in incoming {
        if let Some(&index) = positions.get(&short.id) {
            shorts[index].complete_from(&short);
        } else {
            positions.insert(short.id.clone(), shorts.len());
            shorts.push(short);
        }
    }
}

/// Number of leading cards kept pinned when the final local recommendation
/// batch replaces an early partial batch, avoiding layout jumps under the cursor.
const STABLE_PARTIAL_HEAD: usize = 10;

/// Merges the final ranked local recommendations onto an already-visible
/// partial batch while keeping the leading cards in place (refreshing their
/// metadata when present in `final_videos`) and appending remaining videos.
fn merge_partial_for_you(existing: &[Video], final_videos: Vec<Video>) -> Vec<Video> {
    let mut fresh_by_id: HashMap<String, Video> = final_videos
        .iter()
        .map(|video| (video.id.clone(), video.clone()))
        .collect();
    let mut out = Vec::with_capacity(final_videos.len().max(existing.len()));
    let mut seen = HashSet::with_capacity(final_videos.len().max(STABLE_PARTIAL_HEAD));
    for video in existing.iter().take(STABLE_PARTIAL_HEAD) {
        if seen.insert(video.id.clone()) {
            out.push(
                fresh_by_id
                    .remove(&video.id)
                    .unwrap_or_else(|| video.clone()),
            );
        }
    }
    for video in final_videos {
        if seen.insert(video.id.clone()) {
            out.push(video);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_in_device_fallback_is_retained_until_an_explicit_account_probe() {
        let mut state = State {
            account: AccountState::SignedIn(1),
            for_you: Listing::Ready(vec![Video::from_id("device-fallback".into())]),
            for_you_source: Some(Source::Device),
            ..State::default()
        };
        let mut preferences = state.settings.recommendations.clone();
        preferences.muted = "promo".into();
        assert!(state.recommendation_edit_is_ranking_only(&preferences));
        let mut generations = HashMap::from([(Slot::ForYou, 1)]);
        state.invalidate_local_for_you(&mut generations);
        assert!(matches!(state.for_you, Listing::Idle));
        assert!(!state.should_request_account_for_you(false));
        assert!(state.should_request_account_for_you(true));

        state.settings.recommendations.prefer_local = true;
        assert!(!state.should_request_account_for_you(true));
        state.settings.recommendations.prefer_local = false;
        state.for_you_source = None;
        assert!(state.should_request_account_for_you(false));
    }

    #[test]
    fn filter_changes_reset_local_and_pending_for_you_with_their_generation() {
        let mut state = State {
            for_you: Listing::Ready(vec![Video::from_id("old-ranking".into())]),
            ..State::default()
        };
        let mut generations = HashMap::from([(Slot::ForYou, 1)]);
        state.invalidate_local_for_you(&mut generations);
        assert!(matches!(state.for_you, Listing::Idle));
        assert!(!generations.contains_key(&Slot::ForYou));

        state.for_you = Listing::Loading;
        state.for_you_source = Some(Source::Account); // the previous result was from the account
        generations.insert(Slot::ForYou, 2);
        state.invalidate_local_for_you(&mut generations);
        assert!(matches!(state.for_you, Listing::Idle));
        assert_eq!(state.for_you_source, Some(Source::Account));
        assert!(!generations.contains_key(&Slot::ForYou));
    }

    #[test]
    fn accepted_import_preserves_account_pagination_but_invalidates_pending_local_loads() {
        let mut state = State {
            for_you: Listing::Ready(vec![Video::from_id("account".into())]),
            for_you_source: Some(Source::Account),
            for_you_more: Some(more("account-continuation")),
            for_you_more_state: Fetch::Loading,
            ..State::default()
        };
        let mut generations = HashMap::from([(Slot::ForYou, 1)]);
        let mut imported = Library::default();
        imported.record_watch(Video::from_id("imported".into()), 1);
        assert!(state.accept_import(imported.clone(), (0, 1, 0), 1, 1, &mut generations));
        assert_eq!(state.for_you.items()[0].id, "account");
        assert_eq!(
            state.for_you_more.as_ref().unwrap().ctoken,
            "account-continuation"
        );
        assert!(matches!(state.for_you_more_state, Fetch::Loading));
        assert_eq!(generations.get(&Slot::ForYou), Some(&1));

        state.for_you = Listing::Loading;
        state.for_you_source = Some(Source::Device);
        generations.insert(Slot::ForYou, 2);
        assert!(state.accept_import(imported, (0, 1, 0), 2, 2, &mut generations));
        assert!(matches!(state.for_you, Listing::Idle));
        assert!(!generations.contains_key(&Slot::ForYou));
    }

    #[test]
    fn first_eligible_watch_invalidates_empty_cached_and_pending_local_results() {
        for listing in [
            Listing::Ready(Vec::new()),
            Listing::Ready(vec![Video::from_id("topic-result".into())]),
            Listing::Loading,
        ] {
            let mut state = State {
                for_you: listing,
                ..State::default()
            };
            let mut generations = HashMap::from([(Slot::ForYou, 1)]);
            let short = Video {
                short: true,
                ..Video::from_id("short000001".into())
            };
            state.record_watch_for_feed(short, 1, &mut generations);
            assert_eq!(generations.get(&Slot::ForYou), Some(&1));
            assert!(!matches!(state.for_you, Listing::Idle));

            state.record_watch_for_feed(Video::from_id("video000001".into()), 2, &mut generations);
            assert!(matches!(state.for_you, Listing::Idle));
            assert!(!generations.contains_key(&Slot::ForYou));

            generations.insert(Slot::ForYou, 2);
            state.for_you = Listing::Loading;
            state.record_watch_for_feed(Video::from_id("video000002".into()), 3, &mut generations);
            assert!(matches!(state.for_you, Listing::Loading));
            assert_eq!(generations.get(&Slot::ForYou), Some(&2));
        }
    }

    #[test]
    fn topic_search_consent_tracks_both_eligible_history_transitions_offscreen() {
        let mut state = State {
            view: View::Watch,
            for_you: Listing::Loading,
            ..State::default()
        };
        let mut search = ForYouTopicSearch::default();
        let pending_month = search.grant(false);
        let mut generations = HashMap::from([(Slot::ForYou, 1)]);
        state.record_watch_for_feed(Video::from_id("first-watch".into()), 1, &mut generations);
        assert!(search.recheck_history(&state.library));
        assert!(!pending_month.is_current());

        let pending_with_history = search.grant(true);
        assert!(!search.recheck_history(&state.library));
        state.library.remove_history("first-watch");
        assert!(search.recheck_history(&state.library));
        assert!(!pending_with_history.is_current());
    }

    #[test]
    fn recommendation_ranking_edits_do_not_change_candidate_requests() {
        use youtfast_storage::settings::{
            RecommendationDuration, RecommendationPriority, RecommendationTopic, Recommendations,
        };

        let state = State::default();
        let baseline = state.settings.recommendations.clone();
        assert!(state.recommendation_edit_is_ranking_only(&Recommendations {
            priority: RecommendationPriority::FewerViews,
            interests: "local boost".into(),
            muted: "promo".into(),
            ..baseline.clone()
        }));
        for edit in [
            Recommendations {
                prefer_local: true,
                ..baseline.clone()
            },
            Recommendations {
                duration: RecommendationDuration::Long,
                ..baseline.clone()
            },
            Recommendations {
                priority: RecommendationPriority::Recent,
                ..baseline.clone()
            },
            Recommendations {
                topics: vec![RecommendationTopic::Science],
                ..baseline.clone()
            },
            Recommendations {
                search_interests: true,
                interests: "public query".into(),
                ..baseline
            },
        ] {
            assert!(!state.recommendation_edit_is_ranking_only(&edit));
        }
    }

    #[test]
    fn for_you_refresh_waits_for_a_pause_and_fires_once() {
        let mut refresh = ForYouRefresh::default();
        assert_eq!(refresh.remaining(0.0), None);
        refresh.schedule(0.0, false);
        assert_eq!(refresh.remaining(0.0), Some(ForYouRefresh::DELAY));
        refresh.schedule(0.4, true);
        assert!(refresh.remaining(0.6).is_some_and(|delay| !delay.is_zero()));
        assert!(refresh.pending());
        assert_eq!(refresh.remaining(1.0), Some(Duration::ZERO));
        assert!(!refresh.pending());
        assert_eq!(
            refresh.cache_only,
            Some(false),
            "explicit intent survives the debounce"
        );
        assert_eq!(refresh.remaining(2.0), None);
    }

    #[test]
    fn shorts_only_history_does_not_count_as_local_for_you_input() {
        let mut state = State::default();
        assert!(!state.has_local_for_you_inputs());

        let mut short = Video::from_id("short000001".into());
        short.short = true;
        state.library.record_watch(short, 1);
        assert!(!state.has_local_for_you_inputs());

        state
            .library
            .record_watch(Video::from_id("video000001".into()), 2);
        assert!(state.has_local_for_you_inputs());

        state.library.clear_history();
        assert!(!state.has_local_for_you_inputs());

        state.settings.recommendations.interests = "rust".into();
        assert!(!state.has_local_for_you_inputs());
        state.settings.recommendations.search_interests = true;
        assert!(state.has_local_for_you_inputs());

        state.settings.recommendations.search_interests = false;
        assert!(!state.has_local_for_you_inputs());
        state
            .settings
            .recommendations
            .toggle_topic(youtfast_storage::settings::RecommendationTopic::Computing);
        assert!(state.has_local_for_you_inputs());
    }

    #[test]
    fn late_remote_page_cannot_replace_device_playlist_rows() {
        let mut state = State {
            page: Some(Page::Playlist {
                id: "PLremote".into(),
                name: "Remote".into(),
            }),
            ..State::default()
        };
        assert!(state.accepts_loaded_slot(Slot::Page));

        state.page = Some(Page::Playlist {
            id: "local-1".into(),
            name: "Device".into(),
        });
        state.page_videos = Listing::Ready(vec![Video::from_id("device".into())]);
        if state.accepts_loaded_slot(Slot::Page) {
            state.page_videos = Listing::Ready(vec![Video::from_id("remote".into())]);
        }
        assert_eq!(state.page_videos.items()[0].id, "device");
        assert!(state.accepts_loaded_slot(Slot::Playlists));
    }

    fn more(token: &str) -> innertube::More {
        innertube::More {
            ctoken: token.into(),
            endpoint: innertube::ContinuationEndpoint::Search,
            visitor_data: None,
            authenticated: false,
            ours: false,
            owner: None,
        }
    }

    fn signed_in() -> State {
        State {
            account: AccountState::SignedIn(1),
            source: Source::Account,
            ..State::default()
        }
    }

    fn token(request: &Request) -> &str {
        match request {
            Request::More { more, .. }
            | Request::MoreFeed(more)
            | Request::MoreSubscriptions(more)
            | Request::MoreHistory(more)
            | Request::MoreVideos(more)
            | Request::MorePlaylists(more) => &more.ctoken,
            _ => panic!("not a continuation"),
        }
    }

    #[test]
    fn the_next_page_of_each_paged_list_is_asked_once_until_it_answers() {
        type Setup = fn(&mut State);
        type Expected = fn(&Request) -> bool;
        let cases: [(View, Setup, Slot, Expected); 8] = [
            (
                View::Subscriptions,
                |state| state.subscriptions_more = Some(more("next")),
                Slot::Subscriptions,
                |request| matches!(request, Request::MoreSubscriptions(_)),
            ),
            (
                View::History,
                |state| state.history_more = Some(more("next")),
                Slot::History,
                |request| matches!(request, Request::MoreHistory(_)),
            ),
            (
                View::WatchLater,
                |state| state.watch_later_more = Some(more("next")),
                Slot::WatchLater,
                |request| matches!(request, Request::MoreVideos(_)),
            ),
            (
                View::Liked,
                |state| state.liked_more = Some(more("next")),
                Slot::Liked,
                |request| matches!(request, Request::MoreVideos(_)),
            ),
            (
                View::Playlists,
                |state| state.playlists_more = Some(more("next")),
                Slot::Playlists,
                |request| matches!(request, Request::MorePlaylists(_)),
            ),
            (
                View::Playlist,
                |state| state.page_more = Some(more("next")),
                Slot::Page,
                |request| {
                    matches!(
                        request,
                        Request::More {
                            playlists: false,
                            ..
                        }
                    )
                },
            ),
            (
                View::Channel,
                |state| state.page_more = Some(more("next")),
                Slot::Page,
                |request| {
                    matches!(
                        request,
                        Request::More {
                            playlists: false,
                            ..
                        }
                    )
                },
            ),
            (
                View::Channel,
                |state| {
                    state.channel_tab = ChannelTab::Playlists;
                    state.page_more = Some(more("next"));
                },
                Slot::Page,
                |request| {
                    matches!(
                        request,
                        Request::More {
                            playlists: true,
                            ..
                        }
                    )
                },
            ),
        ];
        for (view, setup, slot, expected) in cases {
            let mut state = State {
                view,
                ..signed_in()
            };
            setup(&mut state);
            let (asked, request) = state.next_page(true).expect("a next page");
            assert_eq!(asked, slot, "{view:?}");
            assert!(expected(&request), "{view:?}");
            assert_eq!(token(&request), "next");
            // A second click while the page is on its way sends nothing.
            assert!(state.next_page(true).is_none(), "{view:?}");
        }
    }

    #[test]
    fn device_history_and_watch_later_never_ask_youtube_for_a_next_page() {
        for view in [View::History, View::WatchLater] {
            let mut state = State {
                view,
                history_more: Some(more("account-only")),
                watch_later_more: Some(more("account-only")),
                ..State::default()
            };
            assert!(state.next_page(true).is_none(), "{view:?}");
            assert!(matches!(state.history_more_state, Fetch::Idle));
            assert!(matches!(state.watch_later_more_state, Fetch::Idle));
        }
    }

    #[test]
    fn a_paused_youtube_gets_no_page_request_but_home_still_draws_the_rows_it_has() {
        let mut state = State {
            view: View::Subscriptions,
            subscriptions_more: Some(more("next")),
            ..signed_in()
        };
        assert!(state.next_page(false).is_none());
        assert!(matches!(state.subscriptions_more_state, Fetch::Idle));

        let rows = (0..100)
            .map(|n| Video::from_id(format!("video-{n:03}")))
            .collect();
        let mut state = State {
            view: View::Home,
            feed_filter: FeedFilter::All,
            feed: Listing::Ready(rows),
            feed_shown: 40,
            feed_more: Some(more("feed")),
            ..State::default()
        };
        assert!(state.next_page(false).is_none());
        assert_eq!(state.feed_shown, 80);
        assert!(state.next_page(false).is_none());
        assert_eq!(state.feed_shown, 120);
        // Every row is drawn; only now does Home ask for the next page.
        assert!(state.next_page(false).is_none());
        assert!(matches!(state.feed_more_state, Fetch::Idle));
        let (slot, request) = state.next_page(true).expect("the feed's next page");
        assert_eq!(slot, Slot::Feed);
        assert_eq!(token(&request), "feed");
        assert!(matches!(state.feed_more_state, Fetch::Loading));
        assert!(state.next_page(true).is_none());
    }

    #[test]
    fn for_you_continues_through_its_own_slot() {
        let mut state = State {
            view: View::Home,
            feed_filter: FeedFilter::ForYou,
            for_you_more: Some(more("for-you")),
            feed_more: Some(more("feed")),
            ..State::default()
        };
        assert!(state.next_page(false).is_none());
        let (slot, request) = state.next_page(true).expect("For you's next page");
        assert_eq!(slot, Slot::ForYou);
        assert!(matches!(&request, Request::MoreVideos(more) if more.ctoken == "for-you"));
        assert!(state.next_page(true).is_none());
        assert!(matches!(state.feed_more_state, Fetch::Idle));
    }

    #[test]
    fn a_first_page_request_drops_the_lists_continuation() {
        let mut state = State {
            subscriptions_more: Some(more("stale")),
            subscriptions_more_state: Fetch::Failed("offline".into()),
            history_more: Some(more("stale")),
            history_more_state: Fetch::Loading,
            page_more: Some(more("stale")),
            ..signed_in()
        };
        let generation = state.account_history_generation;
        state.begin_listing(Slot::Subscriptions);
        assert!(matches!(state.account_subscriptions, Listing::Loading));
        assert!(state.subscriptions_more.is_none());
        assert!(matches!(state.subscriptions_more_state, Fetch::Idle));
        state.begin_listing(Slot::History);
        assert!(matches!(state.account_history, Listing::Loading));
        assert!(state.history_more.is_none());
        assert!(matches!(state.history_more_state, Fetch::Idle));
        assert_eq!(state.account_history_generation, generation + 1);
        // Other lists keep their continuation.
        assert!(state.page_more.is_some());
        state.begin_listing(Slot::Feed);
        assert!(matches!(state.feed, Listing::Loading));
    }

    fn search_items(kind: innertube::SearchKind, id: &str) -> PageItems {
        match kind {
            innertube::SearchKind::Videos => PageItems::Videos(vec![Video::from_id(id.into())]),
            innertube::SearchKind::Channels => PageItems::Channels(vec![Channel {
                id: id.into(),
                name: format!("Canal {id}"),
                avatar: None,
            }]),
            innertube::SearchKind::Playlists => PageItems::Playlists(vec![PlaylistSummary {
                id: id.into(),
                name: format!("Playlist {id}"),
                thumbnail: None,
                channel: None,
                videos: Some(2),
            }]),
        }
    }

    fn search_ids(state: &State) -> Vec<&str> {
        match state.search_options.kind {
            innertube::SearchKind::Videos => state
                .results
                .items()
                .iter()
                .map(|row| row.id.as_str())
                .collect(),
            innertube::SearchKind::Channels => state
                .results_channels
                .items()
                .iter()
                .map(|row| row.id.as_str())
                .collect(),
            innertube::SearchKind::Playlists => state
                .results_playlists
                .items()
                .iter()
                .map(|row| row.id.as_str())
                .collect(),
        }
    }

    #[test]
    fn retry_search_keeps_the_submitted_query_and_all_filter_choices() {
        let options = innertube::SearchOptions {
            kind: innertube::SearchKind::Videos,
            order: innertube::SearchOrder::Views,
            date: innertube::SearchDate::Week,
            length: innertube::SearchLength::Long,
            live: true,
        };
        let mut state = State {
            query: "Texto ainda não enviado".into(),
            search_query: "Rust".into(),
            search_options: options,
            ..Default::default()
        };
        state.start_search();
        state.fill_search(Err("Falha temporária".into()));
        assert!(matches!(state.results, Listing::Failed(_)));
        let Some(Request::Search {
            query,
            options: sent,
        }) = state.search_request()
        else {
            panic!("retry must search again")
        };
        assert_eq!(query, "Rust");
        assert_eq!(sent, options);
        state.start_search();
        assert!(matches!(state.results, Listing::Loading));
        state.search_query.clear();
        assert!(state.search_request().is_none());
    }

    #[test]
    fn changing_search_kind_discards_old_rows_and_continuations_before_loading() {
        for &kind in innertube::SearchKind::ALL {
            let mut state = State {
                results: Listing::Ready(vec![Video::from_id("old".into())]),
                results_channels: Listing::Ready(vec![Channel::default()]),
                results_playlists: Listing::Ready(vec![PlaylistSummary {
                    id: "old".into(),
                    name: "Old".into(),
                    thumbnail: None,
                    channel: None,
                    videos: None,
                }]),
                results_more: Some(more("old-page")),
                results_more_state: Fetch::Failed("old error".into()),
                ..Default::default()
            };
            state.search_options.kind = kind;
            state.start_search();
            assert!(
                state.results.items().is_empty()
                    && state.results_channels.items().is_empty()
                    && state.results_playlists.items().is_empty()
            );
            assert!(state.results_more.is_none());
            assert!(matches!(state.results_more_state, Fetch::Idle));
            match kind {
                innertube::SearchKind::Videos => assert!(matches!(state.results, Listing::Loading)),
                innertube::SearchKind::Channels => {
                    assert!(matches!(state.results_channels, Listing::Loading))
                }
                innertube::SearchKind::Playlists => {
                    assert!(matches!(state.results_playlists, Listing::Loading))
                }
            }
        }
    }

    #[test]
    fn every_search_kind_keeps_loaded_rows_when_paging_fails_and_can_retry() {
        for &kind in innertube::SearchKind::ALL {
            let mut state = State::default();
            state.search_options.kind = kind;
            state.start_search();
            state.fill_search(Ok(Payload::Search {
                items: search_items(kind, "first"),
                channel_meta: Vec::new(),
                more: Some(more("page-2")),
            }));
            assert_eq!(search_ids(&state), ["first"]);
            let Some((
                Slot::Search,
                Request::MoreSearch {
                    more: next,
                    kind: sent,
                },
            )) = state.search_continuation()
            else {
                panic!("missing typed continuation")
            };
            assert_eq!(sent, kind);
            assert_eq!(next.ctoken, "page-2");
            state.results_more_state = Fetch::Loading;
            assert!(state.search_continuation().is_none());
            state.fill_search(Err("Falha na próxima página".into()));
            assert!(matches!(state.results_more_state, Fetch::Failed(_)));
            assert_eq!(search_ids(&state), ["first"]);
            assert!(state.search_continuation().is_some());
            state.results_more_state = Fetch::Loading;
            state.fill_search(Ok(Payload::More {
                items: search_items(kind, "second"),
                channel_meta: Vec::new(),
                more: None,
            }));
            assert_eq!(search_ids(&state), ["first", "second"]);
            assert!(state.search_continuation().is_none());
            assert!(matches!(state.results_more_state, Fetch::Idle));
        }
    }

    #[test]
    fn first_page_failure_targets_the_selected_search_kind() {
        for &kind in innertube::SearchKind::ALL {
            let mut state = State::default();
            state.search_options.kind = kind;
            state.start_search();
            state.fill_search(Err("Serviço indisponível".into()));
            match kind {
                innertube::SearchKind::Videos => {
                    assert!(matches!(state.results, Listing::Failed(_)))
                }
                innertube::SearchKind::Channels => {
                    assert!(matches!(state.results_channels, Listing::Failed(_)))
                }
                innertube::SearchKind::Playlists => {
                    assert!(matches!(state.results_playlists, Listing::Failed(_)))
                }
            }
            assert!(matches!(state.results_more_state, Fetch::Idle));
        }
    }

    #[test]
    fn playlist_metadata_and_video_order_land_together_without_replacing_the_page_identity() {
        let page = Page::Playlist {
            id: "playlist-id".into(),
            name: "Nome conhecido".into(),
        };
        let mut state = State {
            view: View::Playlist,
            page: Some(page.clone()),
            ..Default::default()
        };
        let details = innertube::PlaylistDetails {
            name: "Nome atualizado".into(),
            description: "Descrição".into(),
            channel: Some("Canal".into()),
            videos: Some(30),
            ..Default::default()
        };
        state.fill_playlist(
            details.clone(),
            vec![
                Video::from_id("first".into()),
                Video::from_id("second".into()),
            ],
            Some(more("next")),
        );
        assert_eq!(state.page, Some(page));
        assert_eq!(state.playlist_details.as_ref(), Some(&details));
        assert_eq!(
            state
                .page_videos
                .items()
                .iter()
                .map(|video| video.id.as_str())
                .collect::<Vec<_>>(),
            ["first", "second"]
        );
        assert_eq!(state.page_more.as_ref().unwrap().ctoken, "next");
        assert!(matches!(state.page_more_state, Fetch::Idle));
    }

    #[test]
    fn channel_header_completes_a_channel_opened_from_a_link() {
        let linked =
            youtfast_core::links::channel_from_link("https://www.youtube.com/@BlenderStudio")
                .unwrap();
        let mut state = State {
            view: View::Channel,
            page: Some(Page::Channel(linked)),
            ..Default::default()
        };
        let header = ChannelHeader {
            id: "UCz75RVbH8q2jdBJ4SnwuZZQ".into(),
            name: "Blender Studio".into(),
            handle: Some("@BlenderStudio".into()),
            avatar: Some("https://yt3.ggpht.com/avatar".into()),
            ..Default::default()
        };
        state.fill_channel_page(
            header,
            PageItems::Videos(vec![Video::from_id("aaaaaaaaaaa".into())]),
            None,
        );
        assert_eq!(
            state.page,
            Some(Page::Channel(Channel {
                id: "UCz75RVbH8q2jdBJ4SnwuZZQ".into(),
                name: "Blender Studio".into(),
                avatar: Some("https://yt3.ggpht.com/avatar".into()),
            }))
        );
    }

    #[test]
    fn about_completes_channel_links_when_the_initial_videos_response_is_superseded() {
        for link in [
            "https://youtube.com/@ExampleChannel",
            "https://youtube.com/channel/UCaaaaaaaaaaaaaaaaaaaaaa",
            "https://youtube.com/c/ExampleChannel",
            "https://youtube.com/user/ExampleChannel",
        ] {
            let linked = youtfast_core::links::channel_from_link(link).unwrap();
            let mut state = State {
                view: View::Channel,
                page: Some(Page::Channel(linked.clone())),
                channel_tab: ChannelTab::About,
                channel_about: Fetch::Loading,
                page_videos: Listing::Loading,
                ..Default::default()
            };
            assert!(matches!(
                state.channel_about_request(linked.id.clone()),
                Request::ChannelAbout { id, needs_header: true } if id == linked.id
            ));
            let header = ChannelHeader {
                id: "UCaaaaaaaaaaaaaaaaaaaaaa".into(),
                name: "Example Channel".into(),
                avatar: Some("https://example.com/avatar.png".into()),
                has_shorts: true,
                has_live: true,
                ..Default::default()
            };
            let about = ChannelAbout {
                description: "Channel description".into(),
                ..Default::default()
            };
            // Only About's response arrives: the initial Videos generation
            // is obsolete, so it cannot supply the missing header.
            state.fill_channel_about(Some(header.clone()), about.clone());
            assert_eq!(state.channel_tab, ChannelTab::About);
            assert_eq!(state.channel_header, Some(header.clone()));
            assert_eq!(
                state.page,
                Some(Page::Channel(Channel {
                    id: header.id,
                    name: header.name,
                    avatar: header.avatar,
                })),
                "{link}"
            );
            assert!(matches!(state.channel_about, Fetch::Ready(ref value) if value == &about));
            let header = state.channel_header.as_ref().unwrap();
            assert!(header.has_shorts && header.has_live);
        }
    }

    #[test]
    fn about_reuses_an_existing_header_and_keeps_tab_rows_and_continuations() {
        let header = ChannelHeader {
            id: "UCaaaaaaaaaaaaaaaaaaaaaa".into(),
            name: "Example Channel".into(),
            ..Default::default()
        };
        let mut state = State {
            view: View::Channel,
            page: Some(Page::Channel(Channel {
                id: header.id.clone(),
                name: header.name.clone(),
                avatar: None,
            })),
            channel_tab: ChannelTab::About,
            ..Default::default()
        };
        state.fill_channel_page(
            header.clone(),
            PageItems::Videos(vec![Video::from_id("aaaaaaaaaaa".into())]),
            Some(more("next")),
        );
        assert!(matches!(
            state.channel_about_request(header.id.clone()),
            Request::ChannelAbout {
                needs_header: false,
                ..
            }
        ));
        state.fill_channel_about(None, ChannelAbout::default());
        assert_eq!(state.channel_header, Some(header));
        assert_eq!(state.page_videos.items()[0].id, "aaaaaaaaaaa");
        assert_eq!(state.page_more.as_ref().unwrap().ctoken, "next");
        assert!(matches!(state.channel_about, Fetch::Ready(_)));
    }

    #[test]
    fn an_import_cannot_restore_history_cleared_while_it_was_parsing() {
        let mut state = State::default();
        let json =
            br#"{"version":1,"history":[{"video":{"id":"aaaaaaaaaaa","title":"Old"},"at":1}]}"#;
        let started = 1;
        state
            .library
            .record_watch(Video::from_id("aaaaaaaaaaa".into()), 1);
        state.library.clear_history();
        let current = 2;

        let parsed = youtfast_storage::backup::parse_reader(json.as_slice());
        assert!(state.prepare_import(parsed, started, current).is_none());
        assert!(state.library.history().is_empty());
        assert!(state.notice.as_deref().unwrap().contains("Retry"));
        assert!(matches!(
            state.prepare_import(Ok(Import::default()), current, current),
            Some(Command::MergeImport { revision: 2, .. })
        ));
    }

    #[test]
    fn an_import_cannot_restore_history_cleared_while_it_was_merging() {
        let mut state = State::default();
        let mut old = Library::default();
        old.record_watch(Video::from_id("old-history".into()), 1);
        assert!(!state.accept_import(old, (0, 1, 0), 1, 2, &mut HashMap::new()));
        assert!(state.library.history().is_empty());
        assert!(state.notice.unwrap().contains("Retry"));
    }

    #[test]
    fn accepting_a_backup_import_with_watch_later_reports_all_three_counts() {
        let mut state = State::default();
        let mut imported = Library::default();
        imported.toggle_watch_later(Video::from_id("wl000000001".into()));
        assert!(state.accept_import(imported, (2, 3, 1), 4, 4, &mut HashMap::new()));
        assert_eq!(state.library.watch_later().len(), 1);
        assert_eq!(
            state.notice.as_deref(),
            Some(
                "Imported 2 new subscriptions, 3 new videos of history, and 1 Watch later videos."
            )
        );
    }

    #[test]
    fn a_second_shelf_copy_supplies_the_owner_for_channel_blocks() {
        let mut state = State::default();
        assert!(state.library.block_channel(Channel {
            id: "UC_blocked".into(),
            name: "Blocked".into(),
            avatar: None,
        }));
        let short = Video {
            short: true,
            ..Video::from_id("bbbbbbbbbbb".into())
        };
        merge_feed_page(&mut Vec::new(), state.shorts.items_mut(), vec![short]);
        assert!(state.shows_feed_video(&state.shorts.items()[0]));
        let shorts = state.shorts.items_mut();
        merge_shelf(
            shorts,
            vec![Video {
                channel_id: Some("UC_blocked".into()),
                short: true,
                ..Video::from_id("bbbbbbbbbbb".into())
            }],
        );
        assert_eq!(shorts.len(), 1);
        assert!(!state.shows_feed_video(&state.shorts.items()[0]));
    }

    #[test]
    fn signing_in_defers_home_load_and_marks_active_tab_loading() {
        let mut state = State {
            account: AccountState::SigningIn,
            feed_filter: FeedFilter::ForYou,
            ..State::default()
        };
        assert!(state.defer_home_load_for_sign_in());
        assert!(matches!(state.for_you, Listing::Loading));
        assert!(matches!(state.feed, Listing::Idle));

        let mut feed_state = State {
            account: AccountState::SigningIn,
            feed_filter: FeedFilter::All,
            ..State::default()
        };
        assert!(feed_state.defer_home_load_for_sign_in());
        assert!(matches!(feed_state.feed, Listing::Loading));
        assert!(matches!(feed_state.for_you, Listing::Idle));

        let mut signed_out = State::default();
        assert!(!signed_out.defer_home_load_for_sign_in());
        assert!(matches!(signed_out.for_you, Listing::Idle));
    }

    #[test]
    fn home_defers_subscription_feed_only_while_visible_for_you_is_loading() {
        let mut state = State {
            view: View::Home,
            feed_filter: FeedFilter::ForYou,
            for_you: Listing::Loading,
            feed: Listing::Idle,
            ..State::default()
        };
        assert!(state.should_defer_home_feed());
        assert!(state.needs_deferred_home_feed());

        state.for_you = Listing::Ready(Vec::new());
        assert!(!state.should_defer_home_feed());
        assert!(state.needs_deferred_home_feed());

        state.feed = Listing::Loading;
        assert!(!state.needs_deferred_home_feed());

        state.for_you = Listing::Loading;
        state.feed_filter = FeedFilter::All;
        assert!(!state.should_defer_home_feed());

        state.feed = Listing::Idle;
        state.account = AccountState::SigningIn;
        assert!(!state.needs_deferred_home_feed());
    }

    #[test]
    fn merge_partial_for_you_pins_visible_head_refreshes_metadata_and_reconciles_selection() {
        let existing: Vec<Video> = (0..12)
            .map(|i| Video {
                title: format!("Stale {i}"),
                ..Video::from_id(format!("early-{i}"))
            })
            .collect();
        let final_videos = vec![
            Video::from_id("late-top".into()),
            Video {
                title: "Fresh 2".into(),
                ..Video::from_id("early-2".into())
            },
            Video::from_id("early-11".into()),
            Video::from_id("late-extra".into()),
        ];
        let merged = merge_partial_for_you(&existing, final_videos);
        let ids: Vec<&str> = merged.iter().map(|v| v.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "early-0",
                "early-1",
                "early-2",
                "early-3",
                "early-4",
                "early-5",
                "early-6",
                "early-7",
                "early-8",
                "early-9",
                "late-top",
                "early-11",
                "late-extra",
            ]
        );
        assert_eq!(merged[2].title, "Fresh 2");

        let mut selection = Selection::default();
        selection.toggle(View::Home, "early-2", 2);
        selection.toggle(View::Home, "early-10", 10);
        selection.retain_after_partial_merge(&merged, STABLE_PARTIAL_HEAD);
        assert_eq!(selection.ids(), ["early-2"]);
        assert!(selection.contains("early-2"));
        assert!(!selection.contains("early-10"));
        assert_eq!(selection.anchor, None);

        let mut pinned_anchor = Selection::default();
        pinned_anchor.toggle(View::Home, "early-2", 2);
        pinned_anchor.retain_after_partial_merge(&merged, STABLE_PARTIAL_HEAD);
        assert_eq!(pinned_anchor.anchor, Some(2));
    }

    #[test]
    fn home_defers_subscription_feed_while_partial_for_you_is_still_running() {
        let state = State {
            view: View::Home,
            feed_filter: FeedFilter::ForYou,
            for_you: Listing::Ready(vec![Video::from_id("early".into())]),
            for_you_partial: true,
            feed: Listing::Idle,
            ..State::default()
        };
        assert!(state.should_defer_home_feed());
    }

    #[test]
    fn a_continuation_page_splits_shorts_and_skips_repeats() {
        let mut feed = vec![Video::from_id("a".to_owned())];
        let mut shorts = Vec::new();
        let mut new = Video::from_id("b".to_owned());
        new.short = true;
        let page = vec![
            Video::from_id("a".to_owned()),
            new,
            Video::from_id("c".to_owned()),
        ];
        assert_eq!(merge_feed_page(&mut feed, &mut shorts, page), 1);
        assert_eq!(
            feed.iter()
                .map(|video| video.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "c"]
        );
        assert_eq!(
            shorts
                .iter()
                .map(|video| video.id.as_str())
                .collect::<Vec<_>>(),
            ["b"]
        );
    }
}
