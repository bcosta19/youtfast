use super::focus::{clear_queue_id, open};
use super::navigation::Keys;
use super::search::fuzzy_score_lowered;
use super::*;
use egui::{Key, Rect, pos2, vec2};
use youtfast_appearance::theme;
use youtfast_core::model::{SettingsGroup, Video};
use youtfast_i18n::{Locale, gettext as tr};

fn run_frame(ctx: &egui::Context, state: &mut State, events: Vec<egui::Event>) -> Vec<Action> {
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            events,
            ..Default::default()
        },
        |ui| super::super::frame(ui, state, None, None, &mut actions),
    );
    output.textures_delta.clear();
    actions
}

fn key_press(key: Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn cancelling_palette_restores_search_focus_and_typing() {
    for (dismiss, modifiers) in [
        (Key::Escape, egui::Modifiers::NONE),
        (Key::K, egui::Modifiers::COMMAND),
    ] {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = State::default();
        let search = super::super::command_line_id();
        ctx.memory_mut(|memory| memory.request_focus(search));
        run_frame(&ctx, &mut state, vec![]);
        run_frame(
            &ctx,
            &mut state,
            vec![
                key_press(Key::K, egui::Modifiers::COMMAND),
                egui::Event::Key {
                    key: Key::K,
                    physical_key: None,
                    pressed: false,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                },
            ],
        );
        assert!(state.palette_open);

        assert!(run_frame(&ctx, &mut state, vec![key_press(dismiss, modifiers)]).is_empty());
        assert!(!state.palette_open);
        assert!(ctx.memory(|memory| memory.has_focus(search)));
        run_frame(
            &ctx,
            &mut state,
            vec![egui::Event::Text("continued".into())],
        );
        assert_eq!(state.query, "continued");
    }
}

fn sample_state() -> State {
    let mut state = State {
        watching: Some(Video {
            title: "Rust Async Under the Hood".into(),
            channel: Some("Jon Gjengset".into()),
            ..Video::from_id("vid00000001".into())
        }),
        can_go_back: true,
        can_go_forward: true,
        ..State::default()
    };
    state.record_recent_search("egui layout");
    state.record_recent_search("libmpv shaders");
    state.library.record_watch(
        Video {
            title: "Why Branch Prediction Changed Everything".into(),
            channel: Some("Computerphile".into()),
            ..Video::from_id("hist0000001".into())
        },
        100,
    );
    state.library.record_watch(
        Video {
            title: "How Linux Memory Allocation Actually Works".into(),
            channel: Some("Fabio Akita".into()),
            ..Video::from_id("hist0000002".into())
        },
        200,
    );
    state
}

#[test]
fn candidates_include_views_actions_settings_recent_searches_and_history() {
    let mut state = sample_state();
    let status = Status {
        paused: true,
        muted: false,
        ..Status::default()
    };
    let items = candidate_items(&state, Some(&status));

    // Signed-out views: Liked videos is gated on sign-in, while Playlists
    // stays available for device-only playlists.
    assert!(
        items
            .iter()
            .any(|i| i.actions == [Action::Navigate(View::Home)])
    );
    assert!(
        items
            .iter()
            .any(|i| i.actions == [Action::Navigate(View::Subscriptions)])
    );
    assert!(
        items
            .iter()
            .any(|i| i.actions == [Action::Navigate(View::Playlists)])
    );
    assert!(
        !items
            .iter()
            .any(|i| i.actions == [Action::Navigate(View::Liked)])
    );

    // Signed-in views include Liked videos and Playlists.
    state.account = AccountState::SignedIn(1);
    let signed_in_items = candidate_items(&state, Some(&status));
    assert!(
        signed_in_items
            .iter()
            .any(|i| i.actions == [Action::Navigate(View::Liked)])
    );
    assert!(
        signed_in_items
            .iter()
            .any(|i| i.actions == [Action::Navigate(View::Playlists)])
    );

    // Page and player actions.
    for expected in [
        Action::Refresh,
        Action::ToggleSidebar,
        Action::Back,
        Action::Forward,
        Action::NewVideoTab,
        Action::ShowShortcuts,
        Action::Cast(youtfast_cast::Action::Open),
        Action::TogglePip,
        Action::CopyLinkAtCurrentTime,
        Action::TogglePause,
        Action::ToggleMute,
        Action::ToggleTheater,
        Action::ToggleMiniPlayer,
        Action::ToggleCaptions,
        Action::ToggleAudioOnly,
        Action::ToggleTranscript,
        Action::ToggleLoop,
        Action::PlayNext,
        Action::PlayPrevious,
    ] {
        assert!(
            items.iter().any(|i| i.actions == [expected.clone()]),
            "missing action {expected:?}"
        );
    }

    // Settings groups.
    for group in SettingsGroup::ALL {
        assert!(
            items.iter().any(|i| {
                i.actions
                    == [
                        Action::Navigate(View::Settings),
                        Action::SetSettingsGroup(group),
                    ]
            }),
            "missing settings group {group:?}"
        );
    }

    // Recent searches (most recent first).
    let searches: Vec<&str> = items
        .iter()
        .filter_map(|i| i.search_query.as_deref())
        .collect();
    assert_eq!(searches, ["libmpv shaders", "egui layout"]);

    // Recent history entries (most recent first).
    assert!(items.iter().any(|i| {
        i.label == "How Linux Memory Allocation Actually Works"
            && i.detail.as_deref() == Some("Fabio Akita")
            && matches!(i.actions.as_slice(), [Action::Open(v)] if v.id == "hist0000002")
    }));
}

#[test]
fn fullscreen_command_is_only_available_on_watch() {
    let mut state = sample_state();
    for (view, fullscreen, expected) in [
        (View::Home, false, None),
        (View::Watch, false, Some("Full screen")),
        (View::Watch, true, Some("Exit full screen")),
    ] {
        state.view = view;
        state.fullscreen = fullscreen;
        let items = candidate_items(&state, None);
        assert_eq!(
            items
                .iter()
                .find(|item| item.actions == [Action::ToggleFullscreen])
                .map(|item| item.label.as_str()),
            expected
        );
    }
}

#[test]
fn dismissing_the_palette_drops_private_channels_and_pending_clear() {
    use youtfast_core::model::{Channel, Listing};
    let ctx = egui::Context::default();
    let mut state = State {
        account: AccountState::SignedIn(1),
        account_subscriptions: Listing::Ready(vec![Channel {
            id: "UCtest".into(),
            name: "Private".into(),
            avatar: None,
        }]),
        ..Default::default()
    };
    open(&ctx, &mut state);
    let has_channel = |state: &State| {
        matching_items_cached(&ctx, state, None)
            .iter()
            .any(|item| item.label == "Private")
    };
    assert!(has_channel(&state));
    ctx.data_mut(|d| d.insert_temp(clear_queue_id(), true));
    state.palette_open = false;
    state.account = AccountState::SignedOut;
    restore_focus(&ctx, &state);
    assert!(
        ctx.data(|d| d.get_temp::<PaletteCacheHandle>(cache_id()).is_none()
            && d.get_temp::<bool>(clear_queue_id()).is_none())
    );
    assert!(!has_channel(&state));
}

#[test]
fn cached_commands_follow_library_and_tab_changes() {
    let ctx = egui::Context::default();
    let mut state = State::default();
    let _ = matching_items_cached(&ctx, &state, None);
    state.video_tabs.add(Video::from_id("abc".into()));
    let channel = youtfast_core::model::Channel {
        id: "UCtest".into(),
        name: "Channel".into(),
        avatar: None,
    };
    state.library.toggle_subscription(channel.clone());
    let id = state.library.create_playlist("Mix").unwrap();
    let items = matching_items_cached(&ctx, &state, None);
    for action in [
        Action::SelectVideoTab("abc".into()),
        Action::OpenChannel(channel),
        Action::OpenPlaylist {
            id,
            name: "Mix".into(),
        },
    ] {
        assert!(items.iter().any(|item| item.actions == [action.clone()]));
    }
}

#[test]
fn fuzzy_matcher_ranks_prefix_above_word_boundary_above_subsequence() {
    let prefix = fuzzy_score_lowered("thea", "theater mode").unwrap();
    let word_boundary = fuzzy_score_lowered("mode", "theater mode").unwrap();
    let substring = fuzzy_score_lowered("eate", "theater mode").unwrap();
    let subsequence = fuzzy_score_lowered("thmd", "theater mode").unwrap();

    assert!(prefix > word_boundary, "{prefix} vs {word_boundary}");
    assert!(word_boundary > substring, "{word_boundary} vs {substring}");
    assert!(substring > subsequence, "{substring} vs {subsequence}");
    assert!(fuzzy_score_lowered("xyz", "theater mode").is_none());
}

#[test]
fn matching_items_finds_history_by_channel_and_settings_by_group() {
    let mut state = sample_state();
    state.palette_query = "computerphile".into();
    let matched = matching_items(&state, None);
    assert!(!matched.is_empty());
    assert_eq!(matched[0].label, "Why Branch Prediction Changed Everything");

    state.palette_query = "theater".into();
    let matched = matching_items(&state, None);
    assert_eq!(matched[0].actions, [Action::ToggleTheater]);

    state.palette_query = "settings playback".into();
    let matched = matching_items(&state, None);
    assert_eq!(
        matched[0].actions,
        [
            Action::Navigate(View::Settings),
            Action::SetSettingsGroup(SettingsGroup::Playback),
        ]
    );
}

#[test]
fn category_headings_use_the_readable_secondary_colour() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = sample_state();
    open(&ctx, &mut state);
    let mut heading = None;
    for _ in 0..3 {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                ..Default::default()
            },
            |ui| super::super::frame(ui, &mut state, None, None, &mut Vec::new()),
        );
        heading = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "VIEW" => {
                Some(text.galley.job.sections[0].format.color)
            }
            _ => None,
        });
        output.textures_delta.clear();
    }
    assert_eq!(heading, Some(state.palette.secondary));
}

