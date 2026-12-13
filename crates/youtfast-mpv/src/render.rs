//! Drawing mpv's picture inside the egui window.
//!
//! mpv renders with OpenGL into a framebuffer of ours, sized to the video's
//! rectangle in physical pixels, and an egui_glow paint callback blits that
//! framebuffer onto the window. Everything here runs on the GL thread inside
//! the callback, with eframe's context current: the render context is made
//! on the first draw and freed in [`VideoSurface::destroy`], from
//! `App::on_exit`, where the context is current too.
//!
//! The framebuffer keeps its last picture between egui frames: a frame egui
//! draws for another reason (a hover, a tooltip) only blits it again; mpv
//! renders when it says a new frame is due, or when the size changes. Opening
//! another video deletes the target and holds the blit until mpv loads that
//! file and draws a frame that is not a redraw.

use std::ffi::{CStr, c_char, c_int, c_void};
use std::num::NonZeroU32;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui_glow;
use eframe::glow::{self, HasContext};

use super::{Error, Handle, ffi};

/// eframe's lookup of OpenGL functions, which mpv's renderer needs.
pub type GetProcAddress = Arc<dyn Fn(&CStr) -> *const c_void + Send + Sync>;

/// The windowing system's display, which lets mpv hand hardware-decoded
/// frames to OpenGL without copying them back through the CPU.
#[derive(Clone, Copy, Debug)]
pub enum NativeDisplay {
    None,
    /// A `wl_display*`.
    Wayland(*mut c_void),
    /// An Xlib `Display*`.
    X11(*mut c_void),
}

