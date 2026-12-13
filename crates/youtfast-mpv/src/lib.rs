//! libmpv: the player behind every video.
//!
//! [`Mpv`] owns the player and its state as the interface sees it; the
//! interface thread is the only one that reads its events. mpv resolves
//! YouTube links itself through its ytdl hook (yt-dlp), picks DASH streams,
//! decodes them (in hardware where it can) and keeps sound and picture in
//! step. [`VideoSurface`] draws its picture inside the egui window.

#![allow(
    unsafe_code,
    reason = "libmpv's client API is C; this crate is its safe wrapper"
)]

pub mod ffi;
mod memory;
mod render;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::fmt;
use std::sync::Arc;

pub use memory::{configure_allocator, memory_pressure};
pub use render::{GetProcAddress, NativeDisplay, VideoSurface};

/// The streams mpv asks yt-dlp for: the best video with the best sound, or
/// the best single file when a video has no separate streams. "Best" is
/// bounded by the format sort [`Mpv::set_max_resolution`] sets.
const FORMAT: &str = "bv*+ba/b";
/// What yt-dlp is asked for in audio-only mode: best audio, falling back to
/// best combined stream.
const AUDIO_FORMAT: &str = "ba/b";
/// ffmpeg's options for the streams mpv opens. YouTube answers 403 for a
/// stream until the `available_at` time yt-dlp reports, a few seconds after
/// extraction (docs/youtube-api-format.md, YT-9). The ytdl hook of mpv 0.42
/// waits for that time; older libmpv, which distributions still ship, opens
/// the stream at once and gets the 403. Retrying a 403 after 0, 1, 3 and 7
/// seconds opens it once it is available; a 403 that never clears (an
/// expired link, a restricted video) surfaces about 11 seconds later.
const STREAM_OPTIONS: &str = "reconnect=1,reconnect_on_http_error=403,reconnect_delay_max=7";

/// Observed properties, by the id mpv hands back with each change.
const TIME_POS: u64 = 1;
const DURATION: u64 = 2;
const PAUSE: u64 = 3;
const BUFFERING: u64 = 4;
const MEDIA_TITLE: u64 = 5;
const VOLUME: u64 = 6;
const IDLE: u64 = 7;
const CACHED_UNTIL: u64 = 8;
const VIDEO_WIDTH: u64 = 9;
const VIDEO_HEIGHT: u64 = 10;
const FPS: u64 = 11;
const CODEC: u64 = 12;
const HWDEC: u64 = 13;
const SEEKABLE: u64 = 14;
const SPEED: u64 = 15;
const MUTE: u64 = 16;
const TRACKS: u64 = 17;
const EOF_REACHED: u64 = 18;
const VIDEO_ASPECT: u64 = 19;

#[derive(Debug)]
pub struct Error {
    code: c_int,
    during: &'static str,
}

impl Error {
    fn new(code: c_int, during: &'static str) -> Self {
        Self { code, during }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.code == 0 {
            // Not an mpv error code: the failure has no further detail.
            return write!(f, "{}", self.during);
        }
        // SAFETY: mpv_error_string returns a static string for any code.
        let text = unsafe { CStr::from_ptr(ffi::mpv_error_string(self.code)) };
        write!(f, "{}: {}", self.during, text.to_string_lossy())
    }
}

impl std::error::Error for Error {}

fn check(code: c_int, during: &'static str) -> Result<(), Error> {
    if code < 0 {
        Err(Error::new(code, during))
    } else {
        Ok(())
    }
}

/// The raw handle, shared with the render context so mpv outlives it.
pub struct Handle(*mut ffi::mpv_handle);

// SAFETY: the libmpv client API is thread-safe; the handle is an opaque
// pointer that is only freed in Drop, after every other owner is gone.
unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

impl Handle {
    fn ptr(&self) -> *mut ffi::mpv_handle {
        self.0
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from mpv_create and is destroyed once.
        unsafe { ffi::mpv_terminate_destroy(self.0) };
    }
}

/// What the interface shows about the current video.
#[derive(Clone, Debug, Default)]
pub struct Status {
    /// Seconds played.
    pub position: f64,
    /// Length in seconds, or zero until mpv knows it (and for live streams).
    pub duration: f64,
    /// Seconds of the video already downloaded ahead.
    pub cached_until: f64,
    pub paused: bool,
    /// Waiting for the network, at the start or after a seek.
    pub buffering: bool,
    /// Nothing is loaded.
    pub idle: bool,
    /// The loaded file has a video track; false before one loads and for
    /// audio-only files.
    pub has_video: bool,
    /// A seek can land: false while nothing is loaded and while a video
    /// is still opening.
    pub seekable: bool,
    pub title: Option<String>,
    /// 0 to 100.
    pub volume: f64,
    /// The decoded picture's size in pixels, or zero before the first frame.
    pub video_width: i64,
    pub video_height: i64,
    /// The displayed picture's width/height, after rotation and aspect
    /// correction, or zero before the first frame, after [`Mpv::load`] or
    /// after `stop`; a reload or signed-in retry keeps the previous aspect.
    pub video_aspect: f64,
    /// Frames per second the file declares, or zero when unknown.
    pub fps: f64,
    /// The video codec, as mpv names it: "vp9", "av1", "h264".
    pub codec: Option<String>,
    /// The hardware decoder in use ("vaapi", "nvdec"), or `None` while the
    /// CPU decodes.
    pub hwdec: Option<String>,
    /// The playback speed, 1 at normal speed.
    pub speed: f64,
    pub muted: bool,
    /// The captions the video offers, as yt-dlp handed them to mpv.
    pub subtitles: Vec<Subtitle>,
    /// This file bypassed yt-dlp; captions require a reload through the hook.
    pub direct_stream: bool,
}

impl Status {
    pub fn captions_available(&self) -> bool {
        !self.subtitles.is_empty() || (self.direct_stream && !self.idle)
    }
}

/// A captions track of the video playing.
#[derive(Clone, Debug, PartialEq)]
pub struct Subtitle {
    /// mpv's track id, for `sid`.
    pub id: i64,
    /// The language code yt-dlp gave ("en", "pt-BR", "en-orig").
    pub lang: String,
    /// The name to show ("English", "English (auto-generated)").
    pub title: String,
    pub selected: bool,
}

/// What mpv's `track-list` says about the loaded file.
#[derive(Default)]
struct Tracks {
    subtitles: Vec<Subtitle>,
    has_video: bool,
}

impl Tracks {
    /// The tracks in mpv's `track-list`, which it hands over as JSON.
    fn from_track_list(json: &str) -> Self {
        let Ok(serde_json::Value::Array(tracks)) = serde_json::from_str(json) else {
            return Self::default();
        };
        Self {
            has_video: tracks.iter().any(|track| {
                track["type"] == "video"
                    && track["selected"].as_bool().unwrap_or(false)
                    && !track["albumart"].as_bool().unwrap_or(false)
            }),
            subtitles: tracks
                .iter()
                .filter(|track| track["type"] == "sub")
                .filter_map(|track| {
                    let id = track["id"].as_i64()?;
                    let lang = track["lang"].as_str().unwrap_or_default().to_owned();
                    let title = track["title"]
                        .as_str()
                        .filter(|title| !title.is_empty())
                        .map_or_else(|| lang.clone(), str::to_owned);
                    Some(Subtitle {
                        id,
                        lang,
                        title,
                        selected: track["selected"].as_bool().unwrap_or(false),
                    })
                })
                .collect(),
        }
    }
}

/// Pre-extracted direct media stream URLs or local files passed to
/// [`Mpv::load_direct`] without invoking `ytdl_hook`.
pub struct DirectLoad<'a> {
    pub primary_url: &'a str,
    pub audio_url: Option<&'a str>,
    pub user_agent: Option<&'a str>,
    pub sub_files: &'a [String],
    pub start: Option<f64>,
    pub paused: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LoadId(u64);

/// Something the app acts on after [`Mpv::poll`].
#[derive(Debug, PartialEq)]
pub enum Event {
    /// The file loaded; playback may still be buffering.
    Loaded(LoadId),
    /// Decoding started or resumed after a seek.
    Started,
    /// The video reached its end.
    Finished,
    /// Playback finished unloading to idle after [`Mpv::stop`].
    Idle,
    /// The video could not be opened or stopped with an error.
    Failed(LoadId, Failure),
}

/// Controlled categories from yt-dlp diagnostics and libmpv error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// YouTube asked to sign in to prove this is not a bot: it has
    /// rate-limited this address.
    BotCheck,
    /// The video is age-restricted and needs a signed-in session.
    AgeRestricted,
    /// Private, removed, or not available here.
    Unavailable,
    Forbidden,
    RateLimited,
    Extraction,
    /// yt-dlp could not be started: it is not installed, not on the `PATH`
    /// YouTFast was started with, or not allowed to run.
    YtdlMissing,
    /// yt-dlp ran but handed back no streams, for a reason not classified
    /// above. mpv then opens the watch page itself, which is no video.
    YtdlFailed,
    Loading,
    Interrupted,
    AudioOutput,
    VideoOutput,
    UnknownFormat,
    /// No more specific cause was reported.
    Other,
}

impl Failure {
    /// Reads a line mpv's ytdl hook logged: yt-dlp's own errors, or the
    /// hook's summary when yt-dlp handed back nothing (`youtube-dl failed:
    /// …`). `None` when it is not an error.
    fn from_ytdl(line: &str) -> Option<Self> {
        if line.contains("youtube-dl failed: not found") {
            return Some(Self::YtdlMissing);
        }
        if !line.contains("ERROR:") && !line.contains("youtube-dl failed:") {
            return None;
        }
        Some(if line.contains("not a bot") {
            Self::BotCheck
        } else if line.contains("confirm your age") {
            Self::AgeRestricted
        } else if line.contains("Private video") || line.contains("Video unavailable") {
            Self::Unavailable
        } else if line.contains("HTTP Error 403") {
            Self::Forbidden
        } else if line.contains("HTTP Error 429") {
            Self::RateLimited
        } else if line.contains("nsig extraction failed")
            || line.contains("signature extraction failed")
        {
            Self::Extraction
        } else {
            Self::YtdlFailed
        })
    }

