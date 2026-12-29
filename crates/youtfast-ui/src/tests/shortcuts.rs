use super::*;

#[test]
fn the_shortcuts_modal_fits_its_columns_and_keeps_the_padding() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0));
    let mut state = State {
        keys_open: true,
        ..State::default()
    };
    let mut output = egui::FullOutput::default();
    for _ in 0..3 {
        output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.0),
                ..Default::default()
            },
            |_| keys_overlay(&ctx, &mut state),
        );
        output.textures_delta.clear();
    }
    let text_x = |wanted: &str| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == wanted => Some(text.pos.x),
            _ => None,
        })
    };
    let general = text_x("General").expect("the general column is named");
    let player = text_x("Player").expect("the player column is named");
    let rect = ctx
        .memory(|memory| memory.area_rect(egui::Id::unique("keys")))
        .expect("the modal has an area");
    let right = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.pos.y > rect.top() + 60.0 => {
                Some(text.pos.x + text.galley.size().x)
            }
            _ => None,
        })
        .fold(0.0, f32::max);
    assert!(
        (general - rect.left() - 20.0).abs() < 6.0,
        "the list keeps the modal's left padding"
    );
    assert!(
        player > general + 300.0,
        "the player column is beside the first list instead of below it"
    );
    assert!(
        rect.width() < 900.0,
        "the modal shrinks to its content instead of leaving a gap"
    );
    assert!(
        (40.0..55.0).contains(&(rect.right() - right)),
        "the labels stop at the scrollbar gutter instead of the modal edge"
    );
    assert!(
        rect.height() > 500.0,
        "the modal is tall enough to show the list without scrolling"
    );
    assert!(
        screen.contains_rect(rect),
        "the modal stays inside the window"
    );
    assert!(
        text_x("Sidebar").is_some(),
        "the last General row is visible instead of scrolled away"
    );
    assert!(
        text_x("Audio-only mode").is_some(),
        "the last Player row is visible instead of scrolled away"
    );
}

#[test]
fn the_shortcuts_modal_follows_a_resized_window() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        keys_open: true,
        ..State::default()
    };
    let mut run = |screen: egui::Rect, open: bool| {
        for _ in 0..3 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(0.0),
                    ..Default::default()
                },
                |_| {
                    if open {
                        keys_overlay(&ctx, &mut state);
                    }
                },
            );
            output.textures_delta.clear();
        }
        ctx.memory(|memory| memory.area_rect(egui::Id::unique("keys")))
            .expect("the modal has an area")
    };

    let tall = run(screen(1280.0, 800.0), true);
    let short = run(screen(1280.0, 500.0), true);
    assert!(
        short.height() < tall.height(),
        "the modal shrinks with the window instead of keeping its first size"
    );
    assert!(
        screen(1280.0, 500.0).contains_rect(short),
        "the shrunk modal stays inside the window"
    );

    let grown = run(screen(800.0, 800.0), true);
    assert!(
        grown.height() > short.height(),
        "the modal grows again after the window does"
    );
    assert!(
        screen(800.0, 800.0).contains_rect(grown),
        "the grown modal stays inside the window"
    );

    let stacked = run(screen(600.0, 600.0), true);
    assert!(
        stacked.width() < 600.0,
        "a narrow window gets the stacked layout instead of overflowing"
    );
    assert!(
        screen(600.0, 600.0).contains_rect(stacked),
        "the stacked modal stays inside the window"
    );

    let _ = run(screen(1280.0, 800.0), false);
    let reopened = run(screen(1280.0, 500.0), true);
    assert!(
        reopened.height() < tall.height(),
        "reopening on a short window does not restore the old tall size"
    );
    assert!(
        screen(1280.0, 500.0).contains_rect(reopened),
        "the reopened modal stays inside the short window"
    );
}

#[test]
fn the_shortcuts_modal_lists_both_grid_column_bindings() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        keys_open: true,
        ..State::default()
    };
    let mut listed = false;
    for _ in 0..3 {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1280.0, 800.0),
                )),
                ..Default::default()
            },
            |_| keys_overlay(&ctx, &mut state),
        );
        listed = output.shapes.iter().any(|shape| {
            matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "← / → · h / l")
        });
        output.textures_delta.clear();
    }
    assert!(listed);
}

#[test]
fn wheel_notches_scroll_at_the_platform_step() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State::default();
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1280.0, 800.0),
            )),
            time: Some(0.0),
            ..Default::default()
        },
        |ui| show(ui, &mut state, None, None, &mut actions),
    );
    output.textures_delta.clear();
    assert_eq!(
        ctx.options(|options| options.input_options.line_scroll_speed),
        fastframe_scroll::WHEEL_STEP,
        "ui::show must apply fastframe_scroll's 120-point wheel step"
    );
}

#[test]
fn arrow_keys_scroll_the_active_page_vertically_without_moving_the_card_cursor() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 600.0));
    let videos: Vec<Video> = (0..40)
        .map(|i| Video {
            title: format!("Video card {i}"),
            ..Video::from_id(format!("{i:011}"))
        })
        .collect();
    let mut state = State {
        view: View::Home,
        for_you: Listing::Ready(videos.clone()),
        feed: Listing::Ready(videos),
        feed_shown: 40,
        ..State::default()
    };
    state
        .library
        .push_subscription(youtfast_core::model::Channel {
            id: "UC123".into(),
            name: "Channel".into(),
            avatar: None,
        });
    let mut actions = Vec::new();
    let card_top = |output: &egui::FullOutput| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Video card 0" => Some(text.pos.y),
            _ => None,
        })
    };

    let mut initial = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(0.0),
            ..Default::default()
        },
        |ui| show(ui, &mut state, None, None, &mut actions),
    );
    initial.textures_delta.clear();
    let y0 = card_top(&initial).expect("first card rendered on frame 0");

    let mut after_down = initial;
    for (frame, events) in [
        (
            1,
            vec![egui::Event::Key {
                key: Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ),
        (2, Vec::new()),
    ] {
        after_down = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame as f64 / 10.0),
                events,
                ..Default::default()
            },
            |ui| show(ui, &mut state, None, None, &mut actions),
        );
        after_down.textures_delta.clear();
    }
    let y_down = card_top(&after_down).expect("first card still visible after scrolling down");
    assert!(
        y_down < y0,
        "ArrowDown must scroll the page vertically down: y0={y0}, y_down={y_down}"
    );
    assert_eq!(state.cursor, 0, "ArrowDown must not move the card cursor");

    let mut after_up = after_down;
    for (frame, events) in [
        (
            3,
            vec![egui::Event::Key {
                key: Key::ArrowUp,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        ),
        (4, Vec::new()),
    ] {
        after_up = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame as f64 / 10.0),
                events,
                ..Default::default()
            },
            |ui| show(ui, &mut state, None, None, &mut actions),
        );
        after_up.textures_delta.clear();
    }
    let y_up = card_top(&after_up).expect("first card visible after scrolling back up");
    assert!(
        y_up > y_down && (y_up - y0).abs() < 1.0,
        "ArrowUp must scroll the page back up: y0={y0}, y_down={y_down}, y_up={y_up}"
    );
    assert_eq!(state.cursor, 0, "ArrowUp must not move the card cursor");
}
