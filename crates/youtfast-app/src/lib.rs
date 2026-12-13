//! The application: its state, and the actions the views ask for.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context as _;
use eframe::glow;
use raw_window_handle::{HasDisplayHandle, RawDisplayHandle};

use youtfast_appearance::theme::{self, Palette};
use youtfast_backend::{
    Backend, Command, CommentsKey, DownloadControl, Event, ForYouRequest, Payload,
    RecommendationCacheMode, Request, SignInMethod, Slot, TopicSearchConsent,
};
use youtfast_core::download::DownloadTools;
use youtfast_core::model::{
    AccountSource, Channel, ChannelAbout, ChannelHeader, ChannelMeta, ChannelTab, CommentRow,
    Details, FeedFilter, Fetch, HistoryRow, Listing, PageItems, PlaylistSummary, Quality, Rating,
    Resolution, Results, SaveTarget, Segment, SegmentAction, SettingsGroup, Source,
    SponsorBehavior, SponsorCategory, SubscriptionSort, Video, View,
};
use youtfast_core::util;
use youtfast_desktop::instance::{self, Queue as RemoteQueue};
use youtfast_logic::alerts;
use youtfast_logic::warm_pool::{SlotKind, WarmPool};
use youtfast_mpv::{self as mpv, GetProcAddress, Mpv, NativeDisplay, VideoSurface};
use youtfast_storage::account;
use youtfast_storage::downloads::Downloads;
use youtfast_storage::library::{Account, DevicePlaylist, Import, Library};
use youtfast_storage::paths::Dirs;
use youtfast_storage::settings::{Settings, ThemeChoice};
use youtfast_youtube::innertube;
use youtfast_youtube::ytdlp;

pub use action::Action;
pub use downloads::{
    DownloadButtonState, DownloadStatus, MAX_BATCH_DOWNLOAD, PendingClearFinished,
    PendingDownloadAll,
};
pub use selection::Selection;
pub use watch::failure_message;
pub use youtfast_backend::YouTubeRequestStatus;

/// Draws one frame of the views and collects the actions they push: the
/// interface's `ui::frame`. The application calls it without depending on
/// the views, which depend on it.
pub type Views =
    fn(&mut egui::Ui, &mut State, Option<&mpv::Status>, Option<&VideoSurface>, &mut Vec<Action>);

/// The signed-in account, as the interface shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum AccountState {
    #[default]
    SignedOut,
    SigningIn,
    SignedIn(u32),
    /// Signing in failed, or the kept session stopped working.
    Failed(String),
}

/// The playlist or channel a page shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Page {
    Channel(Channel),
    Playlist { id: String, name: String },
}

/// What [`State::history_cache`] was built from; any change rebuilds it.
#[derive(Debug)]
struct HistoryKey {
    library: u64,
    device_len: usize,
    account: u64,
    account_len: usize,
    source: Option<Source>,
    merged: bool,
    query: String,
    requested_at: Option<i64>,
    /// `merge` reads the clock when no request time is known; its sections
    /// only move at midnight (UTC).
    day: i64,
}

impl HistoryKey {
    fn of(state: &State) -> Self {
        Self {
            library: state.library.history_stamp(),
            device_len: state.library.history().len(),
            account: state.account_history_generation,
            account_len: state.account_history.items().len(),
            source: state.history_source(),
            merged: state.merged_history(),
            query: state.history_query.clone(),
            requested_at: state.history_requested_at,
            day: Self::day(state),
        }
    }

    fn day(state: &State) -> i64 {
        match state.history_requested_at {
            Some(_) => 0,
            None => util::now().div_euclid(86_400),
        }
    }

    /// Whether `state` would give the same key, without building one.
    fn is_current(&self, state: &State) -> bool {
        self.library == state.library.history_stamp()
            && self.device_len == state.library.history().len()
            && self.account == state.account_history_generation
            && self.account_len == state.account_history.items().len()
            && self.source == state.history_source()
            && self.merged == state.merged_history()
            && self.query == state.history_query
            && self.requested_at == state.history_requested_at
            && self.day == Self::day(state)
    }
}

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

/// History's rows as indices, with the day sections they fall into.
#[derive(Debug)]
pub struct HistoryCache {
    key: HistoryKey,
    pub entries: Vec<youtfast_logic::history::Entry>,
    pub runs: Vec<youtfast_logic::history::Run>,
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

/// Status of peer-to-peer device library synchronization.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SyncStatus {
    #[default]
    Idle,
    Syncing,
    Synced(i64),
    Failed(String),
}

/// What the views draw from.
#[derive(Default)]
pub struct State {
    pub video_tabs: youtfast_logic::video_tabs::VideoTabs<TabSnapshot>,
    pub cast: cast::State,
    pub view: View,
    /// The search field's text.
    pub query: String,
    pub results: Results,
    pub search_options: innertube::SearchOptions,
    pub search_query: String,
    pub results_channels: Listing<Channel>,
    pub results_playlists: Listing<PlaylistSummary>,
    pub subscriptions_query: String,
    pub subscriptions_sort: SubscriptionSort,
    pub channel_info: HashMap<String, ChannelMeta>,
    #[doc(hidden)]
    pub channel_info_generation: u64,
    #[doc(hidden)]
    pub listing_caches: std::cell::RefCell<ListingCaches>,
    pub history_query: String,
    pub watch_later_query: String,
    pub liked_query: String,
    pub playlists_query: String,
    pub history_filter: youtfast_logic::history::HistoryFilter,
    pub history_needs_refresh: bool,
    pub history_requested_at: Option<i64>,
    pub channel_order: innertube::ChannelOrder,
    pub playlist_details: Option<innertube::PlaylistDetails>,
    pub can_go_back: bool,
    pub can_go_forward: bool,
    /// The results' next page, and a page on its way (or its error).
    pub results_more: Option<innertube::More>,
    pub results_more_state: Fetch<()>,
    /// The home feed (long videos; shorts go to the shelf).
    pub feed: Listing<Video>,
    /// How many feed rows are drawn; the rest sit behind scrolling.
    pub feed_shown: usize,
    /// Home's chip: which of the drawn rows it shows.
    pub feed_filter: FeedFilter,
    /// The account feed's next page, when it has one.
    pub feed_more: Option<innertube::More>,
    /// A feed continuation on its way, or its error.
    pub feed_more_state: Fetch<()>,
    /// Home's shorts shelf.
    pub shorts: Listing<Video>,
    /// Home's For you, its next page (the account's only) and a page on
    /// its way.
    pub for_you: Listing<Video>,
    pub for_you_more: Option<innertube::More>,
    pub for_you_more_state: Fetch<()>,
    /// Source of the last For you result, retained during a local reload.
    pub for_you_source: Option<Source>,
    /// `true` while For you shows an early partial batch and remaining local
    /// candidate lookups are still running.
    #[doc(hidden)]
    pub for_you_partial: bool,
    /// When the feed last landed; one fresh enough already is the
    /// alerts check's answer.
    pub feed_loaded_at: Option<i64>,
    /// The signed-in account's lists, each with the next page's
    /// directions and a page on its way (or its error).
    pub account_subscriptions: Listing<Channel>,
    #[doc(hidden)]
    pub account_subscriptions_index: std::cell::RefCell<AccountSubscriptionsIndex>,
    pub subscriptions_more: Option<innertube::More>,
    pub subscriptions_more_state: Fetch<()>,
    pub account_history: Listing<HistoryRow>,
    /// Bumped whenever `account_history` changes, so `history_rows` knows
    /// when to rebuild.
    pub account_history_generation: u64,
    /// History's merged, filtered rows (see [`State::history_cache`]).
    pub history_cache: std::cell::RefCell<Option<HistoryCache>>,
    pub history_more: Option<innertube::More>,
    pub history_more_state: Fetch<()>,
    pub account_watch_later: Listing<Video>,
    pub watch_later_more: Option<innertube::More>,
    pub watch_later_more_state: Fetch<()>,
    pub liked: Listing<Video>,
    pub liked_more: Option<innertube::More>,
    pub liked_more_state: Fetch<()>,
    pub playlists: Listing<PlaylistSummary>,
    pub playlists_more: Option<innertube::More>,
    pub playlists_more_state: Fetch<()>,
    pub page: Option<Page>,
    pub page_videos: Listing<Video>,
    /// What this computer keeps, with or without an account.
    pub library: Library,
    /// Device-local media downloads and restartable queue.
    pub downloads: Downloads,
    /// Transient progress and waiting status for active downloads.
    pub download_status: HashMap<String, DownloadStatus>,
    /// Records retained until the download manager reports the result.
    pub deleting: HashSet<String>,
    pub pending_clear_finished: Option<downloads::PendingClearFinished>,
    /// Availability of `yt-dlp` and `ffmpeg` detected on `PATH`.
    pub download_tools: Option<DownloadTools>,
    /// Whether this run already asked the backend to look for the tools.
    pub download_tools_requested: bool,
    /// Whether a download finished since the user last visited the Downloads page.
    pub downloads_unseen: bool,
    /// Whether the one-time downloads notice modal is currently open.
    pub downloads_notice_open: bool,
    /// Whether the top bar downloads popover is open.
    pub downloads_popup_open: bool,
    /// Pending "Download all" confirmation batch.
    pub pending_download_all: Option<PendingDownloadAll>,
    /// Whether the currently playing video was opened from a local downloaded file.
    pub playing_local: bool,
    /// Whether the watch page is showing saved offline metadata after a network failure.
    pub offline_details: bool,
    pub account: AccountState,
    /// Account or device, on pages that exist both ways.
    pub source: Source,
    /// Browsers to sign in with, as found on this computer.
    pub browsers: Vec<&'static str>,
    pub browser: String,
    /// A message for the user that belongs to no page.
    pub notice: Option<String>,
    /// The `?` overlay's bindings list is open.
    pub keys_open: bool,
    /// The keyboard cursor: the selected row in the current view's list.
    pub cursor: usize,
    /// Whether keyboard navigation (`j`/`k`/`g`/`G`) has activated the cursor
    /// highlight on the current list, so opening a view does not leave row 0
    /// permanently looking hovered before the keyboard moves it.
    pub cursor_active: bool,
    /// Set on the frame the cursor moved, so only that frame scrolls
    /// the row into view — asking every frame glues the page to it.
    pub cursor_moved: bool,
    /// Vertical page scroll requested by the arrow keys this frame, in points.
    pub page_scroll: f32,
    pub watching: Option<Video>,
    /// The list the video being watched was opened from.
    pub up_next: Vec<Video>,
    /// Shown over the video in place of the picture.
    pub player_error: Option<String>,
    pub youtube_requests: YouTubeRequestStatus,
    pub fullscreen: bool,
    /// Whether only audio is being streamed and decoded. Kept only for the
    /// current playback, not between runs.
    pub audio_only: bool,
    /// The sidebar toggle has been pressed this run: since then the saved
    /// choice rules every page, over the watch page's automatic rail.
    pub sidebar_toggled: bool,
    /// The seek bar's position while it is dragged.
    pub seek_preview: Option<f64>,
    /// The choices kept between runs (quality, volume).
    pub settings: Settings,
    /// The colours the interface draws, resolved from the settings.
    pub palette: Palette,
    /// The style applied alongside `palette`, which may lag the saved choice during capture.
    pub applied_interface_style: theme::InterfaceStyle,
    /// The palettes the settings page lists, as (filename, display name).
    pub themes: Vec<(String, String)>,
    /// Whether the desktop's palette is followed (Omarchy on Linux).
    pub follows_omarchy: bool,
    /// The interface font asked for (the system's, or a chosen family) could
    /// not be used, so Inter draws instead (`theme::face_missing`).
    pub interface_font_missing: bool,
    /// The installed families the settings offer as interface fonts
    /// (`theme::installed_families`); empty until listed, and outside Linux.
    pub font_families: Vec<String>,
    /// What the theme setting says under it; empty when all is well.
    pub theme_status: String,
    /// Where the palette files live, for the settings page to say.
    pub themes_dir: String,
    /// What the video being watched offers, highest first; empty until it
    /// loads.
    pub resolutions: Vec<Resolution>,
    /// The watch page's view of the video: description, chapters, comments.
    pub details: Fetch<Details>,
    /// The comments loaded so far.
    pub comments: Fetch<Vec<CommentRow>>,
    /// The next comments page's token.
    pub comments_next: Option<String>,
    /// The next comments page on its way, or its error; a double click on
    /// `[ load more ]` cannot send the same page twice.
    pub comments_more: Fetch<()>,
    /// Visitor data the comments requests carry.
    pub comments_visitor_data: Option<String>,
    /// Original page tokens, kept only in memory to renew attachment URLs.
    pub comment_pages: HashMap<String, String>,
    pub comment_image_refreshes: HashSet<String>,
    /// Each comment's replies by comment id, when opened.
    pub replies: HashMap<String, Fetch<Vec<CommentRow>>>,
    /// The description expanded past its first rows.
    pub description_open: bool,
    /// The comments (and replies) expanded past their first rows, by id.
    pub comments_open: HashSet<String>,
    /// The account's rating of the video being watched.
    pub rating: Fetch<Rating>,
    /// The rating the like count was taken with, so a new rating moves the
    /// count shown by one.
    pub rating_base: Rating,
    /// Account writes in flight, keyed by video or video and playlist.
    pub rating_pending: HashSet<String>,
    pub save_pending: HashSet<(String, String)>,
    /// The save menu's account playlists, asked for when it first opens.
    pub save_targets: Fetch<Vec<SaveTarget>>,
    /// The share menu's `Start at` box: links start where the video is.
    pub share_at_time: bool,
    /// The channel page's header, kept while the same channel is open.
    pub channel_header: Option<ChannelHeader>,
    /// Which tab the channel page shows.
    pub channel_tab: ChannelTab,
    /// The channel page's playlists tab.
    pub page_playlists: Listing<PlaylistSummary>,
    /// The channel page's About pane.
    pub channel_about: Fetch<ChannelAbout>,
    /// The channel tab's next page, when there is one.
    pub page_more: Option<innertube::More>,
    /// The continuation on its way, or its error.
    pub page_more_state: Fetch<()>,
    /// The channel page's own search field's text.
    pub channel_query: String,
    /// The add-account form's fields.
    pub account_name: String,
    pub account_profile: String,
    /// The browser profiles found on this computer, each signed in with
    /// one click.
    pub browser_profiles: Vec<account::BrowserProfile>,
    /// The form's Advanced part (a browser and profile by hand) is open.
    pub account_advanced: bool,
    /// The account row being renamed, and the field's text.
    pub renaming: Option<(u32, String)>,
    /// The account row asking `remove?`.
    pub removing: Option<u32>,
    /// Accounts awaiting confirmation from the local credential store.
    pub removing_accounts: HashSet<u32>,
    pub switching_account: Option<u32>,
    /// Unseen uploads from the last check.
    pub alerts: Vec<Video>,
    /// The rows the Notifications view shows during this visit.
    pub alerts_visit: Vec<Video>,
    /// Whether the top-bar notifications popup is open.
    pub notifications_popup_open: bool,
    /// Unix seconds of the last check (the page's hint line).
    pub last_checked: Option<i64>,
    /// A check is in flight.
    pub alerts_checking: bool,
    /// The player's controls over the video stay until then: the pointer
    /// moved over it lately.
    pub controls_until: Option<Instant>,
    /// The player's own menu (speed, quality, captions), drawn over the
    /// video.
    pub player_menu: PlayerMenu,
    /// A short note over the video ("+10 s", "1.5×") and when it goes.
    pub osd: Option<(String, Instant)>,
    /// What plays next, before Up next: `Add to queue` and `Play next`.
    pub queue: Vec<Video>,
    /// The video the end-of-video countdown leads to, and when it starts.
    pub autoplay: Option<(Video, Instant)>,
    /// SponsorBlock's segments of the video being watched.
    pub segments: Vec<Segment>,
    /// Whether SponsorBlock already answered for the video being watched.
    pub segments_loaded: bool,
    /// The segments already skipped (or whose auto-mute was manually
    /// overridden), by index: seeking back into a skipped segment plays it.
    pub skipped: HashSet<usize>,
    /// The segment index that SponsorBlock currently has mpv muted for, if any.
    pub sponsor_muted: Option<usize>,
    /// Bounded in-memory cache of DeArrow community titles/thumbnails (never on disk).
    pub dearrow: dearrow::DeArrowCache,
    /// What YouTube suggests for the search being typed.
    pub suggestions: Vec<String>,
    /// The suggestion the arrow keys picked, if any.
    pub suggestion_cursor: Option<usize>,
    /// The mini player was closed: the video stays paused until reopened.
    pub mini_closed: bool,
    /// Whether the pop-out picture-in-picture OS window is open.
    pub pip_open: bool,
    /// Initial logical dimensions captured when opening the PiP window.
    pub pip_size: [f32; 2],
    /// State and action bridge for the deferred PiP viewport.
    pub pip_bridge: player::PipBridge,
    /// A return from the mini player reveals the inline video again.
    pub watch_scroll_to_video: bool,
    /// Vertical scroll offset of the watch page, kept for inactive tab snapshots.
    pub watch_scroll_offset: f32,
    /// One-shot vertical scroll offset to restore when returning to a tab.
    pub watch_restore_scroll: Option<f32>,
    pub playback_loop: bool,
    pub extras: Fetch<youtfast_youtube::extras::Extras>,
    pub transcript_open: bool,
    pub transcript_query: String,
    pub transcript_follow: bool,
    pub playing_playlist: Option<String>,
    pub playing_more: Option<innertube::More>,
    pub playing_more_state: Fetch<()>,
    pub playing_waiting: Option<PlaylistAdvance>,
    /// The wheel step, touchpad scale and glide, and axis lock for scrolling.
    pub scrolling: fastframe_scroll::Scrolling,
    /// Status of checking for or installing a YouTFast release update.
    pub update: youtfast_desktop::updater::UpdateState,
    /// Whether the full installed changelog is expanded in Settings → About.
    pub full_changelog_open: bool,
    /// Whether the `Ctrl+K` / `Cmd+K` command palette modal is open.
    pub palette_open: bool,
    /// The text currently typed in the command palette's search box.
    pub palette_query: String,
    /// The highlighted row index in the command palette's filtered list.
    pub palette_cursor: usize,
    /// Recent non-empty search queries submitted in this session, most recent first.
    pub recent_searches: Vec<String>,
    /// A Settings section requested by the command palette to scroll into view.
    pub settings_group: Option<SettingsGroup>,
    /// Status of peer-to-peer device sync.
    pub sync_status: SyncStatus,
    /// Draft text for the Settings → History → Listen port field.
    pub sync_port_draft: String,
    /// Reachable local VPN and LAN addresses for this computer.
    pub sync_addresses: Vec<youtfast_storage::sync::LocalSyncAddress>,
    /// In-memory multi-select state for the active video listing; never persisted.
    pub selection: Selection,
}