    /// The diagnosis after one more line from the ytdl hook. Its summary
    /// follows yt-dlp's own error, and a generic failure never replaces the
    /// specific one before it.
    fn after_ytdl(previous: Option<Self>, line: &str) -> Option<Self> {
        match (previous, Self::from_ytdl(line)) {
            (Some(previous), Some(Self::YtdlFailed)) | (Some(previous), None) => Some(previous),
            (_, next) => next,
        }
    }

    fn from_playback(code: c_int, loaded: bool, diagnostic: Option<Self>) -> Self {
        match diagnostic {
            // A file that loaded did not come from a failed yt-dlp run.
            Some(Self::YtdlFailed) if loaded => {}
            Some(failure) => return failure,
            None => {}
        }
        match code {
            ffi::MPV_ERROR_AO_INIT_FAILED => Self::AudioOutput,
            ffi::MPV_ERROR_VO_INIT_FAILED => Self::VideoOutput,
            ffi::MPV_ERROR_UNKNOWN_FORMAT => Self::UnknownFormat,
            _ if loaded => Self::Interrupted,
            ffi::MPV_ERROR_LOADING_FAILED => Self::Loading,
            _ => Self::Other,
        }
    }
}

/// Associates untagged loaded/restart events with their preceding start-file.
/// A replacement's playlist id is captured before consuming any queued events.
#[derive(Default)]
struct PlaybackEvents {
    expected: Option<i64>,
    active: bool,
    loaded: bool,
    restarted: bool,
    announced: bool,
}

impl PlaybackEvents {
    fn start(&mut self, id: i64) {
        self.active = self.expected == Some(id);
        self.loaded = false;
        self.restarted = false;
        self.announced = false;
    }

    fn loaded(&mut self) -> bool {
        self.loaded = self.active;
        self.loaded
    }

    fn restart(&mut self) {
        self.restarted = self.active && self.loaded;
    }

    fn started(&mut self, playing: bool) -> bool {
        let started = self.active && self.loaded && self.restarted && playing && !self.announced;
        self.announced |= started;
        started
    }

    fn current(&self, id: i64) -> bool {
        self.active && self.expected == Some(id)
    }
}

pub struct Mpv {
    handle: Arc<Handle>,
    status: Status,
    /// The egui context mpv's wakeup callback repaints; freed in Drop.
    wakeup: *mut egui::Context,
    /// yt-dlp's last error, until the load it belongs to ends.
    ytdl_failure: Option<Failure>,
    /// The identity and lifecycle of the current requested file.
    playback_events: PlaybackEvents,
    load_id: LoadId,
    /// What [`Mpv::set_max_resolution`] last set.
    max_resolution: u32,
    /// The captions' languages yt-dlp is asked for (see [`raw_options`]).
    captions: Vec<String>,
    /// yt-dlp's `--cookies-from-browser`, when an account's browser is
    /// known: a video YouTube refuses signed out is tried again with it.
    cookies_from_browser: Option<String>,
    /// The video loaded last and where it started, for that retry.
    current: Option<(String, Option<f64>)>,
    /// The video loaded last went through the browser's session.
    signed_in: bool,
    /// mpv sits at the end of the video (`eof-reached`).
    at_end: bool,
    /// Only audio streams are requested and decoded.
    audio_only: bool,
    /// Mini-player / Picture-in-Picture is active (no main root window frames needed on idle).
    pip_open: bool,
    /// Resting in the warm/idle pool: unobserve `time-pos` and
    /// `demuxer-cache-time` so background prefetch does not wake ROOT, while
    /// discrete events such as `Event::Idle` still arrive.
    background: bool,
    /// `time-pos` and `demuxer-cache-time` are read on a timer instead of observed:
    /// without observing them per packet/change, mpv does not wake an entire frame
    /// just to nudge the seek/cache bars.
    position_polled: bool,
    /// [`Mpv::stop`] was called; emit [`Event::Idle`] and trim the C heap once
    /// mpv finishes tearing down any active file.
    stop_pending: bool,
    /// True between `MPV_EVENT_START_FILE` and `MPV_EVENT_END_FILE` /
    /// `MPV_EVENT_IDLE` so `stop_pending` waits for discrete teardown events
    /// instead of racing with demuxer/VO cleanup.
    file_started: bool,
}

/// How often the position is read while playing without a picture.
const POSITION_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

impl Mpv {
    /// Starts mpv with its video output set to the render API, so nothing
    /// shows until a [`VideoSurface`] draws it.
    /// `max_resolution` bounds the streams picked, as
    /// [`Mpv::set_max_resolution`] does; `volume` is where it starts.
    pub fn new(
        repaint: &egui::Context,
        max_resolution: u32,
        volume: f64,
        captions: Vec<String>,
    ) -> Result<Self, Error> {
        memory::configure_allocator();
        // SAFETY: plain constructor. It returns null when the locale's
        // LC_NUMERIC is not "C"; Rust programs keep "C" unless something
        // calls setlocale, which YouTFast does not.
        let ptr = unsafe { ffi::mpv_create() };
        if ptr.is_null() {
            return Err(Error::new(0, "creating mpv (is LC_NUMERIC \"C\"?)"));
        }
        let handle = Arc::new(Handle(ptr));
        let raw_options = raw_options(max_resolution, &captions);
        let volume = volume.clamp(0.0, 100.0);
        let initial_volume = volume_text(volume);
        let options: [(&CStr, &str); 18] = [
            (c"vo", "libmpv"),
            (c"hwdec", "auto-safe"),
            (c"ytdl", "yes"),
            (c"ytdl-format", FORMAT),
            (c"ytdl-raw-options", &raw_options),
            (c"stream-lavf-o", STREAM_OPTIONS),
            // Stay on the last frame at the end instead of unloading.
            (c"keep-open", "yes"),
            (c"idle", "yes"),
            (c"osc", "no"),
            // YouTFast renders its own OSD; skip mpv's built-in seek bar.
            (c"osd-on-seek", "no"),
            (c"input-default-bindings", "no"),
            (c"terminal", "no"),
            // The name PipeWire and PulseAudio show in their mixers.
            (c"audio-client-name", "YouTFast"),
            // Default demuxer cache: up to 60s ahead (refilling below 30s),
            // capped at 150 MiB ahead and 50 MiB behind;
            // Settings::playback_buffer can switch this to the compact cap.
            (c"demuxer-max-bytes", "150MiB"),
            (c"demuxer-max-back-bytes", "50MiB"),
            (c"cache-secs", "60"),
            (c"demuxer-hysteresis-secs", "30"),
            (c"volume", &initial_volume),
        ];
        for (name, value) in options {
            let value = CString::new(value).expect("option values have no NUL");
            // SAFETY: valid handle and NUL-terminated strings.
            let code =
                unsafe { ffi::mpv_set_option_string(handle.ptr(), name.as_ptr(), value.as_ptr()) };
            if code < 0 {
                // Builds without Lua have no osc option, for example. None
                // of these is worth refusing to start over.
                log::warn!(
                    "mpv rejected option {}: {}",
                    name.to_string_lossy(),
                    Error::new(code, "setting an option")
                );
            }
        }
        // mpv's own interface scripts (statistics, console, menus, command
        // palette, conditional profiles) each start a Lua thread at
        // initialize; YouTFast draws its own interface and keeps only the
        // ytdl hook. Each option goes by mpv's current name, then the one
        // older releases used; a release without either lacks the script
        // too, so a rejection says nothing worth logging.
        for names in [
            &[c"load-stats-overlay"][..],
            &[c"load-console", c"load-osd-console"],
            &[c"load-select"],
            &[c"load-positioning"],
            &[c"load-context-menu"],
            &[c"load-commands"],
            &[c"load-auto-profiles"],
        ] {
            for name in names {
                // SAFETY: valid handle and NUL-terminated strings.
                if unsafe {
                    ffi::mpv_set_option_string(handle.ptr(), name.as_ptr(), c"no".as_ptr())
                } >= 0
                {
                    break;
                }
            }
        }
        // SAFETY: valid handle, options set, not yet initialized.
        check(unsafe { ffi::mpv_initialize(handle.ptr()) }, "starting mpv")?;

        let observed = [
            (TIME_POS, c"time-pos", ffi::MPV_FORMAT_DOUBLE),
            (DURATION, c"duration", ffi::MPV_FORMAT_DOUBLE),
            (PAUSE, c"pause", ffi::MPV_FORMAT_FLAG),
            (BUFFERING, c"paused-for-cache", ffi::MPV_FORMAT_FLAG),
            (MEDIA_TITLE, c"media-title", ffi::MPV_FORMAT_STRING),
            (VOLUME, c"volume", ffi::MPV_FORMAT_DOUBLE),
            (IDLE, c"idle-active", ffi::MPV_FORMAT_FLAG),
            (CACHED_UNTIL, c"demuxer-cache-time", ffi::MPV_FORMAT_DOUBLE),
            (VIDEO_WIDTH, c"video-params/w", ffi::MPV_FORMAT_INT64),
            (VIDEO_HEIGHT, c"video-params/h", ffi::MPV_FORMAT_INT64),
            // After the autorotate filter, so a phone video's portrait shape
            // is what the watch page sees.
            (
                VIDEO_ASPECT,
                c"video-out-params/aspect",
                ffi::MPV_FORMAT_DOUBLE,
            ),
            (FPS, c"container-fps", ffi::MPV_FORMAT_DOUBLE),
            (CODEC, c"video-format", ffi::MPV_FORMAT_STRING),
            (HWDEC, c"hwdec-current", ffi::MPV_FORMAT_STRING),
            (SEEKABLE, c"seekable", ffi::MPV_FORMAT_FLAG),
            (SPEED, c"speed", ffi::MPV_FORMAT_DOUBLE),
            (MUTE, c"mute", ffi::MPV_FORMAT_FLAG),
            // A node; as a string mpv writes it as JSON.
            (TRACKS, c"track-list", ffi::MPV_FORMAT_STRING),
            // keep-open holds the last frame instead of ending the file, so
            // the end is this flag turning on, not an end-file event.
            (EOF_REACHED, c"eof-reached", ffi::MPV_FORMAT_FLAG),
        ];
        for (id, name, format) in observed {
            // SAFETY: valid handle and a static property name.
            let code =
                unsafe { ffi::mpv_observe_property(handle.ptr(), id, name.as_ptr(), format) };
            check(code, "observing a property")?;
        }
        // SAFETY: valid handle; the level is a static string.
        unsafe { ffi::mpv_request_log_messages(handle.ptr(), c"warn".as_ptr()) };

        let wakeup = Box::into_raw(Box::new(repaint.clone()));
        // SAFETY: the callback only asks egui for a repaint, and the context
        // outlives it: Drop removes the callback before freeing it.
        unsafe { ffi::mpv_set_wakeup_callback(handle.ptr(), Some(wake), wakeup.cast()) };

        Ok(Self {
            handle,
            status: Status {
                idle: true,
                volume,
                speed: 1.0,
                ..Status::default()
            },
            wakeup,
            ytdl_failure: None,
            playback_events: PlaybackEvents::default(),
            load_id: LoadId::default(),
            max_resolution,
            captions,
            cookies_from_browser: None,
            current: None,
            signed_in: false,
            at_end: false,
            audio_only: false,
            pip_open: false,
            background: false,
            position_polled: false,
            stop_pending: false,
            file_started: false,
        })
    }

