//! The watch page: the video playing, its details and its comments.

use std::path::PathBuf;

use super::*;
use youtfast_logic::warm_pool::AcquireResult;
use youtfast_storage::settings::PlaybackBuffer;
use youtfast_youtube::backoff::{RequestIntent, RequestPermit};

const PLAYBACK_PROBE_TIMEOUT: Duration = Duration::from_secs(45);
/// Number of inactive warm player slots held alongside the active player
/// (`K = 1 + MAX_WARM_SLOTS = 3` total).
pub(super) const MAX_WARM_SLOTS: usize = 2;
/// How long an untouched warm tab stays loaded before hibernating to COLD.
const WARM_IDLE_TTL_SECS: u64 = 300;
/// Shrunk demuxer budget applied while a player slot is paused in the warm pool.
pub(super) const WARM_BUFFER_AHEAD: &str = "8MiB";
pub(super) const WARM_BUFFER_BACK: &str = "2MiB";

/// How often the stream's bitrate is sampled for the buffer limits.
const BUFFER_SAMPLE_EVERY: Duration = Duration::from_secs(10);
/// After a stall, which a seek past the buffer can cause too, the selected
/// limits stay until playback goes this long without buffering again.
const STALL_COOLDOWN: Duration = Duration::from_secs(60);

#[derive(Default)]
pub(super) struct BufferPolicy {
    source: Option<(mpv::LoadId, PlaybackBuffer)>,
    sampled: Option<Instant>,
    limits: Option<(u32, u32)>,
    /// The latest buffering since a stall dropped the adapted limits.
    stalled_at: Option<Instant>,
}

/// What [`BufferPolicy`] does with the demuxer limits on one frame.
#[derive(Debug, PartialEq, Eq)]
enum BufferStep {
    Keep,
    /// Playback stalled under adapted limits: put the selected ones back.
    Restore,
    /// Measure the stream again and size the limits to it.
    Sample,
}

fn stream_limits(mode: PlaybackBuffer, height: i64, bits_per_sec: Option<f64>) -> (u32, u32) {
    let (floor, back) = match height {
        ..=360 => (6, 2),
        361..=480 => (10, 4),
        481..=720 => (20, 6),
        721..=1080 => (32, 8),
        1081..=1440 => (64, 16),
        _ => (120, 24),
    };
    let (ahead_cap, back_cap) = match mode {
        PlaybackBuffer::Standard => (150, 50),
        PlaybackBuffer::Compact => (50, 20),
    };
    // Allow 25% headroom over the measured bitrate for variable-rate streams.
    let estimate = (bits_per_sec.unwrap_or_default() * f64::from(mode.cache_window().0) * 1.25
        / 8_388_608.)
        .ceil() as u32;
    (
        estimate.clamp(floor.min(ahead_cap), ahead_cap),
        back.min(back_cap),
    )
}

impl BufferPolicy {
    fn update(&mut self, player: &Mpv, mode: PlaybackBuffer, now: Instant) {
        let source = Some((player.load_id(), mode));
        if self.source != source {
            *self = Self {
                source,
                ..Default::default()
            };
            apply_playback_buffer(player, mode);
        }
        let status = player.status();
        if !player.has_loaded_file() || status.video_height <= 0 {
            return;
        }
        match self.step(status.buffering, now) {
            BufferStep::Keep => {}
            BufferStep::Restore => apply_playback_buffer(player, mode),
            BufferStep::Sample => {
                let (ahead, back) =
                    stream_limits(mode, status.video_height, player.stream_bitrate());
                if self.limits != Some((ahead, back))
                    && player
                        .set_buffer_limits(&format!("{ahead}MiB"), &format!("{back}MiB"))
                        .is_ok()
                {
                    self.limits = Some((ahead, back));
                }
            }
        }
    }

    fn step(&mut self, buffering: bool, now: Instant) -> BufferStep {
        if buffering {
            if self.limits.take().is_some() {
                self.stalled_at = Some(now);
                return BufferStep::Restore;
            }
            // Opening buffers too; only a stall that dropped limits waits.
            if self.stalled_at.is_some() {
                self.stalled_at = Some(now);
            }
            return BufferStep::Keep;
        }
        let within = |at: Option<Instant>, span| at.is_some_and(|at| now.duration_since(at) < span);
        if within(self.stalled_at, STALL_COOLDOWN) || within(self.sampled, BUFFER_SAMPLE_EVERY) {
            return BufferStep::Keep;
        }
        self.stalled_at = None;
        self.sampled = Some(now);
        BufferStep::Sample
    }
}

pub(super) struct LocalPlayback {
    path: PathBuf,
    subtitles: Vec<String>,
    start: Option<f64>,
    paused: bool,
}

/// Inactive `(Mpv, VideoSurface)` pair owned by [`App::warm_pool`].
pub(super) struct WarmSlot {
    player: Mpv,
    surface: Option<VideoSurface>,
    playing_local: bool,
}

impl WarmSlot {
    /// Stops playback and marks the surface for idle GL/texture cleanup.
    pub(super) fn stop(&mut self) {
        if let Some(surface) = &self.surface {
            surface.set_viewport(None);
            surface.forget();
        }
        if let Err(error) = self.player.set_background(true) {
            log::warn!("mpv: {error}");
        }
        if let Err(error) = self.player.stop() {
            log::warn!("mpv: {error}");
        }
    }

    /// Runs idle FBO and `vo_libmpv` texture teardown on the GL thread when stopped.
    pub(super) fn release_if_idle(&self, ui: &egui::Ui) {
        if let Some(surface) = &self.surface {
            surface.release_if_idle(ui);
        }
    }

    /// Releases only the offscreen RGBA8 target while the paused player waits
    /// in the warm pool, keeping `RenderContext` ready for instant promotion.
    pub(super) fn release_target(&self, ui: &egui::Ui) {
        if let Some(surface) = &self.surface {
            surface.release_target(ui);
        }
    }

    /// Destroys the OpenGL render context before dropping `Mpv` during `on_exit`.
    pub(super) fn destroy(mut self, gl: Option<&glow::Context>) {
        if let (Some(surface), Some(gl)) = (self.surface.take(), gl) {
            surface.destroy(gl);
        }
        drop(self.player);
    }
}

pub(super) fn apply_playback_buffer(
    player: &Mpv,
    buffer: youtfast_storage::settings::PlaybackBuffer,
) {
    let (ahead, back) = buffer.limits();
    if let Err(error) = player.set_buffer_limits(ahead, back) {
        log::warn!("could not apply playback buffer limits: {error}");
    }
    let (cache_secs, hysteresis_secs) = buffer.cache_window();
    if let Err(error) = player.set_cache_window(cache_secs, hysteresis_secs) {
        log::warn!("could not apply playback cache window: {error}");
    }
}

fn prepare_slot_for_warm(player: &mut Mpv, surface: Option<&VideoSurface>) {
    if let Some(surface) = surface {
        surface.set_viewport(None);
    }
    if let Err(error) = player.set_background(true) {
        log::warn!("mpv: {error}");
    }
    if let Err(error) = player.set_paused(true) {
        log::warn!("mpv: {error}");
    }
    if let Err(error) = player.set_buffer_limits(WARM_BUFFER_AHEAD, WARM_BUFFER_BACK) {
        log::warn!("mpv: {error}");
    }
}

pub(super) struct PlaybackRequest {
    load: mpv::LoadId,
    permit: RequestPermit,
    deadline: Option<Instant>,
    enable_captions: bool,
}

/// Parameters kept while a cached direct stream load is opening so a stale or
/// refused stream URL can fall back once to fresh yt-dlp extraction.
pub(super) struct DirectFallback {
    load: mpv::LoadId,
    start: Option<f64>,
    paused: bool,
}

impl DirectFallback {
    fn retry(
        self,
        player: &mut Mpv,
        url: &str,
        request: &mut PlaybackRequest,
    ) -> Result<(), mpv::Error> {
        player.load_with_browser_session(url, self.start, false)?;
        if self.paused
            && let Err(error) = player.set_paused(true)
        {
            log::warn!("mpv: {error}");
        }
        // It's the same admitted play attempt. Keep its permit and deadline.
        request.load = player.load_id();
        Ok(())
    }
}

impl PlaybackRequest {
    pub(super) fn new(
        load: mpv::LoadId,
        permit: RequestPermit,
        now: Instant,
        ctx: &egui::Context,
    ) -> Self {
        let deadline = permit.is_probe().then(|| {
            ctx.request_repaint_after(PLAYBACK_PROBE_TIMEOUT);
            now + PLAYBACK_PROBE_TIMEOUT
        });
        Self {
            load,
            permit,
            deadline,
            enable_captions: false,
        }
    }

    fn cancel_if_expired(request: &mut Option<Self>, player: &mut Mpv, now: Instant) -> bool {
        let expired = request.as_ref().is_some_and(|request| {
            request.load == player.load_id()
                && request.deadline.is_some_and(|deadline| deadline <= now)
        });
        if expired {
            if let Err(error) = player.stop() {
                log::warn!("mpv: {error}");
            }
            *request = None;
        }
        expired
    }

    fn loaded(&mut self, load: mpv::LoadId) {
        if self.load == load {
            self.permit.mark_success();
            self.deadline = None;
        }
    }
    fn failed(self, failure: mpv::Failure) -> RequestIntent {
        let intent = self.permit.intent();
        if playback_was_limited(failure) {
            self.permit.limited(None);
        } else if failure == mpv::Failure::AgeRestricted {
            self.permit.success();
        }
        intent
    }
}

pub(super) fn take_bot_check_retry(
    bot_checked: &mut HashSet<String>,
    video: &str,
    permit: &RequestPermit,
    player: &Mpv,
) -> bool {
    permit.is_probe() && player.has_browser_session() && bot_checked.remove(video)
}

/// How a video open was triggered: from a listing/link or by selecting a tab.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenOrigin {
    List,
    Tab,
}

/// Which watch-page panes were restored from a stashed tab snapshot.
#[derive(Default)]
struct RestoredWatch {
    details: bool,
    comments: bool,
    segments: bool,
}

impl State {
    /// Only a user mute follows playback to another slot.
    fn carried_mute(&self, muted: bool) -> bool {
        muted && self.sponsor_muted.is_none()
    }

    /// Hands over what the playing video plays from, leaving nothing.
    fn take_playing_context(&mut self) -> PlayingContext {
        PlayingContext {
            up_next: std::mem::take(&mut self.up_next),
            playlist: self.playing_playlist.take(),
            more: self.playing_more.take(),
        }
    }

    fn give_playing_context(&mut self, context: PlayingContext) {
        self.up_next = context.up_next;
        self.playing_playlist = context.playlist;
        self.playing_more = context.more;
        self.playing_more_state = Fetch::Idle;
        self.playing_waiting = None;
    }

