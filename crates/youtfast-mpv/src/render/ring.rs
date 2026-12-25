//! Pure triple-buffered ring-buffer state machine and geometry helpers for
//! bridging libmpv frames into a GPU texture ring without stalling on `glFinish`.
//!
//! Kept platform-independent so every state transition and scroll/stride edge
//! case runs in the cross-platform test suite.

use egui::epaint::ViewportInPixels;

/// Number of `IOSurface` slots in the macOS ring buffer.
///
/// Three slots keep Metal's currently displayed frame untouched while CGL
/// writes the next frame and an earlier submission finishes on the GPU.
pub(super) const RING_LEN: usize = 3;

/// Row alignment (in bytes) for `IOSurface` allocations. 64 bytes satisfies
/// both Apple Silicon and Intel Metal `IOSurface` texture requirements.
pub(super) const IOSURFACE_ROW_ALIGNMENT: u32 = 64;

/// Maximum texture dimension clamped defensively before creating an
/// `IOSurface` or GL FBO, even if a device advertises a larger limit.
pub(super) const MAX_SURFACE_DIM: u32 = 16_384;

/// Result of polling or waiting on a producer GPU fence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FenceStatus {
    /// Producer GPU commands have not finished yet.
    Pending,
    /// Producer GPU commands completed; slot contents are safe to sample.
    Signaled,
    /// Fence wait returned an error (`GL_WAIT_FAILED` or unexpected status).
    Failed,
}

/// Lifecycle state of one slot in the ring buffer.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SlotState<F> {
    /// Never written yet (or cleared after resize/release/failure).
    Empty,
    /// GPU copy submitted; `fence` will signal once the slot is safe for the
    /// consumer (Metal) to sample.
    InFlight { seq: u64, fence: F },
    /// GPU copy confirmed complete; safe for the consumer to sample.
    Ready { seq: u64 },
}

/// Summary returned by [`RingState::poll_in_flight`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct PollSummary {
    /// At least one in-flight slot finished and was promoted to `Ready`.
    pub(super) completed_any: bool,
    /// At least one in-flight fence returned [`FenceStatus::Failed`] and was
    /// discarded instead of spinning forever.
    pub(super) failed_any: bool,
}

/// Tracks producer completion and consumer safety across [`RING_LEN`] texture slots.
///
/// Invariants:
/// - `displayed`, when `Some(i)`, always names a slot in [`SlotState::Ready`].
/// - `acquire_write_slot` never selects `displayed`, never selects a slot with
///   outstanding consumer (Metal) GPU reads, and never overwrites an `InFlight`
///   slot whose producer fence has not completed.
/// - When no slot is free, `acquire_write_slot` returns `None` so the caller
///   retains the current displayed frame and defers the copy until a Metal read
///   or GL fence completes.
pub(super) struct RingState<F> {
    slots: [SlotState<F>; RING_LEN],
    displayed: Option<usize>,
    next_seq: u64,
}

impl<F> Default for RingState<F> {
    fn default() -> Self {
        Self {
            slots: std::array::from_fn(|_| SlotState::Empty),
            displayed: None,
            next_seq: 1,
        }
    }
}

impl<F> RingState<F> {
    /// The slot index currently safe and selected for display, if any.
    pub(super) fn displayed(&self) -> Option<usize> {
        self.displayed
    }

    /// Whether any slot still has an unsignaled producer fence waiting to be
    /// promoted for display.
    pub(super) fn has_in_flight(&self) -> bool {
        self.slots
            .iter()
            .any(|slot| matches!(slot, SlotState::InFlight { .. }))
    }

