use super::*;
use youtfast_core::model::Video;
use youtfast_mpv::Subtitle;

mod rendering;

#[test]
fn floating_dock_keeps_transport_buttons_inside_the_player() {
    use youtfast_appearance::theme::{self, InterfaceStyle};

    let mut state = State {
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        queue: vec![Video::from_id("bbbbbbbbbbb".into())],
        ..Default::default()
    };
    let status = Status {
        paused: true,
        subtitles: vec![Subtitle {
            id: 1,
            lang: "en".into(),
            title: "English".into(),
            selected: true,
        }],
        ..Default::default()
    };
    for (width, side_padding, count, preferred_style) in [
        (285.0, 12.0, 6, InterfaceStyle::Cupertino),
        (420.0, 12.0, 11, InterfaceStyle::Cupertino),
        (460.0, 22.0, 11, InterfaceStyle::Classic),
    ] {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        theme::apply_style(&ctx, &theme::Palette::dark(), InterfaceStyle::Cupertino);
        state.settings.interface_style = preferred_style;
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 240.0));
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(rect),
                ..Default::default()
            },
            |ui| {
                player(
                    ui,
                    rect,
                    &mut state,
                    Some(&status),
                    None,
                    Mode::Page,
                    &mut Vec::new(),
                );
            },
        );
        output.textures_delta.clear();
        let ids = ctx
            .data(|data| data.get_temp::<Vec<egui::Id>>(egui::Id::unique("player-control-focus")))
            .expect("paused player registered controls");
        let mut buttons: Vec<_> = ids
            .into_iter()
            .filter_map(|id| ctx.read_response(id))
            .map(|response| response.rect)
            .filter(|rect| rect.size() == vec2(32.0, 32.0))
            .collect();
        buttons.sort_by(|a, b| a.left().total_cmp(&b.left()));
        assert_eq!(buttons.len(), count, "player width {width}: {buttons:?}");
        assert_eq!(buttons[0].left(), side_padding, "player width {width}");
        assert_eq!(
            buttons[count - 1].right(),
            width - side_padding,
            "player width {width}: {buttons:?}"
        );
        assert!(
            buttons
                .windows(2)
                .all(|pair| pair[0].right() <= pair[1].left()),
            "overlapping buttons at player width {width}: {buttons:?}"
        );
    }
}

#[test]
fn a_real_volume_slider_keeps_keyboard_focus_after_controls_timeout() {
    fn draw(
        ctx: &egui::Context,
        state: &mut State,
        status: &Status,
        events: Vec<egui::Event>,
    ) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 400.0))),
                events,
                ..Default::default()
            },
            |ui| {
                player(
                    ui,
                    ui.max_rect(),
                    state,
                    Some(status),
                    None,
                    Mode::Page,
                    &mut actions,
                );
            },
        );
        output.textures_delta.clear();
        actions
    }
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        queue: vec![Video::from_id("bbbbbbbbbbb".into())],
        ..Default::default()
    };
    let mut status = Status {
        paused: true,
        speed: 1.0,
        volume: 65.0,
        ..Default::default()
    };
    draw(&ctx, &mut state, &status, Vec::new());
    let controls = ctx
        .data(|data| data.get_temp::<Vec<egui::Id>>(egui::Id::unique("player-control-focus")))
        .unwrap();
    let slider = controls
        .into_iter()
        .find(|id| {
            ctx.read_response(*id).is_some_and(|response| {
                response.sense.senses_drag() && (response.rect.width() - 80.0).abs() < 1.0
            })
        })
        .expect("a real volume Slider was drawn");
    ctx.memory_mut(|memory| memory.request_focus(slider));
    draw(&ctx, &mut state, &status, Vec::new());
    status.paused = false;
    state.controls_until = Some(Instant::now() - CONTROLS_FOR - Duration::from_secs(1));
    for _ in 0..2 {
        draw(&ctx, &mut state, &status, Vec::new());
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(slider));
    }
    let actions = draw(
        &ctx,
        &mut state,
        &status,
        vec![egui::Event::Key {
            key: egui::Key::ArrowRight,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::SetVolume(value) if *value > 65.0)),
        "focused Slider stopped receiving arrows: {actions:?}"
    );
    let outside = egui::Id::unique("an-unrelated-field");
    ctx.memory_mut(|memory| memory.request_focus(outside));
    assert!(
        !controls_have_focus(&ctx),
        "focus from another area must not keep player controls visible"
    );
}