    pub fn handle(&self) -> Arc<Handle> {
        Arc::clone(&self.handle)
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Opens a YouTube link (or anything else mpv plays) in place of the
    /// current video, from `start` seconds when given (where it was left).
    /// It plays signed out: signed in, yt-dlp offers YouTube's web clients
    /// only, which hand out little more than one 360p stream without a PO
    /// token. [`Mpv::retry_signed_in`] covers what needs the session.
    pub fn load(&mut self, url: &str, start: Option<f64>) -> Result<(), Error> {
        self.load_with_browser_session(url, start, false)
    }

    pub fn has_browser_session(&self) -> bool {
        self.cookies_from_browser.is_some()
    }

    /// Whether this player holds a loaded, non-idle media file that can be
    /// paused in a warm tab slot and resumed immediately.
    pub fn has_loaded_file(&self) -> bool {
        self.playback_events.active && self.playback_events.loaded && !self.status.idle
    }

    /// Whether the active load used the configured browser session.
    pub fn is_signed_in(&self) -> bool {
        self.signed_in
    }

    /// Opens pre-extracted direct stream URLs without invoking `ytdl_hook`.
    /// Clears any stale `ytdl_hook` JSON so [`Mpv::take_ytdl_json`] will not report
    /// the previous video's metadata after this load finishes.
    pub fn load_direct(&mut self, spec: &DirectLoad<'_>) -> Result<(), Error> {
        self.current = None;
        self.signed_in = false;
        self.clear_ytdl_result();
        let options = direct_load_options(spec);
        self.load_with(spec.primary_url, &options)?;
        self.status.direct_stream = true;
        self.status.video_aspect = 0.0;
        self.set_paused(spec.paused)
    }

    /// Opens a fresh load using the configured browser session when requested.
    pub fn load_with_browser_session(
        &mut self,
        url: &str,
        start: Option<f64>,
        signed_in: bool,
    ) -> Result<(), Error> {
        self.current = Some((url.to_owned(), start));
        self.signed_in = signed_in && self.has_browser_session();
        match (
            start,
            self.cookies_from_browser
                .as_deref()
                .filter(|_| self.signed_in),
        ) {
            (start, Some(browser)) => self.load_with(
                url,
                &format!(
                    "start={:.3},{}",
                    start.unwrap_or(0.0),
                    session_option(browser)
                ),
            )?,
            (Some(start), None) => self.load_with(url, &format!("start={start:.3}"))?,
            (None, None) => self.replace(&["loadfile", url, "replace"])?,
        }
        // Clear after `replace` drains earlier observations, so the previous
        // video's queued aspect cannot be applied to this load.
        self.status.video_aspect = 0.0;
        self.set_paused(false)
    }

    /// Loads the last video again through the browser's session, once,
    /// after YouTube refused it signed out (an age limit or a private video). False when there is no session or it was tried.
    pub fn retry_signed_in(&mut self) -> Result<bool, Error> {
        let (true, Some((url, start)), false) = (
            self.has_browser_session(),
            self.current.clone(),
            self.signed_in,
        ) else {
            return Ok(false);
        };
        self.load_with_browser_session(&url, start, true)?;
        Ok(true)
    }

    /// Opens `url` again at `position`, keeping it paused or playing: how a
    /// new quality takes effect. mpv asks yt-dlp for the streams again,
    /// through the session when the video needed it.
    pub fn reload(&mut self, url: &str, position: f64, paused: bool) -> Result<(), Error> {
        self.current = Some((url.to_owned(), Some(position)));
        let mut options = format!(
            "start={position:.3},pause={}",
            if paused { "yes" } else { "no" }
        );
        if self.signed_in
            && let Some(browser) = &self.cookies_from_browser
        {
            options.push(',');
            options.push_str(&session_option(browser));
        }
        self.load_with(url, &options)
    }

    /// Unloads the video when its last tab closes and discards pending playback events.
    pub fn stop(&mut self) -> Result<(), Error> {
        self.replace(&["stop"])?;
        // Release ytdl_hook's cached extraction JSON (often several megabytes)
        // when no video is open. Missing properties on older mpv builds are harmless.
        self.clear_ytdl_result();
        self.stop_pending = true;
        self.status.video_aspect = 0.0;
        // Nothing left for a signed-in retry to reload.
        self.current = None;
        self.status.buffering = false;
        Ok(())
    }

    /// Opens `url` in place of the current video with per-file `options`.
    fn load_with(&mut self, url: &str, options: &str) -> Result<(), Error> {
        // The index argument (-1, ignored by "replace") came in mpv 0.38
        // (client API 2.3); older releases (such as Ubuntu 24.04's 0.37) take
        // per-file options directly as the third argument.
        // SAFETY: pure version query, thread-safe.
        let api = unsafe { ffi::mpv_client_api_version() };
        if api >= (2 << 16) | 3 {
            self.replace(&["loadfile", url, "replace", "-1", options])
        } else {
            self.replace(&["loadfile", url, "replace", options])
        }
    }

    pub fn load_id(&self) -> LoadId {
        self.load_id
    }

    fn replace(&mut self, args: &[&str]) -> Result<(), Error> {
        // Consume earlier observations before changing the file. Later queued
        // events still have to pass the playlist-id gate below.
        let _ = self.poll();
        self.playback_events = PlaybackEvents::default();
        self.load_id.0 += 1;
        self.ytdl_failure = None;
        self.at_end = false;
        self.status.idle = true;
        self.status.has_video = false;
        self.status.direct_stream = false;
        self.status.subtitles.clear();
        self.status.buffering = true;
        self.status.position = 0.0;
        self.status.duration = 0.0;
        self.status.seekable = false;
        self.stop_pending = false;
        self.command(args)?;
        // loadfile replace changes the playlist synchronously, while opening
        // and decoding happen later. IDs are unique for the mpv instance.
        // Missing identity fails closed: it cannot authorize a playback report.
        self.playback_events.expected = self
            .get_property("playlist/0/id")
            .and_then(|id| id.parse().ok());
        Ok(())
    }

    /// Whether only audio streams are requested and decoded.
    pub fn audio_only(&self) -> bool {
        self.audio_only
    }

    /// Sets whether to stream and decode only audio (`ba/b` and `vid=no`).
    pub fn set_audio_only(&mut self, audio_only: bool) -> Result<(), Error> {
        self.audio_only = audio_only;
        let format = if audio_only { AUDIO_FORMAT } else { FORMAT };
        let vid = if audio_only { "no" } else { "auto" };
        self.set_property("ytdl-format", format)?;
        self.set_property("vid", vid)?;
        self.set_position_polled(self.audio_only || self.pip_open || self.background)
    }

    /// Tells mpv whether Picture-in-Picture is open so `time-pos` and
    /// `demuxer-cache-time` are polled instead of waking every change.
    pub fn set_pip_open(&mut self, pip_open: bool) -> Result<(), Error> {
        self.pip_open = pip_open;
        self.set_position_polled(self.audio_only || self.pip_open || self.background)
    }

    /// Marks this player as resting in the background warm/idle pool so
    /// `time-pos` and `demuxer-cache-time` do not wake the root viewport.
    /// Discrete events (such as `Event::Idle`) keep waking normally.
    pub fn set_background(&mut self, background: bool) -> Result<(), Error> {
        self.background = background;
        self.set_position_polled(self.audio_only || self.pip_open || self.background)
    }

    /// Switches `time-pos` and `demuxer-cache-time` between being observed
    /// (a wakeup per change) and being read by [`Mpv::poll`] every [`POSITION_EVERY`].
    fn set_position_polled(&mut self, polled: bool) -> Result<(), Error> {
        if self.position_polled == polled {
            return Ok(());
        }
        self.position_polled = polled;
        // SAFETY: valid handle; TIME_POS and CACHED_UNTIL were registered by
        // `new` with static property names.
        let code = unsafe {
            if polled {
                let first = ffi::mpv_unobserve_property(self.handle.ptr(), TIME_POS);
                let second = ffi::mpv_unobserve_property(self.handle.ptr(), CACHED_UNTIL);
                if first < 0 { first } else { second }
            } else {
                let first = ffi::mpv_observe_property(
                    self.handle.ptr(),
                    TIME_POS,
                    c"time-pos".as_ptr(),
                    ffi::MPV_FORMAT_DOUBLE,
                );
                if first < 0 {
                    first
                } else {
                    ffi::mpv_observe_property(
                        self.handle.ptr(),
                        CACHED_UNTIL,
                        c"demuxer-cache-time".as_ptr(),
                        ffi::MPV_FORMAT_DOUBLE,
                    )
                }
            }
        };
        check(code, "observing the position")
    }

    /// Recent compressed stream rate, in bits per second, when reported by mpv.
    pub fn stream_bitrate(&self) -> Option<f64> {
        let video = self.get_double(c"video-bitrate")?;
        let audio = self.get_double(c"audio-bitrate").unwrap_or_default();
        let rate = video + audio;
        (rate.is_finite() && rate > 0.0).then_some(rate)
    }

    /// Sets how much video mpv keeps buffered ahead and behind in memory.
    pub fn set_buffer_limits(&self, ahead: &str, back: &str) -> Result<(), Error> {
        self.set_property("demuxer-max-bytes", ahead)?;
        self.set_property("demuxer-max-back-bytes", back)
    }

    /// Bounds how many seconds ahead mpv prefetches (`cache-secs`) and the
    /// remaining-buffer floor before prefetching resumes
    /// (`demuxer-hysteresis-secs`).
    pub fn set_cache_window(&self, cache_secs: u32, hysteresis_secs: u32) -> Result<(), Error> {
        let cache = cache_secs.to_string();
        let hysteresis = hysteresis_secs.to_string();
        self.set_property("cache-secs", &cache)?;
        if let Err(error) = self.set_property("demuxer-hysteresis-secs", &hysteresis) {
            // Older libmpv releases may lack hysteresis; cache-secs still holds.
            log::debug!("mpv rejected demuxer-hysteresis-secs: {error}");
        }
        Ok(())
    }

    /// Bounds the streams of the next video loaded to `resolution` (720 for
    /// 720p), by its smaller side, so a vertical video is judged like
    /// YouTube labels it. Below that, yt-dlp picks the best.
    pub fn set_max_resolution(&mut self, resolution: u32) -> Result<(), Error> {
        self.max_resolution = resolution;
        self.set_property("ytdl-raw-options", &raw_options(resolution, &self.captions))
    }

    /// The captions' languages yt-dlp offers from the next video loaded,
    /// besides the original language's automatic captions.
    pub fn set_caption_languages(&mut self, languages: Vec<String>) -> Result<(), Error> {
        if languages == self.captions {
            return Ok(());
        }
        self.captions = languages;
        self.set_property(
            "ytdl-raw-options",
            &raw_options(self.max_resolution, &self.captions),
        )
    }

    /// Reads tracks after an explicit captions request, independent of when
    /// the asynchronous track-list observation reaches the caller.
    pub fn refresh_subtitles(&mut self) {
        let tracks = self
            .get_property("track-list")
            .as_deref()
            .map(Tracks::from_track_list)
            .unwrap_or_default();
        self.status.subtitles = tracks.subtitles;
    }

    /// Shows the captions track `id` (from [`Status::subtitles`]), or none.
    pub fn set_subtitle(&self, id: Option<i64>) -> Result<(), Error> {
        match id {
            Some(id) => self.set_property("sid", &id.to_string()),
            None => self.set_property("sid", "no"),
        }
    }

    /// Caption appearance stays within mpv's subtitle renderer: no extra
    /// image downloads or text rendering on the interface thread.
    pub fn set_caption_style(&self, scale: f64, background: bool) -> Result<(), Error> {
        let scale = if scale.is_finite() {
            scale.clamp(0.5, 2.0)
        } else {
            1.0
        };
        self.set_property("sub-scale", &format!("{scale:.2}"))?;
        self.set_property(
            "sub-back-color",
            if background { "#C0000000" } else { "#00000000" },
        )?;
        self.set_property(
            "sub-border-style",
            if background {
                "background-box"
            } else {
                "outline-and-shadow"
            },
        )
    }

    /// 0.25 to 2, as YouTube offers.
    pub fn set_speed(&self, speed: f64) -> Result<(), Error> {
        self.set_property("speed", &format!("{:.2}", speed.clamp(0.25, 2.0)))
    }

    pub fn set_muted(&self, muted: bool) -> Result<(), Error> {
        self.set_property("mute", if muted { "yes" } else { "no" })
    }

    /// One frame ahead or back, pausing: the `.` and `,` keys.
    pub fn frame_step(&self, forward: bool) -> Result<(), Error> {
        self.command(&[if forward {
            "frame-step"
        } else {
            "frame-back-step"
        }])
    }

    /// Plays the video over and over, as Shorts do, from the next load on.
    pub fn set_looping(&self, looping: bool) -> Result<(), Error> {
        self.set_property("loop-file", if looping { "inf" } else { "no" })
    }

    /// The browser whose YouTube session yt-dlp reads itself
    /// (`browser[+keyring][:profile]`) for a video refused signed out;
    /// `None` forgets it. The session never passes through a file.
    pub fn set_cookies_from_browser(&mut self, browser: Option<String>) {
        self.cookies_from_browser = browser;
    }

    fn clear_ytdl_result(&self) {
        let _ = self.command(&["del", "user-data/mpv/ytdl/json-subprocess-result"]);
    }

    /// Take the hook's extraction result once, on its matching `Loaded` event.
    pub fn take_ytdl_json(&self, load: LoadId) -> Option<String> {
        if load != self.load_id {
            return None;
        }
        if let Some(stdout) = self.get_property("user-data/mpv/ytdl/json-subprocess-result/stdout")
        {
            self.clear_ytdl_result();
            return Some(unquoted(stdout));
        }
        // Read as a whole, the result is JSON with yt-dlp's output inside.
        let result = self.get_property("user-data/mpv/ytdl/json-subprocess-result")?;
        self.clear_ytdl_result();
        let result: serde_json::Value = serde_json::from_str(&result).ok()?;
        result.get("stdout")?.as_str().map(str::to_owned)
    }

    fn get_double(&self, name: &CStr) -> Option<f64> {
        let mut value = 0.0_f64;
        // SAFETY: `self.handle.ptr()` is a valid initialized handle and `value`
        // matches `MPV_FORMAT_DOUBLE`.
        let code = unsafe {
            ffi::mpv_get_property(
                self.handle.ptr(),
                name.as_ptr(),
                ffi::MPV_FORMAT_DOUBLE,
                (&mut value as *mut f64).cast(),
            )
        };
        (code >= 0).then_some(value)
    }

    fn get_flag(&self, name: &CStr) -> Option<bool> {
        let mut value: c_int = 0;
        // SAFETY: `self.handle.ptr()` is a valid initialized handle and `value`
        // matches `MPV_FORMAT_FLAG`.
        let code = unsafe {
            ffi::mpv_get_property(
                self.handle.ptr(),
                name.as_ptr(),
                ffi::MPV_FORMAT_FLAG,
                (&mut value as *mut c_int).cast(),
            )
        };
        (code >= 0).then_some(value != 0)
    }

    fn get_property(&self, name: &str) -> Option<String> {
        let name = CString::new(name).expect("property names have no NUL");
        // SAFETY: valid handle and name; the result is mpv's to free.
        unsafe {
            let value = ffi::mpv_get_property_string(self.handle.ptr(), name.as_ptr());
            if value.is_null() {
                return None;
            }
            let text = CStr::from_ptr(value).to_string_lossy().into_owned();
            ffi::mpv_free(value.cast());
            Some(text)
        }
    }

    pub fn set_paused(&self, paused: bool) -> Result<(), Error> {
        self.set_property("pause", if paused { "yes" } else { "no" })
    }

    /// Seeks to `seconds` from the start. `exact` is for a released seek
    /// bar; while it is dragged, keyframes answer faster.
    pub fn seek_to(&self, seconds: f64, exact: bool) -> Result<(), Error> {
        let flags = if exact {
            "absolute+exact"
        } else {
            "absolute+keyframes"
        };
        self.command(&["seek", &format!("{seconds:.3}"), flags])
    }

    pub fn seek_by(&self, seconds: f64) -> Result<(), Error> {
        self.command(&["seek", &format!("{seconds:.3}"), "relative"])
    }

    pub fn set_volume(&self, volume: f64) -> Result<(), Error> {
        self.set_property("volume", &volume_text(volume))
    }

    fn command(&self, args: &[&str]) -> Result<(), Error> {
        let owned: Vec<CString> = args
            .iter()
            .map(|arg| CString::new(arg.replace('\0', "")).expect("NUL removed"))
            .collect();
        let mut pointers: Vec<*const c_char> = owned.iter().map(|arg| arg.as_ptr()).collect();
        pointers.push(std::ptr::null());
        // SAFETY: a NULL-terminated array of strings that outlive the call.
        check(
            unsafe { ffi::mpv_command(self.handle.ptr(), pointers.as_mut_ptr()) },
            "running a command",
        )
    }

    fn set_property(&self, name: &str, value: &str) -> Result<(), Error> {
        let name = CString::new(name).expect("property names have no NUL");
        let value = CString::new(value.replace('\0', "")).expect("NUL removed");
        // SAFETY: valid handle and NUL-terminated strings.
        check(
            unsafe {
                ffi::mpv_set_property_string(self.handle.ptr(), name.as_ptr(), value.as_ptr())
            },
            "setting a property",
        )
    }

    /// Whether this file is actively playing rather than waiting at its end.
    pub fn is_playing(&self) -> bool {
        self.playback_events.active
            && self.playback_events.loaded
            && !self.status.idle
            && !self.status.paused
            && !self.status.buffering
            && !self.at_end
    }

    /// Reads every pending event without waiting. Call once per frame on
    /// the interface thread; the wakeup callback asks for that frame.
    pub fn poll(&mut self) -> Vec<Event> {
        let mut events = Vec::new();
        let was_at_end = self.at_end;
        loop {
            // SAFETY: valid handle; a zero timeout never blocks, and the
            // event stays valid until the next mpv_wait_event call.
            let event = unsafe { &*ffi::mpv_wait_event(self.handle.ptr(), 0.0) };
            match event.event_id {
                ffi::MPV_EVENT_NONE => break,
                ffi::MPV_EVENT_START_FILE => {
                    // SAFETY: mpv documents start-file's payload as this struct.
                    let start = unsafe { &*(event.data as *const ffi::mpv_event_start_file) };
                    self.file_started = true;
                    self.playback_events.start(start.playlist_entry_id);
                    self.ytdl_failure = None;
                }
                ffi::MPV_EVENT_PROPERTY_CHANGE => {
                    // SAFETY: mpv documents data as mpv_event_property here.
                    let property = unsafe { &*(event.data as *const ffi::mpv_event_property) };
                    // SAFETY: data matches the format mpv reports.
                    if self.playback_events.active
                        || matches!(event.reply_userdata, VOLUME | PAUSE | SPEED | MUTE)
                    {
                        unsafe { self.apply_property(event.reply_userdata, property) };
                    }
                }
                ffi::MPV_EVENT_FILE_LOADED if self.playback_events.loaded() => {
                    self.status.idle = false;
                    self.ytdl_failure = None;
                    events.push(Event::Loaded(self.load_id));
                }
                ffi::MPV_EVENT_PLAYBACK_RESTART
                    if self.playback_events.active && self.playback_events.loaded =>
                {
                    self.playback_events.restart();
                    self.status.idle = false;
                    self.status.buffering = false;
                }
                ffi::MPV_EVENT_END_FILE => {
                    self.file_started = false;
                    // Return freed demuxer/decoder pages even for superseded
                    // loads (resolution switches and video changes).
                    memory::trim_heap();
                    // SAFETY: mpv documents data as mpv_event_end_file here.
                    let end = unsafe { &*(event.data as *const ffi::mpv_event_end_file) };
                    if !self.playback_events.current(end.playlist_entry_id) {
                        continue;
                    }
                    match end.reason {
                        ffi::MPV_END_FILE_REASON_EOF => events.push(Event::Finished),
                        ffi::MPV_END_FILE_REASON_ERROR => {
                            log::warn!("mpv could not play: {}", Error::new(end.error, "playback"));
                            let failure = Failure::from_playback(
                                end.error,
                                self.playback_events.loaded,
                                self.ytdl_failure.take(),
                            );
                            events.push(Event::Failed(self.load_id, failure));
                        }
                        _ => self.ytdl_failure = None,
                    }
                }
                ffi::MPV_EVENT_LOG_MESSAGE => {
                    // SAFETY: mpv documents data as mpv_event_log_message here.
                    let message = unsafe { &*(event.data as *const ffi::mpv_event_log_message) };
                    if log::log_enabled!(target: "mpv", log::Level::Warn) {
                        log::warn!(target: "mpv", "mpv reported a playback diagnostic");
                    }
                    if self.playback_events.active {
                        // SAFETY: both strings are valid for the event's lifetime.
                        let prefix = unsafe { CStr::from_ptr(message.prefix) }.to_bytes();
                        if prefix == b"ytdl_hook" {
                            // SAFETY: `message.text` is valid for the event's lifetime.
                            let text = unsafe { CStr::from_ptr(message.text) }.to_string_lossy();
                            self.ytdl_failure = Failure::after_ytdl(self.ytdl_failure, &text);
                        }
                    }
                }
                ffi::MPV_EVENT_IDLE => {
                    self.file_started = false;
                    // Discrete idle event (emitted after demuxer and VO teardown
                    // finish; never coalesced like `idle-active` property updates).
                    if self.stop_pending && self.playback_events.expected.is_none() {
                        self.stop_pending = false;
                        memory::trim_heap();
                        events.push(Event::Idle);
                    }
                }
                ffi::MPV_EVENT_SHUTDOWN => break,
                _ => {}
            }
        }
        if self.position_polled && !self.background && self.playback_events.active {
            // Also read while paused: a paused seek moves `time-pos`, and
            // nothing else reports it while the property is not observed.
            self.status.position = self.get_double(c"time-pos").unwrap_or(0.0);
            self.status.cached_until = self.get_double(c"demuxer-cache-time").unwrap_or(0.0);
            if self.is_playing() {
                // SAFETY: the boxed context lives until Drop.
                unsafe { &*self.wakeup }
                    .request_repaint_after_for(POSITION_EVERY, egui::ViewportId::ROOT);
            }
        }
        // If `stop()` ran while no file had started (already idle, or a quick
        // `load -> stop` cancelled the queued playlist entry before
        // `START_FILE`), no `MPV_EVENT_IDLE` will follow; confirm idle now.
        if self.stop_pending
            && !self.file_started
            && self.playback_events.expected.is_none()
            && self.get_property("filename").is_none()
            && self.get_flag(c"idle-active") == Some(true)
        {
            self.stop_pending = false;
            memory::trim_heap();
            events.push(Event::Idle);
        }
        let playing = self.is_playing();
        if self.playback_events.started(playing) {
            events.push(Event::Started);
        }
        if self.at_end && !was_at_end && !events.contains(&Event::Finished) {
            events.push(Event::Finished);
        }
        events
    }

    /// # Safety
    ///
    /// `property.data` must point at a value of `property.format`, as mpv
    /// guarantees for a property-change event.
    unsafe fn apply_property(&mut self, id: u64, property: &ffi::mpv_event_property) {
        // SAFETY (all four): the caller guarantees data matches format, and
        // each read checks the format first. MPV_FORMAT_NONE means the
        // property is unavailable, as duration is before a file loads.
        let double = (property.format == ffi::MPV_FORMAT_DOUBLE)
            .then(|| unsafe { *(property.data as *const f64) });
        let flag = (property.format == ffi::MPV_FORMAT_FLAG)
            .then(|| unsafe { *(property.data as *const c_int) != 0 });
        let integer = (property.format == ffi::MPV_FORMAT_INT64)
            .then(|| unsafe { *(property.data as *const i64) });
        let raw_string = (property.format == ffi::MPV_FORMAT_STRING).then(|| {
            // SAFETY: caller guarantees `property.data` points at a `*const c_char`.
            unsafe { CStr::from_ptr(*(property.data as *const *const c_char)) }.to_string_lossy()
        });
        if id == EOF_REACHED {
            self.at_end = flag.unwrap_or(false);
            return;
        }
        let status = &mut self.status;
        match id {
            TIME_POS => status.position = double.unwrap_or(0.0),
            DURATION => status.duration = double.unwrap_or(0.0),
            CACHED_UNTIL => status.cached_until = double.unwrap_or(0.0),
            VOLUME => status.volume = double.unwrap_or(status.volume),
            PAUSE => status.paused = flag.unwrap_or(false),
            BUFFERING => status.buffering = flag.unwrap_or(false),
            IDLE => status.idle = flag.unwrap_or(true),
            SEEKABLE => status.seekable = flag.unwrap_or(false),
            MEDIA_TITLE => status.title = raw_string.map(std::borrow::Cow::into_owned),
            VIDEO_WIDTH => status.video_width = integer.unwrap_or(0),
            VIDEO_HEIGHT => status.video_height = integer.unwrap_or(0),
            VIDEO_ASPECT => {
                status.video_aspect = double
                    .filter(|aspect| aspect.is_finite() && *aspect > 0.0)
                    .unwrap_or(0.0);
            }
            FPS => status.fps = double.unwrap_or(0.0),
            CODEC => status.codec = raw_string.map(std::borrow::Cow::into_owned),
            // "no" (or nothing) while the CPU decodes.
            HWDEC => {
                status.hwdec = raw_string
                    .as_deref()
                    .filter(|name| !name.is_empty() && *name != "no")
                    .map(str::to_owned);
            }
            SPEED => status.speed = double.unwrap_or(1.0),
            MUTE => status.muted = flag.unwrap_or(false),
            TRACKS => {
                let tracks = raw_string
                    .as_deref()
                    .map(Tracks::from_track_list)
                    .unwrap_or_default();
                status.has_video = tracks.has_video;
                status.subtitles = tracks.subtitles;
            }
            _ => {}
        }
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        // SAFETY: removing the callback first means mpv never calls it with
        // the context freed below.
        unsafe {
            ffi::mpv_set_wakeup_callback(self.handle.ptr(), None, std::ptr::null_mut());
            drop(Box::from_raw(self.wakeup));
        }
    }
}

/// yt-dlp's options for every load. The format sort bounds the streams to
/// `resolution`: `res` is a format's smaller side, and `res:1080` prefers
/// the largest at or below 1080. The captions are the uploader's and
/// YouTube's automatic ones in `captions`' languages (base codes, "pt"),
/// plus the automatic captions in the video's own language (`-orig`); mpv
/// opens a track only once it is shown. A list value goes in brackets, mpv's quoting, so its
/// commas stay inside it.
fn raw_options(resolution: u32, captions: &[String]) -> String {
    let mut languages: Vec<String> = captions
        .iter()
        .filter(|lang| !lang.is_empty() && lang.chars().all(|c| c.is_ascii_alphanumeric()))
        // The language, a region ("pt-BR") and one translation into it
        // ("pt-en"), not the translations' own regions ("pt-PT-de-DE").
        .map(|lang| format!("{lang}(-[a-zA-Z0-9]+)?"))
        .collect();
    languages.push(".*-orig".to_owned());
    // A finished live stream's chat replay is listed as captions.
    languages.push("-live_chat".to_owned());
    format!(
        "format-sort=res:{resolution},write-auto-subs=,sub-langs=[{}]",
        languages.join(",")
    )
}

/// The per-file option that adds the browser's session to yt-dlp's
/// options for one load. The value goes as `%length%value`, mpv's quoting
/// in a `loadfile` option list, so a comma in a profile's name cannot
/// split it.
fn session_option(browser: &str) -> String {
    let value = format!("cookies-from-browser={browser}");
    format!("ytdl-raw-options-append=%{}%{value}", value.len())
}

/// Formats per-file `loadfile` options for a direct stream load, length-quoting
/// URLs and headers with `%<len>%` so commas or `=` inside them stay intact.
fn direct_load_options(spec: &DirectLoad<'_>) -> String {
    let mut parts = vec![
        "ytdl=no".to_owned(),
        format!("pause={}", if spec.paused { "yes" } else { "no" }),
    ];
    if let Some(start) = spec.start.filter(|s| s.is_finite() && *s > 0.0) {
        parts.push(format!("start={start:.3}"));
    }
    if let Some(audio) = spec.audio_url {
        parts.push(format!("audio-file=%{}%{audio}", audio.len()));
    }
    if let Some(ua) = spec.user_agent {
        parts.push(format!("user-agent=%{}%{ua}", ua.len()));
    }
    for sub in spec.sub_files {
        if !sub.is_empty() {
            parts.push(format!("sub-files-append=%{}%{sub}", sub.len()));
        }
    }
    parts.join(",")
}

/// mpv's volume value: 0 to 100, as a whole number.
fn volume_text(volume: f64) -> String {
    format!("{:.0}", volume.clamp(0.0, 100.0))
}

/// mpv hands a user-data string back JSON-encoded, quotes and escapes
/// included; yt-dlp's own JSON is an object, so a string is unwrapped.
fn unquoted(value: String) -> String {
    serde_json::from_str::<String>(&value).unwrap_or(value)
}

/// mpv's client-event wakeup: only the root viewport runs the app logic
/// that drains these events. This callback may run on any thread.
unsafe extern "C" fn wake(context: *mut c_void) {
    // SAFETY: the pointer is the boxed context Mpv::new registered.
    let context = unsafe { &*(context as *const egui::Context) };
    context.request_repaint_of(egui::ViewportId::ROOT);
}

#[cfg(test)]
mod tests {
    #[test]
    fn client_events_wake_root_from_a_child_pass() {
        let ctx = egui::Context::default();
        let child = egui::ViewportId::from_hash_of("pip-window");
        // egui's first pass (font texture, initial layout) asks for one more;
        // settle it so the assertions below only see the wake.
        for _ in 0..4 {
            if !ctx.has_requested_repaint_for(&egui::ViewportId::ROOT) {
                break;
            }
            let mut pass = ctx.run_ui(egui::RawInput::default(), |_| {});
            pass.textures_delta.clear();
        }
        let mut input = egui::RawInput {
            viewport_id: child,
            ..Default::default()
        };
        input.viewports.insert(child, egui::ViewportInfo::default());
        let _ = ctx.run_ui(input, |ui| {
            assert_eq!(ui.ctx().viewport_id(), child);
            assert!(!ctx.has_requested_repaint_for(&egui::ViewportId::ROOT));
            // SAFETY: the context stays live for the synchronous callback.
            unsafe { super::wake(std::ptr::from_ref(&ctx).cast_mut().cast()) };
            assert!(ctx.has_requested_repaint_for(&egui::ViewportId::ROOT));
        });
    }

