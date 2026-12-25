//! macOS `wgpu`/Metal video surface backed by a dedicated CGL context and a
//! 3-`IOSurface` ring buffer.
//!
//! Pipeline per frame:
//! 1. `libmpv` (with VideoToolbox hwdec) renders into a `GL_RGBA8` FBO on a
//!    dedicated offscreen CGL context (`FLIP_Y = 0`, top-down rows).
//! 2. `glBlitFramebuffer` copies on the GPU into the next free `IOSurface`
//!    slot (`GL_TEXTURE_RECTANGLE`, `BGRA8`), guarded by a GL fence sync +
//!    `glFlush` (no `glFinish`).
//! 3. Each `IOSurface` is wrapped zero-copy as an `MTLTexture` (`BGRA8Unorm`)
//!    and imported into `wgpu` via `wgpu_hal::metal::Device::texture_from_raw`.
//! 4. An `egui_wgpu::Callback` samples the newest fence-signaled slot inside
//!    egui's Metal render pass, tracking in-flight Metal reads via
//!    `RenderPass::on_submitted_work_done` so CGL never overwrites a slot
//!    Metal is still reading, and applying UV cropping when scrolled partially
//!    off-screen so the aspect ratio stays exact.

use std::ffi::c_int;
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, Mutex, PoisonError};

use eframe::{egui_wgpu, glow, wgpu};

use super::ring::{FenceStatus, scroll_uv_rect, target_dimensions};
use super::{Frame, Phase, RepaintTarget, new_picture};
use crate::{Handle, ffi};

mod cgl;
mod iosurface;

use cgl::{CglContext, CglRenderContext, GL_RGBA8, GlFence};
use iosurface::{RingTarget, SlotReadGuard, VideoBlitPipeline};

/// Bounded wait (16 ms) used only when no previously completed ring slot exists
/// (first frame or right after resize) so we never display an empty surface.
const FIRST_FRAME_WAIT_TIMEOUT_NS: u64 = 16_000_000;

/// Maximum consecutive recoverable render/fence errors that trigger automatic
/// retry repaints before waiting for the next mpv update or resize.
const MAX_RETRY_FAILURES: u8 = 3;

#[derive(Clone)]
pub struct VideoSurface {
    inner: Arc<Mutex<MetalInner>>,
}

struct ReadyPaint {
    bind_group: wgpu::BindGroup,
    gpu_reads: Arc<AtomicUsize>,
}

struct MetalInner {
    mpv: Arc<Handle>,
    target_format: wgpu::TextureFormat,
    repaint: Arc<RepaintTarget>,
    visible_pass: Option<(egui::ViewportId, u64)>,
    cgl: Option<CglContext>,
    render: Option<CglRenderContext>,
    ring: Option<RingTarget>,
    ready_paint: Option<ReadyPaint>,
    frame: Frame,
    /// `mpv_target` holds a freshly rendered visible frame that still needs to
    /// be copied into an `IOSurface` ring slot once one becomes free.
    pending_copy: bool,
    /// Consecutive recoverable failures (bounds retry repaints).
    consecutive_failures: u8,
    frame_info_missing: bool,
    failed: bool,
    pending_renderer_release: bool,
}

impl VideoSurface {
    pub fn new(
        mpv: Arc<Handle>,
        target_format: wgpu::TextureFormat,
        repaint: egui::Context,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(MetalInner {
                mpv,
                target_format,
                repaint: Arc::new(RepaintTarget::new(repaint)),
                visible_pass: None,
                cgl: None,
                render: None,
                ring: None,
                ready_paint: None,
                frame: Frame::default(),
                pending_copy: false,
                consecutive_failures: 0,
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
        let callback = VideoPaintCallback {
            inner,
            rect,
            pass,
            clipped: !visible,
        };
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(
            if visible { rect } else { clip },
            callback,
        ));
    }

    /// Whether libmpv is still waiting for its first CGL render context.
    pub fn renderer_pending(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.render.is_none() && !inner.failed
    }

    /// Creates the CGL and libmpv render contexts in a paint callback without
    /// drawing video. Fast local loads need it before mpv opens video output.
    pub fn prepare_renderer(&self, ui: &egui::Ui) {
        if !self.renderer_pending() {
            return;
        }
        let rect = egui::Rect::from_min_size(ui.ctx().content_rect().min, egui::vec2(1.0, 1.0));
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(
            rect,
            MaintenanceCallback {
                inner: Arc::clone(&self.inner),
                kind: MaintenanceKind::PrepareRenderer,
            },
        ));
    }