    /// Captures the watch page's UI state into a bounded snapshot for an
    /// inactive tab, leaving the active watch fields empty.
    fn take_watch_snapshot(&mut self) -> WatchSnapshot {
        let details = match std::mem::take(&mut self.details) {
            Fetch::Ready(details) => Some(details),
            _ => None,
        };
        let mut comments = match std::mem::take(&mut self.comments) {
            Fetch::Ready(rows) => Some(rows),
            _ => None,
        };
        let mut comments_next = self.comments_next.take();
        if let Some(rows) = &mut comments
            && rows.len() > TAB_STASH_COMMENTS_MAX
        {
            rows.truncate(TAB_STASH_COMMENTS_MAX);
            comments_next = None;
        }
        let mut comment_pages = std::mem::take(&mut self.comment_pages);
        let mut replies = std::mem::take(&mut self.replies);
        let mut comments_open = std::mem::take(&mut self.comments_open);
        if let Some(rows) = &comments {
            let kept: HashSet<&str> = rows.iter().map(|row| row.id.as_str()).collect();
            comment_pages.retain(|id, _| kept.contains(id.as_str()));
            replies
                .retain(|id, fetch| kept.contains(id.as_str()) && !matches!(fetch, Fetch::Loading));
            comments_open.retain(|id| kept.contains(id.as_str()));
        } else {
            comment_pages.clear();
            replies.clear();
            comments_open.clear();
        }
        WatchSnapshot {
            details,
            comments,
            comments_next,
            comments_visitor_data: self.comments_visitor_data.take(),
            comment_pages,
            replies,
            description_open: std::mem::take(&mut self.description_open),
            comments_open,
            segments: std::mem::take(&mut self.segments),
            skipped: std::mem::take(&mut self.skipped),
            segments_loaded: std::mem::take(&mut self.segments_loaded),
            resolutions: std::mem::take(&mut self.resolutions),
            scroll_offset: self.watch_scroll_offset,
        }
    }

    /// Restores a previously stashed watch-page snapshot onto `State`.
    fn restore_watch_snapshot(&mut self, watch: WatchSnapshot) -> RestoredWatch {
        let mut restored = RestoredWatch::default();
        if let Some(details) = watch.details {
            self.details = Fetch::Ready(details);
            restored.details = true;
        }
        if let Some(comments) = watch.comments {
            self.comments = Fetch::Ready(comments);
            self.comments_next = watch.comments_next;
            self.comments_visitor_data = watch.comments_visitor_data;
            self.comment_pages = watch.comment_pages;
            self.replies = watch.replies;
            self.comments_open = watch.comments_open;
            restored.comments = true;
        }
        self.description_open = watch.description_open;
        if self.settings.sponsorblock && watch.segments_loaded {
            self.segments = watch.segments;
            self.skipped = watch.skipped;
            self.segments_loaded = true;
            restored.segments = true;
        }
        self.resolutions = watch.resolutions;
        self.watch_scroll_to_video = false;
        self.watch_restore_scroll = Some(watch.scroll_offset);
        restored
    }

    /// Nothing plays any more: what came with the last video goes too, so
    /// the desktop's media keys cannot start a video from its list.
    fn forget_playback(&mut self) {
        self.watching = None;
        self.give_playing_context(PlayingContext::default());
        self.autoplay = None;
        self.segments.clear();
        self.segments_loaded = false;
        self.skipped.clear();
        self.sponsor_muted = None;
        self.resolutions.clear();
        self.player_error = None;
        self.seek_preview = None;
        self.playing_local = false;
        self.offline_details = false;
    }

    /// Opening a video from the list on screen makes that list the one
    /// playing: its rows play next, and a playlist keeps its continuation.
    fn play_from_list(&mut self, video: &Video) {
        self.playing_playlist = match &self.page {
            Some(Page::Playlist { id, .. }) if self.view == View::Playlist => Some(id.clone()),
            _ => None,
        };
        self.playing_more = if self.playing_playlist.is_some() {
            self.page_more.clone()
        } else {
            None
        };
        self.playing_more_state = Fetch::Idle;
        self.up_next = visible_videos(self, video);
    }

    /// Leaves what belonged to the video watched before `id`.
    fn start_watching(&mut self, id: &str) {
        // What plays now leaves the queue.
        self.queue.retain(|queued| queued.id != id);
        self.autoplay = None;
        self.playback_loop = false;
        self.mini_closed = false;
        self.watch_scroll_to_video = true;
        self.watch_restore_scroll = None;
        self.player_menu = crate::PlayerMenu::Closed;
        self.segments.clear();
        self.segments_loaded = false;
        self.skipped.clear();
    }

    /// A failed details request: a downloaded video's saved details stand
    /// in for it, else the failure shows.
    fn details_failed(&mut self, error: String) {
        if let Some(offline) = self
            .watching
            .as_ref()
            .and_then(|video| self.offline_details_for(&video.id))
        {
            if self.details.ready().is_none() {
                self.details = Fetch::Ready(offline);
            }
            self.offline_details = true;
        } else {
            self.offline_details = false;
            self.details = Fetch::Failed(error);
        }
    }

    /// Takes in a comments or replies page that `token` asked for,
    /// remembering that page for the attachments it holds. Returns whether
    /// it was a page of the video's own comments that arrived.
    fn accept_comments(
        &mut self,
        key: CommentsKey,
        token: String,
        result: Result<(Vec<CommentRow>, Option<String>), String>,
    ) -> bool {
        if !matches!(key, CommentsKey::ImageRefresh { .. })
            && let Ok((rows, _)) = &result
        {
            for row in rows.iter().filter(|row| row.image.is_some()) {
                self.comment_pages.insert(row.id.clone(), token.clone());
            }
        }
        let top = key == CommentsKey::Top && result.is_ok();
        self.fill_comments(key, result);
        top
    }

    /// The comment whose attachment is `old_url`, and the page to ask again
    /// for a fresh one, when it may still be renewed.
    fn comment_image_request(&mut self, old_url: &str, manual: bool) -> Option<(String, String)> {
        let comment = self
            .comments
            .ready()
            .into_iter()
            .flatten()
            .chain(
                self.replies
                    .values()
                    .filter_map(|rows| rows.ready())
                    .flatten(),
            )
            .find(|row| row.image.as_deref() == Some(old_url))
            .map(|row| row.id.clone())?;
        if !self.renew_comment_image(&comment, manual) {
            return None;
        }
        let token = self.comment_pages.get(&comment)?.clone();
        Some((comment, token))
    }

    /// The token of the next comments page, marking it on its way. The
    /// token is taken, so a second click asks for the same page again only
    /// after a retry; `kept` holds it for that retry.
    fn next_comments_page(&mut self, kept: &mut Option<String>) -> Option<String> {
        if matches!(self.comments_more, Fetch::Loading) {
            return None;
        }
        let token = self.comments_next.take().or_else(|| kept.clone())?;
        *kept = Some(token.clone());
        self.comments_more = Fetch::Loading;
        Some(token)
    }

    /// Opens a comment's replies or closes them. Returns the token to ask
    /// for them with; without one, the replies show as failed.
    fn toggle_replies(&mut self, id: &str) -> Option<String> {
        if self.replies.remove(id).is_some() {
            return None;
        }
        let token = self
            .comments
            .ready()
            .and_then(|comments| comments.iter().find(|row| row.id == id))
            .and_then(|row| row.replies_token.clone());
        let fetch = if token.is_some() {
            Fetch::Loading
        } else {
            Fetch::Failed("the replies' token is missing".to_owned())
        };
        self.replies.insert(id.to_owned(), fetch);
        token
    }

    fn renew_comment_image(&mut self, comment: &str, manual: bool) -> bool {
        // Bound the entire renewal chain, even if each refused request produces
        // a different signed URL. A deliberate retry starts one new attempt.
        let first = self.comment_image_refreshes.insert(comment.to_owned());
        manual || first
    }
    fn fill_comments(
        &mut self,
        key: CommentsKey,
        result: Result<(Vec<CommentRow>, Option<String>), String>,
    ) {
        match (key, result) {
            (CommentsKey::Top, Ok((rows, next))) => {
                let mut comments = match std::mem::take(&mut self.comments) {
                    Fetch::Ready(comments) => comments,
                    _ => Vec::new(),
                };
                let mut known: HashSet<String> =
                    comments.iter().map(|row| row.id.clone()).collect();
                comments.extend(rows.into_iter().filter(|row| known.insert(row.id.clone())));
                self.comments = Fetch::Ready(comments);
                self.comments_next = next;
                self.comments_more = Fetch::Idle;
            }
            (CommentsKey::Top, Err(error)) if matches!(self.comments_more, Fetch::Loading) => {
                self.comments_more = Fetch::Failed(error);
            }
            (CommentsKey::Top, Err(error)) => self.comments = Fetch::Failed(error),
            (CommentsKey::Replies(id), Ok((rows, _))) => {
                self.replies.insert(id, Fetch::Ready(rows));
            }
            (CommentsKey::Replies(id), Err(error)) => {
                self.replies.insert(id, Fetch::Failed(error));
            }
            (CommentsKey::ImageRefresh { comment, old_url }, result) => {
                let fresh = result
                    .ok()
                    .and_then(|(rows, _)| rows.into_iter().find(|row| row.id == comment))
                    .and_then(|row| row.image);
                let Some(fresh) = fresh.filter(|url| url != &old_url) else {
                    log::warn!("image: source refresh failed");
                    return;
                };
                let replace = |rows: &mut Fetch<Vec<CommentRow>>| {
                    if let Fetch::Ready(rows) = rows {
                        for row in rows.iter_mut().filter(|row| {
                            row.id == comment && row.image.as_deref() == Some(&old_url)
                        }) {
                            row.image = Some(fresh.clone());
                        }
                    }
                };
                replace(&mut self.comments);
                for replies in self.replies.values_mut() {
                    replace(replies);
                }
                log::debug!("image: source refreshed");
            }
        }
    }

    /// Fills what a link-opened video lacks from stored history without
    /// overriding fields already supplied by the caller.
    pub(super) fn complete_from_history(&self, video: &mut Video) {
        if let Some(known) = self
            .library
            .history()
            .iter()
            .find(|watched| watched.video.id == video.id)
        {
            video.complete_from(&known.video);
        }
    }

    /// Merges freshly fetched watch-page `Details` into `watching`, open tabs,
    /// and the stored library. An authoritative membership flag replaces any
    /// stale value from history.
    pub(super) fn apply_watching_details(&mut self, details: &Details) -> bool {
        let Some(watching) = self.watching.as_mut() else {
            return false;
        };
        if watching.id != details.id {
            return false;
        }
        let filled = Video {
            id: details.id.clone(),
            title: details.title.clone(),
            channel: Some(details.channel.name.clone()),
            channel_id: Some(details.channel.id.clone()),
            channel_avatar: details.channel.avatar.clone(),
            duration: None,
            views: Some(details.views),
            live: details.live,
            members_only: details.members_only,
            published_at: None,
            published: details.published.clone(),
            short: false,
        };
        watching.complete_from(&filled);
        if let Some(members_only) = details.members_only {
            watching.members_only = Some(members_only);
        }
        let watching = watching.clone();
        self.video_tabs.update(&watching);
        self.library.update_video(&watching);
        true
    }
}

impl App {
    pub(super) fn queue_local_playback(
        &mut self,
        video_id: &str,
        path: PathBuf,
        start: Option<f64>,
        paused: bool,
    ) {
        self.pending_local_playback = Some(LocalPlayback {
            path,
            subtitles: self.state.local_download_subtitles(video_id),
            start,
            paused,
        });
        self.playback_request = None;
        self.active_streams = None;
        self.direct_fallback = None;
        self.state.player_error = None;
        self.state.playing_local = true;
        self.backend.context().request_repaint();
    }

    fn warm_clock_secs(&self) -> u64 {
        self.started_at.elapsed().as_secs()
    }