#[derive(Clone)]
pub struct VideoSurface {
    inner: Arc<Mutex<Inner>>,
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

/// Repaints without a new video frame, within one [`REDRAW_WINDOW`], that
/// make direct rendering dearer than blitting the offscreen copy.
const BUSY_REDRAWS: u8 = 3;
const REDRAW_WINDOW: Duration = Duration::from_secs(1);

/// Counts repaints that bring no new video frame. Direct rendering runs
/// mpv's whole render again for each of them, because the window's back
/// buffer is not preserved; the offscreen target only blits its picture.
#[derive(Default)]
struct Redraws {
    window: Option<Instant>,
    count: u8,
    busy: bool,
}

impl Redraws {
    /// Records one visible paint. Busy from the paint that makes interface
    /// repaints frequent until a whole window passes without them.
    fn busy(&mut self, new_frame: bool, now: Instant) -> bool {
        match self.window {
            Some(start) if now.duration_since(start) < REDRAW_WINDOW => {}
            start => {
                // The window that ended decides, unless no paint came for a
                // whole window after it.
                self.busy = self.count >= BUSY_REDRAWS
                    && start.is_some_and(|start| now.duration_since(start) < REDRAW_WINDOW * 2);
                self.window = Some(now);
                self.count = 0;
            }
        }
        if !new_frame {
            self.count = self.count.saturating_add(1);
            self.busy |= self.count >= BUSY_REDRAWS;
        }
        self.busy
    }
}

/// Where [`frame_ready`] requests the next egui frame: the root window by
/// default, or a pop-out viewport while that viewport paints the surface.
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

struct Inner {
    mpv: Arc<Handle>,
    get_proc_address: GetProcAddress,
    display: NativeDisplay,
    repaint: Arc<RepaintTarget>,
    // Paint callbacks execute after layout: even an inline callback queued
    // before the mini knows whether a visible destination owns this pass.
    visible_pass: Option<(egui::ViewportId, u64)>,
    render: Option<RenderContext>,
    target: Option<Target>,
    frame: Frame,
    redraws: Redraws,
    /// The libmpv build did not answer `NEXT_FRAME_INFO`; fall back to its
    /// update flag instead (logged once).
    frame_info_missing: bool,
    /// Creating the renderer failed once; the error is logged and the
    /// surface stays black rather than retrying every frame.
    failed: bool,
    /// mpv confirmed idle after a stop; run one no-draw `render()` pass on
    /// the GL thread so `vo_libmpv` applies its teardown reconfiguration and
    /// releases internal video and scaler textures.
    pending_renderer_release: bool,
}

// SAFETY: the raw pointers (the display, the render context) are opaque
// handles. They are only dereferenced by mpv, on the GL thread, inside the
// paint callback or destroy, and the mutex serializes those.
unsafe impl Send for Inner {}

impl VideoSurface {
    pub fn new(
        mpv: Arc<Handle>,
        get_proc_address: GetProcAddress,
        display: NativeDisplay,
        repaint: egui::Context,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                mpv,
                get_proc_address,
                display,
                repaint: Arc::new(RepaintTarget::new(repaint)),
                visible_pass: None,
                render: None,
                target: None,
                frame: Frame::default(),
                redraws: Redraws::default(),
                frame_info_missing: false,
                failed: false,
                pending_renderer_release: false,
            })),
        }
    }

    /// Routes mpv frame-ready repaints to `viewport` (or the root viewport
    /// when `None`).
    pub fn set_viewport(&self, viewport: Option<egui::ViewportId>) {
        let repaint = Arc::clone(
            &self
                .inner
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .repaint,
        );
        repaint.set_viewport(viewport);
    }

    /// Queues the video into `rect` of the current egui frame.
    pub fn paint(&self, ui: &egui::Ui, rect: egui::Rect) {
        let inner = Arc::clone(&self.inner);
        let pass = (ui.ctx().viewport_id(), ui.ctx().cumulative_pass_nr());
        let clip = ui.clip_rect().intersect(ui.ctx().content_rect());
        let visible = rect.intersect(clip).is_positive();
        {
            let mut inner = inner.lock().unwrap_or_else(PoisonError::into_inner);
            if visible {
                inner.visible_pass = Some(pass);
            }
            inner.repaint.set_viewport(Some(pass.0));
        }
        let callback = egui_glow::CallbackFn::new(move |info, painter| {
            let mut inner = inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.draw(&info, painter.gl(), pass, !visible);
        });
        ui.painter().add(egui::PaintCallback {
            // A fully offscreen viewport can be culled by egui_glow. Queue
            // the no-draw service callback inside the scroll pane instead.
            rect: if visible { rect } else { clip },
            callback: Arc::new(callback),
        });
    }

    /// Whether libmpv is still waiting for its first OpenGL render context.
    pub fn renderer_pending(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.render.is_none() && !inner.failed
    }

    /// Creates the render context in a paint callback without drawing video.
    /// Fast local loads need it before mpv opens the video output.
    pub fn prepare_renderer(&self, ui: &egui::Ui) {
        if !self.renderer_pending() {
            return;
        }
        let inner = Arc::clone(&self.inner);
        let callback = egui_glow::CallbackFn::new(move |_, _| {
            let mut inner = inner.lock().unwrap_or_else(PoisonError::into_inner);
            inner.ensure_renderer();
        });
        let rect = egui::Rect::from_min_size(ui.ctx().content_rect().min, egui::vec2(1.0, 1.0));
        ui.painter().add(egui::PaintCallback {
            rect,
            callback: Arc::new(callback),
        });
    }

    /// A new video is opening or playback stopped: the framebuffer still holds
    /// the old picture.
    pub fn forget(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.frame.forget();
    }

    /// Arms a one-shot no-draw GL pass after mpv confirms idle so `vo_libmpv`
    /// applies its teardown reconfiguration and frees its internal video
    /// textures without waiting for another video to open.
    pub fn release_renderer(&self) {
        let repaint = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.frame.allowed() {
                return;
            }
            inner.pending_renderer_release = true;
            Arc::clone(&inner.repaint)
        };
        repaint.request_root();
    }

    /// Deletes only the offscreen RGBA8 framebuffer on the GL thread while a
    /// paused player rests in the warm pool. Keeps the mpv `RenderContext`
    /// alive and preserves the loaded frame state so promoting the tab back
    /// redraws immediately on the next paint, even while paused. No-op once
    /// the target is already gone.
    pub fn release_target(&self, ui: &egui::Ui) {
        let has_target = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .target
            .is_some();
        if !has_target {
            return;
        }
        let pass = (ui.ctx().viewport_id(), ui.ctx().cumulative_pass_nr());
        let inner = Arc::clone(&self.inner);
        let callback = egui_glow::CallbackFn::new(move |_info, painter| {
            let mut inner = inner.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.visible_pass == Some(pass) {
                return;
            }
            if let Some(old) = inner.target.take() {
                // SAFETY: called from the egui_glow paint callback with the GL
                // context current.
                unsafe { old.delete(painter.gl()) };
                inner.frame.target_released();
            }
        });
        let rect = egui::Rect::from_min_size(ui.ctx().content_rect().min, egui::vec2(1.0, 1.0));
        ui.painter().add(egui::PaintCallback {
            rect,
            callback: Arc::new(callback),
        });
    }

    /// Error, timeout or audio-only presentation: invalidate the picture
    /// and delete its target on the GL thread. This does not signal mpv idle.
    pub fn discard_picture(&self, ui: &egui::Ui) {
        let needs_cleanup = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.frame.allowed() || inner.target.is_some() {
                inner.frame.forget();
            }
            !inner.frame.allowed() && (inner.target.is_some() || inner.pending_renderer_release)
        };
        if needs_cleanup {
            self.schedule_idle_cleanup(ui);
        }
    }

    /// When no video is playing, schedules a single lightweight GL pass to
    /// delete the offscreen framebuffer and, once mpv has confirmed idle,
    /// run a `SKIP_RENDERING` pass so `vo_libmpv` releases its internal video
    /// textures. No-op once clean.
    pub fn release_if_idle(&self, ui: &egui::Ui) {
        let needs_cleanup = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            !inner.frame.allowed() && (inner.target.is_some() || inner.pending_renderer_release)
        };
        if needs_cleanup {
            self.schedule_idle_cleanup(ui);
        }
    }

    fn schedule_idle_cleanup(&self, ui: &egui::Ui) {
        let inner = Arc::clone(&self.inner);
        let callback = egui_glow::CallbackFn::new(move |_info, painter| {
            let mut inner = inner.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.frame.allowed() {
                inner.pending_renderer_release = false;
                return;
            }
            let release_renderer = std::mem::take(&mut inner.pending_renderer_release);
            let gl = painter.gl();
            // SAFETY: called from the egui_glow paint callback with the GL
            // context current.
            unsafe {
                if let Some(old) = inner.target.take() {
                    old.delete(gl);
                }
                inner.frame.discard_target();
                if release_renderer && let Some(render) = inner.render.as_ref() {
                    let previous_draw = gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
                    let previous_read = gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING);
                    let _ = ffi::mpv_render_context_update(render.ptr);
                    if let Err(error) = render.skip_render(false) {
                        log::debug!("mpv idle render pass: {error}");
                    }
                    restore(gl, previous_draw, previous_read);
                }
            }
            crate::memory::trim_heap();
        });
        // egui_glow skips PaintCallbacks whose rect is not positive, so use a
        // 1x1 rect at the viewport origin; the callback draws no pixels.
        let rect = egui::Rect::from_min_size(ui.ctx().content_rect().min, egui::vec2(1.0, 1.0));
        ui.painter().add(egui::PaintCallback {
            rect,
            callback: Arc::new(callback),
        });
    }

    /// mpv loaded the selected file: its frames may be shown now.
    pub fn allow_frames(&self) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .frame
            .allow();
    }

    /// Whether the current video's first frame is still to come, and the
    /// renderer can still draw it.
    pub fn waiting_for_frame(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        matches!(inner.frame.phase, Phase::Waiting | Phase::Loaded) && !inner.failed
    }

    /// Frees the renderer and the framebuffer. Call with the GL context
    /// current, before the [`super::Mpv`] it draws is dropped.
    pub fn destroy(&self, gl: &glow::Context) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(render) = inner.render.take() {
            // SAFETY: the caller has the context current.
            unsafe { render.free() };
        }
        if let Some(target) = inner.target.take() {
            // SAFETY: as above.
            unsafe { target.delete(gl) };
        }
    }
}