    #[test]
    fn replacement_ignores_old_events_until_its_own_load_started() {
        let mut gate = super::PlaybackEvents {
            expected: Some(2),
            ..Default::default()
        };
        assert!(!gate.started(true));
        gate.restart();
        assert!(!gate.started(true));
        gate.start(1);
        assert!(!gate.loaded());
        gate.restart();
        assert!(!gate.started(true));
        assert!(!gate.current(1));
        gate.start(2);
        assert!(!gate.started(true));
        assert!(gate.loaded());
        assert!(!gate.started(true));
        gate.restart();
        assert!(!gate.started(false));
        assert!(gate.started(true));
        assert!(!gate.started(true));
        assert!(!gate.current(1));
        assert!(gate.current(2));
        // Even a queued start from a superseded third load cannot qualify.
        gate.start(3);
        assert!(!gate.started(true));
        assert!(!gate.loaded());
        // An unreadable playlist id also fails closed.
        let mut unknown = super::PlaybackEvents::default();
        unknown.start(2);
        assert!(!unknown.loaded());
        assert!(!unknown.started(true));
    }

    use super::*;

    /// Tests that open an mpv instance take turns: one of them counts the
    /// process's Lua script threads, and every live instance adds its own.
    static INSTANCE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub(crate) fn instance_turn() -> std::sync::MutexGuard<'static, ()> {
        INSTANCE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Scripts start on threads of their own during initialize, and Linux
    /// lists threads by name.
    #[cfg(target_os = "linux")]
    #[test]
    fn of_mpvs_own_scripts_only_the_ytdl_hook_runs() {
        let _turn = instance_turn();
        let player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        let scripts: Vec<String> = std::fs::read_dir("/proc/self/task")
            .unwrap()
            .filter_map(|task| std::fs::read_to_string(task.ok()?.path().join("comm")).ok())
            .map(|name| name.trim().to_owned())
            .filter(|name| name.starts_with("lua/"))
            .collect();
        // An mpv built without Lua runs no script at all.
        assert!(
            scripts.is_empty() || scripts == ["lua/ytdl_hook"],
            "{scripts:?}"
        );
        drop(player);
    }