#[test]
fn keyboard_arrows_enter_and_escape_navigate_and_execute_in_modal() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = sample_state();
    open(&ctx, &mut state);
    assert!(state.palette_open);
    assert_eq!(state.palette_cursor, 0);

    // Use the real frame so command keys are reserved before the editor runs.
    let run_frame = |state: &mut State, events| run_frame(&ctx, state, events);

    // Initial render focuses the input.
    assert!(run_frame(&mut state, Vec::new()).is_empty());
    assert!(ctx.memory(|m| m.has_focus(input_id())));

    // ArrowDown moves the cursor to row 1 (Subscriptions), ArrowUp back to row 0 (Home).
    assert!(
        run_frame(
            &mut state,
            vec![egui::Event::Key {
                key: Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        )
        .is_empty()
    );
    assert_eq!(state.palette_cursor, 1);

    // Filter to "libmpv shaders" and press Enter.
    state.palette_query = "libmpv shaders".into();
    state.palette_cursor = 0;
    let actions = run_frame(
        &mut state,
        vec![egui::Event::Key {
            key: Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(!state.palette_open);
    assert_eq!(state.query, "libmpv shaders");
    assert_eq!(actions, [Action::Search("libmpv shaders".into())]);

    // Reopen and press Escape to close without actions.
    open(&ctx, &mut state);
    let actions = run_frame(
        &mut state,
        vec![egui::Event::Key {
            key: Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(!state.palette_open);
    assert!(actions.is_empty());
}

#[test]
fn paste_and_enter_runs_the_command_for_the_pasted_query() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = sample_state();
    open(&ctx, &mut state);
    run_frame(&ctx, &mut state, vec![]);
    let actions = run_frame(
        &ctx,
        &mut state,
        vec![
            egui::Event::Paste("History".into()),
            key_press(Key::Enter, egui::Modifiers::NONE),
        ],
    );
    assert_eq!(actions, [Action::Navigate(View::History)]);
    assert!(!state.palette_open);
}

#[test]
fn opening_with_text_and_enter_does_not_submit_the_background_search() {
    for (modifiers, expected_actions) in [
        (egui::Modifiers::NONE, vec![Action::Navigate(View::History)]),
        (egui::Modifiers::CTRL, vec![]),
    ] {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = State {
            query: "previous search".into(),
            ..State::default()
        };
        let search = super::super::command_line_id();
        ctx.memory_mut(|memory| memory.request_focus(search));
        run_frame(&ctx, &mut state, vec![]);
        let actions = run_frame(
            &ctx,
            &mut state,
            vec![
                key_press(Key::K, egui::Modifiers::COMMAND),
                egui::Event::Text("History".into()),
                key_press(Key::Enter, modifiers),
            ],
        );
        assert_eq!(actions, expected_actions);
        assert_eq!(state.palette_open, expected_actions.is_empty());
        assert!(!ctx.memory(|memory| memory.has_focus(search)));
        assert_eq!(state.query, "previous search");
    }
}

#[test]
fn clearing_the_queue_needs_a_fresh_confirmation() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = sample_state();
    state.queue.push(Video::from_id("queued".into()));
    open(&ctx, &mut state);
    run_frame(&ctx, &mut state, vec![]);
    let enter = key_press(Key::Enter, egui::Modifiers::NONE);
    assert!(
        run_frame(
            &ctx,
            &mut state,
            vec![egui::Event::Text("Clear queue".into()), enter.clone()]
        )
        .is_empty()
    );
    let mut held = enter.clone();
    if let egui::Event::Key { repeat, .. } = &mut held {
        *repeat = true;
    }
    assert!(run_frame(&ctx, &mut state, vec![held]).is_empty());
    let release = egui::Event::Key {
        key: Key::Enter,
        pressed: false,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
        physical_key: None,
    };
    assert_eq!(
        run_frame(&ctx, &mut state, vec![release, enter]),
        [Action::ClearQueue]
    );
}

#[test]
fn enter_with_no_matching_command_leaves_the_editor_focused() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = sample_state();
    open(&ctx, &mut state);
    run_frame(&ctx, &mut state, vec![]);
    let actions = run_frame(
        &ctx,
        &mut state,
        vec![
            egui::Event::Text("zzzz".into()),
            key_press(Key::Enter, egui::Modifiers::NONE),
        ],
    );
    assert!(actions.is_empty());
    assert!(state.palette_open);
    assert!(ctx.memory(|memory| memory.has_focus(input_id())));
    run_frame(&ctx, &mut state, vec![egui::Event::Text("z".into())]);
    assert_eq!(state.palette_query, "zzzzz");
    let actions = run_frame(
        &ctx,
        &mut state,
        vec![key_press(Key::Enter, egui::Modifiers::COMMAND)],
    );
    assert_eq!(actions, [Action::Search("zzzzz".into())]);
    assert!(!state.palette_open);
}

#[test]
fn tab_and_shift_tab_move_the_highlight_without_stealing_editor_focus() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = sample_state();
    open(&ctx, &mut state);
    run_frame(&ctx, &mut state, vec![egui::Event::Text("e".into())]);
    assert!(matching_items(&state, None).len() > 2);

    for (modifiers, expected_cursor) in [
        (egui::Modifiers::NONE, 1),
        (egui::Modifiers::SHIFT, 0),
        (egui::Modifiers::CTRL | egui::Modifiers::SHIFT, 0),
    ] {
        let actions = run_frame(&ctx, &mut state, vec![key_press(Key::Tab, modifiers)]);
        assert!(actions.is_empty());
        assert_eq!(state.palette_cursor, expected_cursor);
        assert!(ctx.memory(|memory| memory.has_focus(input_id())));
    }

    run_frame(&ctx, &mut state, vec![egui::Event::Text("x".into())]);
    assert_eq!(state.palette_query, "ex");
}

#[test]
fn command_palette_renders_localized_labels_and_empty_state_in_every_locale() {
    for &locale in Locale::ALL {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = sample_state();
        state.settings.language = locale;
        open(&ctx, &mut state);
        state.palette_query = "nonexistent_command_query_xyz".into();

        let mut texts = Vec::new();
        for _ in 0..2 {
            texts.clear();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                    ..Default::default()
                },
                |ui| show(ui.ctx(), &mut state, None, Keys::default(), &mut Vec::new()),
            );
            for shape in &output.shapes {
                if let egui::Shape::Text(text) = &shape.shape {
                    texts.push(text.galley.text().to_owned());
                }
            }
            output.textures_delta.clear();
        }
        let expected_empty = tr(locale, "No matching commands");
        assert!(
            texts.iter().any(|t| t == expected_empty.as_ref()),
            "missing localized empty state {expected_empty:?} for {locale:?}; got {texts:?}"
        );
    }
}

#[test]
fn recent_searches_deduplicate_case_insensitively_and_stay_bounded() {
    let mut state = State::default();
    for i in 0..(RECENT_SEARCHES_LIMIT + 5) {
        state.record_recent_search(&format!("query {i}"));
    }
    assert_eq!(state.recent_searches.len(), RECENT_SEARCHES_LIMIT);
    assert_eq!(
        state.recent_searches[0],
        format!("query {}", RECENT_SEARCHES_LIMIT + 4)
    );
    state.record_recent_search("  QUERY 10  ");
    assert_eq!(state.recent_searches.len(), RECENT_SEARCHES_LIMIT);
    assert_eq!(state.recent_searches[0], "QUERY 10");
    assert_eq!(
        state
            .recent_searches
            .iter()
            .filter(|q| q.eq_ignore_ascii_case("query 10"))
            .count(),
        1
    );
}

#[test]
fn mouse_click_on_palette_row_executes_command_and_closes_modal() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = sample_state();
    open(&ctx, &mut state);
    state.palette_query = "thea".into();

    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
    let mut row_pos = None;
    for _ in 0..2 {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show(ui.ctx(), &mut state, None, Keys::default(), &mut Vec::new()),
        );
        row_pos = output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Theater mode" => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        });
        output.textures_delta.clear();
    }
    let pos = row_pos.expect("Theater mode row rendered");
    let mut actions = Vec::new();
    for pressed in [true, false] {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| show(ui.ctx(), &mut state, None, Keys::default(), &mut actions),
        );
        output.textures_delta.clear();
    }
    assert!(!state.palette_open);
    assert_eq!(actions, [Action::ToggleTheater]);
}

#[test]
fn sync_devices_now_appears_only_when_device_sync_is_enabled() {
    let off = State::default();
    assert!(
        !candidate_items(&off, None)
            .into_iter()
            .any(|item| item.actions == [Action::SyncDevicesNow])
    );

    let mut on = State::default();
    on.settings.device_sync.enabled = true;
    let sync_item = candidate_items(&on, None)
        .into_iter()
        .find(|item| item.actions == [Action::SyncDevicesNow])
        .expect("Sync devices now palette item missing when enabled");
    assert_eq!(sync_item.label, "Sync devices now");
}