    /// A new video is opening or playback stopped: the ring still holds the
    /// old picture.
    pub fn forget(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.frame.forget();
        inner.ready_paint = None;
        inner.pending_copy = false;
    }

    /// Arms a one-shot no-draw CGL pass after mpv confirms idle so `vo_libmpv`
    /// releases its internal VideoToolbox/video textures.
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

    /// Releases only the GL FBO and `IOSurface` ring while a paused player
    /// rests in the warm pool, keeping CGL and `mpv_render_context` alive.
    pub fn release_target(&self, ui: &egui::Ui) {
        let has_target = self
            .inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .ring
            .is_some();
        if !has_target {
            return;
        }
        let pass = (ui.ctx().viewport_id(), ui.ctx().cumulative_pass_nr());
        let rect = egui::Rect::from_min_size(ui.ctx().content_rect().min, egui::vec2(1.0, 1.0));
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(
            rect,
            MaintenanceCallback {
                inner: Arc::clone(&self.inner),
                kind: MaintenanceKind::ReleaseTarget(pass),
            },
        ));
    }

    /// Error, timeout or audio-only presentation: invalidate the picture and
    /// release the ring targets. Does not signal mpv idle.
    pub fn discard_picture(&self, ui: &egui::Ui) {
        let needs_cleanup = {
            let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if inner.frame.allowed() || inner.ring.is_some() {
                inner.frame.forget();
                inner.ready_paint = None;
                inner.pending_copy = false;
            }
            !inner.frame.allowed() && (inner.ring.is_some() || inner.pending_renderer_release)
        };
        if needs_cleanup {
            self.schedule_idle_cleanup(ui);
        }
    }

    /// When no video is playing, schedules a lightweight pass to delete the
    /// ring targets and, once mpv confirms idle, run a `SKIP_RENDERING` pass.
    pub fn release_if_idle(&self, ui: &egui::Ui) {
        let needs_cleanup = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            !inner.frame.allowed() && (inner.ring.is_some() || inner.pending_renderer_release)
        };
        if needs_cleanup {
            self.schedule_idle_cleanup(ui);
        }
    }

    fn schedule_idle_cleanup(&self, ui: &egui::Ui) {
        let rect = egui::Rect::from_min_size(ui.ctx().content_rect().min, egui::vec2(1.0, 1.0));
        ui.painter().add(egui_wgpu::Callback::new_paint_callback(
            rect,
            MaintenanceCallback {
                inner: Arc::clone(&self.inner),
                kind: MaintenanceKind::IdleCleanup,
            },
        ));
    }

    /// mpv loaded the selected file: its frames may be shown now.
    pub fn allow_frames(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.frame.allow();
        inner.consecutive_failures = 0;
    }

    /// Whether the current video's first frame is still to come, and the
    /// renderer can still draw it.
    pub fn waiting_for_frame(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        matches!(inner.frame.phase, Phase::Waiting | Phase::Loaded) && !inner.failed
    }

    /// Frees the libmpv render context, GL/IOSurface ring, and dedicated CGL
    /// context before the [`crate::Mpv`] it draws is dropped.
    pub fn destroy(&self, _gl: Option<&glow::Context>) {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.teardown(false);
    }
}