/// Maximum number of recent searches kept in memory for the command palette.
pub const RECENT_SEARCHES_LIMIT: usize = 20;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaylistAdvance {
    Manual,
    Autoplay,
}

/// Maximum number of top-level comments kept in an inactive tab snapshot so
/// stashed watch pages stay bounded in memory.
pub(crate) const TAB_STASH_COMMENTS_MAX: usize = 100;

/// What a video tab plays from: its list (Up next) and, from a playlist, the
/// playlist and its next page. Kept by the tab while another tab plays.
#[derive(Debug, Default)]
pub struct PlayingContext {
    up_next: Vec<Video>,
    playlist: Option<String>,
    more: Option<innertube::More>,
}

/// Playback position and local controls remembered for an inactive video tab.
#[derive(Debug, Default)]
pub struct PlaybackSnapshot {
    pub(crate) position: Option<f64>,
    pub(crate) paused: bool,
    pub(crate) audio_only: bool,
    pub(crate) manual_speed: Option<f64>,
}

/// Watch-page panes and UI state kept for an inactive video tab.
#[derive(Debug, Default)]
pub struct WatchSnapshot {
    pub(crate) details: Option<Details>,
    pub(crate) comments: Option<Vec<CommentRow>>,
    pub(crate) comments_next: Option<String>,
    pub(crate) comments_visitor_data: Option<String>,
    pub(crate) comment_pages: HashMap<String, String>,
    pub(crate) replies: HashMap<String, Fetch<Vec<CommentRow>>>,
    pub(crate) description_open: bool,
    pub(crate) comments_open: HashSet<String>,
    pub(crate) segments: Vec<Segment>,
    pub(crate) skipped: HashSet<usize>,
    pub(crate) segments_loaded: bool,
    pub(crate) resolutions: Vec<Resolution>,
    pub(crate) scroll_offset: f32,
}

/// In-memory extracted stream URLs scoped to the quality and mode they were
/// fetched for. Dropped when the tab closes, the account changes, or playback
/// falls back to yt-dlp.
#[derive(Clone, Debug)]
pub struct CachedStreams {
    pub(crate) streams: ytdlp::StreamUrls,
    pub(crate) quality: Quality,
    pub(crate) audio_only: bool,
}

impl CachedStreams {
    /// Whether these cached streams match the requested playback mode and have
    /// enough lifetime left before YouTube's signed expiry.
    pub(crate) fn matches(&self, quality: Quality, audio_only: bool, now: i64) -> bool {
        self.audio_only == audio_only
            && (audio_only || self.quality == quality)
            && self.streams.is_fresh(now)
    }
}

/// State stashed by a video tab while another tab plays.
#[derive(Debug, Default)]
pub struct TabSnapshot {
    pub(crate) playing: PlayingContext,
    pub(crate) playback: PlaybackSnapshot,
    pub(crate) watch: WatchSnapshot,
    pub(crate) cached_streams: Option<CachedStreams>,
}

impl TabSnapshot {
    /// Drops account-scoped fields when the active YouTube session changes
    /// while preserving device-local playback position and scroll state.
    pub(crate) fn clear_account_data(&mut self) {
        self.playing.playlist = None;
        self.playing.more = None;
        self.watch.details = None;
        self.watch.comments = None;
        self.watch.comments_next = None;
        self.watch.comments_visitor_data = None;
        self.watch.comment_pages.clear();
        self.watch.replies.clear();
        self.watch.comments_open.clear();
        self.cached_streams = None;
    }
}

/// Which page of the player's menu is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PlayerMenu {
    #[default]
    Closed,
    Main,
    Speed,
    Quality,
    Captions,
    CaptionStyle,
}

impl State {
    /// The sidebar's toggle (`b`, or the top bar's button).
    pub fn toggle_sidebar(&mut self, automatically_collapsed: bool) {
        // The watch page starts folded to its rail, so the first press there
        // opens the sidebar instead of folding it again. Narrow windows use
        // the same automatic rail. From the first use the saved choice rules
        // every page, remembered for the run.
        if !self.sidebar_toggled {
            let was_collapsed = self.settings.sidebar_collapsed || automatically_collapsed;
            self.settings.sidebar_collapsed = !was_collapsed;
        } else {
            self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
        }
        self.sidebar_toggled = true;
    }

    /// The video being watched is a live stream now: yt-dlp's word once it
    /// has loaded, the list's or the watch page's until then.
    pub fn watching_live(&self) -> bool {
        self.watching.as_ref().is_some_and(|video| video.live)
    }

    /// The video being watched is a Short: drawn upright, looping.
    pub fn watching_short(&self) -> bool {
        self.watching.as_ref().is_some_and(|video| video.short)
    }

    pub fn signed_in(&self) -> bool {
        matches!(self.account, AccountState::SignedIn(_))
    }

    /// Whether `index` is the active keyboard cursor row or card.
    pub fn is_cursor(&self, index: usize) -> bool {
        self.cursor_active && self.cursor == index
    }

    /// Clears and resets the keyboard cursor for a new or changed list.
    pub fn reset_cursor(&mut self) {
        self.cursor = 0;
        self.cursor_active = false;
    }