impl Inner {
    fn ensure_renderer(&mut self) {
        if self.render.is_none() && !self.failed {
            // SAFETY: called from the paint callback, context current.
            match unsafe {
                RenderContext::new(
                    &self.mpv,
                    &self.get_proc_address,
                    self.display,
                    &self.repaint,
                )
            } {
                Ok(render) => self.render = Some(render),
                Err(error) => {
                    log::error!("could not start the video renderer: {error}");
                    self.failed = true;
                }
            }
            self.repaint.request_root();
        }
    }

    fn draw(
        &mut self,
        info: &egui::PaintCallbackInfo,
        gl: &glow::Context,
        pass: (egui::ViewportId, u64),
        clipped: bool,
    ) {
        if clipped && self.visible_pass == Some(pass) {
            return;
        }
        self.pending_renderer_release = false;
        self.ensure_renderer();
        if self.failed {
            return;
        }
        if clipped {
            // mpv retains the source picture. A fully hidden surface needs
            // no second, viewport-sized copy, even when paused.
            if let Some(old) = self.target.take() {
                // SAFETY: the owning GL context is current for this callback.
                unsafe { old.delete(gl) };
                self.frame.target_released();
            }
            let Some(render) = self.render.as_ref() else {
                return;
            };
            // SAFETY: same GL paint callback as the visible render. A skip
            // consumes mpv's next frame but retains it for a later redraw.
            unsafe {
                let frame_due =
                    ffi::mpv_render_context_update(render.ptr) & ffi::MPV_RENDER_UPDATE_FRAME != 0;
                if self.frame.allowed() && frame_due {
                    let first = self.frame.phase == Phase::Loaded
                        && render
                            .next_frame_info()
                            .is_none_or(|f| new_picture(f.flags));
                    let draw = gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
                    let read = gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING);
                    match render.skip_render(true) {
                        Ok(()) => self.frame.skipped(first),
                        Err(error) => log::warn!("mpv could not skip a frame: {error}"),
                    }
                    restore(gl, draw, read);
                }
            }
            return;
        }
        // egui's viewport_in_pixels clamps to the screen. A scrolling video
        // still needs its full framebuffer and destination, otherwise mpv
        // changes the aspect ratio as the picture leaves the window.
        let viewport = video_viewport(info);
        let clip = info.clip_rect_in_pixels();
        let (width, height) = (viewport.width_px, viewport.height_px);
        if width <= 0 || height <= 0 || clip.width_px <= 0 || clip.height_px <= 0 {
            return;
        }
        // SAFETY: GL calls on the context egui_glow made current for this
        // callback. egui_glow restores its own state after the callback;
        // the framebuffer bindings are restored here because the blit's
        // destination is whatever egui was drawing into.
        unsafe {
            let previous_draw = gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING);
            let previous_read = gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING);

            if self.frame.discard_target()
                && let Some(old) = self.target.take()
            {
                old.delete(gl);
            }
            if !self.frame.allowed() {
                // Drain notifications as before, but don't allocate a black
                // framebuffer while the extractor is resolving the stream.
                if let Some(render) = self.render.as_ref() {
                    ffi::mpv_render_context_update(render.ptr);
                }
                return;
            }
            let Some(render) = self.render.as_ref() else {
                return;
            };
            let frame_due =
                ffi::mpv_render_context_update(render.ptr) & ffi::MPV_RENDER_UPDATE_FRAME != 0;
            // The first frame of each load must pass the offscreen visibility
            // gate. Once shown, a full, unclipped default framebuffer can be
            // rendered directly. The back buffer is not preserved, so a direct
            // picture is rendered again on every repaint: while the interface
            // repaints between frames, the offscreen target's blit is cheaper.
            // Never overwrite adjacent egui content.
            let busy = self.redraws.busy(frame_due, Instant::now());
            if self.frame.visible() && !busy && direct_destination(info, previous_draw) {
                let destination = ffi::mpv_opengl_fbo {
                    fbo: 0,
                    w: width,
                    h: height,
                    internal_format: 0,
                };
                if render.render(destination, frame_due).is_ok() {
                    if let Some(old) = self.target.take() {
                        old.delete(gl);
                    }
                    restore(gl, previous_draw, previous_read);
                    return;
                }
                self.frame.target_released();
            }
            let resized = self
                .target
                .as_ref()
                .is_none_or(|target| target.width != width || target.height != height);
            if resized {
                if let Some(old) = self.target.take() {
                    old.delete(gl);
                }
                match Target::new(gl, width, height) {
                    Ok(target) => self.target = Some(target),
                    Err(error) => {
                        log::error!("could not make the video framebuffer: {error}");
                        restore(gl, previous_draw, previous_read);
                        return;
                    }
                }
            }
            let Some(target) = self.target.as_ref() else {
                return;
            };
            let stale = self.frame.phase == Phase::NeedsRedraw;
            if frame_due || resized || stale {
                // SAFETY: called from the render callback.
                let next = render.next_frame_info();
                if frame_due && next.is_none() && !self.frame_info_missing {
                    self.frame_info_missing = true;
                    log::warn!("mpv did not report the next frame; using its update flag instead");
                }
                let destination = ffi::mpv_opengl_fbo {
                    fbo: target.framebuffer.0.get() as c_int,
                    w: target.width,
                    h: target.height,
                    internal_format: glow::RGBA8 as c_int,
                };
                match render.render(destination, frame_due) {
                    Ok(()) => self
                        .frame
                        .rendered(next.map_or(frame_due, |frame| new_picture(frame.flags))),
                    Err(error) => {
                        log::warn!("mpv could not draw a frame: {error}");
                        if resized {
                            // The target was just recreated and nothing drew
                            // into it: blitting would show undefined pixels.
                            restore(gl, previous_draw, previous_read);
                            return;
                        }
                    }
                }
            }
            if !self.frame.visible() {
                // The target holds the previous video, or the new one has not
                // drawn a frame yet: leave the black backing egui drew instead
                // of blitting it.
                restore(gl, previous_draw, previous_read);
                return;
            }

            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(target.framebuffer));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, framebuffer(previous_draw));
            // libmpv changes GL state, including the scissor test. Reinstate
            // egui's clip before the blit so video cannot cover the toolbar.
            gl.enable(glow::SCISSOR_TEST);
            gl.scissor(
                clip.left_px,
                clip.from_bottom_px,
                clip.width_px,
                clip.height_px,
            );
            gl.blit_framebuffer(
                0,
                0,
                width,
                height,
                viewport.left_px,
                viewport.from_bottom_px,
                viewport.left_px + width,
                viewport.from_bottom_px + height,
                glow::COLOR_BUFFER_BIT,
                glow::NEAREST,
            );
            restore(gl, previous_draw, previous_read);
        }
    }
}