impl MetalInner {
    fn ensure_renderer(&mut self) {
        if self.render.is_some() || self.failed {
            return;
        }
        let cgl = if let Some(cgl) = self.cgl.as_ref() {
            cgl
        } else {
            match CglContext::new() {
                Ok(cgl) => self.cgl.insert(cgl),
                Err(error) => {
                    log::error!("could not start macOS CGL context for video: {error}");
                    self.failed = true;
                    self.repaint.request_root();
                    return;
                }
            }
        };
        let _guard = match cgl.make_current() {
            Ok(guard) => guard,
            Err(error) => {
                log::error!("could not make macOS CGL context current: {error}");
                self.failed = true;
                self.repaint.request_root();
                return;
            }
        };
        // SAFETY: `cgl` is current via `_guard`.
        match unsafe { CglRenderContext::new(&self.mpv, &self.repaint) } {
            Ok(render) => self.render = Some(render),
            Err(error) => {
                log::error!("could not start the video renderer: {error}");
                self.failed = true;
            }
        }
        self.repaint.request_root();
    }

    /// Frees the GL FBO and `IOSurface` ring while keeping CGL + mpv alive.
    ///
    /// Returns `true` when no ring remains allocated (either already absent or
    /// cleanly deleted with CGL current). If making CGL current fails, retains
    /// ownership of `self.ring` so GL objects are never dropped without
    /// deleting their GL names.
    fn release_ring(&mut self) -> bool {
        self.ready_paint = None;
        self.pending_copy = false;
        if self.ring.is_none() {
            return true;
        }
        let Some(cgl) = self.cgl.as_ref() else {
            return false;
        };
        let Ok(_guard) = cgl.make_current() else {
            log::warn!("could not make CGL current to release video ring; will retry");
            return false;
        };
        if let Some(ring) = self.ring.take() {
            // SAFETY: `cgl` is current via `_guard`.
            unsafe { ring.delete() };
        }
        true
    }

    /// Frees libmpv's render context, the ring targets, and the CGL context.
    ///
    /// If `make_current()` fails during an explicit `destroy()` call, retains
    /// the `(cgl, render, ring)` tuple so `Drop` can retry. Only during final
    /// `Drop` (`final_drop == true`) does an unrecoverable `make_current()`
    /// failure detach mpv's update callback and leak the renderer together with
    /// its owning CGL context rather than destroying CGL out from under mpv.
    fn teardown(&mut self, final_drop: bool) {
        self.ready_paint = None;
        self.pending_copy = false;
        if self.cgl.is_none() && self.render.is_none() && self.ring.is_none() {
            return;
        }
        let made_current = self.cgl.as_ref().and_then(|cgl| cgl.make_current().ok());
        if let Some(_guard) = made_current {
            let render = self.render.take();
            let ring = self.ring.take();
            // SAFETY: `cgl` is current via `_guard`; free mpv render context
            // and GL objects before dropping `_guard` and destroying `cgl`.
            unsafe {
                if let Some(render) = render {
                    render.free();
                }
                if let Some(ring) = ring {
                    ring.delete();
                }
            }
            drop(_guard);
            self.cgl = None;
        } else if final_drop {
            if let Some(render) = self.render.take() {
                render.detach_callback();
                std::mem::forget(render);
            }
            if let Some(ring) = self.ring.take() {
                std::mem::forget(ring);
            }
            if let Some(cgl) = self.cgl.take() {
                std::mem::forget(cgl);
            }
            log::debug!("video renderer and CGL context left for process exit");
        } else {
            log::warn!("could not make CGL current during destroy; deferring teardown to drop");
        }
    }