    /// Drains mpv events on every warm/idle slot and hibernates warm tabs that
    /// have stayed untouched past [`WARM_IDLE_TTL_SECS`].
    fn poll_warm_pool(&mut self) {
        if self.backend.memory_pressure() && self.warm_pool.warm_len() > 0 {
            self.evict_all_warm_slots();
        }
        for (kind, slot) in self.warm_pool.slots_mut() {
            let events = slot.player.poll();
            if matches!(kind, SlotKind::Idle)
                && events.contains(&mpv::Event::Idle)
                && let Some(surface) = &slot.surface
            {
                surface.release_renderer();
            }
        }
        let now_secs = self.warm_clock_secs();
        let mut expired_any = false;
        self.warm_pool
            .expire_idle(now_secs, WARM_IDLE_TTL_SECS, |_id, slot| {
                slot.stop();
                expired_any = true;
            });
        if expired_any {
            self.backend.context().request_repaint();
        }
        if let Some(expiry) = self.warm_pool.next_expiry(WARM_IDLE_TTL_SECS) {
            let wait = expiry.saturating_sub(now_secs).max(1);
            self.backend
                .context()
                .request_repaint_after(Duration::from_secs(wait));
        }
    }

    /// Stops every warm slot and marks it idle so RAM and GPU textures are freed.
    pub(super) fn evict_all_warm_slots(&mut self) {
        self.warm_pool.evict_all(|_id, slot| slot.stop());
    }

    /// Lazily spawns an additional `(Mpv, VideoSurface)` slot up to `K = 3`.
    fn spawn_player_slot(&self) -> Result<(Mpv, Option<VideoSurface>), mpv::Error> {
        let ctx = self.backend.context();
        let player = new_warm_player(ctx, &self.state.settings, self.playback_browser.as_deref())?;
        let surface = self.gl_proc_address.clone().map(|get_proc_address| {
            VideoSurface::new(
                player.handle(),
                get_proc_address,
                self.native_display,
                ctx.clone(),
            )
        });
        Ok((player, surface))
    }

    /// Takes in what mpv has to say.
    pub(super) fn poll_player(&mut self) {
        self.poll_warm_pool();
        let Some(player) = &mut self.player else {
            return;
        };
        if self.pending_local_playback.is_some()
            && !self.state.audio_only
            && self
                .surface
                .as_ref()
                .is_some_and(VideoSurface::renderer_pending)
        {
            return;
        }
        if let Some(local) = self.pending_local_playback.take() {
            self.state.player_error = player
                .load_direct(&mpv::DirectLoad {
                    primary_url: &local.path.to_string_lossy(),
                    audio_url: None,
                    user_agent: None,
                    sub_files: &local.subtitles,
                    start: local.start,
                    paused: local.paused,
                })
                .err()
                .map(|error| error.to_string());
            self.state.playing_local = self.state.player_error.is_none();
        }
        let now = Instant::now();
        if PlaybackRequest::cancel_if_expired(&mut self.playback_request, player, now) {
            self.direct_fallback = None;
            self.playback_deferred = true;
            self.playback_report.cancel();
            self.state.player_error = Some("The request timed out. Retry.".into());
            if let Some(surface) = &self.surface {
                surface.forget();
            }
        } else if let Some(deadline) = self
            .playback_request
            .as_ref()
            .and_then(|request| request.deadline)
        {
            self.backend
                .context()
                .request_repaint_after(deadline.saturating_duration_since(now));
        }
        let elapsed = now.saturating_duration_since(self.playback_tick);
        self.playback_tick = now;
        let events = player.poll();
        if !self.state.playing_local {
            self.buffer_policy
                .update(player, self.state.settings.playback_buffer, now);
        }
        // yt-dlp's answer is there once a video has loaded.
        let json = events.iter().find_map(|event| match event {
            mpv::Event::Loaded(load) => player.take_ytdl_json(*load),
            _ => None,
        });
        for event in events {
            match event {
                mpv::Event::Started => {
                    self.playback_report.started(
                        self.backend.session_epoch(),
                        self.state.signed_in(),
                        self.state.settings.history_sync,
                    );
                }
                mpv::Event::Loaded(load) => {
                    if let Some(request) = &mut self.playback_request {
                        request.loaded(load);
                    }
                    let _ = self
                        .direct_fallback
                        .take_if(|fallback| fallback.load == load);
                    self.state.player_error = None;
                    self.captions_pending = self.state.settings.captions.is_some();
                    if self.playback_request.as_mut().is_some_and(|request| {
                        request.load == load && std::mem::take(&mut request.enable_captions)
                    }) {
                        if let Some(player) = &mut self.player {
                            player.refresh_subtitles();
                        }
                        self.enable_loaded_captions();
                    }
                    if !self.state.audio_only
                        && let Some(surface) = &self.surface
                    {
                        surface.allow_frames();
                    }
                }
                mpv::Event::Failed(load, failure) => {
                    let Some(mut request) = self
                        .playback_request
                        .take_if(|request| request.load == load)
                    else {
                        if self.state.playing_local
                            && self
                                .player
                                .as_ref()
                                .is_some_and(|player| player.load_id() == load)
                        {
                            self.playback_report.cancel();
                            self.state.player_error = Some(failure_message(failure).into());
                        }
                        continue;
                    };
                    if let Some(fallback) = self
                        .direct_fallback
                        .take_if(|fallback| fallback.load == load)
                    {
                        self.active_streams = None;
                        if !playback_was_limited(failure)
                            && let (Some(player), Some(video)) =
                                (&mut self.player, &self.state.watching)
                        {
                            match fallback.retry(player, &video.url(), &mut request) {
                                Ok(()) => {
                                    self.playback_request = Some(request);
                                    log::info!(
                                        "cached stream failed ({failure:?}); falling back to yt-dlp"
                                    );
                                    continue;
                                }
                                Err(error) => log::warn!("mpv: {error}"),
                            }
                        }
                    }
                    let enable_captions = request.enable_captions;
                    let intent = request.failed(failure);
                    if failure == mpv::Failure::BotCheck
                        && let Some(video) = &self.state.watching
                    {
                        self.bot_checked_videos.insert(video.id.clone());
                    }
                    // Bot checks wait for a later explicit probe. An age
                    // restriction already proved YouTube answered this probe.
                    let retried = matches!(
                        failure,
                        mpv::Failure::AgeRestricted | mpv::Failure::Unavailable
                    ) && self.retry_signed_in_playback(intent, enable_captions);
                    if retried {
                        log::info!("refused signed out ({failure:?}); trying signed in");
                    } else {
                        self.playback_report.cancel();
                        self.state.player_error = Some(failure_message(failure).into());
                    }
                }
                mpv::Event::Idle => {
                    if (self.state.watching.is_none() || self.playback_deferred)
                        && let Some(surface) = &self.surface
                    {
                        surface.release_renderer();
                    }
                }
                mpv::Event::Finished => {
                    self.clear_sponsor_mute();
                    if let Some(video) = &self.state.watching {
                        self.state.library.mark_finished(&video.id);
                        self.save_library();
                    }
                    if self
                        .state
                        .cast
                        .allows_local_autoplay(self.local_playback_generation)
                        && (self.state.settings.autoplay || !self.state.queue.is_empty())
                        && !self.await_playlist_page(PlaylistAdvance::Autoplay)
                    {
                        self.start_autoplay();
                    }
                }
            }
        }
        if let Some(player) = &self.player {
            let playing = player.is_playing() && self.state.player_error.is_none();
            if self.playback_report.advance(
                self.backend.session_epoch(),
                self.state.signed_in(),
                self.state.settings.history_sync,
                playing,
                elapsed,
            ) && let Some(video) = &self.state.watching
            {
                self.backend.send(Command::MarkWatched {
                    id: video.id.clone(),
                    session: self.backend.session_epoch(),
                });
            }
        }
        if let Some(json) = json {
            // Kept from before a quality change until there is news.
            let loaded = ytdlp::ytdl_loaded(&json);
            self.state.resolutions = loaded.resolutions;
            let signed_in = self.player.as_ref().is_some_and(Mpv::is_signed_in);
            let same_video = loaded
                .video
                .as_ref()
                .zip(self.state.watching.as_ref())
                .is_some_and(|(details, watching)| details.id == watching.id);
            if let (Some(details), Some(watching)) = (loaded.video, self.state.watching.as_mut())
                && details.id == watching.id
            {
                watching.complete_from(&details);
                // Whether it is live now: a list may still call a finished
                // stream live.
                watching.live = details.live;
                let watching = watching.clone();
                self.state.video_tabs.update(&watching);
                self.state.library.update_video(&watching);
                self.recheck_topic_search_history();
                self.save_library();
                self.sync_started_video_speed();
            }
            if same_video && !signed_in && !self.state.watching_live() {
                self.active_streams = loaded.streams.map(|streams| CachedStreams {
                    streams,
                    quality: self.state.settings.quality,
                    audio_only: self.state.audio_only,
                });
            }
        }
    }

    /// Captures the active video tab's playback, list, and watch-page state
    /// before switching to another tab.
    fn capture_tab_snapshot(&mut self) -> TabSnapshot {
        let playing = self.state.take_playing_context();
        let watch = self.state.take_watch_snapshot();
        let live = self.state.watching_live();
        let playback = match &self.player {
            Some(player) => {
                let status = player.status();
                let position = (!status.idle
                    && !live
                    && status.position.is_finite()
                    && status.position >= 0.0)
                    .then_some(status.position);
                PlaybackSnapshot {
                    position,
                    paused: status.paused,
                    audio_only: self.state.audio_only,
                    manual_speed: self.speed_manual.then_some(status.speed),
                }
            }
            None => PlaybackSnapshot {
                audio_only: self.state.audio_only,
                ..PlaybackSnapshot::default()
            },
        };
        TabSnapshot {
            playing,
            playback,
            watch,
            cached_streams: self.active_streams.take(),
        }
    }

    /// Plays a tab with the list and watch state it had before; the tab left
    /// keeps its own. A tab opened in the background starts fresh.
    pub(super) fn select_video_tab(&mut self, video: Video) {
        self.open_video(video, true, OpenOrigin::Tab);
    }

    /// Closing the playing tab plays its neighbour where the video was shown:
    /// the watch page, or the mini player (left paused if it was closed). The
    /// last tab stops playback, and only the watch page then goes Home.
    pub(super) fn close_video_tab(&mut self, ctx: &egui::Context, id: &str) {
        let playing = self.state.video_tabs.active() == Some(id);
        if playing {
            self.remember_position();
        }
        self.state.video_tabs.close(id);
        self.forget_locations_of(id);
        if !playing {
            if self.warm_pool.evict(id, WarmSlot::stop) {
                ctx.request_repaint();
            }
            return;
        }
        let view = self.state.view;
        if let Some(next) = self.state.video_tabs.selected().cloned() {
            let mini_closed = self.state.mini_closed;
            // As `advance`: the page underneath is not a place to go back to.
            self.state.view = View::Watch;
            self.select_video_tab(next);
            self.state.view = view;
            if view != View::Watch && mini_closed {
                self.close_mini_player();
            }
        } else {
            self.stop_playback(ctx);
            if view == View::Watch {
                self.apply(ctx, Action::Navigate(View::Home));
            }
        }
    }

    fn stop_playback(&mut self, ctx: &egui::Context) {
        self.pending_local_playback = None;
        self.close_pip(ctx, false);
        self.close_mini_player();
        self.clear_sponsor_mute();
        if let Some(surface) = &self.surface {
            surface.forget();
        }
        if let Some(player) = &mut self.player
            && let Err(error) = player.stop()
        {
            log::warn!("mpv: {error}");
        }
        self.evict_all_warm_slots();
        self.playback_request = None;
        self.active_streams = None;
        self.direct_fallback = None;
        self.playback_deferred = false;
        self.playback_report.cancel();
        self.playing_generation += 1;
        self.reset_watch_panes();
        self.state.forget_playback();
        self.set_fullscreen(ctx, false);
        // Ensure one UI pass runs promptly so `VideoSurface::release_if_idle`
        // can delete the offscreen FBO and pump `vo_libmpv` cleanup on the GL thread.
        ctx.request_repaint();
    }

