//! Focus-aware shortcuts. Text fields and open menus own their keystrokes.
use super::*;

/// Points a single `ArrowUp` or `ArrowDown` press scrolls the page.
pub(super) const KEY_SCROLL_STEP: f32 = fastframe_scroll::WHEEL_STEP;

const DIGITS: [Key; 9] = [
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
    Key::Num7,
    Key::Num8,
    Key::Num9,
];

// Escape releases an egui editor before shortcut dispatch. Remember who
// owned the keystroke so it cannot also close playback or navigate away.
pub(super) fn remember_editor(ctx: &egui::Context) {
    let editing = ctx.text_edit_focused();
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique("editing-last-frame"), editing));
}

fn search_cursor(ctx: &egui::Context, query: &str, select: bool) {
    use egui::text::{CCursor, CCursorRange};
    let id = command_line_id();
    ctx.memory_mut(|m| {
        m.move_focus(egui::FocusDirection::None);
        m.request_focus(id);
    });
    let mut edit = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    let end = CCursor::new(query.chars().count());
    edit.cursor.set_char_range(Some(if select {
        CCursorRange::two(CCursor::default(), end)
    } else {
        CCursorRange::one(end)
    }));
    edit.store(ctx, id);
}

pub(super) fn focus_filter(ui: &egui::Ui, field: &egui::Response) {
    if ui
        .ctx()
        .data_mut(|d| d.remove_temp::<bool>(egui::Id::unique("focus-filter")))
        .unwrap_or(false)
    {
        field.request_focus();
        field.scroll_to_me(None);
    }
}

