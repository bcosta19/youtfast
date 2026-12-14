use super::sidebar::sidebar_items;
use super::*;
use youtfast_core::model::{Listing, Video};
use youtfast_storage::settings::{SidebarEntry, default_sidebar, sanitize_sidebar};

mod shortcuts;
mod sidebar;
mod topbar;

fn screen(width: f32, height: f32) -> egui::Rect {
    egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, height))
}

fn views(state: &State) -> Vec<View> {
    sidebar_items(state)
        .into_iter()
        .map(|item| item.1)
        .collect()
}

fn top_bar_frame(
    ctx: &egui::Context,
    state: &mut State,
    events: Vec<egui::Event>,
    actions: &mut Vec<Action>,
) -> egui::FullOutput {
    top_bar_frame_at(ctx, state, events, actions, 1280.0)
}

fn top_bar_frame_at(
    ctx: &egui::Context,
    state: &mut State,
    events: Vec<egui::Event>,
    actions: &mut Vec<Action>,
    width: f32,
) -> egui::FullOutput {
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(width, 800.0),
            )),
            events,
            ..Default::default()
        },
        |ui| top_bar(ui, state, actions),
    );
    output.textures_delta.clear();
    output
}

fn pointer_click(
    ctx: &egui::Context,
    state: &mut State,
    pos: egui::Pos2,
    button: egui::PointerButton,
    actions: &mut Vec<Action>,
) {
    pointer_click_at(ctx, state, pos, button, actions, 1280.0);
}

fn pointer_click_at(
    ctx: &egui::Context,
    state: &mut State,
    pos: egui::Pos2,
    button: egui::PointerButton,
    actions: &mut Vec<Action>,
    width: f32,
) {
    for pressed in [true, false] {
        let _ = top_bar_frame_at(
            ctx,
            state,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            actions,
            width,
        );
    }
}

/// Draws one frame and reports the left edge of the sidebar's nav label:
/// `Some` only when the sidebar is open, `None` on the rail.
fn sidebar_label_x(
    ctx: &egui::Context,
    state: &mut State,
    frame: usize,
    events: Vec<egui::Event>,
    actions: &mut Vec<Action>,
) -> Option<f32> {
    sidebar_label_x_at_width(ctx, state, frame, 1512.0, events, actions)
}

fn sidebar_label_x_at_width(
    ctx: &egui::Context,
    state: &mut State,
    frame: usize,
    width: f32,
    events: Vec<egui::Event>,
    actions: &mut Vec<Action>,
) -> Option<f32> {
    let mut found = None;
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(width, 906.0),
            )),
            time: Some(frame as f64 / 10.0),
            events,
            ..Default::default()
        },
        |ui| show(ui, state, None, None, actions),
    );
    output.textures_delta.clear();
    for shape in &output.shapes {
        let egui::Shape::Text(text) = &shape.shape else {
            continue;
        };
        if text.galley.text() == "Subscriptions" && text.pos.x < 240.0 {
            found = Some(text.pos.x);
        }
    }
    found
}

/// The frame's events for pressing `b`.
fn toggle_press() -> Vec<egui::Event> {
    vec![
        egui::Event::ModifiersChanged(egui::Modifiers::NONE),
        egui::Event::Key {
            key: egui::Key::B,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}