    pub(super) fn open(&mut self, video: Video) {
        self.open_with_intent(video, true);
    }

    pub(super) fn open_with_intent(&mut self, video: Video, allow_probe: bool) {
        self.open_video(video, allow_probe, OpenOrigin::List);
    }

    fn open_video(&mut self, mut video: Video, allow_probe: bool, origin: OpenOrigin) {
        let local_file = (!video.live)
            .then(|| self.state.local_download_file(&video.id))
            .flatten();
        let warm_hit =
            !video.live && self.player.is_some() && self.warm_pool.contains_warm(&video.id);
        let admission = if warm_hit || local_file.is_some() {
            None
        } else {
            self.player
                .as_ref()
                .map(|_| self.backend.begin_playback(allow_probe))
        };
        if !allow_probe && matches!(admission, Some(Err(_))) {
            return;
        }
        self.pending_local_playback = None;
        self.playback_deferred = false;
        self.local_playback_generation += 1;
        log::debug!("opening video");
        self.playback_report = history_sync::PlaybackReport::default();
        self.playback_tick = Instant::now();
        self.buffer_policy = BufferPolicy::default();
        self.remember_position();
        let outgoing_muted = self
            .player
            .as_ref()
            .is_some_and(|p| self.state.carried_mute(p.status().muted));
        self.clear_sponsor_mute();
        let outgoing_live = self.state.watching_live();
        let outgoing_loaded = self.player.as_ref().is_some_and(Mpv::has_loaded_file)
            && self.state.player_error.is_none();
        let keep_outgoing = matches!(origin, OpenOrigin::Tab)
            || self.state.video_tabs.will_keep_active_on_open(&video.id);
        let outgoing_id = if keep_outgoing
            && let Some(playing) = self.state.watching.as_ref().map(|v| v.id.clone())
            && playing != video.id
            && self.state.video_tabs.video(&playing).is_some()
        {
            let snapshot = self.capture_tab_snapshot();
            self.state.video_tabs.stash(&playing, snapshot);
            Some(playing)
        } else {
            None
        };
        let can_demote = outgoing_id.is_some()
            && outgoing_loaded
            && !outgoing_live
            && !self.backend.memory_pressure();
        let now_secs = self.warm_clock_secs();
        let mut promoted_warm = false;
        let mut promoted_local = false;
        if warm_hit {
            if can_demote
                && let Some(playing) = outgoing_id
                && let Some(mut outgoing_player) = self.player.take()
            {
                let outgoing_surface = self.surface.take();
                prepare_slot_for_warm(&mut outgoing_player, outgoing_surface.as_ref());
                let outgoing = WarmSlot {
                    player: outgoing_player,
                    surface: outgoing_surface,
                    playing_local: self.state.playing_local,
                };
                match self
                    .warm_pool
                    .swap_warm(&video.id, playing, outgoing, now_secs)
                {
                    Ok(target) => {
                        self.player = Some(target.player);
                        self.surface = target.surface;
                        promoted_warm = true;
                        promoted_local = target.playing_local;
                    }
                    Err(outgoing) => {
                        self.player = Some(outgoing.player);
                        self.surface = outgoing.surface;
                    }
                }
            } else if let Some(target) = self.warm_pool.take_warm(&video.id) {
                if let Some(old_player) = self.player.take() {
                    let mut old = WarmSlot {
                        player: old_player,
                        surface: self.surface.take(),
                        playing_local: self.state.playing_local,
                    };
                    old.stop();
                    let _ = self.warm_pool.park_idle(old);
                }
                self.player = Some(target.player);
                self.surface = target.surface;
                promoted_warm = true;
                promoted_local = target.playing_local;
            }
        } else if can_demote
            && let Some(playing) = outgoing_id
            && let Some(mut outgoing_player) = self.player.take()
        {
            let outgoing_surface = self.surface.take();
            prepare_slot_for_warm(&mut outgoing_player, outgoing_surface.as_ref());
            let outgoing = WarmSlot {
                player: outgoing_player,
                surface: outgoing_surface,
                playing_local: self.state.playing_local,
            };
            match self
                .warm_pool
                .demote_and_acquire(playing.clone(), outgoing, now_secs)
            {
                Ok(AcquireResult::ReuseIdle(slot))
                | Ok(AcquireResult::EvictedWarm { slot, .. }) => {
                    self.player = Some(slot.player);
                    self.surface = slot.surface;
                }
                Ok(AcquireResult::AllocateNew) => match self.spawn_player_slot() {
                    Ok((new_player, new_surface)) => {
                        self.player = Some(new_player);
                        self.surface = new_surface;
                    }
                    Err(error) => {
                        log::warn!("could not spawn warm mpv slot: {error}");
                        if let Some(restored) = self.warm_pool.take_warm(&playing) {
                            self.player = Some(restored.player);
                            self.surface = restored.surface;
                        }
                    }
                },
                Err(outgoing) => {
                    self.player = Some(outgoing.player);
                    self.surface = outgoing.surface;
                }
            }
        }
        let snapshot = self.state.video_tabs.take_context(&video.id);
        self.active_streams = None;
        self.direct_fallback = None;
        let (playing_context, playback_snapshot, watch_snapshot, cached_streams) = match snapshot {
            Some(snapshot) => (
                Some(snapshot.playing),
                Some(snapshot.playback),
                Some(snapshot.watch),
                snapshot.cached_streams,
            ),
            None => (None, None, None, None),
        };
        match origin {
            OpenOrigin::Tab => {
                if self.state.view != View::Watch {
                    self.push_location();
                }
                // Drops the answers to page requests for the list left.
                self.playing_generation += 1;
                self.state
                    .give_playing_context(playing_context.unwrap_or_default());
            }
            OpenOrigin::List => {
                if self.state.view != View::Watch {
                    self.playing_generation += 1;
                    self.state.play_from_list(&video);
                    self.push_location();
                }
                self.state.playing_waiting = None;
            }
        }
        self.state.start_watching(&video.id);
        let target_audio_only = if promoted_warm {
            self.player.as_ref().is_some_and(Mpv::audio_only)
        } else {
            playback_snapshot.as_ref().is_some_and(|p| p.audio_only)
        };
        if self.state.audio_only != target_audio_only
            || (!promoted_warm
                && self
                    .player
                    .as_ref()
                    .is_some_and(|p| p.audio_only() != target_audio_only))
        {
            self.state.audio_only = target_audio_only;
            if !promoted_warm
                && let Some(player) = &mut self.player
                && let Err(error) = player.set_audio_only(target_audio_only)
            {
                log::warn!("mpv: {error}");
            }
        }
        if let Some(player) = &mut self.player {
            if let Err(error) = player.set_background(false) {
                log::warn!("mpv: {error}");
            }
            if let Err(error) = player.set_pip_open(self.state.pip_open) {
                log::warn!("mpv: {error}");
            }
        }
        self.captions_pending = false;
        // A video opened from a link knows only its id; the history may know
        // more until yt-dlp answers.
        self.state.complete_from_history(&mut video);
        self.state.video_tabs.open(video.clone());
        let start = playback_snapshot
            .as_ref()
            .and_then(|p| p.position)
            .or_else(|| self.state.library.resume_position(&video.id));
        let restore_paused = playback_snapshot.as_ref().is_some_and(|p| p.paused);
        self.state
            .record_watch_for_feed(video.clone(), util::now(), &mut self.generations);
        self.recheck_topic_search_history();
        self.save_library();

        self.state.view = View::Watch;
        self.state.seek_preview = None;
        self.state.resolutions.clear();
        // The watch page's other panes start fresh unless restored from a tab snapshot.
        self.reset_watch_panes();
        self.state.comments_visitor_data = None;
        self.state.comment_pages.clear();
        self.state.comment_image_refreshes.clear();
        self.state.description_open = false;
        self.state.comments_open.clear();
        let restored = watch_snapshot
            .map(|watch| self.state.restore_watch_snapshot(watch))
            .unwrap_or_default();
        if self.state.settings.sponsorblock && !video.live && !restored.segments {
            self.backend.send(Command::LoadSegments(video.id.clone()));
        }
        self.state.request_dearrow(&video.id);
        // A live stream starts at its live edge, not where it was left.
        let start = start.filter(|_| !video.live);
        if !promoted_warm && let Some(surface) = &self.surface {
            surface.forget();
        }
        if self.state.pip_open
            && let Some(surface) = &self.surface
        {
            surface.set_viewport(Some(player::pip_viewport_id()));
        }
        let manual_speed = playback_snapshot
            .as_ref()
            .and_then(|p| p.manual_speed)
            .filter(|_| !video.live);
        let initial_speed = manual_speed.unwrap_or_else(|| self.state.target_speed_for(&video));
        self.speed_manual = manual_speed.is_some();
        self.applied_speed_live = video.live;
        self.speed_channel_applied = !video.live && video.channel_id.is_some();
        let looping = self.state.playback_loop || self.state.loops_short(&video);
        if let Some(player) = &mut self.player {
            apply_playback_buffer(player, self.state.settings.playback_buffer);
            if let Err(error) = player.set_volume(self.state.settings.volume) {
                log::warn!("mpv: {error}");
            }
            if let Err(error) = player.set_muted(outgoing_muted) {
                log::warn!("mpv: {error}");
            }
            if let Err(error) = player.set_max_resolution(self.state.settings.quality.limit()) {
                log::warn!("mpv: {error}");
            }
            if let Err(error) =
                player.set_caption_languages(player::caption_languages(&self.state.settings))
            {
                log::warn!("mpv: {error}");
            }
            if let Err(error) = player.set_looping(looping) {
                log::warn!("mpv: {error}");
            }
            let _ = player.set_caption_style(
                self.state.settings.caption_scale,
                self.state.settings.caption_background,
            );
            if let Err(error) = player.set_speed(initial_speed) {
                log::warn!("mpv: {error}");
            }
            if promoted_warm {
                self.playback_request = None;
                self.state.player_error = None;
                self.active_streams = cached_streams;
                self.state.playing_local = promoted_local;
                if let Err(error) = player.set_paused(restore_paused) {
                    log::warn!("mpv: {error}");
                }
            } else if let Some(local_path) = local_file {
                self.queue_local_playback(&video.id, local_path, start, restore_paused);
            } else {
                self.state.playing_local = false;
                match admission.expect("playback admission requires a player") {
                    Ok(request) => {
                        let signed_in = take_bot_check_retry(
                            &mut self.bot_checked_videos,
                            &video.id,
                            &request,
                            player,
                        );
                        // Skip direct stream reuse when captions are enabled so
                        // yt-dlp still supplies YouTube subtitle tracks to mpv.
                        let direct_streams =
                            (!video.live && !signed_in && self.state.settings.captions.is_none())
                                .then_some(cached_streams)
                                .flatten()
                                .filter(|cached| {
                                    cached.matches(
                                        self.state.settings.quality,
                                        target_audio_only,
                                        util::now(),
                                    )
                                });
                        if let Some(cached) = direct_streams {
                            self.state.player_error = player
                                .load_direct(&mpv::DirectLoad {
                                    primary_url: &cached.streams.primary_url,
                                    audio_url: cached.streams.audio_url.as_deref(),
                                    user_agent: cached.streams.user_agent.as_deref(),
                                    sub_files: &[],
                                    start,
                                    paused: restore_paused,
                                })
                                .err()
                                .map(|error| error.to_string());
                            if self.state.player_error.is_none() {
                                self.active_streams = Some(cached);
                                self.direct_fallback = Some(DirectFallback {
                                    load: player.load_id(),
                                    start,
                                    paused: restore_paused,
                                });
                            }
                        } else {
                            self.state.player_error = player
                                .load_with_browser_session(&video.url(), start, signed_in)
                                .err()
                                .map(|error| error.to_string());
                            if self.state.player_error.is_none()
                                && restore_paused
                                && let Err(error) = player.set_paused(true)
                            {
                                log::warn!("mpv: {error}");
                            }
                        }
                        self.playback_request = self.state.player_error.is_none().then(|| {
                            PlaybackRequest::new(
                                player.load_id(),
                                request,
                                Instant::now(),
                                self.backend.context(),
                            )
                        });
                    }
                    Err(message) => {
                        if let Err(error) = player.stop() {
                            log::warn!("mpv: {error}");
                        }
                        self.playback_request = None;
                        self.playback_deferred = true;
                        self.state.player_error = Some(message.into());
                    }
                }
            }
        }
        let id = video.id.clone();
        self.state.watching = Some(video);
        self.state.save_targets = Fetch::Idle;
        self.state.share_at_time = false;
        self.state.extras = Fetch::Idle;
        self.state.transcript_open = false;
        self.state.transcript_query.clear();
        self.load_rating();
        if restored.details {
            if !restored.comments
                && let Some(details) = self.state.details.ready()
                && let Some(token) = details.comments_token.clone()
            {
                let visitor_data = details.visitor_data.clone();
                self.state.comments = Fetch::Loading;
                self.state.comments_visitor_data = visitor_data.clone();
                self.backend.send(Command::LoadComments {
                    generation: self.details_generation,
                    key: CommentsKey::Top,
                    video_id: id,
                    token,
                    allow_probe: false,
                    visitor_data,
                });
            }
        } else {
            match self.details_cache.get(&id, util::now(), DETAILS_FRESH) {
                Some(details) => self.show_details(details.clone()),
                None => {
                    if let Some(offline) = self.state.offline_details_for(&id) {
                        self.state.details = Fetch::Ready(offline);
                    }
                    self.backend.send(Command::LoadDetails {
                        generation: self.details_generation,
                        id,
                        allow_probe: false,
                    });
                }
            }
        }
    }