    fn record_recoverable_failure(&mut self) {
        record_recoverable_failure(&mut self.consecutive_failures, &self.repaint);
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare_draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &egui_wgpu::ScreenDescriptor,
        blit: &VideoBlitPipeline,
        rect: egui::Rect,
        pass: (egui::ViewportId, u64),
        clipped: bool,
    ) {
        if clipped && self.visible_pass == Some(pass) {
            return;
        }
        self.pending_renderer_release = false;
        self.ensure_renderer();
        if self.failed {
            self.ready_paint = None;
            return;
        }
        // Drive completed Metal submissions so `SlotReadGuard` drops before we
        // check which ring slots are free to write.
        let _ = device.poll(wgpu::PollType::Poll);

        if clipped {
            if self.ring.is_some() && self.release_ring() {
                self.frame.target_released();
            }
            let (Some(cgl), Some(render)) = (self.cgl.as_ref(), self.render.as_ref()) else {
                return;
            };
            let Ok(_guard) = cgl.make_current() else {
                return;
            };
            // SAFETY: `cgl` is current via `_guard`.
            unsafe {
                let frame_due =
                    ffi::mpv_render_context_update(render.ptr) & ffi::MPV_RENDER_UPDATE_FRAME != 0;
                if self.frame.allowed() && frame_due {
                    let first = self.frame.phase == Phase::Loaded
                        && render
                            .next_frame_info()
                            .is_none_or(|f| new_picture(f.flags));
                    match render.skip_render() {
                        Ok(()) => self.frame.skipped(first),
                        Err(error) => log::warn!("mpv could not skip a frame: {error}"),
                    }
                }
            }
            return;
        }

        let Some((width, height)) = target_dimensions(
            rect,
            screen.pixels_per_point,
            device.limits().max_texture_dimension_2d,
        ) else {
            self.ready_paint = None;
            return;
        };

        let Some(uv) = scroll_uv_rect(rect, screen.pixels_per_point, screen.size_in_pixels) else {
            self.ready_paint = None;
            return;
        };

        if self.frame.discard_target() && !self.release_ring() {
            // Retain the discard request until CGL can delete the old ring.
            self.frame.forget();
            return;
        }

        let (Some(cgl), Some(render)) = (self.cgl.as_ref(), self.render.as_ref()) else {
            self.ready_paint = None;
            return;
        };
        let Ok(_guard) = cgl.make_current() else {
            self.ready_paint = None;
            return;
        };

        if !self.frame.allowed() {
            // SAFETY: `cgl` is current; drain pending notifications without allocating.
            unsafe {
                ffi::mpv_render_context_update(render.ptr);
            }
            self.ready_paint = None;
            return;
        }

        // SAFETY: `cgl` is current via `_guard`.
        let frame_due = unsafe {
            ffi::mpv_render_context_update(render.ptr) & ffi::MPV_RENDER_UPDATE_FRAME != 0
        };
        if frame_due {
            self.consecutive_failures = 0;
        }

        let resized = self
            .ring
            .as_ref()
            .is_none_or(|ring| ring.width != width || ring.height != height);
        if resized {
            self.ready_paint = None;
            self.pending_copy = false;
            self.consecutive_failures = 0;
            if let Some(old) = self.ring.take() {
                // SAFETY: `cgl` is current.
                unsafe { old.delete() };
                // Keep paused frames in `NeedsRedraw` until a replacement
                // picture actually renders and copies into the new ring.
                self.frame.target_released();
            }
            // SAFETY: `cgl` is current.
            match unsafe { RingTarget::new(cgl, device, blit, width, height) } {
                Ok(ring) => self.ring = Some(ring),
                Err(error) => {
                    log::error!("could not make macOS IOSurface ring: {error}");
                    self.record_recoverable_failure();
                    return;
                }
            }
        }

        let Some(ring) = self.ring.as_mut() else {
            return;
        };

        // 1. Harvest any previously submitted GPU copies whose GL fences finished.
        let poll = ring.state.poll_in_flight(
            // SAFETY: `cgl` is current.
            |fence| unsafe { fence.poll() },
            // SAFETY: `cgl` is current.
            |fence| unsafe { fence.delete() },
        );
        if poll.completed_any {
            self.consecutive_failures = 0;
        }
        if poll.failed_any {
            log::warn!("GL fence wait failed on macOS video ring; retrying copy");
            self.pending_copy = true;
            record_recoverable_failure(&mut self.consecutive_failures, &self.repaint);
        }

        let stale = self.frame.phase == Phase::NeedsRedraw;
        if frame_due || resized || stale {
            // SAFETY: `cgl` is current.
            let next = unsafe { render.next_frame_info() };
            if frame_due && next.is_none() && !self.frame_info_missing {
                self.frame_info_missing = true;
                log::warn!("mpv did not report the next frame; using its update flag instead");
            }
            let destination = ffi::mpv_opengl_fbo {
                fbo: ring.mpv_target.fbo as c_int,
                w: ring.width as c_int,
                h: ring.height as c_int,
                internal_format: GL_RGBA8 as c_int,
            };
            // SAFETY: `cgl` is current and `destination` is our valid GL FBO.
            match unsafe { render.render(destination) } {
                Ok(()) => {
                    self.frame
                        .rendered(next.map_or(frame_due, |frame| new_picture(frame.flags)));
                    if self.frame.visible() {
                        self.pending_copy = true;
                    }
                }
                Err(error) => {
                    log::warn!("mpv could not draw a frame: {error}");
                    record_recoverable_failure(&mut self.consecutive_failures, &self.repaint);
                }
            }
        }

        // 2. If `mpv_target` holds a newer visible picture, copy it into a free
        //    ring slot that is neither displayed nor currently read by Metal.
        if self.frame.visible() && self.pending_copy {
            let slots = &ring.slots;
            if let Some(write_idx) = ring
                .state
                .acquire_write_slot(|idx| slots[idx].is_consumer_busy())
            {
                let dst_fbo = ring.slots[write_idx].gl_target.fbo;
                // SAFETY: `cgl` is current; both FBOs have matching dimensions.
                match unsafe {
                    GlFence::blit_and_fence(ring.mpv_target.fbo, dst_fbo, ring.width, ring.height)
                } {
                    Ok(fence) => {
                        self.pending_copy = false;
                        ring.state.mark_in_flight(write_idx, fence);
                        // Check immediately without blocking; if no slot is ready yet
                        // (first frame / post-resize), wait a bounded slice so we never
                        // show a black/uninitialized IOSurface.
                        let mut status = ring.state.try_complete_slot(
                            write_idx,
                            // SAFETY: `cgl` is current.
                            |f| unsafe { f.poll() },
                            // SAFETY: `cgl` is current.
                            |f| unsafe { f.delete() },
                        );
                        if status == FenceStatus::Pending && ring.state.displayed().is_none() {
                            status = ring.state.try_complete_slot(
                                write_idx,
                                // SAFETY: `cgl` is current.
                                |f| unsafe { f.wait(FIRST_FRAME_WAIT_TIMEOUT_NS) },
                                // SAFETY: `cgl` is current.
                                |f| unsafe { f.delete() },
                            );
                        }
                        match status {
                            FenceStatus::Signaled => self.consecutive_failures = 0,
                            FenceStatus::Pending => {}
                            FenceStatus::Failed => {
                                log::warn!("GL fence failed right after blit; retrying copy");
                                self.pending_copy = true;
                                record_recoverable_failure(
                                    &mut self.consecutive_failures,
                                    &self.repaint,
                                );
                            }
                        }
                    }
                    Err(error) => {
                        log::warn!("could not fence macOS IOSurface copy: {error}");
                        record_recoverable_failure(&mut self.consecutive_failures, &self.repaint);
                    }
                }
            } else {
                // Every non-displayed slot is busy with either a Metal read or
                // an in-flight GL blit: keep showing the current frame and
                // retry the copy from `mpv_target` on the next repaint.
                self.repaint.request();
            }
        }

        if ring.state.has_in_flight() {
            self.repaint.request();
        }

        if !self.frame.visible() {
            self.ready_paint = None;
            return;
        }

        if let Some(displayed) = ring.state.displayed() {
            queue.write_buffer(&ring.uv_buffer, 0, &uv_bytes(uv));
            let slot = &ring.slots[displayed];
            self.ready_paint = Some(ReadyPaint {
                bind_group: slot.bind_group.clone(),
                gpu_reads: Arc::clone(&slot.gpu_reads),
            });
        } else {
            self.ready_paint = None;
        }
    }
}

