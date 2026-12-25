use std::sync::{Arc, Mutex};
#[cfg(not(target_os = "macos"))]
use std::time::{Duration, Instant};

use egui::{Rect, pos2, vec2};

use super::ring::{
    FenceStatus, IOSURFACE_ROW_ALIGNMENT, MAX_SURFACE_DIM, PollSummary, RING_LEN, RingState,
    aligned_iosurface_layout, scroll_uv_rect, target_dimensions,
};
use super::*;

#[cfg(not(target_os = "macos"))]
use super::gl_surface::{Redraws, direct_destination, video_viewport};

#[cfg(not(target_os = "macos"))]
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

#[cfg(not(target_os = "macos"))]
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

#[cfg(not(target_os = "macos"))]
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
        MPV_RENDER_FRAME_INFO_PRESENT, MPV_RENDER_FRAME_INFO_REDRAW, MPV_RENDER_FRAME_INFO_REPEAT,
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
    #[cfg(not(target_os = "macos"))]
    let surface = VideoSurface::new(
        mpv.handle(),
        Arc::new(|_| std::ptr::null()),
        NativeDisplay::None,
        ctx.clone(),
    );
    #[cfg(target_os = "macos")]
    let surface = VideoSurface::new(
        mpv.handle(),
        eframe::wgpu::TextureFormat::Bgra8Unorm,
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

    // Fresh idle surface needs no cleanup pass.
    assert_eq!(callback_count(&surface), 0);

    // `forget()` alone (before mpv confirms idle, and with no target)
    // does not prematurely schedule a renderer-release pass.
    surface.forget();
    assert_eq!(callback_count(&surface), 0);
    assert!(!ctx.has_requested_repaint_for(&egui::ViewportId::ROOT));

    // Once mpv confirms idle (`Event::Idle`), `release_renderer()` requests
    // a root repaint and arms the one-shot cleanup pass.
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

#[test]
fn ring_cycles_triple_buffered_slots_without_overwriting_displayed() {
    let mut ring = RingState::<u32>::default();
    let mut deleted = Vec::new();
    let mut visited = Vec::new();

    for frame_id in 1..=9_u32 {
        let index = ring.acquire_write_slot(|_| false).unwrap();
        assert_ne!(
            Some(index),
            ring.displayed(),
            "must never overwrite the displayed slot"
        );
        visited.push(index);
        ring.mark_in_flight(index, frame_id);
        assert!(ring.has_in_flight());
        assert_eq!(
            ring.try_complete_slot(index, |_| FenceStatus::Signaled, |f| deleted.push(f)),
            FenceStatus::Signaled
        );
        assert_eq!(ring.displayed(), Some(index));
        assert!(!ring.has_in_flight());
    }

    // Round-robin through 0, 1, 2, 0, 1, 2, 0, 1, 2 so each slot rests two
    // full frames after display before the producer writes to it again.
    assert_eq!(visited, vec![0, 1, 2, 0, 1, 2, 0, 1, 2]);
    assert_eq!(deleted, (1..=9).collect::<Vec<_>>());
    assert_eq!(RING_LEN, 3);
}

#[test]
fn ring_keeps_previous_frame_while_new_fence_is_in_flight_and_never_regresses() {
    let mut ring = RingState::<u32>::default();
    let mut deleted = Vec::new();

    // Frame 1 completes immediately on slot 0.
    let s0 = ring.acquire_write_slot(|_| false).unwrap();
    assert_eq!(s0, 0);
    ring.mark_in_flight(s0, 10);
    assert_eq!(
        ring.try_complete_slot(s0, |_| FenceStatus::Signaled, |f| deleted.push(f)),
        FenceStatus::Signaled
    );
    assert_eq!(ring.displayed(), Some(0));

    // Frame 2 (slot 1) and Frame 3 (slot 2) stay in flight simultaneously.
    let s1 = ring.acquire_write_slot(|_| false).unwrap();
    assert_eq!(s1, 1);
    ring.mark_in_flight(s1, 20);
    let s2 = ring.acquire_write_slot(|_| false).unwrap();
    assert_eq!(s2, 2);
    ring.mark_in_flight(s2, 30);

    // Slot 0 remains displayed while 1 and 2 are in flight.
    assert_eq!(ring.displayed(), Some(0));
    assert!(ring.has_in_flight());

    // Frame 3 (fence 30) completes before Frame 2 (fence 20).
    let summary = ring.poll_in_flight(
        |&f| {
            if f == 30 {
                FenceStatus::Signaled
            } else {
                FenceStatus::Pending
            }
        },
        |f| deleted.push(f),
    );
    assert_eq!(
        summary,
        PollSummary {
            completed_any: true,
            failed_any: false,
        }
    );
    assert_eq!(ring.displayed(), Some(2));
    assert!(ring.has_in_flight());

    // When Frame 2 (older seq) completes afterward, display must NOT regress
    // from slot 2 back to slot 1.
    let summary = ring.poll_in_flight(
        |&f| {
            if f == 20 {
                FenceStatus::Signaled
            } else {
                FenceStatus::Pending
            }
        },
        |f| deleted.push(f),
    );
    assert!(summary.completed_any && !summary.failed_any);
    assert_eq!(ring.displayed(), Some(2));
    assert!(!ring.has_in_flight());
    assert_eq!(deleted, vec![10, 30, 20]);
}

#[test]
fn ring_respects_outstanding_consumer_reads_and_defers_copy_when_exhausted() {
    let mut ring = RingState::<u32>::default();
    let mut deleted = Vec::new();
    let mut consumer_reads = [0usize; RING_LEN];

    // Frame 1 -> slot 0 becomes displayed, and Metal starts reading slot 0.
    let s0 = ring.acquire_write_slot(|i| consumer_reads[i] > 0).unwrap();
    assert_eq!(s0, 0);
    ring.mark_in_flight(s0, 1);
    ring.try_complete_slot(s0, |_| FenceStatus::Signaled, |f| deleted.push(f));
    consumer_reads[0] += 1;

    // Frame 2 -> slot 1 becomes displayed while Metal is STILL reading slot 0,
    // and Metal also starts reading slot 1.
    let s1 = ring.acquire_write_slot(|i| consumer_reads[i] > 0).unwrap();
    assert_eq!(s1, 1);
    ring.mark_in_flight(s1, 2);
    ring.try_complete_slot(s1, |_| FenceStatus::Signaled, |f| deleted.push(f));
    assert_eq!(ring.displayed(), Some(1));
    consumer_reads[1] += 1;

    // Frame 3 -> must skip slot 0 (consumer still busy!) and slot 1 (displayed)
    // and pick slot 2. Leave slot 2 InFlight.
    let s2 = ring.acquire_write_slot(|i| consumer_reads[i] > 0).unwrap();
    assert_eq!(s2, 2);
    ring.mark_in_flight(s2, 3);

    // Now all 3 slots are occupied: slot 0 has an outstanding Metal read,
    // slot 1 is displayed, slot 2 is InFlight. Acquiring MUST return None
    // rather than tearing slot 0 or discarding slot 2's fence.
    assert_eq!(ring.acquire_write_slot(|i| consumer_reads[i] > 0), None);
    assert_eq!(ring.displayed(), Some(1));

    // Once Metal finishes reading slot 0, slot 0 becomes writable while
    // slot 1 stays displayed and slot 2 stays in flight.
    consumer_reads[0] -= 1;
    assert_eq!(ring.acquire_write_slot(|i| consumer_reads[i] > 0), Some(0));

    // Clearing deletes all remaining in-flight fences and clears displayed.
    ring.clear(|f| deleted.push(f));
    assert_eq!(ring.displayed(), None);
    assert!(!ring.has_in_flight());
    assert_eq!(deleted, vec![1, 2, 3]);
}

#[test]
fn ring_recovers_from_failed_gl_fences_without_spinning() {
    let mut ring = RingState::<u32>::default();
    let mut deleted = Vec::new();

    let s0 = ring.acquire_write_slot(|_| false).unwrap();
    ring.mark_in_flight(s0, 42);
    assert!(ring.has_in_flight());

    // A GL_WAIT_FAILED poll must delete the failed fence, reset the slot to
    // Empty (clearing `has_in_flight`), and report `failed_any`.
    let summary = ring.poll_in_flight(|_| FenceStatus::Failed, |f| deleted.push(f));
    assert_eq!(
        summary,
        PollSummary {
            completed_any: false,
            failed_any: true,
        }
    );
    assert!(!ring.has_in_flight());
    assert_eq!(ring.displayed(), None);
    assert_eq!(deleted, vec![42]);

    // Slot 0 is immediately reusable for the retry copy.
    let retry = ring.acquire_write_slot(|_| false).unwrap();
    assert_eq!(retry, 0);
    ring.mark_in_flight(retry, 43);
    assert_eq!(
        ring.try_complete_slot(retry, |_| FenceStatus::Failed, |f| deleted.push(f)),
        FenceStatus::Failed
    );
    assert!(!ring.has_in_flight());
    assert_eq!(deleted, vec![42, 43]);
}

#[test]
fn paused_resize_stays_in_needs_redraw_until_replacement_renders() {
    let mut frame = Frame::default();
    frame.allow();
    frame.rendered(true);
    assert!(frame.visible());

    // Resize deletes the old ring and calls `target_released()`.
    frame.target_released();
    assert!(!frame.visible());
    assert!(frame.phase == Phase::NeedsRedraw);

    // If the replacement render fails on this pass, `rendered()` is not called
    // and the phase stays `NeedsRedraw` so the next paint retries even while
    // paused (no new mpv frame).
    assert!(frame.phase == Phase::NeedsRedraw);
    frame.rendered(false);
    assert!(frame.visible());
}

#[test]
fn iosurface_layout_aligns_rows_and_rejects_invalid_or_overflowing_sizes() {
    assert_eq!(aligned_iosurface_layout(0, 1080), None);
    assert_eq!(aligned_iosurface_layout(1920, 0), None);
    assert_eq!(aligned_iosurface_layout(u32::MAX, 2), None);
    assert_eq!(aligned_iosurface_layout(16_384, 40_000), None);

    // 1 px wide -> 4 bytes rounded up to 64-byte row stride.
    let (bpr, alloc) = aligned_iosurface_layout(1, 10).unwrap();
    assert_eq!(bpr, IOSURFACE_ROW_ALIGNMENT as i32);
    assert_eq!(alloc, 640);

    // 1920 * 4 = 7680 (already a multiple of 64).
    let (bpr, alloc) = aligned_iosurface_layout(1920, 1080).unwrap();
    assert_eq!(bpr, 7680);
    assert_eq!(alloc, 7680 * 1080);

    // 1366 * 4 = 5464 -> rounded up to 5504.
    let (bpr, alloc) = aligned_iosurface_layout(1366, 768).unwrap();
    assert_eq!(bpr % IOSURFACE_ROW_ALIGNMENT as i32, 0);
    assert_eq!(bpr, 5504);
    assert_eq!(alloc, 5504 * 768);
}

#[test]
fn target_dimensions_preserve_aspect_ratio_and_scroll_uv_rect_crops_cleanly() {
    assert_eq!(
        target_dimensions(Rect::ZERO, 2.0, 8192),
        None,
        "empty rect produces no target"
    );
    assert_eq!(
        target_dimensions(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0)),
            2.0,
            8192
        ),
        Some((1280, 720))
    );
    // Uniform aspect-preserving clamp: 40,000 x 20,000 (2:1) -> 16,384 x 8,192.
    assert_eq!(
        target_dimensions(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(20_000.0, 10_000.0)),
            2.0,
            32_768
        ),
        Some((MAX_SURFACE_DIM, MAX_SURFACE_DIM / 2))
    );

    // Unclipped video on screen -> full [0, 0, 1, 1] UVs.
    let full = Rect::from_min_size(pos2(100.0, 80.0), vec2(640.0, 360.0));
    assert_eq!(
        scroll_uv_rect(full, 2.0, [2000, 1600]),
        Some([0.0, 0.0, 1.0, 1.0])
    );

    // Scrolled 180pt (half its 360pt height) above the top of the window ->
    // visible half samples v in [0.5, 1.0] instead of squashing [0.0, 1.0].
    let scrolled_top = Rect::from_min_size(pos2(100.0, -180.0), vec2(640.0, 360.0));
    let uv = scroll_uv_rect(scrolled_top, 2.0, [2000, 1600]).unwrap();
    assert!((uv[0] - 0.0).abs() < 1e-4);
    assert!((uv[1] - 0.5).abs() < 1e-4);
    assert!((uv[2] - 1.0).abs() < 1e-4);
    assert!((uv[3] - 1.0).abs() < 1e-4);

    // Completely off-screen -> None (nothing to sample).
    let offscreen = Rect::from_min_size(pos2(100.0, -400.0), vec2(640.0, 360.0));
    assert_eq!(scroll_uv_rect(offscreen, 2.0, [2000, 1600]), None);
}