    #[test]
    fn reads_why_yt_dlp_failed() {
        let failure = |line| Failure::from_ytdl(line);
        assert_eq!(
            failure(
                "ERROR: [youtube] W0jPTqIo5oE: Sign in to confirm you\u{2019}re not a bot. Use --cookies-from-browser"
            ),
            Some(Failure::BotCheck)
        );
        assert_eq!(
            failure(
                "ERROR: [youtube] abc: Sign in to confirm your age. This video may be inappropriate"
            ),
            Some(Failure::AgeRestricted)
        );
        assert_eq!(
            failure("ERROR: [youtube] abc: Private video. Sign in if you've been granted access"),
            Some(Failure::Unavailable)
        );
        assert_eq!(
            failure("ERROR: [youtube] abc: Video unavailable"),
            Some(Failure::Unavailable)
        );
        assert_eq!(
            failure("ERROR: [youtube] abc: nsig extraction failed"),
            Some(Failure::Extraction)
        );
        assert_eq!(
            failure("WARNING: [youtube] abc: HTTP Error 429: Too Many Requests"),
            None
        );
    }

    #[test]
    fn stream_access_errors_are_classified_without_retaining_diagnostics() {
        assert_eq!(
            Failure::from_ytdl("ERROR: HTTP Error 403: Forbidden https://example.invalid/private"),
            Some(Failure::Forbidden)
        );
        assert_eq!(
            Failure::from_ytdl("ERROR: HTTP Error 429: Too Many Requests"),
            Some(Failure::RateLimited)
        );
    }

