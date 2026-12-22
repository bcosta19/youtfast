use super::recommendations::recommendation_controls;
use super::shorts::shorts_shelf;
use super::*;
use egui::{Rect, vec2};
use youtfast_core::model::{Listing, Source};
use youtfast_storage::settings::{RecommendationTopic, Recommendations};

#[test]
fn shorts_shelf_wraps_titles_clear_of_more_button_and_renders_metadata() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let state = State {
        shorts: Listing::Ready(vec![Video {
            title: "A remarkably long Short title that must wrap well before the More button"
                .into(),
            channel: Some("Demo channel".into()),
            channel_id: Some("UCsynthetic".into()),
            views: Some(411_000),
            short: true,
            ..Video::from_id("short000001".into())
        }]),
        ..State::default()
    };

    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 600.0))),
            ..Default::default()
        },
        |ui| shorts_shelf(ui, &state, &mut Vec::new()),
    );
    let title_shape = output.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.text().starts_with("A remarkably long") => {
            Some((text.pos.x, text.galley.size().x, text.galley.rows.len()))
        }
        _ => None,
    });
    let (title_x, title_w, rows) = title_shape.expect("short title rendered");
    // Card padding + 144px thumb leaves 114px for wrapped text before the right-edge More button.
    assert!(title_w <= 114.5, "title width {title_w} encroaches on More");
    assert!(title_x >= 0.0);
    assert_eq!(rows, 2);

    let texts: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    output.textures_delta.clear();
    assert!(texts.iter().any(|t| t == "Shorts"));
    assert!(texts.iter().any(|t| t == "Demo channel"));
    assert!(texts.iter().any(|t| t == "411K views"));
}

#[test]
fn shorts_shelf_and_hide_watched_chip_respect_filters() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        feed_filter: FeedFilter::All,
        feed: Listing::Ready(vec![Video::from_id("feed0000001".into())]),
        feed_shown: 10,
        ..State::default()
    };
    let mut hidden_short = Video::from_id("short_hid01".into());
    hidden_short.title = "Hidden Short".into();
    hidden_short.short = true;
    let mut watched_short = Video::from_id("short_wat01".into());
    watched_short.title = "Watched Short".into();
    watched_short.short = true;
    let mut visible_short = Video::from_id("short_vis01".into());
    visible_short.title = "Visible Short".into();
    visible_short.short = true;

    state.library.hide_video("short_hid01".into());
    state.library.record_watch(watched_short.clone(), 10);
    state.settings.hide_watched = true;
    state.shorts = Listing::Ready(vec![hidden_short, watched_short, visible_short]);

    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 600.0))),
            ..Default::default()
        },
        |ui| shorts_shelf(ui, &state, &mut Vec::new()),
    );
    let texts: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    output.textures_delta.clear();
    assert!(texts.iter().any(|t| t == "Visible Short"));
    assert!(!texts.iter().any(|t| t == "Hidden Short"));
    assert!(!texts.iter().any(|t| t == "Watched Short"));

    // Clicking the "Hide watched" chip toggles settings.hide_watched.
    let mut chip_pos = None;
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 600.0))),
            ..Default::default()
        },
        |ui| feed_chips(ui, &state, false, &mut Vec::new()),
    );
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape
            && text.galley.text() == "Hide watched"
        {
            chip_pos = Some(Rect::from_min_size(text.pos, text.galley.size()).center());
        }
    }
    output.textures_delta.clear();
    let pos = chip_pos.expect("Hide watched chip");
    let mut actions = Vec::new();
    for pressed in [true, false] {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 600.0))),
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
            |ui| feed_chips(ui, &state, false, &mut actions),
        );
        out.textures_delta.clear();
    }
    assert_eq!(actions, [Action::SetHideWatched(false)]);
}

fn find_text_rect(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<Rect> {
    fn visit(shape: &egui::Shape, needle: &str) -> Option<Rect> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == needle => {
                Some(Rect::from_min_size(text.pos, text.galley.size()))
            }
            egui::Shape::Vec(children) => children.iter().find_map(|child| visit(child, needle)),
            _ => None,
        }
    }
    shapes
        .iter()
        .find_map(|clipped| visit(&clipped.shape, needle))
}

fn find_text_center(shapes: &[egui::epaint::ClippedShape], needle: &str) -> Option<egui::Pos2> {
    find_text_rect(shapes, needle).map(|rect| rect.center())
}

struct RecommendationControlsDriver<'a> {
    ctx: egui::Context,
    state: &'a State,
    width: f32,
    actions: Vec<Action>,
}

impl<'a> RecommendationControlsDriver<'a> {
    fn new(state: &'a State) -> Self {
        Self::with_width(state, 900.0)
    }