/// Whether the video covers the whole default framebuffer, unclipped, so mpv
/// can draw into it without touching egui's other content.
fn direct_destination(info: &egui::PaintCallbackInfo, draw: i32) -> bool {
    let viewport = video_viewport(info);
    let clip = info.clip_rect_in_pixels();
    let full = |rect: egui::epaint::ViewportInPixels| {
        rect.left_px == 0
            && rect.from_bottom_px == 0
            && rect.width_px == info.screen_size_px[0] as i32
            && rect.height_px == info.screen_size_px[1] as i32
    };
    draw == 0 && full(viewport) && full(clip)
}

/// Whether mpv is about to render a new picture, not redraw the previous one.
/// The previous one can still be the video that was just replaced.
fn new_picture(flags: u64) -> bool {
    flags & ffi::MPV_RENDER_FRAME_INFO_PRESENT != 0
        && flags & ffi::MPV_RENDER_FRAME_INFO_REDRAW == 0
}

fn video_viewport(info: &egui::PaintCallbackInfo) -> egui::epaint::ViewportInPixels {
    let rect = info.viewport;
    let scale = info.pixels_per_point;
    let left_px = (rect.left() * scale).round() as i32;
    let top_px = (rect.top() * scale).round() as i32;
    let width_px = (rect.width() * scale).round() as i32;
    let height_px = (rect.height() * scale).round() as i32;
    egui::epaint::ViewportInPixels {
        left_px,
        top_px,
        from_bottom_px: info.screen_size_px[1] as i32 - top_px - height_px,
        width_px,
        height_px,
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        // Freeing GL objects needs the context current, which a drop cannot
        // promise. destroy() runs at exit; anything left is the OS's to free.
        // The framebuffer is left the same way: Target has no Drop of its own.
        if let Some(render) = self.render.take() {
            log::debug!("video renderer left for the process exit");
            std::mem::forget(render);
        }
    }
}