    #[test]
    fn playback_failures_distinguish_loading_from_interruption() {
        assert_eq!(
            Failure::from_playback(ffi::MPV_ERROR_LOADING_FAILED, false, None),
            Failure::Loading
        );
        assert_eq!(
            Failure::from_playback(ffi::MPV_ERROR_LOADING_FAILED, true, None),
            Failure::Interrupted
        );
        assert_eq!(
            Failure::from_playback(-20, true, Some(Failure::YtdlFailed)),
            Failure::Interrupted
        );
        assert_eq!(
            Failure::from_playback(
                ffi::MPV_ERROR_LOADING_FAILED,
                false,
                Some(Failure::BotCheck)
            ),
            Failure::BotCheck
        );
        for (code, expected) in [
            (ffi::MPV_ERROR_AO_INIT_FAILED, Failure::AudioOutput),
            (ffi::MPV_ERROR_VO_INIT_FAILED, Failure::VideoOutput),
            (ffi::MPV_ERROR_UNKNOWN_FORMAT, Failure::UnknownFormat),
        ] {
            assert_eq!(Failure::from_playback(code, true, None), expected);
        }
    }

    /// The lines mpv's ytdl hook logs when yt-dlp hands back nothing; mpv
    /// then opens the watch page itself and ends with an unknown format.
    #[test]
    fn a_failed_yt_dlp_run_is_not_reported_as_a_stream_format() {
        let ended = |lines: &[&str]| {
            let diagnostic = lines
                .iter()
                .fold(None, |previous, line| Failure::after_ytdl(previous, line));
            Failure::from_playback(ffi::MPV_ERROR_UNKNOWN_FORMAT, false, diagnostic)
        };
        assert_eq!(
            ended(&[
                "Subprocess failed: init",
                "",
                "youtube-dl failed: not found or not enough permissions",
            ]),
            Failure::YtdlMissing
        );
        assert_eq!(
            ended(&[
                "ERROR: [youtube] abc: Requested format is not available",
                "youtube-dl failed: unexpected error occurred",
            ]),
            Failure::YtdlFailed
        );
        // A crash prints no ERROR line, only the hook's summary.
        assert_eq!(
            ended(&[
                "Traceback (most recent call last):",
                "youtube-dl failed: unexpected error occurred",
            ]),
            Failure::YtdlFailed
        );
        // The summary keeps the cause yt-dlp named.
        assert_eq!(
            ended(&[
                "ERROR: [youtube] abc: Sign in to confirm you\u{2019}re not a bot.",
                "youtube-dl failed: unexpected error occurred",
            ]),
            Failure::BotCheck
        );
        assert_eq!(ended(&[]), Failure::UnknownFormat);
    }

    #[test]
    fn yt_dlp_is_asked_for_the_captions_languages() {
        assert_eq!(
            raw_options(1080, &["pt".to_owned(), "en".to_owned()]),
            "format-sort=res:1080,write-auto-subs=,sub-langs=[pt(-[a-zA-Z0-9]+)?,en(-[a-zA-Z0-9]+)?,.*-orig,-live_chat]"
        );
        // Nothing that could close the brackets gets in.
        assert_eq!(
            raw_options(720, &["e]n".to_owned(), String::new(), "pt-BR".to_owned()]),
            "format-sort=res:720,write-auto-subs=,sub-langs=[.*-orig,-live_chat]"
        );
    }

    #[test]
    fn captions_tracks_are_read_from_the_track_list() {
        let json = r#"[
            {"id": 1, "type": "video", "selected": true},
            {"id": 1, "type": "sub", "lang": "en", "title": "English", "selected": false},
            {"id": 2, "type": "sub", "lang": "pt-orig", "selected": true}
        ]"#;
        assert_eq!(
            Tracks::from_track_list(json).subtitles,
            vec![
                Subtitle {
                    id: 1,
                    lang: "en".to_owned(),
                    title: "English".to_owned(),
                    selected: false,
                },
                Subtitle {
                    id: 2,
                    lang: "pt-orig".to_owned(),
                    title: "pt-orig".to_owned(),
                    selected: true,
                },
            ]
        );
        assert!(Tracks::from_track_list("not json").subtitles.is_empty());
    }