    /// Empties the details and comments panes, and drops the answers to
    /// their requests in flight.
    pub(super) fn reset_watch_panes(&mut self) {
        self.state.reset_watch_fetches();
        self.more_comments_token = None;
        self.generation += 1;
        self.details_generation = self.generation;
    }

    /// Asks again for the details of the video being watched.
    pub(super) fn refresh_details(&mut self, video: Video, allow_probe: bool) {
        self.reset_watch_panes();
        self.backend.send(Command::LoadDetails {
            generation: self.details_generation,
            id: video.id,
            allow_probe,
        });
    }

    /// Takes in a video's details, unless another video was opened since.
    pub(super) fn on_details(&mut self, generation: u64, result: Result<Details, String>) {
        if generation != self.details_generation {
            return;
        }
        match result {
            Ok(details) => {
                self.state.offline_details = false;
                self.details_cache
                    .put(details.id.clone(), util::now(), details.clone());
                self.show_details(details);
            }
            Err(error) => self.state.details_failed(error),
        }
    }

    /// Takes in a comments or replies page, unless another video was opened
    /// since.
    pub(super) fn on_comments(
        &mut self,
        generation: u64,
        key: CommentsKey,
        token: String,
        result: Result<(Vec<CommentRow>, Option<String>), String>,
    ) {
        if generation != self.details_generation {
            return;
        }
        if self.state.accept_comments(key, token, result) {
            self.more_comments_token = None;
        }
    }

    /// Re-request exactly the page which produced this attachment. A failed or
    /// unchanged source leaves the comment intact and stops automatic renewal.
    pub(super) fn refresh_comment_image(&mut self, old_url: String, manual: bool) {
        let Some(video_id) = self.watching_id().map(str::to_owned) else {
            return;
        };
        if let Some((comment, token)) = self.state.comment_image_request(&old_url, manual) {
            self.backend.send(Command::LoadComments {
                generation: self.details_generation,
                key: CommentsKey::ImageRefresh { comment, old_url },
                video_id,
                token,
                allow_probe: false,
                visitor_data: self.state.comments_visitor_data.clone(),
            });
        }
    }

    /// Asks for the next comments page.
    pub(super) fn load_more_comments(&mut self) {
        let Some(video_id) = self.watching_id().map(str::to_owned) else {
            return;
        };
        if let Some(token) = self.state.next_comments_page(&mut self.more_comments_token) {
            self.backend.send(Command::LoadComments {
                generation: self.details_generation,
                key: CommentsKey::Top,
                video_id,
                token,
                allow_probe: true,
                visitor_data: self.state.comments_visitor_data.clone(),
            });
        }
    }

    /// Opens a comment's replies, asking for them, or closes them.
    pub(super) fn toggle_replies(&mut self, id: String) {
        let Some(video_id) = self.watching_id().map(str::to_owned) else {
            return;
        };
        if let Some(token) = self.state.toggle_replies(&id) {
            self.backend.send(Command::LoadComments {
                generation: self.details_generation,
                key: CommentsKey::Replies(id),
                video_id,
                token,
                allow_probe: false,
                visitor_data: self.state.comments_visitor_data.clone(),
            });
        }
    }

    /// Shows a video's details on the watch page, fresh or from the cache,
    /// and asks for its first comments page.
    fn show_details(&mut self, details: Details) {
        if let Some(subscribers) = details.subscribers {
            self.state.merge_channel_meta(
                details.channel.id.clone(),
                youtfast_core::model::ChannelMeta {
                    subscribers: Some(subscribers),
                    ..Default::default()
                },
            );
        }
        // Complete what the watch page and the library know.
        if self.state.apply_watching_details(&details) {
            self.recheck_topic_search_history();
            self.save_library();
            self.sync_started_video_speed();
        }
        // The first comments page comes right behind it.
        if let Some(token) = details.comments_token.clone() {
            self.state.comments = Fetch::Loading;
            self.state.comments_visitor_data = details.visitor_data.clone();
            self.backend.send(Command::LoadComments {
                generation: self.details_generation,
                key: CommentsKey::Top,
                video_id: details.id.clone(),
                token,
                allow_probe: false,
                visitor_data: details.visitor_data.clone(),
            });
        }
        self.state.details = Fetch::Ready(details);
    }

    /// Remembers where the video being watched was left; a live stream has
    /// no such place.
    pub(super) fn remember_position(&mut self) {
        if let (Some(video), Some(player)) = (&self.state.watching, &self.player) {
            let status = player.status();
            if !status.idle && !video.live {
                self.state
                    .library
                    .set_position(&video.id, status.position, status.duration);
                self.save_library();
            }
        }
    }

    /// Which browser's session mpv's yt-dlp falls back on for a video
    /// YouTube refuses signed out; `None` forgets it.
    pub(super) fn set_playback_cookies(&mut self, browser: Option<String>) {
        if browser.is_some() {
            log::debug!("signed-in playback retry enabled");
        }
        if let Some(player) = &mut self.player {
            player.set_cookies_from_browser(browser.clone());
        }
        for (_, slot) in self.warm_pool.slots_mut() {
            slot.player.set_cookies_from_browser(browser.clone());
        }
        self.playback_browser = browser;
    }

    fn retry_signed_in_playback(&mut self, intent: RequestIntent, enable_captions: bool) -> bool {
        let Ok(request) = self
            .backend
            .begin_playback(intent == RequestIntent::UserInitiated)
        else {
            return false;
        };
        let Some(player) = &mut self.player else {
            return false;
        };
        let paused = player.status().paused;
        let retried = player.retry_signed_in().unwrap_or_else(|error| {
            log::warn!("mpv: {error}");
            false
        });
        if retried
            && paused
            && let Err(error) = player.set_paused(true)
        {
            log::warn!("mpv: {error}");
        }
        self.playback_request = retried.then(|| {
            let mut request = PlaybackRequest::new(
                player.load_id(),
                request,
                Instant::now(),
                self.backend.context(),
            );
            request.enable_captions = enable_captions;
            request
        });
        retried
    }

    pub(super) fn reload_playback(&mut self, enable_captions: bool) {
        let (Some(player), Some(video)) = (&mut self.player, &self.state.watching) else {
            return;
        };
        let status = player.status();
        if status.idle {
            return;
        }
        let permit = match self.backend.begin_playback(enable_captions) {
            Ok(permit) => permit,
            Err(message) => {
                if enable_captions {
                    self.show_osd(message.to_owned());
                }
                return;
            }
        };
        self.active_streams = None;
        self.direct_fallback = None;
        self.playback_request = match player.reload(&video.url(), status.position, status.paused) {
            Ok(()) => {
                let mut request = PlaybackRequest::new(
                    player.load_id(),
                    permit,
                    Instant::now(),
                    self.backend.context(),
                );
                request.enable_captions = enable_captions;
                Some(request)
            }
            Err(error) => {
                log::warn!("mpv: {error}");
                if enable_captions {
                    self.show_osd(error.to_string());
                }
                None
            }
        };
    }

    pub(super) fn toggle_audio_only(&mut self) {
        self.set_audio_only(!self.state.audio_only);
    }

    /// Toggles streaming and decoding only audio, reloading the video being
    /// watched where it was so the change takes effect immediately.
    pub(super) fn set_audio_only(&mut self, audio_only: bool) {
        if audio_only == self.state.audio_only {
            return;
        }
        log::info!("audio only set to {audio_only}");
        self.state.audio_only = audio_only;
        let locale = self.state.settings.language;
        let osd = if audio_only {
            youtfast_i18n::gettext(locale, "Audio only")
        } else {
            youtfast_i18n::gettext(locale, "Video mode")
        };
        self.show_osd(osd.into_owned());
        let Some(player) = &mut self.player else {
            return;
        };
        if let Err(error) = player.set_audio_only(audio_only) {
            log::warn!("mpv: {error}");
            return;
        }
        if !self.state.playing_local {
            self.reload_playback(false);
        }
        if !audio_only {
            self.resume_loaded_picture();
        }
    }

    // Local vid switches (and a refused network reload) have no new Loaded event.
    fn resume_loaded_picture(&self) {
        if self.state.player_error.is_none()
            && self.player.as_ref().is_some_and(Mpv::has_loaded_file)
            && let Some(surface) = &self.surface
        {
            surface.allow_frames();
        }
    }

    /// Bounds the streams from now on, and reloads the video being watched
    /// where it was, so the new quality shows at once.
    pub(super) fn set_quality(&mut self, quality: Quality) {
        let changed_quality = quality != self.state.settings.quality;
        let was_audio_only = self.state.audio_only;
        if !changed_quality && !was_audio_only {
            return;
        }
        if was_audio_only {
            self.state.audio_only = false;
        }
        if changed_quality {
            log::info!("quality set to {quality:?}");
            self.state.settings.quality = quality;
            self.save_settings();
            self.evict_all_warm_slots();
            for (_, slot) in self.warm_pool.slots_mut() {
                if let Err(error) = slot.player.set_max_resolution(quality.limit()) {
                    log::warn!("mpv: {error}");
                }
            }
        }
        let Some(player) = &mut self.player else {
            return;
        };
        if was_audio_only && let Err(error) = player.set_audio_only(false) {
            log::warn!("mpv: {error}");
        }
        if let Err(error) = player.set_max_resolution(quality.limit()) {
            log::warn!("mpv: {error}");
            return;
        }
        if !self.state.playing_local {
            self.reload_playback(false);
        }
        if was_audio_only {
            self.resume_loaded_picture();
        }
    }