impl Drop for MetalInner {
    fn drop(&mut self) {
        self.teardown(true);
    }
}

fn record_recoverable_failure(consecutive_failures: &mut u8, repaint: &RepaintTarget) {
    *consecutive_failures = consecutive_failures.saturating_add(1);
    if *consecutive_failures <= MAX_RETRY_FAILURES {
        repaint.request();
    }
}

fn uv_bytes(uv: [f32; 4]) -> [u8; 16] {
    let mut out = [0u8; 16];
    for (i, value) in uv.into_iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&value.to_ne_bytes());
    }
    out
}

struct VideoPaintCallback {
    inner: Arc<Mutex<MetalInner>>,
    rect: egui::Rect,
    pass: (egui::ViewportId, u64),
    clipped: bool,
}

impl egui_wgpu::CallbackTrait for VideoPaintCallback {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let target_format = inner.target_format;
        let blit = callback_resources
            .entry::<VideoBlitPipeline>()
            .or_insert_with(|| VideoBlitPipeline::new(device, target_format));
        inner.prepare_draw(
            device,
            queue,
            screen_descriptor,
            blit,
            self.rect,
            self.pass,
            self.clipped,
        );
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        render_pass: &mut wgpu::RenderPass<'static>,
        callback_resources: &egui_wgpu::CallbackResources,
    ) {
        if self.clipped {
            return;
        }
        let Some(blit) = callback_resources.get::<VideoBlitPipeline>() else {
            return;
        };
        let ready = {
            let inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if !inner.frame.visible() {
                return;
            }
            inner.ready_paint.as_ref().map(|p| ReadyPaint {
                bind_group: p.bind_group.clone(),
                gpu_reads: Arc::clone(&p.gpu_reads),
            })
        };
        let Some(ready) = ready else {
            return;
        };
        let read_guard = SlotReadGuard::acquire(&ready.gpu_reads);
        render_pass.set_pipeline(&blit.pipeline);
        render_pass.set_bind_group(0, &ready.bind_group, &[]);
        render_pass.draw(0..4, 0..1);
        render_pass.on_submitted_work_done(move || drop(read_guard));
    }
}