    #[test]
    fn the_track_list_says_whether_the_file_has_a_picture() {
        let video = Tracks::from_track_list(
            r#"[{"id": 1, "type": "video", "selected": true}, {"id": 2, "type": "audio", "selected": true}]"#,
        );
        assert!(video.has_video);
        assert!(video.subtitles.is_empty());

        let audio = Tracks::from_track_list(r#"[{"id": 2, "type": "audio"}]"#);
        assert!(!audio.has_video);

        let deselected = Tracks::from_track_list(
            r#"[{"id": 1, "type": "video", "selected": false}, {"id": 2, "type": "audio", "selected": true}]"#,
        );
        assert!(
            !deselected.has_video,
            "a deselected video track cannot produce a picture"
        );

        let cover_art = Tracks::from_track_list(
            r#"[{"id": 1, "type": "video", "selected": true, "albumart": true}]"#,
        );
        assert!(!cover_art.has_video, "cover art is not a video picture");

        assert!(!Tracks::from_track_list("not json").has_video);
    }

    #[test]
    fn an_explicit_browser_session_load_uses_signed_in_mode_only_when_configured() {
        let _turn = instance_turn();
        let mut player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        player
            .load_with_browser_session("memory://synthetic", None, true)
            .unwrap();
        assert!(!player.signed_in);
        player.set_cookies_from_browser(Some("synthetic-browser".into()));
        player
            .load_with_browser_session("memory://synthetic", None, true)
            .unwrap();
        assert!(player.signed_in);
        assert!(!player.retry_signed_in().unwrap());
        player.load("memory://synthetic", None).unwrap();
        assert!(!player.signed_in);
    }

    #[test]
    fn yt_dlp_output_is_read_through_mpv_quoting() {
        let json = r#"{"id": "abc", "formats": []}"#;
        let quoted = serde_json::to_string(json).unwrap();
        assert_eq!(unquoted(quoted), json);
        assert_eq!(unquoted(json.to_owned()), json);
    }

    #[test]
    fn audio_only_mode_toggles_properties() {
        let _turn = instance_turn();
        let mut player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        assert!(!player.audio_only());
        player.set_audio_only(true).unwrap();
        assert!(player.audio_only());
        player.set_audio_only(false).unwrap();
        assert!(!player.audio_only());
        player.set_pip_open(true).unwrap();
        assert!(player.position_polled);
        player.set_background(true).unwrap();
        player.set_pip_open(false).unwrap();
        assert!(player.position_polled);
        player.set_background(false).unwrap();
        assert!(!player.position_polled);
        assert_eq!(player.get_property("osd-on-seek").as_deref(), Some("no"));
        assert_eq!(player.get_flag(c"idle-active"), Some(true));
        assert!(player.get_double(c"volume").is_some());
    }

    #[test]
    fn buffer_limits_default_to_mpv_standard_and_update_at_runtime() {
        let _turn = instance_turn();
        let player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        assert_eq!(
            player
                .get_property("demuxer-max-bytes")
                .and_then(|v| v.parse::<u64>().ok()),
            Some(150 * 1024 * 1024),
        );
        assert_eq!(
            player
                .get_property("demuxer-max-back-bytes")
                .and_then(|v| v.parse::<u64>().ok()),
            Some(50 * 1024 * 1024),
        );
        assert_eq!(player.get_double(c"cache-secs"), Some(60.0));
        if let Some(hysteresis) = player.get_double(c"demuxer-hysteresis-secs") {
            assert_eq!(hysteresis, 30.0);
        }
        player.set_buffer_limits("50MiB", "20MiB").unwrap();
        player.set_cache_window(30, 15).unwrap();
        assert_eq!(
            player
                .get_property("demuxer-max-bytes")
                .and_then(|v| v.parse::<u64>().ok()),
            Some(50 * 1024 * 1024),
        );
        assert_eq!(
            player
                .get_property("demuxer-max-back-bytes")
                .and_then(|v| v.parse::<u64>().ok()),
            Some(20 * 1024 * 1024),
        );
        assert_eq!(player.get_double(c"cache-secs"), Some(30.0));
        if let Some(hysteresis) = player.get_double(c"demuxer-hysteresis-secs") {
            assert_eq!(hysteresis, 15.0);
        }
    }

    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    /// Bytes of silence in [`silent_wav`]: half a second of 8 kHz, 16-bit
    /// mono samples.
    const SILENCE_BYTES: u32 = 8000;
    const WAV_HEADER_BYTES: usize = 44;

    /// A WAV file of silence: a stream ffmpeg opens without a network or a
    /// video output.
    fn silent_wav() -> Vec<u8> {
        let mut wav = Vec::with_capacity(WAV_HEADER_BYTES + SILENCE_BYTES as usize);
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + SILENCE_BYTES).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes()); // fmt chunk size
        wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
        wav.extend_from_slice(&1u16.to_le_bytes()); // mono
        wav.extend_from_slice(&8000u32.to_le_bytes()); // samples per second
        wav.extend_from_slice(&16000u32.to_le_bytes()); // bytes per second
        wav.extend_from_slice(&2u16.to_le_bytes()); // bytes per sample
        wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&SILENCE_BYTES.to_le_bytes());
        wav.resize(WAV_HEADER_BYTES + SILENCE_BYTES as usize, 0);
        wav
    }

    /// Ends the test server's accept loop when the test ends, also when an
    /// assertion or `unwrap` unwinds first.
    struct StopOnDrop(Arc<AtomicBool>);

    impl Drop for StopOnDrop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }

    /// Reads a request up to the blank line that ends its headers.
    fn read_request_head(client: &mut TcpStream) -> String {
        let mut head = Vec::new();
        let mut buffer = [0u8; 1024];
        while !head.windows(4).any(|w| w == b"\r\n\r\n") {
            match client.read(&mut buffer) {
                Ok(0) | Err(_) => break,
                Ok(n) => head.extend_from_slice(&buffer[..n]),
            }
        }
        String::from_utf8_lossy(&head).into_owned()
    }

    /// Answers 403 to the first `refusals` requests and the WAV to every
    /// later one, until `stop` is set.
    fn serve_after_refusals(listener: TcpListener, refusals: usize, stop: Arc<AtomicBool>) {
        let wav = silent_wav();
        let mut answered = 0;
        while !stop.load(Ordering::Relaxed) {
            let Ok((mut client, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            // Bounded, so a client that stalls cannot keep the test running.
            let timeout = Some(Duration::from_secs(5));
            client.set_nonblocking(false).unwrap();
            client.set_read_timeout(timeout).unwrap();
            client.set_write_timeout(timeout).unwrap();
            read_request_head(&mut client);
            // A client that hung up is ffmpeg's to report, not the server's.
            let _ = if answered < refusals {
                client.write_all(
                    b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
            } else {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    wav.len()
                );
                client
                    .write_all(head.as_bytes())
                    .and_then(|()| client.write_all(&wav))
            };
            answered += 1;
        }
    }

    /// YT-9: YouTube answers 403 for a stream until its `available_at`,
    /// and libmpv before 0.42 opens it at once, through ffmpeg. A stream
    /// refused twice (ffmpeg's first attempt and its immediate retry) must
    /// load at the attempt that follows a second later. libmpv 0.42 opens
    /// `http` with libcurl instead (its ytdl hook waits), so `lavf://` makes
    /// every version take the ffmpeg path, which also keeps the hook's
    /// yt-dlp fallback for `http` links out of the test.
    #[test]
    fn yt9_a_stream_refused_until_it_is_available_still_loads() {
        let _turn = instance_turn();
        let mut player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        // Test machines may have no sound device.
        player.set_property("ao", "null").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = StopOnDrop(Arc::new(AtomicBool::new(false)));
        let server = {
            let stop = Arc::clone(&stop.0);
            std::thread::spawn(move || serve_after_refusals(listener, 2, stop))
        };

        player
            .load(&format!("lavf://http://{address}/stream.wav"), None)
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let outcome = 'wait: loop {
            for event in player.poll() {
                match event {
                    Event::Loaded(_) => break 'wait Ok(()),
                    Event::Failed(_, failure) => break 'wait Err(format!("{failure:?}")),
                    _ => {}
                }
            }
            if Instant::now() > deadline {
                break Err("no outcome within 20 seconds".to_owned());
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        drop(player);
        drop(stop);
        server.join().unwrap();

        assert_eq!(outcome, Ok(()));
    }

    #[test]
    fn a_paused_seek_moves_the_polled_position() {
        let _turn = instance_turn();
        let mut player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        player.set_property("ao", "null").unwrap();
        player.set_property("vo", "null").unwrap();
        // Audio-only and PiP read `time-pos` on a timer instead of observing it.
        player.set_pip_open(true).unwrap();
        player.load("av://lavfi:sine=duration=60", None).unwrap();
        player.set_paused(true).unwrap();

        let wait_for = |player: &mut Mpv, what: &str, done: &dyn Fn(&Mpv) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                let _ = player.poll();
                if done(player) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("{what} within 10 seconds: {:?}", player.status());
        };
        wait_for(&mut player, "no paused load", &|player| {
            player.has_loaded_file() && player.status().paused
        });

        player.seek_to(10.0, true).unwrap();
        wait_for(&mut player, "the paused seek was not reported", &|player| {
            (player.status().position - 10.0).abs() < 1.0
        });
        assert!(player.status().paused);
    }

    /// Run alone in a fresh test process; sample before reading the property again.
    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "local libmpv extraction-result memory measurement"]
    fn ytdl_retention_probe() {
        let _turn = instance_turn();
        let player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        let stdout = "user-data/mpv/ytdl/json-subprocess-result/stdout";
        let json = format!(
            r#"{{"id":"fixture","description":"{}"}}"#,
            "x".repeat(4 << 20)
        );
        let bytes = json.len();
        player.set_property(stdout, &json).unwrap();
        drop(json);
        let taken = player.take_ytdl_json(player.load_id()).unwrap();
        assert_eq!(taken.len(), bytes);
        let start = std::time::Instant::now();
        let parsed: serde_json::Value = serde_json::from_str(&taken).unwrap();
        let parse_us = start.elapsed().as_micros();
        assert_eq!(parsed["id"], "fixture");
        drop((taken, parsed));
        let mem = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap();
        let retained_bytes = player.get_property(stdout).map_or(0, |s| s.len());
        for field in ["Rss:", "Pss:"] {
            println!("{}", mem.lines().find(|l| l.starts_with(field)).unwrap());
        }
        println!("stdout_bytes={bytes} retained_bytes={retained_bytes} parse_us={parse_us}");
    }

    #[test]
    fn ytdl_result_is_consumed_once_and_only_for_its_load() {
        let _turn = instance_turn();
        let player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        let load = player.load_id();
        for json in [r#"{"id":"first"}"#, r#"{"id":"second"}"#] {
            player
                .set_property("user-data/mpv/ytdl/json-subprocess-result/stdout", json)
                .unwrap();
            assert!(
                player
                    .take_ytdl_json(LoadId(load.0.wrapping_sub(1)))
                    .is_none()
            );
            assert_eq!(player.take_ytdl_json(load).as_deref(), Some(json));
            assert!(player.take_ytdl_json(load).is_none());
        }
    }

    #[test]
    fn stop_clears_ytdl_user_data_and_marks_idle() {
        let _turn = instance_turn();
        let mut player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        player.set_property("ao", "null").unwrap();
        player
            .set_property(
                "user-data/mpv/ytdl/json-subprocess-result/stdout",
                r#"{"id":"abc"}"#,
            )
            .unwrap();
        assert!(
            player
                .get_property("user-data/mpv/ytdl/json-subprocess-result")
                .is_some()
        );

        player.stop().unwrap();
        let mut reached_idle = false;
        for _ in 0..50 {
            if player.poll().contains(&Event::Idle) {
                reached_idle = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(reached_idle, "stop did not confirm Event::Idle");
        assert!(
            player
                .get_property("user-data/mpv/ytdl/json-subprocess-result")
                .is_none()
        );
        assert!(player.status().idle);
    }

    #[test]
    fn immediate_load_then_stop_always_confirms_idle() {
        let _turn = instance_turn();
        let mut player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        player.set_property("ao", "null").unwrap();
        player.set_property("vo", "null").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = StopOnDrop(Arc::new(AtomicBool::new(false)));
        let server = {
            let stop = Arc::clone(&stop.0);
            std::thread::spawn(move || serve_after_refusals(listener, 0, stop))
        };
        let url = format!("http://{address}/clip.wav");

        // Drain initial startup observations so `idle-active` starts observed
        // as `yes`, then rapidly `load` -> `stop` with zero delay. Even when
        // libmpv coalesces `idle-active` (`yes -> no -> yes`), `Event::Idle`
        // must still fire so the GL surface flushes `vo_libmpv`.
        for _ in 0..10 {
            let _ = player.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        for iteration in 0..20 {
            player.load(&url, None).unwrap();
            player.stop().unwrap();
            let deadline = Instant::now() + Duration::from_secs(3);
            let mut confirmed = false;
            while Instant::now() < deadline {
                if player.poll().contains(&Event::Idle) {
                    confirmed = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(
                confirmed,
                "immediate load -> stop missed Event::Idle on iteration {iteration}"
            );
        }

        drop(player);
        drop(stop);
        server.join().unwrap();
    }

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    #[ignore = "allocator/RSS measurement depends on the host glibc and memory environment"]
    fn repeated_video_load_reload_stop_reclaims_rss_after_idle() {
        const CHILD_ENV: &str = "YOUTFAST_MPV_RSS_CHILD";
        // Run the RSS measurement in an isolated child process so allocations
        // and arenas from other tests in this binary cannot skew RssAnon.
        if std::env::var_os(CHILD_ENV).is_none() {
            let exe = std::env::current_exe().unwrap();
            let output = std::process::Command::new(exe)
                .args([
                    "--exact",
                    "tests::repeated_video_load_reload_stop_reclaims_rss_after_idle",
                    "--nocapture",
                    "--ignored",
                ])
                .env(CHILD_ENV, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "isolated RSS child failed ({:?}):\nstdout:\n{}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            return;
        }

        struct RemoveFileOnDrop(std::path::PathBuf);
        impl Drop for RemoveFileOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }

        fn rss_anon_kib() -> usize {
            let status = std::fs::read_to_string("/proc/self/status").unwrap();
            status
                .lines()
                .find_map(|line| {
                    line.strip_prefix("RssAnon:")
                        .and_then(|rest| rest.split_whitespace().next())
                        .and_then(|value| value.parse::<usize>().ok())
                })
                .expect("RssAnon present in /proc/self/status")
        }

        fn cached_bytes(player: &Mpv) -> u64 {
            player
                .get_property("demuxer-cache-state")
                .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
                .and_then(|state| state.get("total-bytes").and_then(serde_json::Value::as_u64))
                .unwrap_or(0)
        }

        // Write two ~45-50 MiB YUV4MPEG2 fixtures (1080p and 360p) under the
        // active target dir (unique per PID, removed on drop) using a single
        // reused frame buffer. Loading 1080p (3.11 MiB frames) then switching
        // to 360p (345 KiB frames, > 128 KiB threshold but < ratcheted 3.11 MiB
        // default) mirrors a resolution change and deterministically traps RSS
        // in glibc arenas when allocator tuning and trimming are absent.
        const TARGET_CACHED_BYTES: u64 = 40 * 1024 * 1024;
        fn write_y4m(path: &std::path::Path, width: usize, height: usize, frames: usize) {
            let header = format!("YUV4MPEG2 W{width} H{height} F30:1 Ip A1:1 C420jpeg\n");
            let frame_header = b"FRAME\n";
            let payload = width * height * 3 / 2;
            let mut file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
            file.write_all(header.as_bytes()).unwrap();
            let mut frame = vec![0u8; frame_header.len() + payload];
            frame[..frame_header.len()].copy_from_slice(frame_header);
            for (i, byte) in frame[frame_header.len()..].iter_mut().enumerate() {
                *byte = ((i & 0xFF) as u8) ^ 0x5A;
            }
            for _ in 0..frames {
                file.write_all(&frame).unwrap();
            }
            file.flush().unwrap();
        }

        let exe = std::env::current_exe().unwrap();
        let dir = exe.parent().unwrap();
        let pid = std::process::id();
        let path_1080p = dir.join(format!("youtfast-mpv-rss-1080p-{pid}.y4m"));
        let path_360p = dir.join(format!("youtfast-mpv-rss-360p-{pid}.y4m"));
        let _cleanup_1080p = RemoveFileOnDrop(path_1080p.clone());
        let _cleanup_360p = RemoveFileOnDrop(path_360p.clone());
        write_y4m(&path_1080p, 1920, 1080, 16);
        write_y4m(&path_360p, 640, 360, 130);
        let str_1080p = path_1080p.to_str().unwrap().to_owned();
        let str_360p = path_360p.to_str().unwrap().to_owned();

        let mut player = Mpv::new(&egui::Context::default(), 1080, 0.0, Vec::new()).unwrap();
        player.set_property("ao", "null").unwrap();
        player.set_property("vo", "null").unwrap();
        player.set_property("cache", "yes").unwrap();
        player.set_property("demuxer-readahead-secs", "60").unwrap();

        let wait_video_loaded = |player: &mut Mpv, expected_width: i64| {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut loaded = false;
            while Instant::now() < deadline {
                if player
                    .poll()
                    .iter()
                    .any(|event| matches!(event, Event::Loaded(_)))
                {
                    loaded = true;
                }
                if loaded
                    && player.status().has_video
                    && player.status().video_width == expected_width
                {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        let wait_cached = |player: &mut Mpv| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                let _ = player.poll();
                let bytes = cached_bytes(player);
                if bytes >= TARGET_CACHED_BYTES {
                    return Some(bytes);
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        };
        let wait_idle = |player: &mut Mpv| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if player.poll().contains(&Event::Idle) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };

        let baseline_rss_kib = rss_anon_kib();
        let mut active_rss = Vec::new();
        let mut idle_rss = Vec::new();
        for cycle in 0..4 {
            player.load(&str_1080p, Some(0.1)).unwrap();
            assert!(
                wait_video_loaded(&mut player, 1920),
                "cycle {cycle} 1080p load timed out"
            );
            assert!(
                wait_cached(&mut player).is_some(),
                "cycle {cycle} 1080p cache did not reach {TARGET_CACHED_BYTES} bytes"
            );
            player.reload(&str_360p, 0.1, true).unwrap();
            assert!(
                wait_video_loaded(&mut player, 640),
                "cycle {cycle} 360p reload timed out"
            );
            let buffered = wait_cached(&mut player).unwrap_or_else(|| {
                panic!(
                    "cycle {cycle} 360p demuxer cache did not reach {} bytes (got {})",
                    TARGET_CACHED_BYTES,
                    cached_bytes(&player)
                )
            });
            assert!(buffered >= TARGET_CACHED_BYTES);
            active_rss.push(rss_anon_kib());

            player.stop().unwrap();
            assert!(
                wait_idle(&mut player),
                "cycle {cycle} stop timed out before confirming idle"
            );
            idle_rss.push(rss_anon_kib());
        }

        drop(player);

        for cycle in 0..4 {
            let surge = active_rss[cycle].saturating_sub(baseline_rss_kib);
            assert!(
                surge >= 30 * 1024,
                "cycle {cycle} did not fault buffered video into RssAnon: baseline={baseline_rss_kib} KiB active={active_rss:?} idle={idle_rss:?}"
            );
            assert!(
                idle_rss[cycle] <= baseline_rss_kib + 4 * 1024,
                "cycle {cycle} retained too much RssAnon after idle: baseline={baseline_rss_kib} KiB active={active_rss:?} idle={idle_rss:?}"
            );
        }

        let first_idle = idle_rss[0];
        let last_idle = *idle_rss.last().unwrap();
        assert!(
            last_idle <= first_idle + 2 * 1024,
            "idle RssAnon climbed across video load/reload/stop cycles: baseline={baseline_rss_kib} KiB active={active_rss:?} idle={idle_rss:?}"
        );
    }

    #[test]
    fn direct_load_options_length_quote_urls_and_headers() {
        let subs = vec![
            "/downloads/My Video, Part 1 [dQw4w9WgXcQ].en.vtt".to_owned(),
            "/downloads/My Video, Part 1 [dQw4w9WgXcQ].pt-orig.vtt".to_owned(),
        ];
        let options = direct_load_options(&DirectLoad {
            primary_url: "https://video.example.invalid/stream?a=1,2",
            audio_url: Some("https://audio.example.invalid/a?x=1,2"),
            user_agent: Some("Mozilla/5.0 (X11; Linux, x86_64)"),
            sub_files: &subs,
            start: Some(42.5),
            paused: true,
        });
        assert!(options.contains("ytdl=no"));
        assert!(options.contains("pause=yes"));
        assert!(options.contains("start=42.500"));
        assert!(options.contains("audio-file=%37%https://audio.example.invalid/a?x=1,2"));
        assert!(options.contains("user-agent=%32%Mozilla/5.0 (X11; Linux, x86_64)"));
        assert!(options.contains(&format!("sub-files-append=%{}%{}", subs[0].len(), subs[0])));
        assert!(options.contains(&format!("sub-files-append=%{}%{}", subs[1].len(), subs[1])));

        let minimal = direct_load_options(&DirectLoad {
            primary_url: "https://video.example.invalid/s",
            audio_url: None,
            user_agent: None,
            sub_files: &[],
            start: Some(0.0),
            paused: false,
        });
        assert_eq!(minimal, "ytdl=no,pause=no");
    }
}
