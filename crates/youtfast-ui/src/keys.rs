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
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("editing-last-frame"), editing));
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
        .data_mut(|d| d.remove_temp::<bool>(egui::Id::new("focus-filter")))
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
            .data(|d| d.get_temp::<bool>(egui::Id::new("editing-last-frame")))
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
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("focus-filter"), true));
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
        ctx.data(|d| d.get_temp::<egui::Id>(egui::Id::new("video-keyboard-focus"))) == Some(id)
            || ctx.data(|d| d.get_temp::<egui::Id>(egui::Id::new("timeline-keyboard-focus")))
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
                Action::Back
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
mod tests {
    use super::*;
    use youtfast_core::model::Listing;

    #[test]
    fn mouse_history_buttons_do_not_navigate_under_the_palette() {
        for (button, expected) in [
            (egui::PointerButton::Extra1, Action::Back),
            (egui::PointerButton::Extra2, Action::Forward),
        ] {
            for palette_open in [false, true] {
                let ctx = egui::Context::default();
                let mut state = State {
                    palette_open,
                    ..State::default()
                };
                let mut actions = Vec::new();
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        events: [true, false]
                            .map(|pressed| egui::Event::PointerButton {
                                pos: egui::pos2(20.0, 20.0),
                                button,
                                pressed,
                                modifiers: egui::Modifiers::NONE,
                            })
                            .into(),
                        ..Default::default()
                    },
                    |ui| handle(ui.ctx(), &mut state, None, &mut actions),
                );
                output.textures_delta.clear();
                if palette_open {
                    assert!(actions.is_empty());
                } else {
                    assert_eq!(actions, std::slice::from_ref(&expected));
                }
            }
        }
    }

    #[test]
    fn held_tab_shortcuts_act_once_and_close_needs_a_tab() {
        // egui tells a repeat by the key still being down from an earlier frame.
        let press = |ctx: &egui::Context, state: &mut State, key, modifiers| {
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::ModifiersChanged(modifiers),
                        egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers,
                        },
                    ],
                    ..Default::default()
                },
                |ui| handle(ui.ctx(), state, None, &mut actions),
            );
            out.textures_delta.clear();
            actions
        };
        let mut state = State::default();
        let ctx = egui::Context::default();
        assert!(press(&ctx, &mut state, Key::W, egui::Modifiers::COMMAND).is_empty());
        for (key, modifiers) in [
            (Key::Tab, egui::Modifiers::CTRL),
            (Key::Tab, egui::Modifiers::CTRL | egui::Modifiers::SHIFT),
            (Key::W, egui::Modifiers::COMMAND),
        ] {
            let mut state = State::default();
            state
                .video_tabs
                .open(youtfast_core::model::Video::from_id("a".into()));
            state
                .video_tabs
                .add(youtfast_core::model::Video::from_id("b".into()));
            let ctx = egui::Context::default();
            assert_eq!(press(&ctx, &mut state, key, modifiers).len(), 1);
            assert!(
                press(&ctx, &mut state, key, modifiers).is_empty(),
                "{key:?} repeats must not act"
            );
        }
    }

    #[test]
    fn video_tab_shortcuts_cycle_and_close_without_player_actions() {
        for (key, modifiers, expected) in [
            (Key::T, egui::Modifiers::COMMAND, Action::NewVideoTab),
            (
                Key::T,
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                Action::ReopenVideoTab,
            ),
            (
                Key::Num2,
                egui::Modifiers::COMMAND,
                Action::SelectVideoTab("b".into()),
            ),
            (
                Key::Tab,
                egui::Modifiers::CTRL,
                Action::SelectVideoTab("b".into()),
            ),
            (
                Key::Tab,
                egui::Modifiers::CTRL | egui::Modifiers::SHIFT,
                Action::SelectVideoTab("c".into()),
            ),
            (
                Key::W,
                egui::Modifiers::COMMAND,
                Action::CloseVideoTab("a".into()),
            ),
        ] {
            let ctx = egui::Context::default();
            let mut state = State::default();
            state
                .video_tabs
                .open(youtfast_core::model::Video::from_id("a".into()));
            state
                .video_tabs
                .add(youtfast_core::model::Video::from_id("b".into()));
            state
                .video_tabs
                .add(youtfast_core::model::Video::from_id("c".into()));
            let mut actions = Vec::new();
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::ModifiersChanged(modifiers),
                        egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers,
                        },
                    ],
                    ..Default::default()
                },
                |ui| handle(ui.ctx(), &mut state, None, &mut actions),
            );
            out.textures_delta.clear();
            assert_eq!(actions, vec![expected]);
        }
    }

    #[test]
    fn focused_volume_slider_owns_arrows_and_focused_video_space_pauses_once() {
        for video_focus in [false, true] {
            let ctx = egui::Context::default();
            let id = egui::Id::new("focused-control");
            ctx.memory_mut(|m| m.request_focus(id));
            if video_focus {
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("video-keyboard-focus"), id));
            }
            let mut state = State {
                view: View::Watch,
                watching: Some(youtfast_core::model::Video::from_id("aaaaaaaaaaa".into())),
                ..State::default()
            };
            let mut actions = Vec::new();
            let key = if video_focus {
                Key::Space
            } else {
                Key::ArrowRight
            };
            let mut out = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ui| {
                    handle(ui.ctx(), &mut state, Some(&Status::default()), &mut actions);
                    let response = ui.interact(ui.max_rect(), id, Sense::click());
                    if response.clicked() {
                        actions.push(Action::TogglePause);
                    }
                },
            );
            out.textures_delta.clear();
            assert_eq!(
                actions,
                if video_focus {
                    vec![Action::TogglePause]
                } else {
                    Vec::new()
                }
            );
        }
    }
    #[test]
    fn search_shortcut_focuses_without_inserting_a_slash_or_locking_the_context() {
        let ctx = egui::Context::default();
        let mut state = State::default();
        let mut actions = Vec::new();
        let mut out = ctx.run_ui(
            egui::RawInput {
                events: vec![
                    egui::Event::Key {
                        key: Key::Slash,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                    egui::Event::Text("/".into()),
                ],
                ..Default::default()
            },
            |ui| {
                handle(ui.ctx(), &mut state, None, &mut actions);
                ui.add(egui::TextEdit::singleline(&mut state.query).id(command_line_id()));
            },
        );
        out.textures_delta.clear();
        assert!(state.query.is_empty());
        assert!(ctx.memory(|m| m.has_focus(command_line_id())));
        assert!(actions.is_empty());
    }
    #[test]
    fn escape_in_filter_only_releases_the_editor() {
        let ctx = egui::Context::default();
        let mut state = State::default();
        let mut actions = Vec::new();
        let mut query = String::from("local");
        for escape in [false, true] {
            let events = if escape {
                vec![egui::Event::Key {
                    key: Key::Escape,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }]
            } else {
                vec![]
            };
            ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    handle(ui.ctx(), &mut state, None, &mut actions);
                    let field = ui.text_edit_singleline(&mut query);
                    if !escape {
                        field.request_focus();
                    }
                    remember_editor(ui.ctx());
                },
            )
            .textures_delta
            .clear();
            assert_eq!(ctx.text_edit_focused(), !escape);
        }
        assert_eq!(query, "local");
        assert!(actions.is_empty());
    }

    #[test]
    fn paging_and_browsing_leave_playback_alone() {
        let mut state = State {
            view: View::Watch,
            watching: Some(youtfast_core::model::Video::from_id("abcdefghijk".into())),
            ..Default::default()
        };
        assert!(press(&mut state, Key::PageDown, egui::Modifiers::NONE).is_empty());
        assert!(state.page_scroll < 0.);
        state.view = View::Settings;
        assert_eq!(
            press(&mut state, Key::Escape, egui::Modifiers::NONE),
            vec![Action::Back]
        );
        assert_eq!(
            press(&mut state, Key::Escape, egui::Modifiers::SHIFT),
            vec![Action::CloseMiniPlayer]
        );
        assert!(press(&mut state, Key::Home, egui::Modifiers::NONE).is_empty());
        assert!(state.page_scroll > 0.);
    }

    fn press(state: &mut State, key: Key, modifiers: egui::Modifiers) -> Vec<Action> {
        let ctx = egui::Context::default();
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers,
                    },
                ],
                ..Default::default()
            },
            |ui| handle(ui.ctx(), state, Some(&Status::default()), &mut actions),
        );
        output.textures_delta.clear();
        actions
    }
    #[test]
    fn chapter_modifiers_do_not_also_seek_five_seconds() {
        let mut state = State {
            view: View::Watch,
            ..State::default()
        };
        let modifiers = if cfg!(target_os = "macos") {
            egui::Modifiers::ALT
        } else {
            egui::Modifiers::CTRL
        };
        assert_eq!(
            press(&mut state, Key::ArrowRight, modifiers),
            vec![Action::SeekChapter(true)]
        );
        assert!(press(&mut state, Key::C, egui::Modifiers::CTRL).is_empty());
    }
    #[test]
    fn refresh_needs_ctrl_or_cmd() {
        let mut state = State::default();
        assert_eq!(
            press(&mut state, Key::R, egui::Modifiers::COMMAND),
            vec![Action::Refresh]
        );
        assert!(press(&mut state, Key::R, egui::Modifiers::NONE).is_empty());
    }
    #[test]
    fn mini_player_controls_do_not_steal_the_lists_k_binding() {
        let mut state = State {
            watching: Some(youtfast_core::model::Video::from_id("aaaaaaaaaaa".into())),
            ..State::default()
        };
        assert_eq!(
            press(&mut state, Key::Space, egui::Modifiers::NONE),
            vec![Action::TogglePause]
        );
        assert_eq!(
            press(&mut state, Key::I, egui::Modifiers::NONE),
            vec![Action::ToggleMiniPlayer]
        );
        assert_eq!(
            press(&mut state, Key::P, egui::Modifiers::NONE),
            vec![Action::TogglePip]
        );
        assert!(press(&mut state, Key::K, egui::Modifiers::NONE).is_empty());
    }

    #[test]
    fn browsing_escape_closes_the_detached_player_before_the_mini_player() {
        for mini_closed in [false, true] {
            let mut state = State {
                watching: Some(youtfast_core::model::Video::from_id("aaaaaaaaaaa".into())),
                pip_open: true,
                mini_closed,
                ..State::default()
            };
            assert_eq!(
                press(&mut state, Key::Escape, egui::Modifiers::NONE),
                vec![Action::ClosePip]
            );
            assert_eq!(state.mini_closed, mini_closed);
        }
    }

    #[test]
    fn shift_a_toggles_audio_only_while_playing() {
        let mut state = State {
            watching: Some(youtfast_core::model::Video::from_id("aaaaaaaaaaa".into())),
            ..State::default()
        };
        assert_eq!(
            press(&mut state, Key::A, egui::Modifiers::SHIFT),
            vec![Action::ToggleAudioOnly]
        );
    }
    #[test]
    fn shift_a_does_not_also_switch_accounts_while_browsing() {
        let mut state = State {
            watching: Some(youtfast_core::model::Video::from_id("aaaaaaaaaaa".into())),
            ..State::default()
        };
        for id in [1, 2] {
            state
                .library
                .accounts
                .push(youtfast_storage::library::Account {
                    id,
                    name: format!("account {id}"),
                    source: youtfast_core::model::AccountSource::Browser("chromium".to_owned()),
                });
        }
        state.library.active_account = Some(1);
        assert_eq!(
            press(&mut state, Key::A, egui::Modifiers::SHIFT),
            vec![Action::ToggleAudioOnly]
        );
    }
    #[test]
    fn arrow_up_and_down_request_vertical_page_scroll_while_j_and_k_move_the_cursor() {
        let videos = vec![
            youtfast_core::model::Video::from_id("aaaaaaaaaaa".into()),
            youtfast_core::model::Video::from_id("bbbbbbbbbbb".into()),
        ];
        let mut state = State {
            for_you: Listing::Ready(videos),
            ..State::default()
        };
        assert!(press(&mut state, Key::ArrowDown, egui::Modifiers::NONE).is_empty());
        assert_eq!(state.cursor, 0);
        assert!(!state.cursor_active);
        assert!(!state.is_cursor(0));
        assert!(!state.cursor_moved);
        assert_eq!(state.page_scroll, -KEY_SCROLL_STEP);

        state.page_scroll = 0.0;
        assert!(press(&mut state, Key::ArrowUp, egui::Modifiers::NONE).is_empty());
        assert_eq!(state.cursor, 0);
        assert!(!state.cursor_active);
        assert!(!state.cursor_moved);
        assert_eq!(state.page_scroll, KEY_SCROLL_STEP);

        state.page_scroll = 0.0;
        assert!(press(&mut state, Key::J, egui::Modifiers::NONE).is_empty());
        assert_eq!(state.cursor, 1);
        assert!(state.cursor_active);
        assert!(state.is_cursor(1));
        assert!(state.cursor_moved);
        assert_eq!(state.page_scroll, 0.0);

        assert!(press(&mut state, Key::K, egui::Modifiers::NONE).is_empty());
        assert_eq!(state.cursor, 0);
        assert!(state.cursor_active);
        assert!(state.is_cursor(0));
        assert!(state.cursor_moved);
        assert_eq!(state.page_scroll, 0.0);
    }

    #[test]
    fn number_keys_follow_the_buttons_the_sidebar_shows() {
        use youtfast_storage::settings::{SidebarButton, SidebarEntry};
        let mut state = State::default();
        // Default order, signed out: Liked is not drawn, so 5 is Playlists
        // and 6 is Notifications.
        assert_eq!(
            press(&mut state, Key::Num5, egui::Modifiers::NONE),
            vec![Action::Navigate(View::Playlists)]
        );
        assert_eq!(
            press(&mut state, Key::Num6, egui::Modifiers::NONE),
            vec![Action::Navigate(View::Notifications)]
        );
        assert_eq!(
            press(&mut state, Key::Num8, egui::Modifiers::NONE),
            vec![Action::Navigate(View::Settings)]
        );
        assert!(press(&mut state, Key::Num9, egui::Modifiers::NONE).is_empty());
        // Hide Home and move Settings first.
        state.settings.sidebar = youtfast_storage::settings::sanitize_sidebar(vec![
            SidebarEntry {
                button: SidebarButton::Settings,
                visible: true,
            },
            SidebarEntry {
                button: SidebarButton::Home,
                visible: false,
            },
        ]);
        assert_eq!(
            press(&mut state, Key::Num1, egui::Modifiers::NONE),
            vec![Action::Navigate(View::Settings)]
        );
        assert_eq!(
            press(&mut state, Key::Num2, egui::Modifiers::NONE),
            vec![Action::Navigate(View::Subscriptions)]
        );
        // Signed in, Liked counts again.
        state.account = youtfast_app::AccountState::SignedIn(1);
        assert_eq!(
            press(&mut state, Key::Num5, egui::Modifiers::NONE),
            vec![Action::Navigate(View::Liked)]
        );
    }

    #[test]
    fn speed_shortcuts_emit_set_speed() {
        let ctx = egui::Context::default();
        let mut state = State {
            view: View::Watch,
            watching: Some(youtfast_core::model::Video::from_id("aaaaaaaaaaa".into())),
            ..State::default()
        };
        let status = Status {
            speed: 1.25,
            ..Status::default()
        };
        for (ch, expected) in [("<", 1.0), (">", 1.5)] {
            let mut actions = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Text(ch.to_owned())],
                    ..Default::default()
                },
                |ui| handle(ui.ctx(), &mut state, Some(&status), &mut actions),
            );
            output.textures_delta.clear();
            assert_eq!(actions, [Action::SetSpeed(expected)]);
        }
    }

    #[test]
    fn command_palette_shortcut_toggles_even_when_search_field_is_focused_and_blocks_background_keys()
     {
        let ctx = egui::Context::default();
        let mut state = State {
            view: View::Watch,
            watching: Some(youtfast_core::model::Video::from_id("aaaaaaaaaaa".into())),
            keys_open: true,
            notifications_popup_open: true,
            player_menu: youtfast_app::PlayerMenu::Main,
            ..State::default()
        };
        ctx.memory_mut(|m| m.request_focus(command_line_id()));

        let run_key = |ctx: &egui::Context, state: &mut State, key: Key, modifiers| {
            let mut actions = Vec::new();
            for pressed in [true, false] {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        events: vec![
                            egui::Event::ModifiersChanged(modifiers),
                            egui::Event::Key {
                                key,
                                physical_key: None,
                                pressed,
                                repeat: false,
                                modifiers,
                            },
                        ],
                        ..Default::default()
                    },
                    |ui| {
                        handle(ui.ctx(), state, Some(&Status::default()), &mut actions);
                        ui.add(egui::TextEdit::singleline(&mut state.query).id(command_line_id()));
                        if state.palette_open {
                            ui.add(
                                egui::TextEdit::singleline(&mut state.palette_query)
                                    .id(palette::input_id()),
                            );
                        }
                    },
                );
                output.textures_delta.clear();
            }
            actions
        };

        // Ctrl/Cmd+K opens the command palette even while the top search bar is focused,
        // closes other overlays, and focuses the palette input.
        assert!(run_key(&ctx, &mut state, Key::K, egui::Modifiers::COMMAND).is_empty());
        assert!(state.palette_open);
        assert!(!state.keys_open);
        assert!(!state.notifications_popup_open);
        assert_eq!(state.player_menu, youtfast_app::PlayerMenu::Closed);
        assert!(ctx.memory(|m| m.has_focus(palette::input_id())));

        // While open, background player keys (like Space or F) must not fire player actions.
        assert!(run_key(&ctx, &mut state, Key::F, egui::Modifiers::NONE).is_empty());
        assert!(run_key(&ctx, &mut state, Key::Space, egui::Modifiers::NONE).is_empty());

        // Pressing Ctrl/Cmd+K again closes the palette.
        assert!(run_key(&ctx, &mut state, Key::K, egui::Modifiers::COMMAND).is_empty());
        assert!(!state.palette_open);
    }

    #[test]
    fn selection_mode_handles_ctrl_a_escape_and_disables_enter_open() {
        let mut state = State {
            view: View::Results,
            results: Listing::Ready(vec![
                youtfast_core::model::Video::from_id("aaa00000001".into()),
                youtfast_core::model::Video::from_id("bbb00000002".into()),
            ]),
            pip_open: true,
            ..State::default()
        };
        // Outside selection mode, Ctrl+A does nothing.
        assert!(press(&mut state, Key::A, egui::Modifiers::COMMAND).is_empty());

        // Inside selection mode, Ctrl/Cmd+A selects all loaded rows.
        state.selection.enter(View::Results);
        assert_eq!(
            press(&mut state, Key::A, egui::Modifiers::COMMAND),
            vec![Action::SelectAllVideos]
        );

        // Escape exits selection mode before closing PiP or navigating back.
        assert_eq!(
            press(&mut state, Key::Escape, egui::Modifiers::NONE),
            vec![Action::ExitSelectionMode]
        );

        // Enter selects the cursor row rather than opening the video.
        state.cursor = 1;
        state.cursor_active = true;
        assert_eq!(
            press(&mut state, Key::Enter, egui::Modifiers::NONE),
            vec![Action::SelectVideo {
                id: "bbb00000002".into(),
                index: 1,
                range: false,
            }]
        );
    }
}
