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
    /// correction, or zero before the first frame, after a fresh load (the
    /// signed-in retry included) or `stop`. [`crate::Mpv::reload`] does not
    /// reset it.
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
pub(super) struct Tracks {
    pub(super) subtitles: Vec<Subtitle>,
    pub(super) has_video: bool,
}

impl Tracks {
    /// The tracks in mpv's `track-list`, which it hands over as JSON.
    pub(super) fn from_track_list(json: &str) -> Self {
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