pub(super) fn handle(
    ctx: &egui::Context,
    state: &mut State,
    status: Option<&Status>,
    actions: &mut Vec<Action>,
) {
    if ctx.current_pass_index() == 0 {
        state.cursor_moved = false;
    }
    if let Some(first) =
        ctx.input_mut(|input| consume_once(input, egui::Modifiers::COMMAND, Key::K))
    {
        if first {
            palette::toggle(ctx, state);
        }
        return;
    }
    if state.palette_open {
        return;
    }
    if ctx.input(|i| i.pointer.button_clicked(egui::PointerButton::Extra1)) {
        actions.push(Action::Back);
    }
    if ctx.input(|i| i.pointer.button_clicked(egui::PointerButton::Extra2)) {
        actions.push(Action::Forward);
    }
    if state.notifications_popup_open || egui::Popup::is_any_open(ctx) {
        return;
    }
    if !state.keys_open && state.player_menu == youtfast_app::PlayerMenu::Closed {
        if ctx
            .data(|d| d.get_temp::<bool>(egui::Id::unique("editing-last-frame")))
            .unwrap_or(false)
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape))
        {
            state.suggestions.clear();
            state.suggestion_cursor = None;
            return;
        }
        if !state.fullscreen && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::L)) {
            search_cursor(ctx, &state.query, true);
            return;
        }
        if !state.fullscreen && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, Key::F)) {
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("focus-filter"), true));
            return;
        }
        if ctx.memory(|m| m.had_focus_last_frame(command_line_id()))
            && let Some(text) = state
                .suggestion_cursor
                .and_then(|n| state.suggestions.get(n))
            && ctx.input_mut(|i| {
                i.modifiers.is_none() && i.consume_key(egui::Modifiers::NONE, Key::Tab)
            })
        {
            state.query = text.clone();
            state.suggestions.clear();
            state.suggestion_cursor = None;
            search_cursor(ctx, &state.query, false);
            return;
        }
    }
    if ctx.text_edit_focused() {
        return;
    }
    if !state.keys_open && state.player_menu == youtfast_app::PlayerMenu::Closed {
        let handled = ctx.input_mut(|input| {
            let command = egui::Modifiers::COMMAND;
            if let Some(first) = consume_once(input, command | egui::Modifiers::SHIFT, Key::T) {
                if first {
                    actions.push(Action::ReopenVideoTab);
                }
                return true;
            }
            if let Some(first) = consume_once(input, command, Key::T) {
                if first {
                    actions.push(Action::NewVideoTab);
                }
                return true;
            }
            if input.modifiers.command {
                for (n, digit) in DIGITS.iter().enumerate() {
                    if let Some(first) = consume_once(input, command, *digit) {
                        if first && let Some(video) = state.video_tabs.videos().nth(n) {
                            actions.push(Action::SelectVideoTab(video.id.clone()));
                        }
                        return true;
                    }
                }
            }
            if let Some(first) = consume_once(input, egui::Modifiers::COMMAND, Key::W) {
                if first && let Some(id) = state.video_tabs.active() {
                    actions.push(Action::CloseVideoTab(id.to_owned()));
                }
                return true;
            }
            // Ctrl+Shift+Tab first: Ctrl+Tab's match ignores an extra Shift.
            let (first, previous) = if let Some(first) = consume_once(
                input,
                egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
                Key::Tab,
            ) {
                (first, true)
            } else if let Some(first) = consume_once(input, egui::Modifiers::CTRL, Key::Tab) {
                (first, false)
            } else {
                return false;
            };
            let videos: Vec<_> = state.video_tabs.videos().collect();
            if first && !videos.is_empty() {
                let current = videos
                    .iter()
                    .position(|v| Some(v.id.as_str()) == state.video_tabs.active());
                let index = current.map_or(0, |i| {
                    if previous {
                        (i + videos.len() - 1) % videos.len()
                    } else {
                        (i + 1) % videos.len()
                    }
                });
                actions.push(Action::SelectVideoTab(videos[index].id.clone()));
            }
            true
        });
        if handled {
            return;
        }
    }
    let focus = ctx.memory(|m| m.focused());
    let focused = focus.is_some();
    let player_focused = focus.is_some_and(|id| {
        ctx.data(|d| d.get_temp::<egui::Id>(egui::Id::unique("video-keyboard-focus"))) == Some(id)
            || ctx.data(|d| d.get_temp::<egui::Id>(egui::Id::unique("timeline-keyboard-focus")))
                == Some(id)
    });
    let controls_focused = focused && !player_focused;
    let search_shortcut = !state.fullscreen
        && !state.keys_open
        && state.player_menu == youtfast_app::PlayerMenu::Closed
        && ctx.input(|input| {
            input.key_pressed(Key::Slash)
                && !input.modifiers.ctrl
                && !input.modifiers.alt
                && !input.modifiers.command
        });
    if search_shortcut {
        ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, Key::Slash);
            input
                .events
                .retain(|e| !matches!(e,egui::Event::Text(text) if text=="/"));
        });
        search_cursor(ctx, &state.query, true);
        return;
    }
    if !focused && state.view != View::Watch && results::listing_keys(ctx, state, actions) {
        return;
    }
    if !state.keys_open && state.player_menu != youtfast_app::PlayerMenu::Closed {
        player::menu_keys(ctx, state);
        return;
    }
    let mut space = false;
    let page = ctx.content_rect().height() * 0.8;
    ctx.input_mut(|input| {
        if input.key_pressed(Key::Questionmark) || input.key_pressed(Key::F1) {
            state.keys_open = !state.keys_open;
            return;
        }
        if state.keys_open {
            if input.consume_key(egui::Modifiers::NONE, Key::Escape) {
                state.keys_open = false;
            }
            return;
        }
        let (back, forward) = if cfg!(target_os = "macos") {
            (
                (egui::Modifiers::COMMAND, Key::OpenBracket),
                (egui::Modifiers::COMMAND, Key::CloseBracket),
            )
        } else {
            (
                (egui::Modifiers::ALT, Key::ArrowLeft),
                (egui::Modifiers::ALT, Key::ArrowRight),
            )
        };
        if input.consume_key(back.0, back.1) {
            actions.push(Action::Back);
            return;
        }
        if input.consume_key(forward.0, forward.1) {
            actions.push(Action::Forward);
            return;
        }
        if let Some(first) = consume_once(input, egui::Modifiers::COMMAND, Key::R) {
            if first {
                actions.push(Action::Refresh);
            }
            return;
        }
        if state.is_selecting()
            && let Some(first) = consume_once(input, egui::Modifiers::COMMAND, Key::A)
        {
            if first {
                actions.push(Action::SelectAllVideos);
            }
            return;
        }
        let chapter_modifier = if cfg!(target_os = "macos") {
            input.modifiers.alt
        } else {
            input.modifiers.ctrl
        };
        if state.view == View::Watch && chapter_modifier && !controls_focused {
            if input.key_pressed(Key::ArrowLeft) {
                actions.push(Action::SeekChapter(false));
            }
            if input.key_pressed(Key::ArrowRight) {
                actions.push(Action::SeekChapter(true));
            }
            return;
        }
        if input.modifiers.ctrl
            || input.modifiers.alt
            || input.modifiers.command
            || input.modifiers.mac_cmd
        {
            return;
        }
        if !controls_focused && !state.fullscreen {
            let up = input.count_and_consume_key(egui::Modifiers::NONE, Key::PageUp);
            let down = input.count_and_consume_key(egui::Modifiers::NONE, Key::PageDown);
            state.page_scroll += page * (up as f32 - down as f32);
            if state.view != View::Watch
                && (input.key_pressed(Key::Home) || input.key_pressed(Key::End))
                && cursor_count(state) == 0
            {
                // Finite so the scroll animation can clamp to the content bounds.
                state.page_scroll = if input.key_pressed(Key::Home) {
                    1e7
                } else {
                    -1e7
                };
            }
        }
        if input.key_pressed(Key::B)
            && !(state.view == View::Watch && (state.settings.theater || state.fullscreen))
        {
            actions.push(Action::ToggleSidebar);
        }
        let playing = state.watching.is_some() && (!state.mini_closed || state.pip_open);
        if input.key_pressed(Key::I) && playing {
            actions.push(Action::ToggleMiniPlayer);
            return;
        }
        if !input.modifiers.shift && input.key_pressed(Key::P) && state.watching.is_some() {
            actions.push(Action::TogglePip);
            return;
        }
        // Unambiguous playback commands also work while browsing with the mini player.
        if playing || state.view == View::Watch {
            if input.key_pressed(Key::M) {
                actions.push(Action::ToggleMute);
            }
            if input.key_pressed(Key::C) {
                actions.push(Action::ToggleCaptions);
            }
            if !controls_focused {
                space = consume_once(input, egui::Modifiers::NONE, Key::Space) == Some(true);
            }
            if input.modifiers.shift && input.key_pressed(Key::N) {
                actions.push(Action::PlayNext);
            }
            if input.modifiers.shift && input.key_pressed(Key::P) {
                actions.push(Action::PlayPrevious);
            }
            if input.modifiers.shift && input.key_pressed(Key::A) {
                actions.push(Action::ToggleAudioOnly);
            }
        }
        if state.view != View::Watch {
            // The number keys follow the buttons as the sidebar shows them.
            let views = sidebar_views(state);
            if let Some(index) = DIGITS.iter().position(|key| input.key_pressed(*key))
                && let Some(view) = views.get(index)
            {
                actions.push(Action::Navigate(*view));
            }
            if !focused {
                let down = input.count_and_consume_key(egui::Modifiers::NONE, Key::ArrowDown);
                let up = input.count_and_consume_key(egui::Modifiers::NONE, Key::ArrowUp);
                if down > 0 || up > 0 {
                    state.page_scroll += (up as f32 - down as f32) * KEY_SCROLL_STEP;
                }
            }
            // The row count can cost a rebuild of the list, so only ask for it
            // when a key that moves or opens the cursor was pressed.
            let moves = [Key::J, Key::K, Key::G, Key::Enter]
                .into_iter()
                .any(|key| input.key_pressed(key));
            let count = if moves { cursor_count(state) } else { 0 };
            if count > 0 {
                if input.key_pressed(Key::J) {
                    state.cursor = (state.cursor + 1).min(count - 1);
                    state.cursor_active = true;
                    state.cursor_moved = true;
                }
                if input.key_pressed(Key::K) {
                    state.cursor = state.cursor.saturating_sub(1);
                    state.cursor_active = true;
                    state.cursor_moved = true;
                }
                if input.key_pressed(Key::G) {
                    state.cursor = if input.modifiers.shift { count - 1 } else { 0 };
                    state.cursor_active = true;
                    state.cursor_moved = true;
                }
                if !focused && input.key_pressed(Key::Enter) {
                    if state.is_selecting() {
                        if let Some(Action::Open(video)) = open_at(state, state.cursor) {
                            actions.push(Action::SelectVideo {
                                id: video.id,
                                index: state.cursor,
                                range: input.modifiers.shift,
                            });
                        }
                    } else if let Some(action) = open_at(state, state.cursor) {
                        actions.push(action);
                    }
                }
            }
            if state.view == View::Channel && !focused {
                let tabs = channel::tabs(state.channel_header.as_ref(), &state.channel_tab);
                if input.key_pressed(Key::H) {
                    actions.push(Action::SetChannelTab(channel::cycle_tab(
                        &tabs,
                        &state.channel_tab,
                        -1,
                    )));
                }
                if input.key_pressed(Key::L) {
                    actions.push(Action::SetChannelTab(channel::cycle_tab(
                        &tabs,
                        &state.channel_tab,
                        1,
                    )));
                }
            }
            if !input.modifiers.shift
                && input.key_pressed(Key::A)
                && state.library.accounts.len() > 1
            {
                let accounts = &state.library.accounts;
                let at = accounts
                    .iter()
                    .position(|a| Some(a.id) == state.library.active_account)
                    .map_or(0, |i| i + 1)
                    % accounts.len();
                actions.push(Action::SwitchAccount(accounts[at].id));
            }
            if input.consume_key(egui::Modifiers::NONE, Key::Escape) {
                actions.push(if state.is_selecting() {
                    Action::ExitSelectionMode
                } else if state.pip_open {
                    Action::ClosePip
                } else if playing && input.modifiers.shift {
                    Action::CloseMiniPlayer
                } else {
                    Action::Back
                });
            }
            return;
        }
        if !controls_focused {
            player::overlay_keys(state, status, input, actions);
        }
        if input.key_pressed(Key::Equals) && !input.modifiers.shift {
            actions.push(Action::SetSpeed(1.0));
        }
        if input.key_pressed(Key::K) {
            actions.push(Action::TogglePause);
        }
        for (index, key) in [
            Key::Num0,
            Key::Num1,
            Key::Num2,
            Key::Num3,
            Key::Num4,
            Key::Num5,
            Key::Num6,
            Key::Num7,
            Key::Num8,
            Key::Num9,
        ]
        .iter()
        .enumerate()
        {
            if input.key_pressed(*key) {
                actions.push(Action::SeekFraction(index as f64 / 10.0));
            }
        }
        if !controls_focused && input.consume_key(input.modifiers, Key::ArrowLeft) {
            actions.push(Action::SeekBy(-5.0));
        }
        if !controls_focused && input.consume_key(input.modifiers, Key::ArrowRight) {
            actions.push(Action::SeekBy(5.0));
        }
        if input.key_pressed(Key::J) {
            actions.push(Action::SeekBy(-10.0));
        }
        if input.key_pressed(Key::L) {
            actions.push(Action::SeekBy(10.0));
        }
        if !controls_focused && input.consume_key(input.modifiers, Key::Home) {
            actions.push(Action::SeekFraction(0.0));
        }
        if !controls_focused
            && input.consume_key(input.modifiers, Key::End)
            && let Some(s) = status
        {
            actions.push(Action::SeekTo {
                seconds: (s.duration - 0.1).max(0.0),
                exact: true,
            });
        }
        if !controls_focused && input.consume_key(input.modifiers, Key::ArrowUp) {
            actions.push(if state.watching_short() {
                Action::PlayPrevious
            } else {
                Action::SetVolume((status.map_or(100.0, |s| s.volume) + 5.0).min(100.0))
            });
        }
        if !controls_focused && input.consume_key(input.modifiers, Key::ArrowDown) {
            actions.push(if state.watching_short() {
                Action::PlayNext
            } else {
                Action::SetVolume((status.map_or(100.0, |s| s.volume) - 5.0).max(0.0))
            });
        }
        let speed = status.map_or(1.0, |s| s.speed);
        for event in &input.events {
            if let egui::Event::Text(text) = event {
                match text.as_str() {
                    "<" => actions.push(Action::SetSpeed(youtfast_app::player::step_speed(
                        speed, false,
                    ))),
                    ">" => actions.push(Action::SetSpeed(youtfast_app::player::step_speed(
                        speed, true,
                    ))),
                    "," => actions.push(Action::FrameStep(false)),
                    "." => actions.push(Action::FrameStep(true)),
                    _ => {}
                }
            }
        }
        if input.key_pressed(Key::F) {
            actions.push(Action::ToggleFullscreen);
        }
        if input.key_pressed(Key::T) && !state.fullscreen {
            actions.push(Action::ToggleTheater);
        }
        if input.consume_key(egui::Modifiers::NONE, Key::Escape) {
            actions.push(if state.autoplay.is_some() {
                Action::CancelAutoplay
            } else if state.fullscreen {
                Action::ExitFullscreen
            } else {
                Action::LeaveWatch
            });
        }
    });
    if space {
        player::space_pressed(ctx, state, status, actions);
    }
}

/// Consumes a shortcut that must act once: `Some(true)` on its first press,
/// `Some(false)` for the repeats of a held key (each would act again), and
/// `None` when it was not pressed.
fn consume_once(
    input: &mut egui::InputState,
    modifiers: egui::Modifiers,
    key: Key,
) -> Option<bool> {
    let first = input.events.iter().any(|event| {
        matches!(
            event,
            egui::Event::Key {
                key: pressed,
                pressed: true,
                repeat: false,
                modifiers: held,
                ..
            } if *pressed == key && held.matches_logically(modifiers)
        )
    });
    input.consume_key(modifiers, key).then_some(first)
}

#[cfg(test)]
mod tests;