/// # Safety
///
/// A GL context must be current.
unsafe fn restore(gl: &glow::Context, draw: i32, read: i32) {
    unsafe {
        gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, framebuffer(draw));
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, framebuffer(read));
    }
}

fn framebuffer(id: i32) -> Option<glow::NativeFramebuffer> {
    NonZeroU32::new(id as u32).map(glow::NativeFramebuffer)
}

/// The texture mpv draws into, and the framebuffer around it.
struct Target {
    framebuffer: glow::NativeFramebuffer,
    texture: glow::NativeTexture,
    width: i32,
    height: i32,
}

impl Target {
    /// # Safety
    ///
    /// A GL context must be current.
    unsafe fn new(gl: &glow::Context, width: i32, height: i32) -> Result<Self, String> {
        unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.tex_image_2d(
                glow::TEXTURE_2D,
                0,
                glow::RGBA8 as i32,
                width,
                height,
                0,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(None),
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MIN_FILTER,
                glow::LINEAR as i32,
            );
            gl.tex_parameter_i32(
                glow::TEXTURE_2D,
                glow::TEXTURE_MAG_FILTER,
                glow::LINEAR as i32,
            );
            gl.bind_texture(glow::TEXTURE_2D, None);

            let framebuffer = match gl.create_framebuffer() {
                Ok(framebuffer) => framebuffer,
                Err(error) => {
                    gl.delete_texture(texture);
                    return Err(error);
                }
            };
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::TEXTURE_2D,
                Some(texture),
                0,
            );
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);
            let target = Self {
                framebuffer,
                texture,
                width,
                height,
            };
            if status != glow::FRAMEBUFFER_COMPLETE {
                target.delete(gl);
                return Err(format!("framebuffer incomplete (0x{status:x})"));
            }
            Ok(target)
        }
    }

    /// # Safety
    ///
    /// A GL context must be current.
    unsafe fn delete(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.framebuffer);
            gl.delete_texture(self.texture);
        }
    }
}

/// mpv's OpenGL renderer and the two contexts its callbacks borrow.
struct RenderContext {
    ptr: *mut ffi::mpv_render_context,
    get_proc_address: *mut GetProcAddress,
    repaint: *mut Arc<RepaintTarget>,
    /// Keeps mpv alive until the renderer is freed, as libmpv requires.
    _mpv: Arc<Handle>,
}

