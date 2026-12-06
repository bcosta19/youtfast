//! Everything that goes out to the network for a video: InnerTube
//! (`innertube`), playback extraction through yt-dlp, SponsorBlock, captions
//! and storyboards, and the thumbnails' disk cache.

pub mod backoff;
pub mod dearrow;
pub mod download;
pub mod extras;
pub mod innertube;
pub mod sponsorblock;
pub mod thumbs;
pub mod ytdlp;