    /// Back to the watch page of the video playing, from the mini player
    /// or the desktop's media controls.
    pub(super) fn return_to_watch(&mut self) {
        if self.state.watching.is_some() && self.state.view != View::Watch {
            self.push_location();
            self.state.view = View::Watch;
            self.state.selection.clear();
        }
        self.state.mini_closed = false;
        self.state.watch_scroll_to_video = true;
    }

    /// A video playing must be drawn: the mini player or pop-out PiP does
    /// it, and once closed the watch page does.
    pub(super) fn show_playing(&mut self) {
        if !self.state.pip_open && self.state.mini_closed {
            self.return_to_watch();
        }
    }

    /// Leaving the watch page hands the video to the mini player, which
    /// keeps drawing it (an undrawn render-API video output stalls), and
    /// remembers where it was left.
    pub(super) fn leave_video(&mut self, ctx: &egui::Context) {
        self.set_fullscreen(ctx, false);
        self.state.player_menu = crate::PlayerMenu::Closed;
        if self.state.view == View::Watch {
            self.remember_position();
            if self.state.mini_closed && !self.state.pip_open {
                self.with_player(|player| player.set_paused(true));
            }
        }
    }

    pub(super) fn set_fullscreen(&mut self, ctx: &egui::Context, fullscreen: bool) {
        if fullscreen {
            // Fullscreen draws only in the root viewport. Reclaim the video
            // surface before the next frame, without changing playback.
            self.close_pip(ctx, false);
        }
        if self.state.fullscreen != fullscreen {
            self.state.fullscreen = fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(fullscreen));
        }
    }

    pub(super) fn with_player(&self, command: impl FnOnce(&Mpv) -> Result<(), mpv::Error>) {
        if let Some(player) = &self.player
            && let Err(error) = command(player)
        {
            log::warn!("mpv: {error}");
        }
    }

    /// Re-evaluates the starting speed once `details` or `ytdl_loaded` reveals
    /// a video's `channel_id` or `live` status.
    fn sync_started_video_speed(&mut self) {
        let Some(video) = &self.state.watching else {
            return;
        };
        if video.live {
            self.applied_speed_live = true;
            if let Some(player) = &self.player
                && crate::player::at_live_edge(true, player.status())
                && (player.status().speed - 1.0).abs() >= 0.01
            {
                self.with_player(|player| player.set_speed(1.0));
            }
            return;
        }
        if !self.speed_manual
            && (self.applied_speed_live
                || (!self.speed_channel_applied && video.channel_id.is_some()))
        {
            self.applied_speed_live = false;
            self.speed_channel_applied = video.channel_id.is_some();
            let speed = self.state.target_speed_for(video);
            self.with_player(|player| player.set_speed(speed));
        }
    }
}

fn new_warm_player(
    ctx: &egui::Context,
    settings: &Settings,
    browser: Option<&str>,
) -> Result<Mpv, mpv::Error> {
    let mut player = Mpv::new(
        ctx,
        settings.quality.limit(),
        settings.volume,
        player::caption_languages(settings),
    )?;
    apply_playback_buffer(&player, settings.playback_buffer);
    player.set_cookies_from_browser(browser.map(str::to_owned));
    Ok(player)
}

fn playback_was_limited(failure: mpv::Failure) -> bool {
    matches!(failure, mpv::Failure::BotCheck | mpv::Failure::RateLimited)
}

/// What the watch page says when a video could not play.
pub fn failure_message(failure: mpv::Failure) -> &'static str {
    match failure {
        mpv::Failure::BotCheck => {
            "YouTube is limiting requests from this connection. Try again later."
        }
        mpv::Failure::AgeRestricted => "This video is age-restricted and needs signing in.",
        mpv::Failure::Unavailable => "This video is private or unavailable.",
        mpv::Failure::Forbidden => {
            "YouTube refused access to the stream (HTTP 403). The stream link may have expired or access may be restricted. Try reopening the video."
        }
        mpv::Failure::RateLimited => {
            "YouTube is limiting requests (HTTP 429). Wait a while before trying again."
        }
        mpv::Failure::Extraction => {
            "yt-dlp could not extract the stream signature. Try updating yt-dlp and reopening the video."
        }
        mpv::Failure::YtdlMissing => {
            "YouTFast could not start yt-dlp, which it needs to play videos. Install yt-dlp and Deno, then restart YouTFast (sign out and back in first if you just installed them)."
        }
        mpv::Failure::YtdlFailed => {
            "yt-dlp could not get this video's streams. Update yt-dlp, make sure Deno is installed, and try reopening the video."
        }
        mpv::Failure::Loading => {
            "mpv could not open the video stream. Check your connection and try reopening the video."
        }
        mpv::Failure::Interrupted => {
            "Playback was interrupted after the video loaded. The player did not identify the cause; the connection or stream link may no longer be valid. Try reopening the video."
        }
        mpv::Failure::AudioOutput => {
            "mpv could not initialize audio output. Check your audio device and try again."
        }
        mpv::Failure::VideoOutput => {
            "mpv could not initialize video output. Try restarting the app."
        }
        mpv::Failure::UnknownFormat => "mpv could not recognize the stream format.",
        mpv::Failure::Other => {
            "Could not play this video. The player did not identify the cause. Try reopening the video."
        }
    }
}

