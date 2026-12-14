use super::*;
use youtfast_core::model::Video;

fn collect_texts(shape: &egui::Shape, out: &mut Vec<(String, Rect)>) {
    match shape {
        egui::Shape::Text(text) => {
            out.push((
                text.galley.text().to_owned(),
                Rect::from_min_size(text.pos, text.galley.size()),
            ));
        }
        egui::Shape::Vec(shapes) => {
            for child in shapes {
                collect_texts(child, out);
            }
        }
        _ => {}
    }
}

fn draw_speed_menu(
    ctx: &egui::Context,
    state: &mut State,
    status: &Status,
    live: bool,
    events: Vec<egui::Event>,
) -> (Vec<Action>, Vec<(String, Rect)>) {
    let video = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 600.0));
    let mut actions = Vec::new();
    let mut texts = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(video),
            events,
            ..Default::default()
        },
        |ui| {
            menu_keys(ui.ctx(), state);
            menu(ui, video, state, status, live, &mut actions);
        },
    );
    for shape in &output.shapes {
        collect_texts(&shape.shape, &mut texts);
    }
    output.textures_delta.clear();
    (actions, texts)
}

fn click_speed_menu(
    ctx: &egui::Context,
    state: &mut State,
    status: &Status,
    pos: egui::Pos2,
) -> Vec<Action> {
    let mut all_actions = Vec::new();
    for pressed in [true, false] {
        let (actions, _) = draw_speed_menu(
            ctx,
            state,
            status,
            false,
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        all_actions.extend(actions);
    }
    all_actions
}

#[test]
fn arrows_focus_menu_rows_and_enter_activates_them() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = State {
        player_menu: PlayerMenu::Main,
        ..State::default()
    };
    let mut run = |events| draw_speed_menu(&ctx, &mut state, &Status::default(), false, events).0;
    let key = |key| {
        vec![egui::Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
            physical_key: None,
        }]
    };
    run(vec![]);
    run(vec![]);
    run(key(egui::Key::ArrowDown));
    assert_eq!(run(key(egui::Key::Enter)), vec![Action::ToggleFullscreen]);
    assert_eq!(state.player_menu, PlayerMenu::Closed);
}

#[test]
fn caption_style_slider_keeps_arrow_left_and_back_keys_still_return() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = State {
        player_menu: PlayerMenu::CaptionStyle,
        ..State::default()
    };
    let key = |key| {
        vec![egui::Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
            physical_key: None,
        }]
    };
    let status = Status::default();
    draw_speed_menu(&ctx, &mut state, &status, false, vec![]);
    draw_speed_menu(&ctx, &mut state, &status, false, key(egui::Key::ArrowDown)); // back_row
    draw_speed_menu(&ctx, &mut state, &status, false, key(egui::Key::ArrowDown)); // Size slider
    let (actions, _) = draw_speed_menu(&ctx, &mut state, &status, false, key(egui::Key::ArrowLeft));
    assert_eq!(state.player_menu, PlayerMenu::CaptionStyle);
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::SetCaptionScale(scale) if *scale < 1.0)),
        "expected caption scale decrease, got {actions:?}"
    );
    draw_speed_menu(&ctx, &mut state, &status, false, key(egui::Key::Backspace));
    assert_eq!(state.player_menu, PlayerMenu::Captions);
}

#[test]
fn local_file_without_subtitles_draws_only_the_rows_keyboard_navigation_counts() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = State {
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        player_menu: PlayerMenu::Main,
        playing_local: true,
        ..State::default()
    };
    // A saved file loads like a direct stream, so mpv reports one.
    let status = Status {
        direct_stream: true,
        idle: false,
        ..Status::default()
    };

    let mut texts = Vec::new();
    for _ in 0..2 {
        texts = draw_speed_menu(&ctx, &mut state, &status, false, Vec::new()).1;
    }
    let drawn: Vec<&str> = [
        "Full screen",
        "Sound",
        "Autoplay",
        "Captions",
        "Playback speed",
        "Quality",
    ]
    .into_iter()
    .filter(|label| texts.iter().any(|(text, _)| text == label))
    .collect();
    assert_eq!(
        drawn,
        ["Full screen", "Sound", "Autoplay", "Playback speed"]
    );
    assert_eq!(menu_rows(&state, &status, false), drawn.len());
}

#[test]
fn speed_menu_toggles_remember_for_channel_and_picks_speed() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut video = Video::from_id("aaaaaaaaaaa".into());
    video.channel_id = Some("UC_channel".into());
    let mut state = State {
        watching: Some(video),
        player_menu: PlayerMenu::Speed,
        ..State::default()
    };
    let status = Status {
        speed: 1.5,
        ..Status::default()
    };

    // Run two frames so egui's foreground Area settles its size and paints.
    let mut texts = Vec::new();
    for _ in 0..2 {
        texts = draw_speed_menu(&ctx, &mut state, &status, false, Vec::new()).1;
    }
    let switch_rect = texts
        .iter()
        .find(|(text, _)| text == "Remember for this channel")
        .unwrap_or_else(|| panic!("channel remember switch should be drawn; got: {texts:?}"))
        .1;
    let actions = click_speed_menu(&ctx, &mut state, &status, switch_rect.center());
    assert_eq!(actions, [Action::SetRememberChannelSpeed(true)]);
    // Toggling the switch keeps the speed menu open so a preset can be picked next.
    assert_eq!(state.player_menu, PlayerMenu::Speed);

    let speed_rect = texts
        .iter()
        .find(|(text, _)| text == "1.75×")
        .expect("1.75x option should be drawn")
        .1;
    let actions = click_speed_menu(&ctx, &mut state, &status, speed_rect.center());
    assert_eq!(actions, [Action::SetSpeed(1.75)]);
    assert_eq!(state.player_menu, PlayerMenu::Closed);
}

#[test]
fn speed_menu_hides_channel_switch_without_channel_or_when_live() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let status = Status::default();

    let mut no_channel = State {
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        player_menu: PlayerMenu::Speed,
        ..State::default()
    };
    let mut texts = Vec::new();
    for _ in 0..2 {
        texts = draw_speed_menu(&ctx, &mut no_channel, &status, false, Vec::new()).1;
    }
    assert!(texts.iter().any(|(text, _)| text == "Playback speed"));
    assert!(
        !texts
            .iter()
            .any(|(text, _)| text == "Remember for this channel")
    );

    let mut video = Video::from_id("aaaaaaaaaaa".into());
    video.channel_id = Some("UC_channel".into());
    video.live = true;
    let behind_live = Status {
        duration: 1000.0,
        position: 100.0,
        ..Status::default()
    };
    let mut live = State {
        watching: Some(video),
        player_menu: PlayerMenu::Speed,
        ..State::default()
    };
    let mut texts = Vec::new();
    for _ in 0..2 {
        texts = draw_speed_menu(&ctx, &mut live, &behind_live, true, Vec::new()).1;
    }
    assert!(texts.iter().any(|(text, _)| text == "Playback speed"));
    assert!(
        !texts
            .iter()
            .any(|(text, _)| text == "Remember for this channel")
    );

    let at_edge = Status {
        duration: 1000.0,
        position: 990.0,
        ..Status::default()
    };
    for _ in 0..2 {
        texts = draw_speed_menu(&ctx, &mut live, &at_edge, true, Vec::new()).1;
    }
    assert_eq!(live.player_menu, PlayerMenu::Main);
    assert!(!texts.iter().any(|(text, _)| text == "Playback speed"));
}
