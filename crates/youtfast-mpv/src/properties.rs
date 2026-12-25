//! Applying observed libmpv property updates to [`Mpv::status`].

use std::ffi::{CStr, c_char, c_int};

use super::{
    BUFFERING, CACHED_UNTIL, CODEC, DURATION, EOF_REACHED, FPS, HWDEC, IDLE, MEDIA_TITLE, MUTE,
    Mpv, PAUSE, SEEKABLE, SPEED, TIME_POS, TRACKS, Tracks, VIDEO_ASPECT, VIDEO_HEIGHT, VIDEO_WIDTH,
    VOLUME, ffi,
};

impl Mpv {
    /// # Safety
    ///
    /// `property.data` must point at a value of `property.format`, as mpv
    /// guarantees for a property-change event.
    pub(super) unsafe fn apply_property(&mut self, id: u64, property: &ffi::mpv_event_property) {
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