    /// Picks the next writable slot, returning `None` if every non-displayed
    /// slot is either still being read by the consumer (`is_consumer_busy`) or
    /// still has an unsignaled producer fence (`InFlight`).
    pub(super) fn acquire_write_slot(
        &mut self,
        is_consumer_busy: impl Fn(usize) -> bool,
    ) -> Option<usize> {
        let displayed = self.displayed;

        // 1. Prefer the first Empty slot that is neither displayed nor busy.
        if let Some(index) = self.slots.iter().enumerate().position(|(i, slot)| {
            Some(i) != displayed && matches!(slot, SlotState::Empty) && !is_consumer_busy(i)
        }) {
            return Some(index);
        }

        // 2. Otherwise pick the oldest Ready slot that is neither displayed
        //    nor still being sampled by an outstanding Metal submission.
        let (index, _) = self
            .slots
            .iter()
            .enumerate()
            .filter_map(|(i, slot)| match slot {
                SlotState::Ready { seq } if Some(i) != displayed && !is_consumer_busy(i) => {
                    Some((i, *seq))
                }
                _ => None,
            })
            .min_by_key(|&(_, seq)| seq)?;

        self.slots[index] = SlotState::Empty;
        Some(index)
    }

    /// Marks `index` as having a freshly submitted producer copy guarded by
    /// `fence`, returning the assigned sequence number.
    pub(super) fn mark_in_flight(&mut self, index: usize, fence: F) -> u64 {
        debug_assert!(
            Some(index) != self.displayed,
            "producer must not overwrite the displayed slot"
        );
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1).max(1);
        self.slots[index] = SlotState::InFlight { seq, fence };
        seq
    }

    /// Polls every [`SlotState::InFlight`] slot with `poll_fence`.
    ///
    /// - [`FenceStatus::Signaled`]: deletes the fence, marks the slot `Ready`,
    ///   and advances `displayed` if its sequence number is newer.
    /// - [`FenceStatus::Pending`]: leaves the slot `InFlight`.
    /// - [`FenceStatus::Failed`]: deletes the fence, resets the slot to `Empty`,
    ///   and records `failed_any` so callers can recover without spinning.
    pub(super) fn poll_in_flight(
        &mut self,
        mut poll_fence: impl FnMut(&F) -> FenceStatus,
        mut delete_fence: impl FnMut(F),
    ) -> PollSummary {
        let mut summary = PollSummary::default();
        for index in 0..RING_LEN {
            let status = match &self.slots[index] {
                SlotState::InFlight { fence, .. } => poll_fence(fence),
                _ => continue,
            };
            match status {
                FenceStatus::Pending => {}
                FenceStatus::Signaled => {
                    let prev = std::mem::replace(&mut self.slots[index], SlotState::Empty);
                    if let SlotState::InFlight { seq, fence } = prev {
                        delete_fence(fence);
                        self.slots[index] = SlotState::Ready { seq };
                        self.promote_if_newer(index, seq);
                        summary.completed_any = true;
                    }
                }
                FenceStatus::Failed => {
                    let prev = std::mem::replace(&mut self.slots[index], SlotState::Empty);
                    if let SlotState::InFlight { fence, .. } = prev {
                        delete_fence(fence);
                        summary.failed_any = true;
                    }
                }
            }
        }
        summary
    }

    /// Attempts to complete a single [`SlotState::InFlight`] slot using `wait`
    /// (for example a non-blocking poll or short bounded wait on the first
    /// frame after open/resize).
    pub(super) fn try_complete_slot(
        &mut self,
        index: usize,
        wait: impl FnOnce(&F) -> FenceStatus,
        delete_fence: impl FnOnce(F),
    ) -> FenceStatus {
        let status = match &self.slots[index] {
            SlotState::InFlight { fence, .. } => wait(fence),
            _ => return FenceStatus::Failed,
        };
        match status {
            FenceStatus::Pending => FenceStatus::Pending,
            FenceStatus::Signaled => {
                let prev = std::mem::replace(&mut self.slots[index], SlotState::Empty);
                if let SlotState::InFlight { seq, fence } = prev {
                    delete_fence(fence);
                    self.slots[index] = SlotState::Ready { seq };
                    self.promote_if_newer(index, seq);
                }
                FenceStatus::Signaled
            }
            FenceStatus::Failed => {
                let prev = std::mem::replace(&mut self.slots[index], SlotState::Empty);
                if let SlotState::InFlight { fence, .. } = prev {
                    delete_fence(fence);
                }
                FenceStatus::Failed
            }
        }
    }

    /// Resets all slots to [`SlotState::Empty`], clearing `displayed` and
    /// passing any outstanding fences to `delete_fence`.
    pub(super) fn clear(&mut self, mut delete_fence: impl FnMut(F)) {
        self.displayed = None;
        for slot in &mut self.slots {
            if let SlotState::InFlight { fence, .. } = std::mem::replace(slot, SlotState::Empty) {
                delete_fence(fence);
            }
        }
    }

    fn promote_if_newer(&mut self, index: usize, seq: u64) {
        let current_seq = self.displayed.and_then(|i| match self.slots[i] {
            SlotState::Ready { seq } => Some(seq),
            _ => None,
        });
        if current_seq.is_none_or(|cur| seq > cur) {
            self.displayed = Some(index);
        }
    }
}

