//! Keyboard navigation of the command palette: reserving its keys before the
//! background draws, and running the chosen item.

use egui::Key;
use youtfast_app::{Action, State};

use super::PaletteItem;
use super::focus::{cancel, close};

pub(super) fn execute_item(
    ctx: &egui::Context,
    state: &mut State,
    item: PaletteItem,
    actions: &mut Vec<Action>,
) {
    if let Some(query) = item.search_query {
        state.query = query;
    }
    actions.extend(item.actions);
    close(ctx, state);
}

#[derive(Default)]
pub(crate) struct Keys {
    pub(super) down: usize,
    pub(super) up: usize,
    pub(super) enter: bool,
    pub(super) search: bool,
}

fn take_enter(input: &mut egui::InputState) -> bool {
    let mut activate = false;
    input.events.retain(|event| {
        if let egui::Event::Key {
            key: Key::Enter,
            pressed: true,
            repeat,
            modifiers,
            ..
        } = event
        {
            activate |= !*repeat && modifiers.matches_logically(egui::Modifiers::NONE);
            false
        } else {
            true
        }
    });
    activate
}

/// Reserve palette command keys before any background widgets are drawn. Apply
/// them to the results only after the editor has processed the rest of the input.
pub(crate) fn take_keys(ctx: &egui::Context, state: &mut State) -> Keys {
    if !state.palette_open {
        return Keys::default();
    }
    let (escaped, tab, keys) = ctx.input_mut(|input| {
        let escaped = input.consume_key(egui::Modifiers::NONE, Key::Escape);
        let mut down = input.count_and_consume_key(egui::Modifiers::NONE, Key::ArrowDown);
        let mut up = input.count_and_consume_key(egui::Modifiers::NONE, Key::ArrowUp);
        let mut tab = false;
        // Shortcut matching treats Shift as optional. Tab and Shift+Tab are
        // distinct commands here, so inspect the modifiers on the event.
        input.events.retain(|event| {
            let egui::Event::Key {
                key: Key::Tab,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            tab = true;
            match *modifiers {
                egui::Modifiers::NONE => down += 1,
                egui::Modifiers::SHIFT => up += 1,
                _ => {}
            }
            false
        });
        let search = input.consume_key(egui::Modifiers::COMMAND, Key::Enter);
        let enter = take_enter(input);
        (
            escaped,
            tab,
            Keys {
                down,
                up,
                enter,
                search,
            },
        )
    });
    if tab || keys.down != 0 || keys.up != 0 {
        // Egui schedules focus traversal from raw input before widgets run.
        // Consuming the events alone does not cancel that pending traversal.
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    if escaped {
        cancel(ctx, state);
    }
    keys
}
