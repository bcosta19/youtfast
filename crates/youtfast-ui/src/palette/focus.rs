//! Opening and closing the command palette, and handing keyboard focus back
//! to the widget that held it before.

use youtfast_app::{PlayerMenu, State};

use super::{PaletteCacheHandle, cache_id, input_id};

pub(super) fn clear_queue_id() -> egui::Id {
    egui::Id::unique("palette-clear-queue")
}

fn moved_id() -> egui::Id {
    egui::Id::unique("command-palette-cursor-moved")
}

pub(super) fn was_open_id() -> egui::Id {
    egui::Id::unique("command-palette-was-open")
}

pub(super) fn focus_pending_id() -> egui::Id {
    egui::Id::unique("command-palette-focus-pending")
}

fn previous_focus_id() -> egui::Id {
    egui::Id::unique("command-palette-previous-focus")
}

pub(super) fn mark_cursor_moved(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(moved_id(), true));
}

pub(super) fn take_cursor_moved(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| {
        let moved = data.get_temp::<bool>(moved_id()).unwrap_or(false);
        data.insert_temp(moved_id(), false);
        moved
    })
}

/// Opens the command palette, closing other overlays and focusing the search input.
pub fn open(ctx: &egui::Context, state: &mut State) {
    state.palette_open = true;
    state.palette_query.clear();
    state.palette_cursor = 0;
    state.keys_open = false;
    state.notifications_popup_open = false;
    state.downloads_popup_open = false;
    state.player_menu = PlayerMenu::Closed;
    egui::Popup::close_all(ctx);
    let previous_focus = ctx.memory(|memory| memory.focused());
    ctx.data_mut(|data| {
        data.remove::<bool>(clear_queue_id());
        data.insert_temp(was_open_id(), true);
        data.insert_temp(focus_pending_id(), true);
        data.insert_temp(previous_focus_id(), previous_focus);
    });
    mark_cursor_moved(ctx);
    ctx.memory_mut(|memory| memory.request_focus(input_id()));
}

pub(super) fn close(ctx: &egui::Context, state: &mut State) -> Option<egui::Id> {
    state.palette_open = false;
    state.palette_query.clear();
    state.palette_cursor = 0;
    let previous_focus = ctx.data_mut(|data| {
        data.insert_temp(was_open_id(), false);
        data.insert_temp(focus_pending_id(), false);
        data.remove_temp::<Option<egui::Id>>(previous_focus_id())
            .flatten()
    });
    ctx.memory_mut(|memory| {
        if memory.has_focus(input_id()) {
            memory.surrender_focus(input_id());
        }
    });
    previous_focus
}

pub(super) fn cancel(ctx: &egui::Context, state: &mut State) {
    if let Some(id) = close(ctx, state) {
        ctx.data_mut(|data| data.insert_temp(previous_focus_id(), Some(id)));
    }
}

pub(crate) fn restore_focus(ctx: &egui::Context, state: &State) {
    if state.palette_open {
        return;
    }
    // egui still blocks the background layer while drawing the dismissal frame.
    // Restore focus only after those widgets have been registered.
    if let Some(id) = ctx
        .data_mut(|data| {
            // Account changes may dismiss the palette without calling close().
            // Drop private rows and pending actions on either dismissal path.
            data.remove::<PaletteCacheHandle>(cache_id());
            data.remove::<bool>(clear_queue_id());
            data.remove_temp::<Option<egui::Id>>(previous_focus_id())
        })
        .flatten()
        && ctx
            .read_response(id)
            .is_some_and(|response| response.enabled())
    {
        ctx.memory_mut(|memory| memory.request_focus(id));
    }
}

/// Toggles the command palette open or closed.
pub fn toggle(ctx: &egui::Context, state: &mut State) {
    if state.palette_open {
        cancel(ctx, state);
    } else {
        open(ctx, state);
    }
}