    /// Records a submitted search query at the front of [`Self::recent_searches`],
    /// deduplicating case-insensitively and bounding to [`RECENT_SEARCHES_LIMIT`].
    pub fn record_recent_search(&mut self, query: &str) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        let lowered = query.to_lowercase();
        self.recent_searches
            .retain(|existing| existing.to_lowercase() != lowered);
        self.recent_searches.insert(0, query.to_owned());
        self.recent_searches.truncate(RECENT_SEARCHES_LIMIT);
    }

    /// The account the app is signed in as, by its library id.
    pub fn active_account(&self) -> Option<&Account> {
        self.library
            .active_account
            .and_then(|id| self.library.account(id))
    }

    /// Where account-or-device pages take their list from now.
    pub fn source(&self) -> Source {
        if self.signed_in() {
            self.source
        } else {
            Source::Device
        }
    }

    /// History has its own filter in merged modes; other pages keep `source`.
    pub fn merged_history(&self) -> bool {
        self.signed_in()
            && self.settings.history_sync != youtfast_storage::settings::HistorySync::Separate
    }

    /// None denotes All, available only to signed-in merged history.
    pub fn history_source(&self) -> Option<Source> {
        use youtfast_logic::history::HistoryFilter;
        if !self.merged_history() {
            return Some(self.source());
        }
        match self.history_filter {
            HistoryFilter::All => None,
            HistoryFilter::Account => Some(Source::Account),
            HistoryFilter::Device => Some(Source::Device),
        }
    }

    fn build_history_rows(&self) -> Vec<youtfast_logic::history::Row<'_>> {
        use youtfast_logic::history;
        let mut rows = match self.history_source() {
            None => history::merge(
                self.account_history.items(),
                self.library.history(),
                self.history_requested_at.unwrap_or_else(util::now),
            ),
            Some(Source::Device) => self
                .library
                .history_matching(&self.history_query)
                .map(|watched| history::Row {
                    video: &watched.video,
                    when: None,
                    device: Some(watched),
                })
                .collect(),
            Some(Source::Account) if self.merged_history() => {
                history::account_rows(self.account_history.items(), self.library.history())
            }
            Some(Source::Account) => self
                .account_history
                .items()
                .iter()
                .map(|row| history::Row {
                    video: &row.video,
                    when: row.when.clone(),
                    device: None,
                })
                .collect(),
        };
        let query = self.history_query.trim().to_lowercase();
        if !query.is_empty() {
            rows.retain(|row| row.matches_lowered(&query));
        }
        rows
    }

    /// History's rows as the page shows them, rebuilt only when what they
    /// come from changes (the device history, the account's, the filter, the
    /// search or the day) rather than on every frame.
    pub fn history_cache(&self) -> std::cell::Ref<'_, HistoryCache> {
        let current = self
            .history_cache
            .borrow()
            .as_ref()
            .is_some_and(|cache| cache.key.is_current(self));
        if !current {
            let rows = self.build_history_rows();
            let entries = youtfast_logic::history::entries(
                &rows,
                self.account_history.items(),
                self.library.history(),
            );
            let runs = youtfast_logic::history::runs(&entries);
            *self.history_cache.borrow_mut() = Some(HistoryCache {
                key: HistoryKey::of(self),
                entries,
                runs,
            });
        }
        std::cell::Ref::map(self.history_cache.borrow(), |cache| {
            cache.as_ref().expect("filled above")
        })
    }

    /// The cached entry as a row over the lists it indexes.
    pub fn history_row(
        &self,
        entry: &youtfast_logic::history::Entry,
    ) -> youtfast_logic::history::Row<'_> {
        use youtfast_logic::history::Origin;
        let device = entry
            .device
            .and_then(|index| self.library.history().get(index));
        let video = match entry.video {
            Origin::Device(index) => &self.library.history()[index].video,
            Origin::Account(index) => &self.account_history.items()[index].video,
        };
        youtfast_logic::history::Row {
            video,
            when: entry.when.clone(),
            device,
        }
    }

    /// All of History's rows; prefer [`State::history_cache`] where a frame
    /// draws only some of them.
    pub fn history_rows(&self) -> Vec<youtfast_logic::history::Row<'_>> {
        self.history_cache()
            .entries
            .iter()
            .map(|entry| self.history_row(entry))
            .collect()
    }

    /// Whether `video` passes local hidden/blocked and `hide_watched` filters
    /// for Home and Subscriptions.
    pub fn shows_feed_video(&self, video: &Video) -> bool {
        !self.library.is_hidden(video)
            && (!self.settings.hide_watched || !self.library.watched(&video.id))
    }

    /// Whether local For you has eligible watch history seeds or active topic queries.
    pub fn has_local_for_you_inputs(&self) -> bool {
        youtfast_logic::recommend::has_eligible_history(&self.library)
            || !self
                .settings
                .recommendations
                .topic_queries(false)
                .is_empty()
    }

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

    pub fn merge_channel_meta(&mut self, channel_id: String, meta: ChannelMeta) {
        if !meta.is_empty() && !channel_id.is_empty() {
            self.channel_info
                .entry(channel_id)
                .or_default()
                .merge_from(meta);
            self.channel_info_generation = self.channel_info_generation.wrapping_add(1);
        }
    }

    pub fn merge_channel_metas(&mut self, metas: Vec<(String, ChannelMeta)>) {
        for (channel_id, meta) in metas {
            self.merge_channel_meta(channel_id, meta);
        }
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

#[cfg(test)]
mod subscription_state_tests {
    use super::*;

    #[test]
    fn visible_subscriptions_filters_by_handle_or_bio_and_sorts_by_activity() {
        let mut state = State::default();
        state.library.set_subscriptions(vec![
            Channel {
                id: "UC_alpha".into(),
                name: "Alpha Channel".into(),
                avatar: None,
            },
            Channel {
                id: "UC_beta".into(),
                name: "Beta Systems".into(),
                avatar: None,
            },
            Channel {
                id: "UC_gamma".into(),
                name: "Gamma Notes".into(),
                avatar: None,
            },
        ]);
        state.merge_channel_meta(
            "UC_beta".into(),
            ChannelMeta {
                handle: Some("@betahandle".into()),
                description: Some("Deep dives on Postgres".into()),
                ..Default::default()
            },
        );
        state.feed = Listing::Ready(vec![Video {
            title: "Latest Gamma".into(),
            channel: Some("Gamma Notes".into()),
            channel_id: Some("UC_gamma".into()),
            ..Video::from_id("vid_gamma001".into())
        }]);
        state.library.record_watch(
            Video {
                title: "Postgres internals".into(),
                channel: Some("Beta Systems".into()),
                channel_id: Some("UC_beta".into()),
                ..Video::from_id("vid_beta001".into())
            },
            10,
        );

        state.subscriptions_query = "postgres".into();
        let filtered: Vec<&str> = state
            .visible_subscriptions()
            .into_iter()
            .map(|ch| ch.id.as_str())
            .collect();
        assert_eq!(filtered, ["UC_beta"]);

        state.subscriptions_query.clear();
        state.subscriptions_sort = SubscriptionSort::Recent;
        let by_recent: Vec<&str> = state
            .visible_subscriptions()
            .into_iter()
            .map(|ch| ch.id.as_str())
            .collect();
        assert_eq!(by_recent, ["UC_gamma", "UC_alpha", "UC_beta"]);

        state.subscriptions_sort = SubscriptionSort::Watched;
        let by_watched: Vec<&str> = state
            .visible_subscriptions()
            .into_iter()
            .map(|ch| ch.id.as_str())
            .collect();
        assert_eq!(by_watched, ["UC_beta", "UC_alpha", "UC_gamma"]);
    }

    #[test]
    fn visible_library_lists_filter_by_title_and_channel() {
        let mut state = State {
            account: AccountState::SignedIn(1),
            source: Source::Account,
            account_watch_later: Listing::Ready(vec![
                Video {
                    title: "Rust Async".into(),
                    channel: Some("Systems Lab".into()),
                    ..Video::from_id("wl000000001".into())
                },
                Video {
                    title: "Cooking Pasta".into(),
                    channel: Some("Kitchen Notes".into()),
                    ..Video::from_id("wl000000002".into())
                },
            ]),
            liked: Listing::Ready(vec![
                Video {
                    title: "PostgreSQL Indexing".into(),
                    channel: Some("Smart Postgres".into()),
                    ..Video::from_id("lk000000001".into())
                },
                Video {
                    title: "UI Design".into(),
                    channel: Some("Design Weekly".into()),
                    ..Video::from_id("lk000000002".into())
                },
            ]),
            playlists: Listing::Ready(vec![
                PlaylistSummary {
                    id: "PL_rust".into(),
                    name: "Systems Study".into(),
                    thumbnail: None,
                    channel: Some("Fabio Akita".into()),
                    videos: Some(12),
                },
                PlaylistSummary {
                    id: "PL_music".into(),
                    name: "Focus Mix".into(),
                    thumbnail: None,
                    channel: Some("Chill Station".into()),
                    videos: Some(8),
                },
            ]),
            account_history: Listing::Ready(vec![
                HistoryRow {
                    video: Video {
                        title: "Linear Algebra".into(),
                        channel: Some("3Blue1Brown".into()),
                        ..Video::from_id("hs000000001".into())
                    },
                    when: Some("Today".into()),
                },
                HistoryRow {
                    video: Video {
                        title: "Rust Lifetimes".into(),
                        channel: Some("Jon Gjengset".into()),
                        ..Video::from_id("hs000000002".into())
                    },
                    when: Some("Today".into()),
                },
            ]),
            ..State::default()
        };
        state.settings.history_sync = youtfast_storage::settings::HistorySync::Separate;

        state.watch_later_query = "systems".into();
        assert_eq!(
            state
                .visible_watch_later()
                .iter()
                .map(|v| v.id.as_str())
                .collect::<Vec<_>>(),
            ["wl000000001"]
        );

        state.liked_query = "postgres".into();
        assert_eq!(
            state
                .visible_liked()
                .iter()
                .map(|v| v.id.as_str())
                .collect::<Vec<_>>(),
            ["lk000000001"]
        );

        state.playlists_query = "akita".into();
        assert_eq!(
            state
                .visible_playlists()
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            ["PL_rust"]
        );

        let local_id = state.library.create_playlist("Rust Study").unwrap();
        state.playlists_query = "rust".into();
        assert_eq!(
            state
                .visible_playlists()
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            [local_id.as_str()]
        );
        state.playlists_query = "device".into();
        assert_eq!(
            state
                .visible_playlists()
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            [local_id.as_str()]
        );

        state.history_query = "gjengset".into();
        assert_eq!(
            state
                .history_rows()
                .iter()
                .map(|r| r.video.id.as_str())
                .collect::<Vec<_>>(),
            ["hs000000002"]
        );
    }

    #[test]
    fn hidden_videos_blocked_channels_and_hide_watched_filter_home_and_subscriptions() {
        let mut state = State::default();
        let make_video = |id: &str, channel_id: &str| Video {
            title: format!("Video {id}"),
            channel: Some(format!("Channel {channel_id}")),
            channel_id: Some(channel_id.to_owned()),
            ..Video::from_id(id.to_owned())
        };
        let v_ok = make_video("ok000000001", "UC_ok");
        let v_watched = make_video("wt000000001", "UC_ok");
        let v_hidden = make_video("hd000000001", "UC_ok");
        let v_blocked = make_video("bl000000001", "UC_bad");

        state.library.set_subscriptions(vec![
            Channel {
                id: "UC_ok".into(),
                name: "OK Channel".into(),
                avatar: None,
            },
            Channel {
                id: "UC_bad".into(),
                name: "Bad Channel".into(),
                avatar: None,
            },
        ]);
        state.feed = Listing::Ready(vec![
            v_ok.clone(),
            v_watched.clone(),
            v_hidden.clone(),
            v_blocked.clone(),
        ]);
        state.feed_shown = 10;
        state.for_you = Listing::Ready(vec![
            v_ok.clone(),
            v_watched.clone(),
            v_hidden.clone(),
            v_blocked.clone(),
        ]);
        state.results = Listing::Ready(vec![v_hidden.clone(), v_blocked.clone()]);
        state.page_videos = Listing::Ready(vec![v_hidden.clone(), v_blocked.clone()]);

        state.library.record_watch(v_watched.clone(), 10);
        state.library.hide_video("hd000000001".into());
        state.library.block_channel(Channel {
            id: "UC_bad".into(),
            name: "Bad Channel".into(),
            avatar: None,
        });

        // ForYou filters hidden videos and blocked channels.
        state.feed_filter = FeedFilter::ForYou;
        assert_eq!(
            state
                .visible_feed()
                .iter()
                .map(|v| v.id.as_str())
                .collect::<Vec<_>>(),
            ["ok000000001", "wt000000001"]
        );

        // Feed All + hide_watched filters watched too.
        state.feed_filter = FeedFilter::All;
        state.settings.hide_watched = true;
        assert_eq!(
            state
                .visible_feed()
                .iter()
                .map(|v| v.id.as_str())
                .collect::<Vec<_>>(),
            ["ok000000001"]
        );
        state.feed_filter = FeedFilter::ForYou;
        assert_eq!(
            state
                .visible_feed()
                .iter()
                .map(|v| v.id.as_str())
                .collect::<Vec<_>>(),
            ["ok000000001"]
        );

        // Subscriptions filters blocked channels and hides watched feed activity.
        let activity = state.subscription_activity();
        assert_eq!(activity["UC_ok"].recent_count, 1);
        assert_eq!(
            activity["UC_ok"].latest_video.map(|v| v.id.as_str()),
            Some("ok000000001")
        );
        assert!(!activity.contains_key("UC_bad"));
        let subs: Vec<&str> = state
            .visible_subscriptions_with_activity(&activity)
            .into_iter()
            .map(|c| c.id.as_str())
            .collect();
        assert_eq!(subs, ["UC_ok"]);

        // Search and Channel listings remain unfiltered.
        assert_eq!(state.results.items().len(), 2);
        assert_eq!(state.page_videos.items().len(), 2);
    }
}

/// Applies the sidebar action through the shared state transition used by
/// the app, demo and UI regression test.
pub fn apply_sidebar_action(state: &mut State, action: Action, width: f32) -> bool {
    let Action::ToggleSidebar = action else {
        return false;
    };
    let automatically_collapsed = sidebar_uses_automatic_rail(state, width);
    state.toggle_sidebar(automatically_collapsed);
    true
}

/// Whether the current view/window would use the rail before the user
/// overrides that automatic choice in this run.
pub fn sidebar_uses_automatic_rail(state: &State, width: f32) -> bool {
    state.view == View::Watch || width < 900.0
}

/// Where the chosen quality was kept in eframe's storage before the
/// settings file; read once to bring it over.
const QUALITY_KEY: &str = "quality";

/// How many watch pages' details are kept: some 15 to 30 KB each.
const DETAILS_KEPT: usize = 50;
/// How long kept details are shown instead of asked for again, in seconds;
/// views and likes move, and Refresh asks again at once.
const DETAILS_FRESH: i64 = 30 * 60;
/// How long the volume stays still before it is saved: a drag of the
/// slider is one save, not one per frame.
const VOLUME_SAVE_AFTER: Duration = Duration::from_secs(1);
/// How many videos' ratings are kept, and for how long in seconds: the
/// app's own changes update them, so only a rating changed elsewhere (in
/// a browser) shows late.
const RATINGS_KEPT: usize = 200;
const RATING_FRESH: i64 = 30 * 60;

pub struct App {
    cast_worker: Option<youtfast_cast::Worker>,
    local_playback_generation: u64,
    state: State,
    backend: Backend,
    dirs: Dirs,
    /// `None` when mpv could not start; `state.player_error` says why.
    player: Option<Mpv>,
    /// Bounded LRU pool of inactive warm/idle `(Mpv, VideoSurface)` slots
    /// (`capacity = 2`, so `K = 3` total players with the active slot).
    warm_pool: WarmPool<watch::WarmSlot>,
    /// Browser/profile for signed-in retries, independent of the active slot.
    playback_browser: Option<String>,
    /// Monotonic epoch for warm-slot LRU and idle-TTL timing.
    started_at: Instant,
    /// OpenGL loader & native display handle saved for lazily creating warm slots.
    gl_proc_address: Option<GetProcAddress>,
    native_display: NativeDisplay,
    playback_request: Option<watch::PlaybackRequest>,
    /// In-memory direct stream URLs for the active video, moved into its tab
    /// snapshot when switching away.
    active_streams: Option<CachedStreams>,
    /// When the active load bypassed yt-dlp with cached stream URLs, holds the
    /// parameters needed to retry transparently through yt-dlp on failure.
    direct_fallback: Option<watch::DirectFallback>,
    pending_local_playback: Option<watch::LocalPlayback>,
    playback_deferred: bool,
    bot_checked_videos: HashSet<String>,
    surface: Option<VideoSurface>,
    /// Bumped by every request; each slot remembers its latest, so a late
    /// answer to an older request is dropped.
    generation: u64,
    generations: HashMap<Slot, u64>,
    topic_search: loading::ForYouTopicSearch,
    for_you_refresh: loading::ForYouRefresh,
    /// The generation the details/comments requests of the video being
    /// watched were sent with; a later `open` drops their answers.
    details_generation: u64,
    playing_generation: u64,
    playback_report: history_sync::PlaybackReport,
    playback_tick: Instant,
    buffer_policy: watch::BufferPolicy,
    /// The watch pages seen lately, so going back to one asks YouTube
    /// again only for its comments.
    details_cache: util::Recent<Details>,
    /// The account's ratings of the videos watched lately (see
    /// [`RATING_FRESH`]).
    ratings: util::Recent<Rating>,
    /// The comments page in flight, to put its token back on failure.
    more_comments_token: Option<String>,
    library_revision: std::cell::Cell<u64>,
    /// The channel the open page shows, to detect a channel switch.
    open_channel: Option<String>,
    /// The shelf's Shorts tabs were asked for this feed already; a new
    /// feed load asks again, but only while Home is showing the shelf.
    shelf_asked: bool,
    /// Where Back goes: the pages a video, channel or playlist was opened
    /// from.
    back: Vec<navigation::Location>,
    forward: Vec<navigation::Location>,
    /// The palettes the settings page offers, scanned off the interface
    /// thread.
    custom_themes: theme::Catalog,
    /// Wakes the window when a theme scan finishes or a watched file
    /// changes.
    theme_waker: fastframe_theme::Waker,
    /// A change of palette revealed from the middle of the window outwards.
    theme_transition: fastframe_theme::Transition,
    /// The cursor's reset marker: the view and listing it was zeroed for.
    cursor_key: (View, usize),
    /// When the volume last changed, while it is not yet saved.
    volume_changed: Option<Instant>,
    /// The search text suggestions were last asked for, and when the
    /// field last changed: they are asked once typing pauses.
    suggested: String,
    query_changed: Option<(String, Instant)>,
    /// The kept captions language still has to be picked for the video
    /// loaded.
    captions_pending: bool,
    /// User changed playback speed manually during the current video.
    speed_manual: bool,
    /// Whether the current video's initially applied speed treated it as live.
    applied_speed_live: bool,
    /// Whether per-channel speed precedence has been resolved for the current video.
    speed_channel_applied: bool,
    /// What later launches ask the running copy, drained each frame.
    remote: RemoteQueue,
    /// The desktop's media controls.
    media: now_playing::MediaControls,
    /// The installed fonts for other scripts, until they are in.
    fonts: Option<theme::SystemFonts>,
    /// Held so the instance lock and channel outlive the app; the app
    /// creator closure is dropped once it has run.
    _instance: std::sync::Arc<instance::Guard>,
    /// Verified Windows update waiting for process exit before applying.
    pending_update: Option<youtfast_desktop::updater::PendingUpdate>,
    /// Launch the updated binary once `on_exit` finishes cleanup.
    relaunch_after_exit: bool,
    /// Ensures `on_exit` spawns any update/relaunch helper at most once.
    update_dispatched: bool,
    /// When the local library last changed while device sync is enabled.
    sync_dirty_since: Option<Instant>,
    /// Invalidates both inbound and outbound results after reconfiguration.
    device_sync_generation: u64,
    views: Views,
}

impl App {
    /// `open` is the command line's link or search, if any.
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        open: Option<String>,
        guard: std::sync::Arc<instance::Guard>,
        fonts: theme::SystemFonts,
        views: Views,
    ) -> anyhow::Result<Self> {
        let ctx = &cc.egui_ctx;
        guard.set_context(ctx);
        let fonts = (!fonts.install(ctx)).then_some(fonts);
        egui_extras::install_image_loaders(ctx);
        images::install_static_loader(ctx);
        images::install_animation_loader(ctx);
        youtfast_appearance::icon_loader::install(ctx);
        youtfast_appearance::coverage::install_colour_emoji(ctx);
        let dirs = Dirs::new().context("could not make the data folders")?;
        images::init(dirs.cache.join("thumbnails"));
        let backend = Backend::start(ctx.clone(), dirs.clone(), mpv::memory_pressure)
            .context("could not start the backend")?;

        let mut settings =
            Settings::load(&dirs.settings()).context("could not safely load the settings")?;
        settings.device_sync = settings.device_sync.clone().sanitized();
        settings.recommendations = settings.recommendations.clone().sanitized();
        // The quality eframe's storage kept before the settings file
        // existed moves over once.
        if !dirs.settings().exists()
            && let Some(quality) = cc
                .storage
                .and_then(|storage| eframe::get_value::<Quality>(storage, QUALITY_KEY))
        {
            settings.quality = quality;
        }
        let mut custom_themes = theme::Catalog::default();
        theme::enable_desktop_themes(&mut custom_themes);
        let theme_ctx = ctx.clone();
        let theme_waker = fastframe_theme::Waker::new(move || theme_ctx.request_repaint());
        custom_themes.start(
            dirs.config.join("themes"),
            themes::selected_theme(&settings),
            &theme_waker,
        );
        let palette = settings.palette();
        let applied_style = settings.interface_style;
        theme::apply_style(ctx, &palette, applied_style);
        let mut state = State {
            library: Library::load(&dirs.library()).context("could not safely load the library")?,
            downloads: Downloads::load(&dirs.downloads())
                .context("could not safely load the downloads")?,
            themes_dir: dirs.config.join("themes").display().to_string(),
            palette,
            applied_interface_style: applied_style,
            sync_port_draft: settings.device_sync.port.to_string(),
            settings,
            browser: "chromium".to_owned(),
            browser_profiles: Vec::new(),
            browsers: Vec::new(),
            ..State::default()
        };
        state.refresh_sync_addresses();
        let gl_proc_address = cc.get_proc_address.clone();
        let native_display = native_display(cc);
        let mut app = Self {
            state,
            backend,
            dirs,
            player: None,
            warm_pool: WarmPool::new(watch::MAX_WARM_SLOTS),
            playback_browser: None,
            started_at: Instant::now(),
            gl_proc_address,
            native_display,
            surface: None,
            generation: 0,
            cast_worker: None,
            local_playback_generation: 0,
            generations: HashMap::new(),
            topic_search: loading::ForYouTopicSearch::default(),
            for_you_refresh: loading::ForYouRefresh::default(),
            details_generation: 0,
            playing_generation: 0,
            playback_request: None,
            active_streams: None,
            direct_fallback: None,
            pending_local_playback: None,
            playback_deferred: false,
            bot_checked_videos: HashSet::new(),
            playback_report: history_sync::PlaybackReport::default(),
            playback_tick: Instant::now(),
            buffer_policy: Default::default(),
            details_cache: util::Recent::new(DETAILS_KEPT),
            ratings: util::Recent::new(RATINGS_KEPT),
            more_comments_token: None,
            library_revision: std::cell::Cell::new(0),
            open_channel: None,
            shelf_asked: false,
            back: Vec::new(),
            forward: Vec::new(),
            custom_themes,
            theme_waker,
            theme_transition: fastframe_theme::Transition::default(),
            cursor_key: (View::default(), 0),
            volume_changed: None,
            suggested: String::new(),
            query_changed: None,
            captions_pending: false,
            speed_manual: false,
            applied_speed_live: false,
            speed_channel_applied: false,
            remote: guard.commands(),
            media: now_playing::MediaControls::start(ctx),
            fonts,
            _instance: guard,
            pending_update: None,
            relaunch_after_exit: false,
            update_dispatched: false,
            sync_dirty_since: None,
            device_sync_generation: 0,
            views,
        };
        let open = open.filter(|text| !text.trim().is_empty());
        // Start session restoration or the initial Home load before libmpv
        // and secondary background services so network/cache work overlaps
        // with player initialization.
        if let Some(active) = app.state.library.active_account
            && let Some(account) = app.state.library.account(active).cloned()
        {
            app.state.account = AccountState::SigningIn;
            app.backend.send(Command::Switch(account));
        }
        if open.is_none() {
            app.load(View::Home, false);
        }
        app.init_player(ctx);
        if app.state.settings.device_sync.enabled {
            app.backend.send(Command::SyncLibrarySnapshot(Box::new(
                app.state.library.clone(),
            )));
        }
        app.configure_device_sync();
        if app.state.settings.device_sync.enabled {
            app.sync_devices_now(false);
        }
        app.backend.send(Command::LoadBrowserProfiles);
        app.set_alerts_timer();
        app.refresh_theme_list();
        if let (Some(version), Some(changelog)) = (
            &app.state.settings.last_updated_version,
            &app.state.settings.last_updated_changelog,
        ) && !changelog.is_empty()
            && youtfast_desktop::updater::Version::parse(version)
                >= youtfast_desktop::updater::Version::parse(
                    youtfast_desktop::updater::CURRENT_VERSION,
                )
        {
            app.state.full_changelog_open = true;
        }
        let schedule_updates =
            app.state.settings.update_notifications || app.state.settings.auto_update;
        app.backend
            .send(Command::SetUpdateSchedule(schedule_updates));
        if schedule_updates {
            app.state.update = youtfast_desktop::updater::UpdateState::Checking;
            app.backend.send(Command::CheckForUpdates { manual: false });
        }
        app.startup_downloads();
        if let Some(open) = open {
            app.state.query = open.clone();
            app.apply(ctx, Action::Search(open));
        }
        Ok(app)
    }

    fn init_player(&mut self, ctx: &egui::Context) {
        match Mpv::new(
            ctx,
            self.state.settings.quality.limit(),
            self.state.settings.volume,
            player::caption_languages(&self.state.settings),
        ) {
            Ok(player) => {
                watch::apply_playback_buffer(&player, self.state.settings.playback_buffer);
                let surface = self.gl_proc_address.clone().map(|get_proc_address| {
                    VideoSurface::new(
                        player.handle(),
                        get_proc_address,
                        self.native_display,
                        ctx.clone(),
                    )
                });
                if surface.is_none() {
                    self.state.player_error =
                        Some("This window has no OpenGL context for video".into());
                }
                self.player = Some(player);
                self.surface = surface;
            }
            Err(error) => {
                log::error!("could not start mpv: {error}");
                self.state.player_error = Some(format!("Could not start mpv ({error})"));
            }
        }
    }

    /// Takes in what the backend and mpv have to say.
    fn poll(&mut self) {
        // The themes folder or Omarchy's palette changed on disk.
        if self.custom_themes.needs_reload() {
            self.load_themes();
        }
        if self.custom_themes.poll() {
            self.adopt_themes();
        }
        for event in self.backend.poll() {
            self.handle(event);
        }
        self.state.dismiss_clear_finished_after_navigation();
        self.poll_player();
    }

    fn handle(&mut self, event: Event) {
        match event {
            Event::YouTubeRequests(status) => self.state.youtube_requests = status,
            Event::HistoryMarked => {
                self.state.history_needs_refresh = true;
            }
            Event::PlayingPlaylist {
                generation,
                id,
                result,
            } => {
                match self.state.finish_playlist_page(
                    self.playing_generation,
                    generation,
                    &id,
                    result,
                ) {
                    Some(reason) if !self.await_playlist_page(reason) => match reason {
                        PlaylistAdvance::Manual => self.play_next(),
                        PlaylistAdvance::Autoplay if self.state.settings.autoplay => {
                            self.start_autoplay()
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            Event::Extras { generation, result } if generation == self.details_generation => {
                self.state.extras = match result {
                    Ok(extras) => Fetch::Ready(extras),
                    Err(error) => Fetch::Failed(error),
                };
            }
            Event::Extras { .. } => {}
            Event::Loaded {
                slot,
                generation,
                result,
            } => {
                if self.generations.get(&slot) == Some(&generation)
                    && self.state.accepts_loaded_slot(slot)
                {
                    self.fill(slot, result);
                }
            }
            Event::Details { generation, result } => self.on_details(generation, *result),
            Event::Comments {
                generation,
                key,
                token,
                result,
            } => self.on_comments(generation, key, token, result),
            Event::Imported { result, revision } => self.on_imported(*result, revision),
            Event::ImportMerged {
                library,
                counts,
                revision,
            } => self.on_import_merged(*library, counts, revision),
            Event::Rating { id, result } => self.on_rating(id, result),
            Event::RateFailed {
                id,
                previous,
                error,
            } => self.on_rate_failed(id, previous, error),
            Event::RateSucceeded { id, rating } => self.on_rate_succeeded(id, rating),
            Event::SaveTargets { id, result } => self.on_save_targets(id, result),
            Event::SaveFailed {
                id,
                playlist,
                saved,
                error,
            } => self.on_save_failed(id, playlist, saved, error),
            Event::SaveSucceeded {
                id,
                playlist,
                saved,
            } => self.on_save_succeeded(id, playlist, saved),
            Event::SigningIn => self.state.account = AccountState::SigningIn,
            Event::AccountAdded(account) => {
                self.state.library.accounts.push(account);
                self.save_library();
            }
            Event::AccountRemoved(id) => {
                if self.state.account_removed(id) {
                    self.save_library();
                }
            }
            Event::AccountRemovalFailed(id, message) => {
                self.state.account_removal_failed(id, message);
            }
            Event::SignedIn(id) => self.on_signed_in(id),
            Event::SignInFailed(error) => {
                self.on_signed_out();
                self.state.account = AccountState::Failed(error);
            }
            Event::PlaybackCookies { account, browser } => {
                if self.state.account == AccountState::SignedIn(account) {
                    self.set_playback_cookies(Some(browser));
                }
            }
            Event::SessionExpired(error) => {
                self.on_signed_out();
                self.state.account =
                    AccountState::Failed(format!("{error} Sign in again to see your account."));
            }
            Event::SessionUnavailable { id, error } => {
                self.on_session_unavailable(id, error);
            }
            Event::SignedOut => self.on_signed_out(),
            Event::CheckAlerts => self.check_alerts(),
            Event::ThumbnailCancelled(url) => images::cancelled(&url),
            Event::Thumbnail { url, result } => {
                images::completed(self.backend.context(), &url, result);
            }
            Event::DeArrowThumbnail {
                url,
                consent,
                result,
            } => {
                if consent.is_current() && self.state.settings.dearrow_thumbnails {
                    images::completed(self.backend.context(), &url, result);
                }
            }
            Event::Suggestions { query, items } => {
                if query == self.state.query.trim() {
                    self.state.suggestions = items;
                    self.state.suggestion_cursor = None;
                }
            }
            Event::Segments { id, segments } => {
                if self.state.settings.sponsorblock {
                    self.state.cast.receive_segments(&id, &segments);
                }
                if self.state.accept_segments(&id, segments) {
                    self.with_player(|player| player.set_muted(false));
                }
            }
            Event::DeArrow {
                video_id,
                consent,
                branding,
            } => {
                self.complete_dearrow(video_id, branding, consent);
            }
            Event::Notice(notice) => self.state.notice = Some(notice),
            Event::CheckUpdates => {
                let want_updates =
                    self.state.settings.update_notifications || self.state.settings.auto_update;
                if want_updates
                    && !matches!(
                        self.state.update,
                        youtfast_desktop::updater::UpdateState::Checking
                            | youtfast_desktop::updater::UpdateState::Installing(_)
                            | youtfast_desktop::updater::UpdateState::Installed { .. }
                    )
                {
                    self.state.update = youtfast_desktop::updater::UpdateState::Checking;
                    self.backend
                        .send(Command::CheckForUpdates { manual: false });
                }
            }
            Event::UpdateChecked { result, manual } => self.on_update_checked(result, manual),
            Event::UpdateInstalled {
                release,
                auto,
                result,
            } => self.on_update_installed(*release, auto, result),
            Event::CheckDeviceSync { generation } => {
                if self.device_sync_is_current(generation) {
                    if matches!(self.state.sync_status, SyncStatus::Syncing) {
                        // Run once the current round ends instead of dropping it.
                        self.sync_dirty_since = Some(Instant::now());
                    } else {
                        self.sync_devices_now(false);
                    }
                }
            }
            Event::DeviceSyncIncoming {
                generation,
                snapshot,
            } => {
                if self.device_sync_is_current(generation) {
                    self.apply_sync_snapshot(*snapshot);
                    if !matches!(self.state.sync_status, SyncStatus::Syncing) {
                        self.state.sync_status = SyncStatus::Synced(util::now());
                    }
                }
            }
            Event::DeviceSyncCompleted {
                generation,
                result,
                manual,
            } => {
                if self.device_sync_is_current(generation) {
                    self.on_device_sync_completed(result, manual);
                }
            }
            Event::DeviceSyncAddresses {
                generation,
                addresses,
            } => {
                if self.device_sync_is_current(generation) {
                    self.state.sync_addresses = addresses;
                }
            }
            Event::BrowserProfiles { browsers, profiles } => {
                let pick_default = self.state.browsers.is_empty()
                    || !browsers.contains(&self.state.browser.as_str());
                if pick_default && let Some(&first) = browsers.first() {
                    self.state.browser = first.to_owned();
                }
                self.state.browsers = browsers;
                self.state.browser_profiles = profiles;
            }
            Event::Download(event) => self.handle_download_event(event),
            Event::DownloadTools(tools) => self.state.download_tools = Some(tools),
            Event::DownloadFolderPicked(folder) => {
                self.state.settings.downloads.folder = Some(folder);
                self.save_settings();
            }
        }
    }

    fn apply(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::ToggleCommandPalette => {
                self.state.palette_open = !self.state.palette_open;
                self.state.palette_query.clear();
                self.state.palette_cursor = 0;
                if self.state.palette_open {
                    self.state.keys_open = false;
                    self.state.notifications_popup_open = false;
                    self.state.downloads_popup_open = false;
                    self.state.player_menu = PlayerMenu::Closed;
                }
            }
            Action::CloseCommandPalette => {
                self.state.palette_open = false;
                self.state.palette_query.clear();
                self.state.palette_cursor = 0;
            }
            Action::SetSettingsGroup(group) => {
                self.state.settings_group = Some(group);
            }
            Action::Cast(action) => self.cast_action(ctx, action),
            Action::Search(text) => {
                let text = text.trim();
                if text.is_empty() {
                    return;
                }
                if let Some(id) = youtfast_core::links::video_id_from_link(text) {
                    self.state.suggestions.clear();
                    self.open(Video::from_id(id));
                    return;
                }
                if let Some(channel) = youtfast_core::links::channel_from_link(text) {
                    self.state.suggestions.clear();
                    self.open_page(ctx, View::Channel, Page::Channel(channel));
                    return;
                }
                self.push_location();
                self.leave_video(ctx);
                self.state.suggestions.clear();
                self.suggested = text.to_owned();
                self.state.query = text.to_owned();
                self.state.search_query = text.to_owned();
                self.state.record_recent_search(text);
                self.state.view = View::Results;
                self.state.selection.clear();
                self.load_explicitly(View::Results);
            }
            Action::Open(video) => {
                self.state.selection.clear();
                self.open(video);
            }
            Action::OpenVideoTab(video) => self.state.video_tabs.add(video),
            Action::SelectVideoTab(id) => {
                if let Some(video) = self.state.video_tabs.video(&id).cloned() {
                    if self.state.watching.as_ref().is_some_and(|v| v.id == id) {
                        self.return_to_watch();
                    } else {
                        self.select_video_tab(video);
                    }
                }
            }
            Action::NewVideoTab => {
                // Leaving the watch page keeps the video playing in the mini player.
                self.apply(ctx, Action::Navigate(View::Home));
                self.state.video_tabs.request_new_tab();
            }
            Action::MoveVideoTab { id, target } => self.state.video_tabs.move_to(&id, &target),
            Action::ReopenVideoTab => {
                if let Some(id) = self.state.video_tabs.reopen() {
                    self.apply(ctx, Action::SelectVideoTab(id));
                }
            }
            Action::CloseVideoTab(id) => {
                if self.state.view != View::Watch && self.state.video_tabs.video(&id).is_some() {
                    self.state.notice = Some("Tab closed".into());
                }
                self.close_video_tab(ctx, &id);
            }
            Action::LoadExtras => self.load_extras(),
            Action::ToggleTranscript => {
                self.state.transcript_open = !self.state.transcript_open;
                self.state.transcript_follow = true;
                if self.state.transcript_open {
                    self.load_extras();
                }
            }
            Action::SeekChapter(forward) => {
                if let (Some(status), Some(details)) = (
                    self.player.as_ref().map(Mpv::status),
                    self.state.details.ready(),
                ) && let Some(seconds) =
                    navigation::chapter_target(&details.chapters, status.position, forward)
                {
                    self.apply(
                        ctx,
                        Action::SeekTo {
                            seconds,
                            exact: true,
                        },
                    );
                }
            }
            Action::RetryPlayback => self.retry_playback(),
            Action::ToggleLoop => self.toggle_loop(),
            Action::MoveQueue { from, to } => self.move_queue(from, to),
            Action::SetCaptionScale(scale) => self.set_caption_scale(scale),
            Action::SetCaptionBackground(on) => self.set_caption_background(on),
            Action::ToggleMiniPlayer => {
                if self.state.pip_open {
                    self.close_pip(ctx, false);
                }
                if self.state.view == View::Watch && self.back.is_empty() {
                    self.apply(ctx, Action::Navigate(View::Home));
                } else if self.state.view == View::Watch {
                    self.apply(ctx, Action::Back);
                } else {
                    self.return_to_watch();
                }
            }
            Action::SetScrollMiniplayer(on) => {
                self.state.settings.scroll_miniplayer = on;
                self.save_settings();
            }
            Action::SetSidebar(entries) => {
                self.state.settings.sidebar = youtfast_storage::settings::sanitize_sidebar(entries);
                self.save_settings();
            }
            Action::SetPlaybackBuffer(buffer) => {
                self.state.settings.playback_buffer = buffer;
                if let Some(player) = &self.player {
                    watch::apply_playback_buffer(player, buffer);
                }
                self.save_settings();
            }
            Action::Back => self.travel(ctx, false),
            Action::Forward => self.travel(ctx, true),
            Action::Navigate(view) => {
                if self.state.view != view {
                    self.push_location();
                }
                self.leave_video(ctx);
                self.state.view = view;
                self.state.selection.clear();
                if view == View::Notifications {
                    self.mark_notifications_visited();
                }
                if view == View::Downloads {
                    self.state.downloads_unseen = false;
                }
                // A browser profile made since start-up shows up too.
                if view == View::Account {
                    self.backend.send(Command::LoadBrowserProfiles);
                }
                // The Downloads settings report the tools even while
                // downloads are off, when start-up does not look for them.
                if view == View::Settings {
                    self.check_download_tools();
                }
                self.load(view, false);
            }
            Action::OpenChannel(channel) => {
                self.open_page(ctx, View::Channel, Page::Channel(channel))
            }
            Action::OpenPlaylist { id, name } => {
                self.open_page(ctx, View::Playlist, Page::Playlist { id, name });
            }
            Action::Refresh => {
                self.state.selection.clear();
                self.load_explicitly(self.state.view);
                // On the watch page, Refresh also re-requests the details.
                if self.state.view == View::Watch
                    && let Some(video) = self.state.watching.clone()
                {
                    self.refresh_details(video, true);
                }
            }
            Action::SetSearchOptions(options) => {
                self.state.search_options = options;
                self.state.selection.clear();
                self.load_explicitly(View::Results);
            }
            Action::SetChannelOrder(order) => {
                self.state.channel_order = order;
                self.state.selection.clear();
                self.load(View::Channel, true);
            }
            Action::SetHistoryQuery(query) => {
                self.state.history_query = query;
                self.state.reset_cursor();
                self.state.selection.clear();
            }
            Action::SetWatchLaterQuery(query) => {
                self.state.watch_later_query = query;
                self.state.reset_cursor();
                self.state.selection.clear();
            }
            Action::SetLikedQuery(query) => {
                self.state.liked_query = query;
                self.state.reset_cursor();
                self.state.selection.clear();
            }
            Action::SetPlaylistsQuery(query) => {
                self.state.playlists_query = query;
                self.state.reset_cursor();
            }
            Action::CreatePlaylist(name) => {
                if self.state.library.create_playlist(&name).is_some() {
                    self.save_library();
                } else if !self.state.library.can_create_playlist() {
                    self.state.notice = Some("No more device playlists can be created".into());
                }
            }
            Action::CreatePlaylistWithVideo { name, video } => {
                if let Some(id) = self.state.library.create_playlist(&name) {
                    self.state.library.add_to_playlist(&id, video);
                    self.save_library();
                    if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &id)
                    {
                        self.sync_local_playlist_page(&id);
                    }
                } else if !self.state.library.can_create_playlist() {
                    self.state.notice = Some("No more device playlists can be created".into());
                }
            }
            Action::RenamePlaylist { id, name } => {
                if self.state.library.rename_playlist(&id, &name) {
                    self.save_library();
                    if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &id)
                    {
                        self.sync_local_playlist_page(&id);
                    }
                }
            }
            Action::DeletePlaylist(id) => {
                if self.state.library.delete_playlist(&id) {
                    self.save_library();
                    if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &id)
                    {
                        self.state.selection.clear();
                        self.sync_local_playlist_page(&id);
                    }
                }
            }
            Action::TogglePlaylistVideo { playlist, video } => {
                let saved = !self.state.library.in_playlist(&playlist, &video.id);
                self.set_local_playlist_saved(&playlist, video, saved);
            }
            Action::RemovePlaylistVideo { playlist, video_id } => {
                if self
                    .state
                    .library
                    .remove_from_playlist(&playlist, &video_id)
                {
                    self.save_library();
                    if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &playlist)
                    {
                        self.state.selection.clear();
                        self.sync_local_playlist_page(&playlist);
                    }
                }
            }
            Action::MovePlaylistVideo { playlist, from, to } => {
                if self.state.library.move_playlist_video(&playlist, from, to) {
                    self.save_library();
                    if matches!(&self.state.page, Some(Page::Playlist { id: open_id, .. }) if open_id == &playlist)
                    {
                        self.state.selection.clear();
                        self.sync_local_playlist_page(&playlist);
                    }
                }
            }
            Action::SetSubscriptionsQuery(query) => {
                self.state.subscriptions_query = query;
                self.state.reset_cursor();
            }
            Action::SetSubscriptionsSort(sort) => {
                self.state.subscriptions_sort = sort;
                self.state.reset_cursor();
            }
            Action::RemoveHistory(id) => {
                if self.state.library.remove_history(&id) {
                    self.state.selection.clear();
                    self.save_feed_filters();
                }
            }
            Action::PlayPlaylist => {
                if let Some(video) = self.state.page_videos.items().first().cloned() {
                    self.state.selection.clear();
                    self.open(video);
                }
            }
            Action::SetHistorySync(sync) => {
                self.state.settings.history_sync = sync;
                self.state.history_filter = youtfast_logic::history::HistoryFilter::All;
                self.state.reset_cursor();
                self.state.selection.clear();
                self.save_settings();
            }
            Action::SetHistoryFilter(filter) => {
                self.state.history_filter = filter;
                self.state.reset_cursor();
                self.state.selection.clear();
                self.load(View::History, false);
            }
            Action::SetSource(source) => {
                self.state.source = source;
                self.state.selection.clear();
                self.load(self.state.view, false);
            }
            Action::TogglePause => {
                if let Some(paused) = self.player.as_ref().map(|player| player.status().paused) {
                    // Unpausing shows the video: in the mini player, or back
                    // on its page once that was closed.
                    if paused {
                        self.state.cast.resume_local_playback();
                        self.show_playing();
                    } else {
                        self.remember_position();
                    }
                    self.with_player(|player| player.set_paused(!paused));
                }
            }
            Action::SetPaused(paused) => {
                if paused {
                    self.remember_position();
                } else {
                    self.state.cast.resume_local_playback();
                    self.show_playing();
                }
                self.with_player(|player| player.set_paused(paused));
            }
            // A seek before the video has opened would fail in mpv: a
            // shortcut typed as the window appears, or the desktop's media
            // controls while it loads.
            Action::SeekTo { .. } | Action::SeekBy(_)
                if !self
                    .player
                    .as_ref()
                    .is_some_and(|player| player.status().seekable) => {}
            Action::SeekTo { seconds, exact } => {
                self.with_player(|player| player.seek_to(seconds, exact));
                self.media.seeked(seconds);
            }
            Action::SeekBy(seconds) => {
                self.show_osd(if seconds < 0.0 {
                    format!("−{:.0} s", -seconds)
                } else {
                    format!("+{seconds:.0} s")
                });
                self.with_player(|player| player.seek_by(seconds));
                let at = self
                    .player
                    .as_ref()
                    .map_or(seconds, |player| player.status().position + seconds);
                self.media.seeked(at);
            }
            Action::SetVolume(volume) => {
                self.state.settings.volume = volume;
                if let Some(status) = self.player.as_ref().map(|player| player.status())
                    && self
                        .state
                        .prepare_manual_unmute(status.position, status.muted)
                {
                    self.with_player(|player| player.set_muted(false));
                }
                self.with_player(|player| player.set_volume(volume));
                self.volume_changed = Some(Instant::now());
                ctx.request_repaint_after(VOLUME_SAVE_AFTER);
            }
            Action::ToggleFullscreen => self.set_fullscreen(ctx, !self.state.fullscreen),
            Action::ExitFullscreen => self.set_fullscreen(ctx, false),
            Action::ToggleTheater => {
                self.state.settings.theater = !self.state.settings.theater;
                self.save_settings();
            }
            Action::ToggleSidebar => {
                apply_sidebar_action(
                    &mut self.state,
                    Action::ToggleSidebar,
                    ctx.content_rect().width(),
                );
                self.save_settings();
            }
            Action::ToggleAudioOnly => self.toggle_audio_only(),
            Action::SetQuality(quality) => self.set_quality(quality),
            Action::SetTheme(choice) => self.set_theme(choice),
            Action::SetInterfaceStyle(style) => self.set_interface_style(ctx, style),
            Action::SetLanguage(language) => {
                self.state.settings.language = language;
                self.state.osd = None;
                self.state.notice = None;
                if let Some(Page::Playlist { id, .. }) = &self.state.page
                    && DevicePlaylist::is_local_id(id)
                {
                    let id = id.clone();
                    self.sync_local_playlist_page(&id);
                }
                self.save_settings();
                ctx.request_repaint();
            }
            Action::SetInterfaceFont(choice) => {
                self.state.settings.interface_font = choice.clone();
                self.save_settings();
                // The search for other scripts' faces runs again; once the
                // first has finished it answers at once.
                let fonts = theme::SystemFonts::find(choice);
                self.fonts = (!fonts.install(ctx)).then_some(fonts);
                self.state.interface_font_missing = theme::face_missing();
                ctx.request_repaint();
            }
            Action::ReportInterfaceFont => {
                // fc-match runs off the interface thread; nothing is sent,
                // the browser opens at a form the user submits or closes.
                let ctx = ctx.clone();
                let _ = std::thread::Builder::new()
                    .name("youtfast-font-report".into())
                    .spawn(move || {
                        let url = youtfast_appearance::font_report::Report::gather().issue_url();
                        ctx.open_url(egui::OpenUrl::new_tab(url));
                        ctx.request_repaint();
                    });
            }
            Action::ToggleSubscription(channel) => {
                self.state.library.toggle_subscription(channel);
                self.save_library();
                // The feed shows the change on its next visit.
                self.state.feed = Listing::Idle;
            }
            Action::ToggleWatchLater(video) => {
                self.state.library.toggle_watch_later(video);
                if self.state.view == View::WatchLater {
                    self.state.selection.clear();
                }
                self.save_library();
            }
            Action::ClearHistory => {
                self.state.library.clear_history();
                self.state.selection.clear();
                self.save_feed_filters();
            }
            Action::ImportTakeout => {
                let revision = self.library_revision.get();
                let picked = rfd::AsyncFileDialog::new()
                    .set_title(youtfast_i18n::gettext(
                        self.state.settings.language,
                        "Import from Google Takeout",
                    ))
                    .add_filter(
                        youtfast_i18n::gettext(
                            self.state.settings.language,
                            "Takeout subscriptions or history",
                        ),
                        &["csv", "json"],
                    )
                    .pick_file();
                self.backend.send(Command::ImportTakeout {
                    picked: Box::pin(picked),
                    revision,
                });
            }
            Action::ExportLibrary => {
                let picked = rfd::AsyncFileDialog::new()
                    .set_title(youtfast_i18n::gettext(
                        self.state.settings.language,
                        "Export library",
                    ))
                    .set_file_name("youtfast-library.json")
                    .add_filter(
                        youtfast_i18n::gettext(
                            self.state.settings.language,
                            "YouTFast library backup",
                        ),
                        &["json"],
                    )
                    .save_file();
                self.backend.send(Command::ExportLibrary(
                    Box::pin(picked),
                    Box::new(self.state.library.clone()),
                ));
            }
            Action::ExportOpml => {
                let picked = rfd::AsyncFileDialog::new()
                    .set_title(youtfast_i18n::gettext(
                        self.state.settings.language,
                        "Export subscriptions",
                    ))
                    .set_file_name("youtfast-subscriptions.opml")
                    .add_filter(
                        youtfast_i18n::gettext(self.state.settings.language, "OPML subscriptions"),
                        &["opml", "xml"],
                    )
                    .save_file();
                self.backend.send(Command::ExportOpml(
                    Box::pin(picked),
                    self.state.library.subscriptions().to_vec(),
                ));
            }
            Action::ImportBackup => {
                let revision = self.library_revision.get();
                let picked = rfd::AsyncFileDialog::new()
                    .set_title(youtfast_i18n::gettext(
                        self.state.settings.language,
                        "Import backup",
                    ))
                    .add_filter(
                        youtfast_i18n::gettext(
                            self.state.settings.language,
                            "YouTFast library backup",
                        ),
                        &["json"],
                    )
                    .pick_file();
                self.backend.send(Command::ImportBackup {
                    picked: Box::pin(picked),
                    revision,
                });
            }
            Action::AddAccountFile => self.add_account_file(),
            Action::AddAccountBrowser => self.add_account_browser(),
            Action::AddAccountProfile(index) => self.add_account_profile(index),
            Action::ToggleAccountAdvanced => {
                self.state.account_advanced = !self.state.account_advanced;
            }
            Action::SetAccountName(name) => self.state.account_name = name,
            Action::SetAccountProfile(profile) => self.state.account_profile = profile,
            Action::SwitchAccount(id) => self.switch_account(id),
            Action::RenameAccount { id, name } => self.rename_account(id, &name),
            Action::SetRenameDraft { id, name } => {
                if let Some((editing, draft)) = &mut self.state.renaming
                    && *editing == id
                {
                    *draft = name;
                }
            }
            Action::MarkRenaming { id, name } => {
                self.state.renaming = Some((id, name));
                ctx.memory_mut(|memory| memory.request_focus(egui::Id::new("rename account")));
            }
            Action::MarkRemoving(id) => self.state.removing = Some(id),
            Action::CancelRemoving => self.state.removing = None,
            Action::RemoveAccount(id) => self.remove_account(id),
            Action::SignOut => self.sign_out(),
            Action::SetBrowser(browser) => self.state.browser = browser,
            Action::DismissNotice => self.state.notice = None,
            Action::LoadMoreComments => self.load_more_comments(),
            Action::ToggleReplies(id) => self.toggle_replies(id),
            Action::ToggleDescription => {
                self.state.description_open = !self.state.description_open;
            }
            Action::ToggleCommentText(id) => {
                if !self.state.comments_open.remove(&id) {
                    self.state.comments_open.insert(id);
                }
            }
            Action::Rate(rating) => self.rate(rating),
            Action::LoadSaveTargets => self.load_save_targets(),
            Action::SetSaved { playlist, saved } => self.set_saved(playlist, saved),
            Action::SetShareAtTime(on) => self.state.share_at_time = on,
            Action::SetRecommendations(preferences) => self.set_recommendations(ctx, preferences),
            Action::SetFeedFilter(filter) => {
                self.state.feed_filter = filter;
                self.state.selection.clear();
                if self.state.defer_home_load_for_sign_in() {
                    return;
                }
                self.load_visible_for_you();
                self.load_visible_home_feed();
            }
            Action::ShowShortcuts => self.state.keys_open = true,
            Action::CopyLinkAtCurrentTime => {
                if let (Some(video), Some(player)) = (&self.state.watching, &self.player) {
                    let position = player.status().position;
                    let seconds = if position.is_finite() {
                        position.max(0.0) as u64
                    } else {
                        0
                    };
                    let url = util::video_link(&video.id, Some(seconds));
                    self.apply(ctx, Action::CopyLink(url));
                }
            }
            Action::CopyLink(url) => {
                ctx.copy_text(url);
                self.state.notice = Some("Link copied".to_owned());
            }
            Action::OpenUrl(url) => {
                // Web pages, and the share menu's e-mail.
                if url.starts_with("https://")
                    || url.starts_with("http://")
                    || url.starts_with("mailto:")
                {
                    ctx.open_url(egui::OpenUrl::new_tab(url));
                }
            }
            Action::SetChannelTab(tab) => self.set_channel_tab(tab),
            Action::CheckAlertsNow => self.check_alerts_now(),
            Action::MarkAlertsSeen => self.mark_alerts_seen(),
            Action::VisitNotifications => {
                if self.state.visit_alerts_popup(util::now()) {
                    self.save_library();
                }
            }
            Action::SetAlerts(on) => self.set_alerts(on),
            Action::SetDesktopNotifications(on) => {
                self.state.settings.desktop_notifications = on;
                self.save_settings();
            }
            Action::SetAlertsEvery(minutes) => self.set_alerts_every(minutes),
            Action::SetChannelQuery(text) => self.state.channel_query = text,
            Action::LoadMore => self.load_more(true),
            Action::PrefetchMore => self.load_more(false),
            Action::SetSpeed(speed) => self.set_speed(speed),
            Action::SetTemporarySpeed(speed) => self.set_temporary_speed(speed),
            Action::SetRememberChannelSpeed(remember) => self.set_remember_channel_speed(remember),
            Action::ClearChannelSpeeds => {
                if !self.state.settings.channel_speeds.is_empty() {
                    self.state.settings.channel_speeds.clear();
                    self.save_settings();
                }
            }
            Action::ToggleMute => self.toggle_mute(),
            Action::FrameStep(forward) => self.with_player(|player| player.frame_step(forward)),
            Action::SeekFraction(fraction) => self.seek_fraction(fraction),
            Action::SetSubtitle(id) => self.set_subtitle(id),
            Action::ToggleCaptions => self.toggle_captions(),
            Action::GoLive => self.go_live(),
            Action::PlayNext => {
                if !self.await_playlist_page(PlaylistAdvance::Manual) {
                    self.play_next();
                }
            }
            Action::PlayPrevious => self.play_previous(),
            Action::CancelAutoplay => {
                self.state.autoplay = None;
                self.state.playing_waiting = None;
            }
            Action::SetAutoplay(on) => {
                self.state.set_autoplay_choice(on);
                self.save_settings();
            }
            Action::Enqueue { video, next } => self.enqueue(video, next),
            Action::Dequeue(id) => {
                self.state.queue.retain(|video| video.id != id);
                self.state.refresh_autoplay();
            }
            Action::ClearQueue => {
                self.state.queue.clear();
                self.state.refresh_autoplay();
            }
            Action::SetSponsorBlock(on) => self.set_sponsorblock(on),
            Action::SetSponsorCategory(category, behavior) => {
                self.set_sponsor_category(category, behavior)
            }
            Action::SetDeArrowTitles(on) => self.set_dearrow_titles(ctx, on),
            Action::SetDeArrowThumbnails(on) => self.set_dearrow_thumbnails(ctx, on),
            Action::SkipSegment => self.skip_segment(),
            Action::ReturnToWatch => self.return_to_watch(),
            Action::CloseMiniPlayer => self.close_mini_player(),
            Action::TogglePip => {
                if self.state.pip_open {
                    self.return_from_pip(ctx);
                } else {
                    self.open_pip(ctx);
                }
            }
            Action::ClosePip => self.close_pip(ctx, true),
            Action::ReturnFromPip => self.return_from_pip(ctx),
            Action::CheckForUpdates => {
                if !matches!(
                    self.state.update,
                    youtfast_desktop::updater::UpdateState::Checking
                        | youtfast_desktop::updater::UpdateState::Installing(_)
                        | youtfast_desktop::updater::UpdateState::Installed { .. }
                ) {
                    self.state.update = youtfast_desktop::updater::UpdateState::Checking;
                    self.backend.send(Command::CheckForUpdates { manual: true });
                }
            }
            Action::InstallUpdate => {
                if let youtfast_desktop::updater::UpdateState::Available(release) =
                    self.state.update.clone()
                {
                    if release.can_self_update() {
                        self.state.update =
                            youtfast_desktop::updater::UpdateState::Installing(release.clone());
                        self.backend.send(Command::InstallUpdate {
                            release: Box::new(release),
                            auto: false,
                        });
                    } else {
                        self.apply(ctx, Action::OpenUrl(release.html_url));
                    }
                }
            }
            Action::RestartToUpdate => {
                self.relaunch_after_exit = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Action::CopyUpdateCommand(command) => {
                ctx.copy_text(command);
                self.state.notice = Some("Update command copied".to_owned());
            }
            Action::SetUpdateNotifications(on) => {
                self.state.settings.update_notifications = on;
                self.save_settings();
                self.backend.send(Command::SetUpdateSchedule(
                    self.state.settings.update_notifications || self.state.settings.auto_update,
                ));
                if on
                    && matches!(
                        self.state.update,
                        youtfast_desktop::updater::UpdateState::Idle
                    )
                {
                    self.state.update = youtfast_desktop::updater::UpdateState::Checking;
                    self.backend
                        .send(Command::CheckForUpdates { manual: false });
                }
            }
            Action::SetAutoUpdate(on) => {
                self.state.settings.auto_update = on;
                self.save_settings();
                self.backend.send(Command::SetUpdateSchedule(
                    self.state.settings.update_notifications || self.state.settings.auto_update,
                ));
                if on {
                    if let youtfast_desktop::updater::UpdateState::Available(release) =
                        self.state.update.clone()
                        && youtfast_desktop::updater::should_auto_install(true, &release)
                    {
                        self.state.update =
                            youtfast_desktop::updater::UpdateState::Installing(release.clone());
                        self.backend.send(Command::InstallUpdate {
                            release: Box::new(release),
                            auto: true,
                        });
                    } else if matches!(
                        self.state.update,
                        youtfast_desktop::updater::UpdateState::Idle
                    ) {
                        self.state.update = youtfast_desktop::updater::UpdateState::Checking;
                        self.backend
                            .send(Command::CheckForUpdates { manual: false });
                    }
                }
            }
            Action::ToggleFullChangelog => {
                self.state.full_changelog_open = !self.state.full_changelog_open;
            }
            Action::HideVideo(id) => {
                if self.state.library.hide_video(id) {
                    self.state.selection.clear();
                    self.save_feed_filters();
                }
            }
            Action::ClearHiddenVideos => {
                if self.state.library.clear_hidden_videos() {
                    self.state.selection.clear();
                    self.save_feed_filters();
                }
            }
            Action::BlockChannel(channel) => {
                if self.state.library.block_channel(channel) {
                    self.state.selection.clear();
                    self.save_feed_filters();
                }
            }
            Action::UnblockChannel(id) => {
                if self.state.library.unblock_channel(&id) {
                    self.state.selection.clear();
                    self.save_feed_filters();
                }
            }
            Action::SetHideWatched(hide) => {
                if self.state.settings.hide_watched != hide {
                    self.state.settings.hide_watched = hide;
                    self.state.selection.clear();
                    self.save_settings();
                }
            }
            Action::SetDeviceSyncEnabled(enabled) => self.set_device_sync_enabled(enabled),
            Action::SetDeviceSyncPeer(peer) => self.set_device_sync_peer(peer),
            Action::SetDeviceSyncKey(key) => self.set_device_sync_key(key),
            Action::GenerateDeviceSyncKey => self.generate_device_sync_key(),
            Action::CopySyncKey => {
                let key = self.state.settings.device_sync.pairing_key.trim();
                if !key.is_empty() {
                    ctx.copy_text(key.to_owned());
                    self.state.notice = Some("Pairing key copied".to_owned());
                }
            }
            Action::CopySyncAddress(addr) => {
                ctx.copy_text(addr);
                self.state.notice = Some("Address copied".to_owned());
            }
            Action::SetDeviceSyncPort(port) => self.set_device_sync_port(port),
            Action::SetDeviceSyncEvery(minutes) => self.set_device_sync_every(minutes),
            Action::SyncDevicesNow => self.sync_devices_now(true),
            Action::ToggleSelectionMode => {
                if self.state.supports_selection_view() {
                    self.state.selection.toggle_mode(self.state.view);
                }
            }
            Action::ExitSelectionMode => self.state.selection.clear(),
            Action::ClearSelection => self.state.selection.clear_items(),
            Action::SelectVideo { id, index, range } => {
                self.state.select_video(&id, index, range);
            }
            Action::SelectAllVideos => self.state.select_all_videos(),
            Action::EnqueueSelected => self.enqueue_selected(),
            Action::AddSelectedToWatchLater => self.add_selected_to_watch_later(),
            Action::DownloadSelected => self.download_selected(),
            Action::Download { video, quality } => self.download_single(video, quality),
            Action::DownloadAll { videos, quality } => self.request_download_all(videos, quality),
            Action::ConfirmDownloadAll => self.confirm_download_all(),
            Action::CancelDownloadAll => self.state.pending_download_all = None,
            Action::PauseDownload(id) => self.pause_download(id),
            Action::ResumeDownload(id) => self.resume_download(id),
            Action::CancelDownload(id) => self.cancel_download(id),
            Action::RetryDownload(id) => self.retry_download(id),
            Action::RemoveDownload { id, delete_file } => self.remove_download(id, delete_file),
            Action::MoveDownload { id, to } => self.move_download(id, to),
            Action::PauseAllDownloads => self.pause_all_downloads(),
            Action::ResumeAllDownloads => self.resume_all_downloads(),
            Action::ClearFinishedDownloads => self.state.request_clear_finished_downloads(),
            Action::ConfirmClearFinishedDownloads => self.clear_finished_downloads(),
            Action::CancelClearFinishedDownloads => self.state.dismiss_clear_finished_downloads(),
            Action::PlayDownload(id) => self.play_download(&id),
            Action::ShowDownloadInFolder(id) => self.show_download_in_folder(&id),
            Action::OpenDownloadsFolder => self.open_downloads_folder(),
            Action::RetryDownloadsNow => self
                .backend
                .send(Command::DownloadControl(DownloadControl::RetryNow)),
            Action::VisitDownloads => self.visit_downloads(ctx),
            Action::SetDownloadsEnabled(enabled) => self.set_downloads_enabled(enabled),
            Action::AcceptDownloadsNotice => self.accept_downloads_notice(),
            Action::CancelDownloadsNotice => self.state.downloads_notice_open = false,
            Action::PickDownloadFolder => self.pick_download_folder(),
            Action::SetDownloadQuality(quality) => self.set_download_quality(quality),
            Action::SetDownloadParallel(count) => self.set_download_parallel(count),
            Action::SetDownloadNotify(notify) => self.set_download_notify(notify),
            Action::SetDownloadSubtitles(save) => self.set_download_subtitles(save),
            Action::SetDownloadSpeedLimit(limit) => self.set_download_speed_limit(limit),
        }
        self.state.dismiss_clear_finished_after_navigation();
    }

    fn on_update_checked(
        &mut self,
        result: Result<Option<Box<youtfast_desktop::updater::ReleaseInfo>>, String>,
        manual: bool,
    ) {
        use youtfast_desktop::updater::{UpdateState, should_auto_install};
        match result {
            Ok(Some(release)) => {
                let release = *release;
                if should_auto_install(self.state.settings.auto_update, &release) {
                    self.state.update = UpdateState::Installing(release.clone());
                    self.backend.send(Command::InstallUpdate {
                        release: Box::new(release),
                        auto: true,
                    });
                } else {
                    let already_notified = self.state.settings.last_notified_version.as_deref()
                        == Some(release.version.as_str());
                    if self.state.settings.update_notifications && (!already_notified || manual) {
                        self.state.settings.last_notified_version = Some(release.version.clone());
                        self.save_settings();
                        self.backend.send(Command::NotifyUpdate {
                            version: release.version.clone(),
                            kind: release.kind,
                            auto_installed: false,
                            language: self.state.settings.language,
                        });
                    }
                    self.state.notice = Some(if release.kind.is_major() {
                        "A new major version of YouTFast is available.".to_owned()
                    } else {
                        "A new version of YouTFast is available.".to_owned()
                    });
                    self.state.update = UpdateState::Available(release);
                }
            }
            Ok(None) => {
                self.state.update = UpdateState::UpToDate;
                if manual {
                    self.state.notice = Some("YouTFast is up to date.".to_owned());
                }
            }
            Err(error) => {
                self.state.update = UpdateState::Failed(error.clone());
                if manual {
                    self.state.notice = Some(error);
                }
            }
        }
    }

    fn on_update_installed(
        &mut self,
        release: youtfast_desktop::updater::ReleaseInfo,
        auto: bool,
        result: Result<youtfast_desktop::updater::InstallOutcome, String>,
    ) {
        use youtfast_desktop::updater::{InstallOutcome, UpdateState};
        match result {
            Ok(outcome) => {
                let pending_apply_on_exit = match outcome {
                    InstallOutcome::Applied => false,
                    InstallOutcome::StagedForExit(pending) => {
                        self.pending_update = Some(*pending);
                        true
                    }
                };
                self.state.settings.last_updated_version = Some(release.version.clone());
                self.state.settings.last_updated_changelog = Some(release.changelog.clone());
                self.state.full_changelog_open = true;
                self.save_settings();
                if auto && self.state.settings.update_notifications {
                    self.backend.send(Command::NotifyUpdate {
                        version: release.version.clone(),
                        kind: release.kind,
                        auto_installed: true,
                        language: self.state.settings.language,
                    });
                }
                self.state.notice = Some(if pending_apply_on_exit {
                    "Update ready. Restart YouTFast to finish installing.".to_owned()
                } else {
                    "Update installed. Restart YouTFast to use the new version.".to_owned()
                });
                self.state.update = UpdateState::Installed {
                    version: release.version,
                    kind: release.kind,
                    changelog: release.changelog,
                    auto,
                    pending_apply_on_exit,
                };
            }
            Err(error) => {
                self.state.notice = Some(error.clone());
                self.state.update = UpdateState::Failed(error);
            }
        }
    }

    fn save_library(&mut self) {
        self.library_revision.set(self.library_revision.get() + 1);
        self.backend
            .send(Command::SaveLibrary(Box::new(self.state.library.clone())));
        if self.state.settings.device_sync.enabled {
            self.sync_dirty_since = Some(Instant::now());
            self.backend
                .context()
                .request_repaint_after(device_sync::SYNC_DEBOUNCE);
        }
    }

    fn save_settings(&self) {
        self.backend
            .send(Command::SaveSettings(Box::new(self.state.settings.clone())));
    }
}