/// Computes the `(bytes_per_row, alloc_size)` for a 4-bpp `BGRA8` `IOSurface`,
/// aligned up to [`IOSURFACE_ROW_ALIGNMENT`]. Returns `None` on zero dimensions
/// or integer overflow.
pub(super) fn aligned_iosurface_layout(width: u32, height: u32) -> Option<(i32, i32)> {
    if width == 0 || height == 0 {
        return None;
    }
    let raw_row = width.checked_mul(4)?;
    let align = IOSURFACE_ROW_ALIGNMENT;
    let aligned_row = raw_row.checked_add(align - 1)? & !(align - 1);
    let alloc_size = aligned_row.checked_mul(height)?;
    let bytes_per_row = i32::try_from(aligned_row).ok()?;
    let alloc_size = i32::try_from(alloc_size).ok()?;
    Some((bytes_per_row, alloc_size))
}

/// Converts a logical egui video rectangle into physical pixel dimensions
/// suitable for GL FBO and `IOSurface` allocation, scaling both axes uniformly
/// when either exceeds the device limit so the aspect ratio is preserved.
pub(super) fn target_dimensions(
    rect: egui::Rect,
    pixels_per_point: f32,
    max_texture_dim: u32,
) -> Option<(u32, u32)> {
    if !rect.is_positive() || !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
        return None;
    }
    let limit = max_texture_dim.clamp(1, MAX_SURFACE_DIM) as f32;
    let raw_w = rect.width() * pixels_per_point;
    let raw_h = rect.height() * pixels_per_point;
    if !raw_w.is_finite() || !raw_h.is_finite() || raw_w < 0.5 || raw_h < 0.5 {
        return None;
    }
    let largest = raw_w.max(raw_h);
    let scale = if largest > limit {
        limit / largest
    } else {
        1.0
    };
    let width = (raw_w * scale).round().clamp(1.0, limit) as u32;
    let height = (raw_h * scale).round().clamp(1.0, limit) as u32;
    Some((width, height))
}

/// Computes `[u0, v0, u1, v1]` for sampling the full-video texture inside
/// egui's screen-clamped `ViewportInPixels`, so scrolling a video partially
/// past any screen edge crops rather than squashes it.
pub(super) fn scroll_uv_rect(
    full_rect: egui::Rect,
    pixels_per_point: f32,
    screen_size_px: [u32; 2],
) -> Option<[f32; 4]> {
    if !full_rect.is_positive() || !pixels_per_point.is_finite() || pixels_per_point <= 0.0 {
        return None;
    }
    let clamped = ViewportInPixels::from_points(&full_rect, pixels_per_point, screen_size_px);
    if clamped.width_px <= 0 || clamped.height_px <= 0 {
        return None;
    }
    let full_left = (full_rect.left() * pixels_per_point).round();
    let full_top = (full_rect.top() * pixels_per_point).round();
    let full_width = (full_rect.width() * pixels_per_point).round().max(1.0);
    let full_height = (full_rect.height() * pixels_per_point).round().max(1.0);

    let u0 = ((clamped.left_px as f32 - full_left) / full_width).clamp(0.0, 1.0);
    let u1 =
        (((clamped.left_px + clamped.width_px) as f32 - full_left) / full_width).clamp(0.0, 1.0);
    let v0 = ((clamped.top_px as f32 - full_top) / full_height).clamp(0.0, 1.0);
    let v1 =
        (((clamped.top_px + clamped.height_px) as f32 - full_top) / full_height).clamp(0.0, 1.0);
    Some([u0, v0, u1, v1])
}