#[test]
fn a_long_press_restores_the_original_speed_without_pausing_on_release() {
    check_hold(false);
    check_hold(true);
}

fn check_hold(keyboard: bool) {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        view: youtfast_core::model::View::Watch,
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        ..State::default()
    };
    let status = Status {
        speed: 1.25,
        duration: 100.0,
        ..Status::default()
    };
    let pointer = pos2(240.0, 120.0);
    let button = |pressed| {
        if keyboard {
            egui::Event::Key {
                key: egui::Key::Space,
                physical_key: None,
                repeat: false,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }
        } else {
            egui::Event::PointerButton {
                pos: pointer,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }
        }
    };
    let mut actions = Vec::new();
    for (time, events) in [
        (0.0, vec![]),
        (0.1, vec![egui::Event::PointerMoved(pointer), button(true)]),
        (0.6, vec![]),
        (0.7, vec![button(false)]),
    ] {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            if keyboard && ui.input(|i| i.key_pressed(egui::Key::Space)) {
                space_pressed(ui.ctx(), &state, Some(&status), &mut actions);
            }
            player(
                ui,
                ui.max_rect(),
                &mut state,
                Some(&status),
                None,
                Mode::Page,
                &mut actions,
            );
            release_speed_hold(ui.ctx(), &state, &mut actions);
        });
        output.textures_delta.clear();
    }
    assert_eq!(
        actions,
        [
            Action::SetTemporarySpeed(2.0),
            Action::SetTemporarySpeed(1.25)
        ]
    );
}

#[test]
fn single_and_double_clicks_have_distinct_playback_effects() {
    for double in [false, true] {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            view: youtfast_core::model::View::Watch,
            watching: Some(Video::from_id("aaaaaaaaaaa".into())),
            ..State::default()
        };
        let status = Status {
            speed: 1.0,
            ..Status::default()
        };
        let pointer = pos2(240.0, 120.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: pointer,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let mut actions = Vec::new();
        let mut frames = vec![
            (0.0, vec![]),
            (0.1, vec![egui::Event::PointerMoved(pointer), button(true)]),
            (0.12, vec![button(false)]),
        ];
        if double {
            frames.extend([(0.2, vec![button(true)]), (0.22, vec![button(false)])]);
        }
        frames.push((0.6, vec![]));
        for (time, events) in frames {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0))),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    player(
                        ui,
                        ui.max_rect(),
                        &mut state,
                        Some(&status),
                        None,
                        Mode::Page,
                        &mut actions,
                    );
                    release_speed_hold(ui.ctx(), &state, &mut actions);
                },
            );
            output.textures_delta.clear();
        }
        assert_eq!(
            actions,
            if double {
                vec![Action::ToggleFullscreen]
            } else {
                vec![Action::TogglePause]
            }
        );
    }
}

