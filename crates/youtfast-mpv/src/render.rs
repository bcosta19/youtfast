//! Drawing mpv's picture inside the egui window.
//!
//! - On Linux and Windows, mpv renders with OpenGL into a framebuffer of ours
//!   (or directly to the default framebuffer when unclipped and quiet), and an
//!   `egui_glow` paint callback blits it onto the window.
//! - On macOS, eframe renders the UI with `wgpu` on Metal, while mpv renders
//!   into a dedicated offscreen CGL context (preserving VideoToolbox hardware
//!   decoding) and GPU-copies frames into a 3-`IOSurface` ring guarded by GL
//!   fences, sampled zero-copy as a Metal/`wgpu` texture inside `egui_wgpu`.
//!
//! Both backends share the same visibility phase machine ([`Frame`]),
//! non-blocking render parameter builders ([`render_params`],
//! [`skip_render_params`]), and viewport repaint routing ([`RepaintTarget`]):
//! opening another video invalidates the previous picture and holds
//! presentation until mpv loads that file and delivers a fresh non-redraw
//! frame.

use std::ffi::c_int;
use std::sync::{Mutex, PoisonError};

use super::ffi;

#[cfg(not(target_os = "macos"))]
mod gl;
#[cfg(not(target_os = "macos"))]
mod gl_surface;
#[cfg(target_os = "macos")]
mod metal;
#[cfg(any(target_os = "macos", test))]
mod ring;

#[cfg(not(target_os = "macos"))]
pub use gl_surface::{GetProcAddress, NativeDisplay, VideoSurface};
#[cfg(target_os = "macos")]
pub use metal::VideoSurface;

/// Never block waiting for the frame's target time: rendering runs on the UI
/// thread, where mpv's default stalls scrolling and animations.
pub(super) const NONBLOCKING: c_int = 0;

/// Builds the terminated libmpv render parameter list for drawing into `fbo`.
pub(super) fn render_params(
    fbo: &mut ffi::mpv_opengl_fbo,
    flip_y: &mut c_int,
    block: &mut c_int,
) -> [ffi::mpv_render_param; 4] {
    [
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_OPENGL_FBO,
            data: (&raw mut *fbo).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_FLIP_Y,
            data: (&raw mut *flip_y).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            data: (&raw mut *block).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_INVALID,
            data: std::ptr::null_mut(),
        },
    ]
}

/// Builds the terminated libmpv parameter list for consuming a frame without
/// drawing or blocking for target presentation time.
pub(super) fn skip_render_params(
    skip: &mut c_int,
    block: &mut c_int,
) -> [ffi::mpv_render_param; 3] {
    [
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_SKIP_RENDERING,
            data: (&raw mut *skip).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
            data: (&raw mut *block).cast(),
        },
        ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_INVALID,
            data: std::ptr::null_mut(),
        },
    ]
}

/// How far the selected video has got towards a picture in the target.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Phase {
    /// mpv has not loaded the selected file; nothing it renders may be shown.
    #[default]
    Waiting,
    /// The file loaded; its first new frame has not been rendered yet.
    Loaded,
    /// The target holds a picture from the selected file.
    Shown,
    /// mpv retains a frame from this load, but the target is out of date.
    NeedsRedraw,
}

/// Whether the target holds a frame that may be shown for the selected video.
#[derive(Default)]
struct Frame {
    phase: Phase,
    /// The target still holds the previous video's picture; delete it before
    /// the next draw so no later render can bring those pixels back. Set
    /// apart from `phase`: the new file can load before that draw.
    discard: bool,
}

impl Frame {
    /// A new load started: the target still holds the previous video.
    fn forget(&mut self) {
        self.phase = Phase::Waiting;
        self.discard = true;
    }

    /// mpv loaded the selected file: its frames may be shown now.
    fn allow(&mut self) {
        if self.phase == Phase::Waiting {
            self.phase = Phase::Loaded;
        }
    }

    fn allowed(&self) -> bool {
        self.phase != Phase::Waiting
    }

    fn discard_target(&mut self) -> bool {
        std::mem::take(&mut self.discard)
    }

    /// mpv rendered into the target. A frame from the previous file (or a
    /// resize-only render before the new file loaded) must not make the
    /// target visible.
    fn rendered(&mut self, new_frame: bool) {
        if self.phase == Phase::NeedsRedraw || (self.phase == Phase::Loaded && new_frame) {
            self.phase = Phase::Shown;
        }
    }

    fn skipped(&mut self, new_frame: bool) {
        if self.visible() || (self.phase == Phase::Loaded && new_frame) {
            self.phase = Phase::NeedsRedraw;
        }
    }

    /// The offscreen target was deleted while mpv keeps its frame (warm slot).
    fn target_released(&mut self) {
        if self.phase == Phase::Shown {
            self.phase = Phase::NeedsRedraw;
        }
    }

    fn visible(&self) -> bool {
        self.phase == Phase::Shown
    }
}

/// Where mpv's update callback requests the next egui frame: the root window
/// by default, or a pop-out viewport while that viewport paints the surface.
struct RepaintTarget {
    ctx: egui::Context,
    viewport: Mutex<Option<egui::ViewportId>>,
}

impl RepaintTarget {
    fn new(ctx: egui::Context) -> Self {
        Self {
            ctx,
            viewport: Mutex::new(None),
        }
    }

    fn set_viewport(&self, viewport: Option<egui::ViewportId>) {
        let mut current = self.viewport.lock().unwrap_or_else(PoisonError::into_inner);
        *current = viewport.filter(|&id| id != egui::ViewportId::ROOT);
    }

    fn request(&self) {
        let viewport = *self.viewport.lock().unwrap_or_else(PoisonError::into_inner);
        self.ctx
            .request_repaint_of(viewport.unwrap_or(egui::ViewportId::ROOT));
    }

    fn request_root(&self) {
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
}

/// Whether mpv is about to render a new picture, not redraw the previous one.
/// The previous one can still be the video that was just replaced.
fn new_picture(flags: u64) -> bool {
    flags & ffi::MPV_RENDER_FRAME_INFO_PRESENT != 0
        && flags & ffi::MPV_RENDER_FRAME_INFO_REDRAW == 0
}

#[cfg(test)]
mod tests;