enum MaintenanceKind {
    PrepareRenderer,
    ReleaseTarget((egui::ViewportId, u64)),
    IdleCleanup,
}

struct MaintenanceCallback {
    inner: Arc<Mutex<MetalInner>>,
    kind: MaintenanceKind,
}

impl egui_wgpu::CallbackTrait for MaintenanceCallback {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        _queue: &wgpu::Queue,
        _screen_descriptor: &egui_wgpu::ScreenDescriptor,
        _egui_encoder: &mut wgpu::CommandEncoder,
        _callback_resources: &mut egui_wgpu::CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        match self.kind {
            MaintenanceKind::PrepareRenderer => inner.ensure_renderer(),
            MaintenanceKind::ReleaseTarget(pass) => {
                if inner.visible_pass == Some(pass) {
                    return Vec::new();
                }
                if inner.ring.is_some() && inner.release_ring() {
                    inner.frame.target_released();
                }
            }
            MaintenanceKind::IdleCleanup => {
                if inner.frame.allowed() {
                    inner.pending_renderer_release = false;
                    return Vec::new();
                }
                let release_renderer = std::mem::take(&mut inner.pending_renderer_release);
                if inner.release_ring() {
                    inner.frame.discard_target();
                }
                if release_renderer
                    && let (Some(cgl), Some(render)) = (inner.cgl.as_ref(), inner.render.as_ref())
                    && let Ok(_guard) = cgl.make_current()
                {
                    // SAFETY: `cgl` is current via `_guard`.
                    unsafe {
                        let _ = ffi::mpv_render_context_update(render.ptr);
                        if let Err(error) = render.skip_render() {
                            log::debug!("mpv idle render pass: {error}");
                        }
                    }
                }
                crate::memory::trim_heap();
            }
        }
        Vec::new()
    }

    fn paint(
        &self,
        _info: egui::PaintCallbackInfo,
        _render_pass: &mut wgpu::RenderPass<'static>,
        _callback_resources: &egui_wgpu::CallbackResources,
    ) {
    }
}