fn param_int(params: &[ffi::mpv_render_param], kind: ffi::mpv_render_param_type) -> c_int {
    let param = params
        .iter()
        .find(|p| p.type_ == kind)
        .expect("missing expected render param");
    // SAFETY: caller passes params built from live local `c_int` values.
    unsafe { *param.data.cast::<c_int>() }
}

#[test]
fn render_and_skip_params_disable_target_time_blocking() {
    for flip in [0, 1] {
        let mut fbo = ffi::mpv_opengl_fbo {
            fbo: 0,
            w: 1,
            h: 1,
            internal_format: 0,
        };
        let mut flip_y: c_int = flip;
        let mut block = NONBLOCKING;
        let render = render_params(&mut fbo, &mut flip_y, &mut block);
        assert_eq!(param_int(&render, ffi::MPV_RENDER_PARAM_FLIP_Y), flip);
        assert_eq!(
            param_int(&render, ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME),
            0
        );
        assert_eq!(
            render.last().map(|p| p.type_),
            Some(ffi::MPV_RENDER_PARAM_INVALID)
        );
    }

    let mut skip: c_int = 1;
    let mut skip_block = NONBLOCKING;
    let skipped = skip_render_params(&mut skip, &mut skip_block);
    assert_eq!(param_int(&skipped, ffi::MPV_RENDER_PARAM_SKIP_RENDERING), 1);
    assert_eq!(
        param_int(&skipped, ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME),
        0
    );
    assert_eq!(
        skipped.last().map(|p| p.type_),
        Some(ffi::MPV_RENDER_PARAM_INVALID)
    );
}