    fn with_width(state: &'a State, width: f32) -> Self {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        Self {
            ctx,
            state,
            width,
            actions: Vec::new(),
        }
    }

    fn frame(&mut self, time: f64, events: Vec<egui::Event>) -> egui::FullOutput {
        let mut output = self.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(self.width, 600.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            },
            |ui| recommendation_controls(ui, self.state, &mut self.actions),
        );
        output.textures_delta.clear();
        output
    }

    fn click(&mut self, pos: egui::Pos2, time: f64) {
        for (step, pressed) in [true, false].into_iter().enumerate() {
            self.frame(
                time + step as f64 * 0.1,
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
        }
    }

    fn open(&mut self) -> egui::FullOutput {
        let output = self.frame(0.0, vec![]);
        let header = find_text_center(&output.shapes, "Local recommendation settings")
            .expect("Local recommendation settings header");
        self.click(header, 0.1);
        // Let both headers settle, including Custom interests when open by default.
        self.frame(2.0, vec![])
    }
}

#[test]
fn clicking_a_preset_topic_chip_applies_recommendations_immediately() {
    let state = State::default();
    let mut driver = RecommendationControlsDriver::new(&state);
    let output = driver.open();
    let chip = find_text_center(&output.shapes, "Computing & Tech").expect("Computing & Tech chip");
    driver.click(chip, 2.1);
    let expected = Recommendations {
        topics: vec![RecommendationTopic::Computing],
        ..Recommendations::default()
    };
    assert_eq!(driver.actions, [Action::SetRecommendations(expected)]);
}

#[test]
fn enter_in_custom_interests_submits_and_keeps_apply_button_rendered() {
    let mut state = State::default();
    state.settings.recommendations.interests = "rust".into();
    let mut driver = RecommendationControlsDriver::new(&state);
    let output = driver.open();
    assert!(find_text_center(
        &output.shapes,
        "Select a topic to fetch new videos that match this duration. History-based results are only filtered.",
    )
    .is_some());
    let input = find_text_center(&output.shapes, "rust").expect("interests text input");
    driver.click(input, 2.1);
    driver.frame(2.4, vec![egui::Event::Text(", linux".into())]);
    let output = driver.frame(
        2.5,
        vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(
        find_text_center(&output.shapes, "Apply").is_some(),
        "Apply button must still render on the Enter frame"
    );
    assert_eq!(driver.actions.len(), 1);
    let Action::SetRecommendations(updated) = &driver.actions[0] else {
        panic!("expected SetRecommendations");
    };
    assert!(updated.interests.contains("linux"));
}

#[test]
fn signed_in_loading_device_fallback_keeps_local_topic_chips_enabled() {
    let state = State {
        account: AccountState::SignedIn(1),
        for_you: Listing::Loading,
        for_you_source: Some(Source::Device),
        ..State::default()
    };
    let mut driver = RecommendationControlsDriver::new(&state);
    let output = driver.open();
    let chip = find_text_center(&output.shapes, "Computing & Tech").expect("Computing & Tech chip");
    driver.click(chip, 2.1);
    assert_eq!(
        driver.actions,
        [Action::SetRecommendations(Recommendations {
            topics: vec![RecommendationTopic::Computing],
            ..Recommendations::default()
        })]
    );
}

#[test]
fn signed_in_loading_account_feed_keeps_local_topic_chips_disabled() {
    let state = State {
        account: AccountState::SignedIn(1),
        for_you: Listing::Loading,
        ..State::default()
    };
    let mut driver = RecommendationControlsDriver::new(&state);
    let output = driver.open();
    let chip = find_text_center(&output.shapes, "Computing & Tech").expect("Computing & Tech chip");
    driver.click(chip, 2.1);
    assert!(
        driver.actions.is_empty(),
        "disabled chip must not emit SetRecommendations while account feed is loading"
    );
}

#[test]
fn recommendation_choices_wrap_onto_next_row_with_full_segmented_controls() {
    let state = State::default();
    let mut driver = RecommendationControlsDriver::with_width(&state, 700.0);
    let output = driver.open();

    let duration = find_text_rect(&output.shapes, "Duration").expect("Duration heading");
    let channels = find_text_rect(&output.shapes, "Channels").expect("Channels heading");
    let priority =
        find_text_rect(&output.shapes, "Ranking priority").expect("Ranking priority heading");
    assert!(
        channels.top() > duration.bottom(),
        "Channels ({channels:?}) should wrap below Duration ({duration:?})"
    );
    assert!(
        (channels.left() - duration.left()).abs() < 1.0,
        "wrapped Channels ({channels:?}) should align with Duration's left edge ({duration:?})"
    );
    assert!(
        priority.top() > channels.bottom(),
        "Ranking priority ({priority:?}) should wrap below Channels ({channels:?})"
    );
    assert!(
        (priority.left() - duration.left()).abs() < 1.0,
        "wrapped Ranking priority ({priority:?}) should align with Duration's left edge ({duration:?})"
    );

    let discover = find_text_rect(&output.shapes, "Discover new channels")
        .expect("Channels segmented control should stay expanded on its wrapped row");
    let familiar = find_text_rect(&output.shapes, "Favor familiar channels")
        .expect("Channels segmented control should stay expanded on its wrapped row");
    assert!(
        (discover.center().y - familiar.center().y).abs() < 1.0,
        "wrapped Channels segments should stay on one row: {discover:?} vs {familiar:?}"
    );
    assert!(
        familiar.right() <= 700.0,
        "wrapped Channels control overflowed the container: {familiar:?}"
    );
}