impl RenderContext {
    /// # Safety
    ///
    /// The GL context the video is drawn with must be current.
    unsafe fn new(
        mpv: &Arc<Handle>,
        get_proc_address: &GetProcAddress,
        display: NativeDisplay,
        repaint: &Arc<RepaintTarget>,
    ) -> Result<Self, Error> {
        let proc_context = Box::into_raw(Box::new(Arc::clone(get_proc_address)));
        let mut init = ffi::mpv_opengl_init_params {
            get_proc_address: Some(lookup),
            get_proc_address_ctx: proc_context.cast(),
        };
        let mut params = vec![
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_API_TYPE,
                data: ffi::MPV_RENDER_API_TYPE_OPENGL.as_ptr() as *mut c_void,
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: (&raw mut init).cast(),
            },
        ];
        match display {
            NativeDisplay::Wayland(display) => params.push(ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_WL_DISPLAY,
                data: display,
            }),
            NativeDisplay::X11(display) => params.push(ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_X11_DISPLAY,
                data: display,
            }),
            NativeDisplay::None => {}
        }
        params.push(ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_INVALID,
            data: std::ptr::null_mut(),
        });

        let mut ptr = std::ptr::null_mut();
        // SAFETY: a valid handle and a terminated parameter list whose
        // pointers outlive the call; the caller has the context current.
        let code =
            unsafe { ffi::mpv_render_context_create(&mut ptr, mpv.ptr(), params.as_mut_ptr()) };
        if code < 0 {
            // SAFETY: mpv did not keep the pointer when creation failed.
            drop(unsafe { Box::from_raw(proc_context) });
            return Err(Error::new(code, "creating the OpenGL renderer"));
        }
        let repaint = Box::into_raw(Box::new(Arc::clone(repaint)));
        // SAFETY: the callback only asks egui for a repaint; free() removes
        // it before the context is dropped.
        unsafe {
            ffi::mpv_render_context_set_update_callback(ptr, Some(frame_ready), repaint.cast())
        };
        Ok(Self {
            ptr,
            get_proc_address: proc_context,
            repaint,
            _mpv: Arc::clone(mpv),
        })
    }

    /// Draws the current video frame into `target`, letterboxed to its size.
    ///
    /// # Safety
    ///
    /// The GL context must be current.
    unsafe fn render(&self, mut fbo: ffi::mpv_opengl_fbo, timed: bool) -> Result<(), Error> {
        let mut block = c_int::from(timed);
        // The framebuffer is blitted 1:1 onto egui's target, which has
        // OpenGL's bottom-up rows like a default framebuffer: mpv flips for
        // that. If the picture ever shows upside down, this is the switch.
        let mut flip_y: c_int = 1;
        let mut params = [
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_OPENGL_FBO,
                data: (&raw mut fbo).cast(),
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_FLIP_Y,
                data: (&raw mut flip_y).cast(),
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: (&raw mut block).cast(),
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        // SAFETY: valid render context and parameters; context current.
        let code = unsafe { ffi::mpv_render_context_render(self.ptr, params.as_mut_ptr()) };
        if code < 0 {
            Err(Error::new(code, "rendering a frame"))
        } else {
            Ok(())
        }
    }

    /// Consume a frame without drawing. Preserve presentation timing during
    /// playback; the idle cleanup pass has no frame to present.
    ///
    /// # Safety
    ///
    /// The GL context must be current.
    unsafe fn skip_render(&self, timed: bool) -> Result<(), Error> {
        let mut skip: c_int = 1;
        let mut block = c_int::from(timed);
        let mut params = [
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_SKIP_RENDERING,
                data: (&raw mut skip).cast(),
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: (&raw mut block).cast(),
            },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        // SAFETY: valid render context and terminated params; context current.
        let code = unsafe { ffi::mpv_render_context_render(self.ptr, params.as_mut_ptr()) };
        if code < 0 {
            Err(Error::new(code, "skipping video render"))
        } else {
            Ok(())
        }
    }

    /// The frame mpv is about to render, if this libmpv answers.
    ///
    /// # Safety
    ///
    /// The render context must be valid. Call it from the paint callback.
    unsafe fn next_frame_info(&self) -> Option<ffi::mpv_render_frame_info> {
        let mut info = ffi::mpv_render_frame_info::default();
        let param = ffi::mpv_render_param {
            type_: ffi::MPV_RENDER_PARAM_NEXT_FRAME_INFO,
            data: (&raw mut info).cast(),
        };
        // SAFETY: a valid render context; the call copies the queued frame's
        // description into `info`.
        let code = unsafe { ffi::mpv_render_context_get_info(self.ptr, param) };
        (code >= 0).then_some(info)
    }

    /// # Safety
    ///
    /// The GL context must be current.
    unsafe fn free(self) {
        unsafe {
            ffi::mpv_render_context_set_update_callback(self.ptr, None, std::ptr::null_mut());
            ffi::mpv_render_context_free(self.ptr);
            drop(Box::from_raw(self.repaint));
            drop(Box::from_raw(self.get_proc_address));
        }
        // `_mpv` drops here, after the renderer, as libmpv requires.
    }
}

/// mpv's OpenGL function lookup, answered by eframe's.
unsafe extern "C" fn lookup(context: *mut c_void, name: *const c_char) -> *mut c_void {
    // SAFETY: the context is the boxed GetProcAddress RenderContext::new
    // registered, and mpv passes a NUL-terminated name.
    let (get_proc_address, name) =
        unsafe { (&*(context as *const GetProcAddress), CStr::from_ptr(name)) };
    get_proc_address(name) as *mut c_void
}