#[test]
fn clicking_speed_badge_while_another_menu_is_open_switches_to_speed_menu() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        view: youtfast_core::model::View::Watch,
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        player_menu: PlayerMenu::Main,
        ..State::default()
    };
    let status = Status {
        speed: 1.5,
        duration: 120.0,
        ..Status::default()
    };
    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 540.0));
    let mut actions = Vec::new();
    let mut draw = |state: &mut State, events| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                player(
                    ui,
                    ui.max_rect(),
                    state,
                    Some(&status),
                    None,
                    Mode::Page,
                    &mut actions,
                );
            },
        );
        output.textures_delta.clear();
        output
    };
    let output = draw(&mut state, vec![]);
    let badge = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "1.5×" => {
                Some(Rect::from_min_size(text.pos, text.galley.size()).center())
            }
            _ => None,
        })
        .expect("speed badge rendered");
    for pressed in [true, false] {
        draw(
            &mut state,
            vec![
                egui::Event::PointerMoved(badge),
                egui::Event::PointerButton {
                    pos: badge,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert_eq!(state.player_menu, PlayerMenu::Speed);
    let outside = pos2(40.0, 40.0);
    for pressed in [true, false] {
        draw(
            &mut state,
            vec![
                egui::Event::PointerMoved(outside),
                egui::Event::PointerButton {
                    pos: outside,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    assert_eq!(state.player_menu, PlayerMenu::Closed);
}

#[test]
fn keyboard_focus_reveals_playing_video_controls() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        view: youtfast_core::model::View::Watch,
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        ..State::default()
    };
    let status = Status {
        paused: false,
        speed: 1.0,
        ..Status::default()
    };
    for event in [
        None,
        Some(egui::Event::Key {
            key: egui::Key::Tab,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }),
        None,
    ] {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0))),
                events: event.into_iter().collect(),
                ..Default::default()
            },
            |ui| {
                player(
                    ui,
                    ui.max_rect(),
                    &mut state,
                    Some(&status),
                    None,
                    Mode::Page,
                    &mut Vec::new(),
                )
            },
        );
        output.textures_delta.clear();
    }
    let video = ctx
        .data(|data| data.get_temp::<egui::Id>(egui::Id::unique("video-keyboard-focus")))
        .unwrap();
    assert_eq!(ctx.memory(|memory| memory.focused()), Some(video));
    assert!(
        ctx.data(|data| data.get_temp::<Vec<egui::Id>>(egui::Id::unique("player-control-focus")))
            .is_some_and(|controls| !controls.is_empty())
    );
}

#[test]
fn leaving_the_watch_page_releases_a_speed_hold_even_with_mouse_down() {
    let ctx = egui::Context::default();
    let mut state = State {
        view: youtfast_core::model::View::Home,
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        ..State::default()
    };
    ctx.data_mut(|data| {
        data.insert_temp(
            hold_id(),
            SpeedHold {
                keyboard: false,
                video: "aaaaaaaaaaa".into(),
                started: 0.0,
                original: 0.75,
                active: true,
            },
        )
    });
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            events: vec![egui::Event::PointerButton {
                pos: pos2(100.0, 100.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
            ..Default::default()
        },
        |ui| release_speed_hold(ui.ctx(), &state, &mut actions),
    );
    output.textures_delta.clear();
    assert_eq!(actions, [Action::SetTemporarySpeed(0.75)]);
    state.view = youtfast_core::model::View::Watch;
    release_speed_hold(&ctx, &state, &mut actions);
    assert_eq!(actions.len(), 1);
}

#[test]
fn inline_player_shows_return_to_app_placeholder_while_pip_is_open() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        view: youtfast_core::model::View::Watch,
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        pip_open: true,
        ..State::default()
    };
    let mut actions = Vec::new();
    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0));
    let mut draw = |events: Vec<egui::Event>| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                player(
                    ui,
                    screen,
                    &mut state,
                    Some(&Status::default()),
                    None,
                    Mode::Page,
                    &mut actions,
                );
            },
        );
        output.textures_delta.clear();
    };
    draw(vec![]);
    let button_pos = screen.center() + vec2(0.0, 12.0);
    draw(vec![
        egui::Event::PointerMoved(button_pos),
        egui::Event::PointerButton {
            pos: button_pos,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerButton {
            pos: button_pos,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
    ]);
    assert_eq!(actions, vec![Action::ReturnFromPip]);
}