impl eframe::App for App {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.state.palette.window.to_normalized_gamma_f32()
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.fonts.as_ref().is_some_and(|fonts| fonts.poll(ctx)) {
            self.fonts = None;
        }
        self.state.interface_font_missing = theme::face_missing();
        // Listed once by the font thread, after the faces themselves.
        if self.state.font_families.is_empty() {
            let families = theme::installed_families();
            if !families.is_empty() {
                self.state.font_families = families.to_vec();
            }
        }
        // A pending EOF may schedule autoplay; closing PiP must cancel it
        // before the playback tick can start another video.
        self.poll();
        self.tick_for_you_refresh(ctx);
        for action in self.state.pip_bridge.take_actions() {
            self.apply(ctx, action);
        }
        if self.state.pip_open && self.sync_pip_bridge(ctx) {
            ctx.request_repaint_of(player::pip_viewport_id());
        }
        self.poll_cast(ctx);
        images::sweep(ctx, self.backend.memory_pressure());
        for (url, manual) in images::drain_expired() {
            self.refresh_comment_image(url, manual);
        }
        self.drain_thumbnails();
        self.drain_dearrow();
        // What later launches sent to the running copy.
        let remote: Vec<instance::Remote> = std::mem::take(
            &mut *self
                .remote
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        for remote in remote {
            match remote {
                instance::Remote::Show => focus(ctx),
                instance::Remote::Open(text) => {
                    focus(ctx);
                    self.apply(ctx, Action::Search(text));
                }
                instance::Remote::ReloadThemes => self.load_themes(),
            }
        }
        // What the desktop's media controls asked for, and what they show.
        for effect in self.media.commands(&self.state) {
            match effect {
                now_playing::Effect::Action(action) => self.apply(ctx, *action),
                now_playing::Effect::Raise => focus(ctx),
                now_playing::Effect::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
        }
        self.media
            .update(&self.state, self.player.as_ref().map(Mpv::status));
        // The keyboard cursor restarts at the top of a changed list.
        let key = (self.state.view, navigation::cursor_key(&self.state));
        if key != self.cursor_key {
            self.state.reset_cursor();
            self.state.selection.clear();
            self.cursor_key = key;
        } else if self
            .state
            .selection
            .view
            .is_some_and(|view| view != self.state.view)
        {
            self.state.selection.clear();
        }
        self.playback_tick(ctx);
        self.prefetch_playlist();
        self.suggest_tick(ctx);
        self.device_sync_tick();
        // The volume, once it has stayed still for a moment.
        if self
            .volume_changed
            .is_some_and(|changed| changed.elapsed() >= VOLUME_SAVE_AFTER)
        {
            self.volume_changed = None;
            self.save_settings();
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.update_theme(ui.ctx());
        if self.pending_local_playback.is_some()
            && !self.state.audio_only
            && let Some(surface) = &self.surface
        {
            surface.prepare_renderer(ui);
        }
        if self.state.pip_open {
            self.sync_pip_bridge(ui.ctx());
        }
        let mut actions = Vec::new();
        self.state.can_go_back = !self.back.is_empty();
        self.state.can_go_forward = !self.forward.is_empty();
        let status = self.player.as_ref().map(Mpv::status);
        (self.views)(
            ui,
            &mut self.state,
            status,
            self.surface.as_ref(),
            &mut actions,
        );
        if let Some(surface) = &self.surface {
            if self.state.audio_only || self.state.player_error.is_some() {
                surface.discard_picture(ui);
            } else if self.state.watching.is_none() {
                surface.release_if_idle(ui);
            }
        }
        for (kind, slot) in self.warm_pool.slots_mut() {
            match kind {
                SlotKind::Idle => slot.release_if_idle(ui),
                SlotKind::Warm(_) => slot.release_target(ui),
            }
        }
        self.theme_transition.paint(ui.ctx());
        let ctx = ui.ctx().clone();
        for action in actions {
            self.apply(&ctx, action);
        }
    }

    fn on_exit(&mut self, gl: Option<&glow::Context>) {
        // Finish cancelling any pending TV helper before the process can exit.
        self.cast_worker.take();
        // The position of the video playing, written here and now: the
        // backend may not get to a queued save before the process ends.
        if let (Some(video), Some(player)) = (&self.state.watching, &self.player)
            && !video.live
        {
            let status = player.status();
            self.state
                .library
                .set_position(&video.id, status.position, status.duration);
        }
        // A volume changed in the last second is not saved yet.
        self.backend
            .save_final(&self.state.library, &self.state.settings, &self.dirs);
        self.backend
            .save_downloads_final(&self.state.downloads, &self.dirs);
        // The renderer goes first, with the GL context current, and mpv
        // after it, as libmpv requires.
        if let (Some(surface), Some(gl)) = (self.surface.take(), gl) {
            surface.destroy(gl);
        }
        self.player = None;
        let warm_pool = std::mem::replace(&mut self.warm_pool, WarmPool::new(0));
        for slot in warm_pool.into_slots() {
            slot.destroy(gl);
        }
        if !self.update_dispatched {
            self.update_dispatched = true;
            if let Some(pending) = self.pending_update.take() {
                pending.spawn_on_exit(self.relaunch_after_exit);
            } else if self.relaunch_after_exit {
                youtfast_desktop::updater::spawn_relaunch_after_exit();
            }
        }
    }
}

/// Brings the window up, as a second launch or a desktop click asks.
fn focus(ctx: &egui::Context) {
    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
}

/// The display mpv needs to share hardware-decoded frames with OpenGL.
fn native_display(cc: &eframe::CreationContext<'_>) -> NativeDisplay {
    match cc.display_handle().map(|handle| handle.as_raw()) {
        Ok(RawDisplayHandle::Wayland(handle)) => NativeDisplay::Wayland(handle.display.as_ptr()),
        Ok(RawDisplayHandle::Xlib(handle)) => {
            handle.display.map_or(NativeDisplay::None, |display| {
                NativeDisplay::X11(display.as_ptr())
            })
        }
        _ => NativeDisplay::None,
    }
}

mod accounts;
mod action;
pub mod cast;
pub mod dearrow;
mod device_sync;
mod downloads;
mod history_sync;
pub mod images;
mod loading;
mod navigation;
mod notifications;
pub mod now_playing;
pub mod player;
mod selection;
mod themes;
mod video_actions;
mod watch;
#[cfg(test)]
mod watch_bench;

#[cfg(test)]
mod test_support {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(super) struct Fixture(PathBuf);

    impl Fixture {
        pub(super) fn new() -> Self {
            static NEXT: AtomicUsize = AtomicUsize::new(0);
            let root = Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../target")
                .join(format!(
                    "app-removal-{}-{}",
                    std::process::id(),
                    NEXT.fetch_add(1, Ordering::Relaxed),
                ));
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }

        pub(super) fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}
