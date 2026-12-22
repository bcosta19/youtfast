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
        let id = egui::Id::unique("focused-control");
        ctx.memory_mut(|m| m.request_focus(id));
        if video_focus {
            ctx.data_mut(|d| d.insert_temp(egui::Id::unique("video-keyboard-focus"), id));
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
    // Esc leaves the watch page; Back would replay the video opened before.
    assert_eq!(
        press(&mut state, Key::Escape, egui::Modifiers::NONE),
        vec![Action::LeaveWatch]
    );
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
fn command_palette_shortcut_toggles_even_when_search_field_is_focused_and_blocks_background_keys() {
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