/// mpv's update callback: a new frame is due. It may run on any thread and
/// must not call back into mpv.
unsafe extern "C" fn frame_ready(context: *mut c_void) {
    // SAFETY: the pointer is the boxed Arc<RepaintTarget> RenderContext::new registered.
    let target = unsafe { &*(context as *const Arc<RepaintTarget>) };
    target.request();
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Rect, pos2, vec2};

    #[test]
    fn direct_render_requires_an_unclipped_window_and_default_target() {
        let rect = Rect::from_min_size(pos2(0., 0.), vec2(800., 600.));
        let mut info = egui::PaintCallbackInfo {
            viewport: rect,
            clip_rect: rect,
            pixels_per_point: 1.5,
            screen_size_px: [1200, 900],
        };
        assert!(direct_destination(&info, 0));
        assert!(!direct_destination(&info, 1));
        info.clip_rect.min.y += 10.;
        assert!(!direct_destination(&info, 0));
        info.clip_rect = rect;
        info.viewport.min.x -= 1.;
        assert!(!direct_destination(&info, 0));
    }

    #[test]
    fn direct_rendering_waits_for_a_quiet_interface() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut redraws = Redraws::default();
        // Video frames alone never make the interface busy.
        for ms in (0..=900).step_by(100) {
            assert!(!redraws.busy(true, at(ms)));
        }
        // Two interface repaints in a window are tolerated; a third is not.
        assert!(!redraws.busy(false, at(1000)));
        assert!(!redraws.busy(false, at(1100)));
        assert!(redraws.busy(false, at(1200)));
        // It stays busy through the next window and clears after a quiet one.
        assert!(redraws.busy(true, at(1900)));
        assert!(redraws.busy(true, at(2000)));
        assert!(redraws.busy(true, at(2900)));
        assert!(!redraws.busy(true, at(3000)));
        // A whole window without any paint clears it as well.
        for ms in [3100, 3200, 3300] {
            redraws.busy(false, at(ms));
        }
        assert!(redraws.busy(true, at(3400)));
        assert!(!redraws.busy(true, at(5000)));
    }

    #[test]
    fn scrolling_clips_the_picture_without_resizing_the_video_framebuffer() {
        for scale in [1.0, 1.25, 2.0] {
            for top in [100.0, 0.0, -150.0, -400.0] {
                let info = egui::PaintCallbackInfo {
                    viewport: Rect::from_min_size(pos2(100.0, top), vec2(640.0, 360.0)),
                    clip_rect: Rect::from_min_max(pos2(80.0, 80.0), pos2(900.0, 700.0)),
                    pixels_per_point: scale,
                    screen_size_px: [(1000.0 * scale) as u32, (800.0 * scale) as u32],
                };
                let viewport = video_viewport(&info);
                assert_eq!(viewport.width_px, (640.0 * scale) as i32);
                assert_eq!(viewport.height_px, (360.0 * scale) as i32);
                assert_eq!(viewport.top_px, (top * scale).round() as i32);
                assert_eq!(
                    viewport.from_bottom_px,
                    ((800.0 - top - 360.0) * scale).round() as i32
                );
                // The toolbar remains outside the scissor, even if the video
                // itself has a negative top or is completely offscreen.
                assert_eq!(info.clip_rect_in_pixels().top_px, (80.0 * scale) as i32);
            }
        }
    }

    #[test]
    fn hidden_frames_require_redraw_even_when_paused_but_never_revive_an_old_load() {
        let mut frame = Frame::default();
        // Before the new file loads, nothing may be skipped into NeedsRedraw.
        assert!(!frame.allowed());
        frame.skipped(true);
        assert!(!frame.allowed());
        assert!(!frame.visible());

        frame.allow();
        frame.skipped(false);
        frame.rendered(false);
        assert!(!frame.visible());
        frame.skipped(true);
        assert!(!frame.visible());
        frame.rendered(false);
        assert!(frame.visible());
        frame.skipped(false);
        assert!(!frame.visible());
        frame.forget();
        frame.allow();
        frame.rendered(false);
        assert!(!frame.visible());
    }

    #[test]
    fn releasing_a_warm_target_redraws_paused_frames_without_reviving_unloaded_state() {
        let mut frame = Frame::default();
        // Waiting / Loaded never transition to NeedsRedraw when the target goes away.
        frame.target_released();
        assert!(!frame.allowed());
        assert!(!frame.visible());

        frame.allow();
        frame.target_released();
        frame.rendered(false);
        assert!(!frame.visible());

        // Once shown, dropping only the FBO moves to NeedsRedraw so promotion
        // redraws immediately even when paused (new_frame = false).
        frame.rendered(true);
        assert!(frame.visible());
        frame.target_released();
        assert!(frame.allowed());
        assert!(!frame.visible());
        assert!(frame.phase == Phase::NeedsRedraw);
        frame.rendered(false);
        assert!(frame.visible());
    }

    #[test]
    fn only_a_frame_rendered_after_the_new_file_loads_is_shown() {
        let mut frame = Frame::default();
        frame.allow();
        frame.rendered(true);
        assert!(frame.visible());

        frame.forget();
        assert!(frame.discard_target());
        assert!(!frame.discard_target());
        // mpv can still deliver a frame of the previous file after loadfile.
        frame.rendered(true);
        assert!(
            !frame.visible(),
            "a frame from the old file must stay hidden"
        );

        // The new file loaded, but only its own frame may be shown: a resize
        // render before that frame does not count.
        frame.allow();
        frame.rendered(false);
        assert!(!frame.visible());
        frame.rendered(true);
        assert!(frame.visible());

        // A resize while the old picture is still in the target must not
        // revive it.
        frame.forget();
        frame.rendered(false);
        assert!(!frame.visible());
    }

    #[test]
    fn a_redraw_request_does_not_count_as_the_new_videos_first_frame() {
        use ffi::{
            MPV_RENDER_FRAME_INFO_PRESENT, MPV_RENDER_FRAME_INFO_REDRAW,
            MPV_RENDER_FRAME_INFO_REPEAT,
        };
        assert!(new_picture(MPV_RENDER_FRAME_INFO_PRESENT));
        assert!(new_picture(
            MPV_RENDER_FRAME_INFO_PRESENT | MPV_RENDER_FRAME_INFO_REPEAT
        ));
        assert!(!new_picture(
            MPV_RENDER_FRAME_INFO_PRESENT | MPV_RENDER_FRAME_INFO_REDRAW
        ));
        assert!(!new_picture(0));
    }

    #[test]
    fn repaint_target_routes_frames_to_active_viewport() {
        let pip = egui::ViewportId::from_hash_of("pip-window");
        let requested = Arc::new(Mutex::new(Vec::new()));
        for viewport in [None, Some(pip), Some(egui::ViewportId::ROOT)] {
            let ctx = egui::Context::default();
            let seen = Arc::clone(&requested);
            ctx.set_request_repaint_callback(move |info| {
                seen.lock().unwrap().push(info.viewport_id);
            });
            let target = RepaintTarget::new(ctx);
            target.set_viewport(viewport);
            target.request();
        }
        assert_eq!(
            *requested.lock().unwrap(),
            vec![egui::ViewportId::ROOT, pip, egui::ViewportId::ROOT]
        );
    }

    #[test]
    fn frame_ready_falls_back_to_root_from_a_child_pass() {
        let ctx = egui::Context::default();
        let child = egui::ViewportId::from_hash_of("pip-window");
        // egui's first pass (font texture, initial layout) asks for one more;
        // settle it so the assertions below only see the target's request.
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
        let target = RepaintTarget::new(ctx.clone());
        let _ = ctx.run_ui(input, |ui| {
            assert_eq!(ui.ctx().viewport_id(), child);
            assert!(!ctx.has_requested_repaint_for(&egui::ViewportId::ROOT));
            target.request();
            assert!(ctx.has_requested_repaint_for(&egui::ViewportId::ROOT));
        });
    }

    #[test]
    fn release_if_idle_waits_for_confirmed_idle_before_flushing_renderer() {
        let _turn = crate::tests::instance_turn();
        let ctx = egui::Context::default();
        let mpv = crate::Mpv::new(&ctx, 1080, 0.0, Vec::new()).unwrap();
        let surface = VideoSurface::new(
            mpv.handle(),
            Arc::new(|_| std::ptr::null()),
            NativeDisplay::None,
            ctx.clone(),
        );

        let callback_count = |surface: &VideoSurface| -> usize {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                surface.release_if_idle(ui);
            });
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter(|shape| matches!(shape.shape, egui::Shape::Callback(_)))
                .count()
        };

        // Settle egui's initial layout/font passes so repaint assertions only
        // observe `release_renderer()`.
        for _ in 0..4 {
            if !ctx.has_requested_repaint_for(&egui::ViewportId::ROOT) {
                break;
            }
            let _ = callback_count(&surface);
        }

        // Fresh idle surface needs no GL cleanup pass.
        assert_eq!(callback_count(&surface), 0);

        // `forget()` alone (before mpv confirms idle, and with no target FBO)
        // does not prematurely schedule a renderer-release pass.
        surface.forget();
        assert_eq!(callback_count(&surface), 0);
        assert!(!ctx.has_requested_repaint_for(&egui::ViewportId::ROOT));

        // Once mpv confirms idle (`Event::Idle`), `release_renderer()` requests
        // a root repaint and arms the one-shot GL cleanup pass.
        surface.release_renderer();
        assert!(
            ctx.has_requested_repaint_for(&egui::ViewportId::ROOT),
            "release_renderer should wake the root viewport"
        );
        assert_eq!(callback_count(&surface), 1);

        // Once frames are allowed again (new video loaded), idle cleanup does not queue.
        surface.allow_frames();
        assert_eq!(callback_count(&surface), 0);
    }
}