/// The videos on screen, to offer as Up next beside one of them.
fn visible_videos(state: &State, opening: &Video) -> Vec<Video> {
    match state.view {
        View::Home => {
            let listing = if opening.short {
                &state.shorts
            } else if state.feed_filter == youtfast_core::model::FeedFilter::ForYou {
                &state.for_you
            } else {
                &state.feed
            };
            listing
                .items()
                .iter()
                .filter(|video| state.shows_feed_video(video))
                .cloned()
                .collect()
        }
        View::Results => state.results.items().to_vec(),
        View::Liked => state.visible_liked().into_iter().cloned().collect(),
        View::Channel | View::Playlist => state.page_videos.items().to_vec(),
        View::WatchLater => state.visible_watch_later().into_iter().cloned().collect(),
        View::History => state
            .history_rows()
            .iter()
            .map(|row| row.video.clone())
            .collect(),
        View::Downloads => state
            .downloads
            .items
            .iter()
            .filter(|record| {
                matches!(
                    record.state,
                    youtfast_storage::downloads::DownloadState::Finished { .. }
                )
            })
            .map(|record| record.video.clone())
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bitrate_headroom_respects_both_mode_caps() {
        assert_eq!(stream_limits(PlaybackBuffer::Standard, 720, None), (20, 6));
        assert_eq!(
            stream_limits(PlaybackBuffer::Standard, 1080, Some(8_388_608.)),
            (75, 8)
        );
        assert_eq!(
            stream_limits(PlaybackBuffer::Compact, 2160, Some(80_000_000.)),
            (50, 20)
        );
        assert_eq!(
            stream_limits(PlaybackBuffer::Standard, 2160, Some(80_000_000.)),
            (150, 24)
        );
    }

    #[test]
    fn a_stall_keeps_the_selected_limits_until_playback_recovers() {
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        let mut policy = BufferPolicy::default();
        // Opening buffers before any limit is adapted: nothing to restore.
        assert_eq!(policy.step(true, at(0)), BufferStep::Keep);
        assert_eq!(policy.step(false, at(1)), BufferStep::Sample);
        policy.limits = Some((20, 6));
        assert_eq!(policy.step(false, at(5)), BufferStep::Keep);
        assert_eq!(policy.step(false, at(11)), BufferStep::Sample);
        // A stall, or a seek past the buffer, restores the selected limits once.
        assert_eq!(policy.step(true, at(20)), BufferStep::Restore);
        assert_eq!(policy.step(true, at(25)), BufferStep::Keep);
        // A minute counts from the last buffering, then adaptation resumes.
        assert_eq!(policy.step(false, at(84)), BufferStep::Keep);
        assert_eq!(policy.step(false, at(85)), BufferStep::Sample);
    }

    #[test]
    fn a_video_opened_from_a_playlist_plays_that_playlist_with_its_continuation() {
        let rows: Vec<Video> = (1..=3)
            .map(|n| Video::from_id(format!("0000000000{n}")))
            .collect();
        let mut state = State {
            view: View::Playlist,
            page: Some(Page::Playlist {
                id: "PLsynthetic".into(),
                name: "Synthetic".into(),
            }),
            page_videos: Listing::Ready(rows.clone()),
            page_more: Some(youtfast_youtube::innertube::More {
                ctoken: "more".into(),
                endpoint: youtfast_youtube::innertube::ContinuationEndpoint::Search,
                visitor_data: None,
                authenticated: false,
                ours: false,
                owner: None,
            }),
            playing_more_state: Fetch::Failed("old".into()),
            ..State::default()
        };
        state.play_from_list(&rows[0]);
        assert_eq!(state.playing_playlist.as_deref(), Some("PLsynthetic"));
        assert_eq!(
            state.playing_more.as_ref().map(|more| more.ctoken.as_str()),
            Some("more")
        );
        assert!(matches!(state.playing_more_state, Fetch::Idle));
        assert_eq!(state.up_next, rows);

        // The same rows on a channel page are not a playlist to continue.
        state.view = View::Channel;
        state.play_from_list(&rows[0]);
        assert_eq!(state.playing_playlist, None);
        assert!(state.playing_more.is_none());
        assert_eq!(state.up_next, rows);
    }

    #[test]
    fn watching_a_video_takes_it_out_of_the_queue_and_forgets_the_last_ones_state() {
        let mut state = State {
            queue: vec![
                Video::from_id("00000000001".into()),
                Video::from_id("00000000002".into()),
            ],
            playback_loop: true,
            mini_closed: true,
            watch_scroll_to_video: false,
            ..State::default()
        };
        state.segments_loaded = true;
        state.skipped.insert(0);
        state.start_watching("00000000001");
        assert_eq!(
            state
                .queue
                .iter()
                .map(|video| video.id.as_str())
                .collect::<Vec<_>>(),
            ["00000000002"]
        );
        assert!(!state.playback_loop);
        assert!(!state.mini_closed);
        assert!(state.watch_scroll_to_video);
        assert!(!state.segments_loaded);
        assert!(state.skipped.is_empty());
        assert!(state.autoplay.is_none());
    }

    #[test]
    fn failed_details_fall_back_to_a_downloaded_videos_saved_details() {
        let mut state = State::default();
        state.details_failed("offline".into());
        assert!(matches!(&state.details, Fetch::Failed(error) if error == "offline"));
        assert!(!state.offline_details);

        let video = Video::from_id("00000000007".into());
        state
            .downloads
            .insert(youtfast_storage::downloads::DownloadRecord {
                id: video.id.clone(),
                video: video.clone(),
                quality: youtfast_core::download::DownloadQuality::Audio,
                added_at: 0,
                state: youtfast_storage::downloads::DownloadState::Finished {
                    path: PathBuf::from("synthetic.m4a"),
                    bytes: 1,
                    finished_at: 0,
                },
                meta: None,
                thumbnail: None,
                subtitles: Vec::new(),
                deletion_retry_files: Vec::new(),
            });
        state.watching = Some(video);
        state.details_failed("offline".into());
        assert!(matches!(&state.details, Fetch::Ready(details) if details.id == "00000000007"));
        assert!(state.offline_details);
    }

    #[test]
    fn comment_pages_are_remembered_for_their_attachments_and_report_the_top_list() {
        let mut state = State::default();
        let mut pictured = comment("pictured");
        pictured.image = Some("https://example.test/old.jpg".into());
        let page = || Ok((vec![pictured.clone(), comment("plain")], None));
        assert!(state.accept_comments(CommentsKey::Top, "page-1".into(), page()));
        assert_eq!(
            state.comment_pages.get("pictured").map(String::as_str),
            Some("page-1")
        );
        assert!(!state.comment_pages.contains_key("plain"));
        // An image refresh leaves the page that holds the comment as it was.
        assert!(!state.accept_comments(
            CommentsKey::ImageRefresh {
                comment: "pictured".into(),
                old_url: "https://example.test/old.jpg".into(),
            },
            "page-2".into(),
            page(),
        ));
        assert_eq!(
            state.comment_pages.get("pictured").map(String::as_str),
            Some("page-1")
        );
        assert!(!state.accept_comments(CommentsKey::Top, "page-3".into(), Err("offline".into())));
    }

    #[test]
    fn an_expired_attachment_is_renewed_from_its_page_once_unless_asked_again() {
        let mut state = State::default();
        let mut pictured = comment("pictured");
        pictured.image = Some("https://example.test/old.jpg".into());
        state.accept_comments(
            CommentsKey::Top,
            "page-1".into(),
            Ok((vec![pictured], None)),
        );
        assert_eq!(
            state.comment_image_request("https://example.test/old.jpg", false),
            Some(("pictured".to_owned(), "page-1".to_owned()))
        );
        assert_eq!(
            state.comment_image_request("https://example.test/old.jpg", false),
            None
        );
        assert_eq!(
            state.comment_image_request("https://example.test/old.jpg", true),
            Some(("pictured".to_owned(), "page-1".to_owned()))
        );
        assert_eq!(
            state.comment_image_request("https://example.test/unknown.jpg", true),
            None
        );
    }

    #[test]
    fn the_next_comments_page_is_asked_once_and_again_only_after_a_retry() {
        let mut state = State {
            comments_next: Some("next".into()),
            ..State::default()
        };
        let mut kept = None;
        assert_eq!(state.next_comments_page(&mut kept), Some("next".into()));
        assert_eq!(kept.as_deref(), Some("next"));
        assert!(matches!(state.comments_more, Fetch::Loading));
        assert_eq!(state.next_comments_page(&mut kept), None);
        // The page failed: a retry asks for the same page.
        state.comments_more = Fetch::Failed("offline".into());
        assert_eq!(state.next_comments_page(&mut kept), Some("next".into()));
        let mut nothing = None;
        state.comments_more = Fetch::Idle;
        assert_eq!(State::default().next_comments_page(&mut nothing), None);
    }

    #[test]
    fn replies_open_with_their_token_close_on_a_second_click_and_fail_without_one() {
        let mut with_replies = comment("thread");
        with_replies.replies_token = Some("replies".into());
        let mut state = State {
            comments: Fetch::Ready(vec![with_replies, comment("alone")]),
            ..State::default()
        };
        assert_eq!(state.toggle_replies("thread"), Some("replies".into()));
        assert!(matches!(state.replies.get("thread"), Some(Fetch::Loading)));
        assert_eq!(state.toggle_replies("thread"), None);
        assert!(!state.replies.contains_key("thread"));
        assert_eq!(state.toggle_replies("alone"), None);
        assert!(matches!(state.replies.get("alone"), Some(Fetch::Failed(_))));
    }
    #[test]
    fn playback_probe_timeout_cancels_its_load_without_resolving_a_newer_probe() {
        use youtfast_youtube::backoff::{RequestGate, RequestIntent, Status};

        let ctx = egui::Context::default();
        let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
        let gate = RequestGate::default();
        gate.begin(RequestIntent::Background).unwrap().limited(None);
        let pause = gate.status();
        let Status::PausedUntil(now) = pause else {
            panic!("expected pause")
        };
        let start_probe = |load, now| {
            let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
            Some(PlaybackRequest::new(load, permit, now, &ctx))
        };
        let stale = player.load_id();
        let mut first = start_probe(stale, now);
        let deadline = now + PLAYBACK_PROBE_TIMEOUT;
        assert!(!PlaybackRequest::cancel_if_expired(
            &mut first,
            &mut player,
            now
        ));
        assert!(PlaybackRequest::cancel_if_expired(
            &mut first,
            &mut player,
            deadline
        ));
        assert_ne!(player.load_id(), stale);
        assert_eq!(gate.status(), pause);

        let current = player.load_id();
        let mut second = start_probe(current, deadline);
        second.as_mut().unwrap().loaded(stale);
        assert!(matches!(gate.status(), Status::Probing { .. }));
        second.as_mut().unwrap().loaded(current);
        assert_eq!(gate.status(), Status::Ready);
        assert!(!PlaybackRequest::cancel_if_expired(
            &mut second,
            &mut player,
            deadline + PLAYBACK_PROBE_TIMEOUT
        ));
    }

    #[test]
    fn expired_cached_stream_retries_under_the_same_probe() {
        use youtfast_youtube::backoff::{RequestGate, Status};

        let ctx = egui::Context::default();
        let gate = RequestGate::default();
        gate.begin(RequestIntent::Background).unwrap().limited(None);
        let Status::PausedUntil(now) = gate.status() else {
            panic!("expected pause");
        };
        let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
        let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
        let cached = player.load_id();
        let mut request = PlaybackRequest::new(cached, permit, now, &ctx);
        DirectFallback {
            load: cached,
            start: Some(12.0),
            paused: true,
        }
        .retry(&mut player, "memory://synthetic", &mut request)
        .unwrap();

        assert!(gate.begin_at(RequestIntent::UserInitiated, now).is_err());
        request.loaded(cached);
        assert!(matches!(gate.status(), Status::Probing { .. }));
        request.loaded(player.load_id());
        assert_eq!(gate.status(), Status::Ready);
    }

    #[test]
    fn only_an_admitted_probe_for_the_bot_checked_video_uses_the_browser() {
        use youtfast_youtube::backoff::{RequestGate, Status};

        let ctx = egui::Context::default();
        let mut player = Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
        let gate = RequestGate::default();
        let initial = gate.begin(RequestIntent::Background).unwrap();
        let mut checked = HashSet::from(["synthetic"].map(str::to_owned));
        player.set_cookies_from_browser(Some("firefox:synthetic".into()));
        assert!(!take_bot_check_retry(
            &mut checked,
            "synthetic",
            &initial,
            &player
        ));
        initial.limited(None);
        assert!(gate.begin(RequestIntent::UserInitiated).is_err());
        assert!(checked.contains("synthetic"));
        let Status::PausedUntil(now) = gate.status() else {
            panic!("expected pause")
        };
        let probe = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
        assert!(!take_bot_check_retry(
            &mut checked,
            "unrelated",
            &probe,
            &player
        ));
        player.set_cookies_from_browser(None);
        assert!(!take_bot_check_retry(
            &mut checked,
            "synthetic",
            &probe,
            &player
        ));
        player.set_cookies_from_browser(Some("firefox:synthetic".into()));
        assert!(take_bot_check_retry(
            &mut checked,
            "synthetic",
            &probe,
            &player
        ));
        assert!(!take_bot_check_retry(
            &mut checked,
            "synthetic",
            &probe,
            &player
        ));
    }

    #[test]
    fn a_new_warm_player_can_retry_with_the_session_when_the_active_slot_is_empty() {
        use youtfast_youtube::backoff::{RequestGate, Status};

        let ctx = egui::Context::default();
        let player =
            new_warm_player(&ctx, &Settings::default(), Some("firefox:synthetic")).unwrap();
        let gate = RequestGate::default();
        gate.begin(RequestIntent::Background).unwrap().limited(None);
        let Status::PausedUntil(now) = gate.status() else {
            panic!("expected pause")
        };
        let permit = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
        let mut checked = HashSet::from(["synthetic".to_owned()]);
        assert!(take_bot_check_retry(
            &mut checked,
            "synthetic",
            &permit,
            &player
        ));
    }

    #[test]
    fn age_restriction_completes_the_probe_and_carries_the_original_intent() {
        use youtfast_youtube::backoff::{RequestGate, Status};

        let ctx = egui::Context::default();
        let gate = RequestGate::default();
        gate.begin(RequestIntent::Background).unwrap().limited(None);
        let Status::PausedUntil(now) = gate.status() else {
            panic!("expected pause")
        };
        let probe = gate.begin_at(RequestIntent::UserInitiated, now).unwrap();
        let request = PlaybackRequest::new(mpv::LoadId::default(), probe, now, &ctx);
        let fallback_intent = request.failed(mpv::Failure::AgeRestricted);
        assert_eq!(fallback_intent, RequestIntent::UserInitiated);
        assert_eq!(gate.status(), Status::Ready);
        assert!(!gate.begin_at(fallback_intent, now).unwrap().is_probe());
        let background = gate.begin_at(RequestIntent::Background, now).unwrap();
        let request = PlaybackRequest::new(mpv::LoadId::default(), background, now, &ctx);
        assert_eq!(
            request.failed(mpv::Failure::AgeRestricted),
            RequestIntent::Background
        );
    }

    #[test]
    fn only_manual_mute_follows_playback_to_the_next_tab() {
        let mut state = State {
            sponsor_muted: Some(0),
            ..State::default()
        };
        assert!(!state.carried_mute(true));
        state.sponsor_muted = None;
        assert!(state.carried_mute(true));
        assert!(!state.carried_mute(false));
    }

    #[test]
    fn mpv_bot_check_and_429_are_connection_limits_not_generic_playback_failures() {
        assert!(playback_was_limited(mpv::Failure::BotCheck));
        assert!(playback_was_limited(mpv::Failure::RateLimited));
        assert!(!playback_was_limited(mpv::Failure::Forbidden));
        assert!(!playback_was_limited(mpv::Failure::AgeRestricted));
        assert!(!playback_was_limited(mpv::Failure::YtdlFailed));
    }

    #[test]
    fn advancing_from_the_home_shorts_shelf_skips_filtered_shorts() {
        let short = |id: &str| Video {
            short: true,
            ..Video::from_id(id.into())
        };
        let first = short("first000001");
        let hidden = short("hidden00001");
        let watched = short("watched0001");
        let channel = Channel {
            id: "UC_blocked".into(),
            name: "Blocked".into(),
            avatar: None,
        };
        let blocked = Video {
            channel_id: Some(channel.id.clone()),
            ..short("blocked0001")
        };
        let next = short("next0000001");
        let mut state = State {
            view: View::Home,
            shorts: Listing::Ready(vec![
                first.clone(),
                hidden.clone(),
                blocked,
                watched.clone(),
                next.clone(),
            ]),
            ..State::default()
        };
        assert!(state.library.hide_video(hidden.id));
        assert!(state.library.block_channel(channel));
        state.library.record_watch(watched, 1);
        state.settings.hide_watched = true;

        let up_next = visible_videos(&state, &first);
        state.up_next = up_next;
        state.watching = Some(first.clone());
        assert_eq!(state.next_video(), Some(&next));
    }

    #[test]
    fn a_tab_keeps_its_list_and_stopping_forgets_the_last_one() {
        let a = Video::from_id("aaaaaaaaaaa".into());
        let b = Video::from_id("bbbbbbbbbbb".into());
        let mut state = State {
            watching: Some(a.clone()),
            up_next: vec![a.clone(), b.clone()],
            playing_playlist: Some("PLfirst".into()),
            playing_waiting: Some(PlaylistAdvance::Autoplay),
            ..State::default()
        };
        let context = state.take_playing_context();
        assert!(state.up_next.is_empty() && state.playing_playlist.is_none());
        state.give_playing_context(context);
        assert_eq!(state.up_next, vec![a.clone(), b]);
        assert_eq!(state.playing_playlist.as_deref(), Some("PLfirst"));
        assert_eq!(state.playing_waiting, None);

        state.player_error = Some("failed".into());
        state.forget_playback();
        assert!(state.watching.is_none());
        assert!(state.up_next.is_empty());
        assert!(state.playing_playlist.is_none() && state.playing_more.is_none());
        assert!(state.player_error.is_none());
        // With nothing playing and no queue, the media keys find nothing.
        assert!(state.next_video().is_none());
    }

    #[test]
    fn interruption_feedback_does_not_recommend_an_extractor_update() {
        let message = failure_message(mpv::Failure::Interrupted);
        assert!(message.contains("after the video loaded"));
        assert!(message.contains("did not identify the cause"));
        assert!(!message.contains("yt-dlp"));
        assert!(failure_message(mpv::Failure::Forbidden).contains("HTTP 403"));
        assert!(failure_message(mpv::Failure::Extraction).contains("updating yt-dlp"));
    }

    fn comment(id: &str) -> CommentRow {
        CommentRow {
            id: id.into(),
            author: None,
            author_id: None,
            author_avatar: None,
            text: Vec::new(),
            image: None,
            published: String::new(),
            likes: None,
            replies: 0,
            replies_token: None,
            pinned: false,
            by_owner: false,
            hearted: false,
        }
    }

    #[test]
    fn comment_continuations_finish_loading_preserve_rows_on_failure_and_retry() {
        let mut state = State::default();
        for page in 0..3 {
            state.comments_more = Fetch::Loading;
            state.fill_comments(
                CommentsKey::Top,
                Ok((
                    vec![comment(&page.to_string())],
                    Some(format!("page-{}", page + 1)),
                )),
            );
            assert_eq!(state.comments.ready().unwrap().len(), page + 1);
            assert!(matches!(state.comments_more, Fetch::Idle));
        }
        state.comments_more = Fetch::Loading;
        state.fill_comments(CommentsKey::Top, Err("offline".into()));
        assert_eq!(state.comments.ready().unwrap().len(), 3);
        assert!(matches!(state.comments_more, Fetch::Failed(_)));
        state.comments_more = Fetch::Loading;
        state.fill_comments(
            CommentsKey::Top,
            Ok((vec![comment("2"), comment("3")], None)),
        );
        assert_eq!(state.comments.ready().unwrap().len(), 4);
        assert!(matches!(state.comments_more, Fetch::Idle));
        assert!(state.comments_next.is_none());
    }

    #[test]
    fn a_failed_alert_check_can_be_tried_again() {
        let mut state = State {
            alerts_checking: true,
            ..State::default()
        };
        state.alerts_failed("offline".into());
        assert!(!state.alerts_checking);
        assert!(state.notice.unwrap().contains("offline"));
    }
    #[test]
    fn refreshing_an_attachment_preserves_text_paging_and_newer_sources() {
        let mut original = comment("top");
        original.image = Some("expired".into());
        let mut reply = comment("reply");
        reply.image = Some("already-new".into());
        let mut state = State {
            comments: Fetch::Ready(vec![original]),
            comments_next: Some("next-page".into()),
            ..Default::default()
        };
        state
            .replies
            .insert("top".into(), Fetch::Ready(vec![reply]));
        let mut fresh = comment("top");
        fresh.image = Some("renewed".into());
        fresh.author = Some("must not replace author".into());
        state.fill_comments(
            CommentsKey::ImageRefresh {
                comment: "top".into(),
                old_url: "expired".into(),
            },
            Ok((vec![fresh], None)),
        );
        assert_eq!(
            state.comments.ready().unwrap()[0].image.as_deref(),
            Some("renewed")
        );
        assert_ne!(
            state.comments.ready().unwrap()[0].author.as_deref(),
            Some("must not replace author")
        );
        assert_eq!(state.comments_next.as_deref(), Some("next-page"));
        let mut old = comment("reply");
        old.image = Some("stale".into());
        state.fill_comments(
            CommentsKey::ImageRefresh {
                comment: "reply".into(),
                old_url: "expired".into(),
            },
            Ok((vec![old], None)),
        );
        assert_eq!(
            state.replies["top"].ready().unwrap()[0].image.as_deref(),
            Some("already-new")
        );
        state.fill_comments(
            CommentsKey::ImageRefresh {
                comment: "top".into(),
                old_url: "renewed".into(),
            },
            Err("offline".into()),
        );
        assert_eq!(
            state.comments.ready().unwrap()[0].image.as_deref(),
            Some("renewed")
        );
    }
    #[test]
    fn renewed_urls_cannot_create_an_automatic_refresh_loop() {
        let mut state = State::default();
        assert!(state.renew_comment_image("comment", false));
        assert!(!state.renew_comment_image("comment", false));
        assert!(state.renew_comment_image("comment", true));
        assert!(!state.renew_comment_image("comment", false));
        assert!(state.renew_comment_image("other", false));
    }

    #[test]
    fn stale_members_only_flag_clears_when_watch_details_or_public_card_arrives() {
        let mut stale = Video::from_id("early000001".into());
        stale.title = "Early Access".into();
        stale.members_only = Some(true);

        let mut state = State::default();
        state.library.record_watch(stale.clone(), 100);
        state.library.push_watch_later(stale.clone());

        // Opening by link restores the historical flag until watch details arrive.
        let mut by_link = Video::from_id("early000001".into());
        state.complete_from_history(&mut by_link);
        assert_eq!(by_link.members_only, Some(true));
        state.video_tabs.open(by_link.clone());
        state.watching = Some(by_link);

        // Missing primary watch metadata (`None`) keeps the stored flag.
        let unknown_details = Details {
            id: "early000001".into(),
            title: "Early Access".into(),
            members_only: None,
            ..Details::default()
        };
        assert!(state.apply_watching_details(&unknown_details));
        assert_eq!(
            state.watching.as_ref().and_then(|v| v.members_only),
            Some(true)
        );

        // Fresh watch details confirming public (`Some(false)`) clear watching,
        // tabs, history, and Watch later.
        let public_details = Details {
            id: "early000001".into(),
            title: "Early Access".into(),
            members_only: Some(false),
            ..Details::default()
        };
        assert!(state.apply_watching_details(&public_details));
        assert_eq!(
            state.watching.as_ref().and_then(|v| v.members_only),
            Some(false)
        );
        assert_eq!(state.library.history()[0].video.members_only, Some(false));
        assert_eq!(state.library.watch_later()[0].members_only, Some(false));
        assert_eq!(
            state
                .video_tabs
                .videos()
                .next()
                .and_then(|v| v.members_only),
            Some(false)
        );

        // Opening a confirmed-public card directly does not re-taint it from stale history.
        state.library.set_history_video_members_only(0, Some(true));
        let mut fresh_public_card = Video::from_id("early000001".into());
        fresh_public_card.members_only = Some(false);
        state.complete_from_history(&mut fresh_public_card);
        assert_eq!(fresh_public_card.members_only, Some(false));
    }

    #[test]
    fn watch_snapshot_bounds_comments_drops_loading_replies_and_restores_ui_state() {
        let mut state = State::default();
        state.settings.sponsorblock = true;
        state.details = Fetch::Ready(Details {
            id: "vid00000001".into(),
            title: "Saved Tab".into(),
            ..Details::default()
        });
        let rows: Vec<CommentRow> = (0..(TAB_STASH_COMMENTS_MAX + 25))
            .map(|i| comment(&format!("c{i}")))
            .collect();
        state.comments = Fetch::Ready(rows);
        state.comments_next = Some("tail-token".into());
        state
            .replies
            .insert("c0".into(), Fetch::Ready(vec![comment("r0")]));
        state.replies.insert("c1".into(), Fetch::Loading);
        state.replies.insert(
            format!("c{}", TAB_STASH_COMMENTS_MAX + 5),
            Fetch::Ready(vec![comment("r_tail")]),
        );
        state.comments_open.insert("c0".into());
        state
            .comments_open
            .insert(format!("c{}", TAB_STASH_COMMENTS_MAX + 5));
        state.description_open = true;
        state.segments = vec![Segment {
            start: 10.0,
            end: 25.0,
            category: "sponsor".into(),
            action: SegmentAction::Skip,
        }];
        state.skipped.insert(0);
        state.segments_loaded = true;
        state.resolutions = vec![Resolution::from_size(1920, 1080, 60)];
        state.watch_scroll_offset = 420.0;

        let snapshot = state.take_watch_snapshot();
        assert_eq!(
            snapshot.comments.as_ref().map(Vec::len),
            Some(TAB_STASH_COMMENTS_MAX)
        );
        assert_eq!(snapshot.comments_next, None);
        assert!(snapshot.replies.contains_key("c0"));
        assert!(!snapshot.replies.contains_key("c1"));
        assert!(
            !snapshot
                .replies
                .contains_key(&format!("c{}", TAB_STASH_COMMENTS_MAX + 5))
        );
        assert_eq!(snapshot.comments_open.len(), 1);
        assert!(snapshot.comments_open.contains("c0"));

        let mut restored_state = State::default();
        restored_state.settings.sponsorblock = true;
        let restored = restored_state.restore_watch_snapshot(snapshot);
        assert!(restored.details && restored.comments && restored.segments);
        assert!(restored_state.description_open);
        assert_eq!(restored_state.watch_restore_scroll, Some(420.0));
        assert!(!restored_state.watch_scroll_to_video);
        assert_eq!(restored_state.segments.len(), 1);
        assert_eq!(restored_state.resolutions.len(), 1);
    }

    #[test]
    fn tab_snapshot_account_clear_keeps_local_playback_state() {
        let mut snapshot = TabSnapshot {
            playing: PlayingContext {
                up_next: vec![Video::from_id("vid00000002".into())],
                playlist: Some("PLprivate".into()),
                more: None,
            },
            playback: PlaybackSnapshot {
                position: Some(12.5),
                paused: true,
                audio_only: true,
                manual_speed: Some(1.5),
            },
            watch: WatchSnapshot {
                details: Some(Details::default()),
                comments: Some(vec![comment("c0")]),
                comments_next: Some("tok".into()),
                comments_visitor_data: Some("vd".into()),
                scroll_offset: 300.0,
                ..WatchSnapshot::default()
            },
            cached_streams: Some(CachedStreams {
                streams: ytdlp::StreamUrls {
                    primary_url: "https://rr1.example.invalid/video?expire=2000000000".into(),
                    audio_url: None,
                    user_agent: None,
                    expires_at: 2_000_000_000,
                },
                quality: Quality::Max(1080),
                audio_only: false,
            }),
        };
        let cached = snapshot.cached_streams.as_ref().unwrap();
        assert!(cached.matches(Quality::Max(1080), false, 1_999_999_000));
        assert!(!cached.matches(Quality::Max(720), false, 1_999_999_000));
        assert!(!cached.matches(Quality::Max(1080), true, 1_999_999_000));
        assert!(!cached.matches(Quality::Max(1080), false, 1_999_999_950));

        snapshot.clear_account_data();
        assert!(snapshot.playing.playlist.is_none());
        assert!(snapshot.watch.details.is_none());
        assert!(snapshot.watch.comments.is_none());
        assert!(snapshot.watch.comments_next.is_none());
        assert!(snapshot.watch.comments_visitor_data.is_none());
        assert!(snapshot.cached_streams.is_none());
        assert_eq!(snapshot.playback.position, Some(12.5));
        assert!(snapshot.playback.paused);
        assert!(snapshot.playback.audio_only);
        assert_eq!(snapshot.playback.manual_speed, Some(1.5));
        assert_eq!(snapshot.watch.scroll_offset, 300.0);
    }
}
