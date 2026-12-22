use super::*;

#[test]
fn short_actions_scroll_to_details_without_switching_video_in_a_small_window() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut video = Video::from_id("aaaaaaaaaaa".into());
    video.short = true;
    video.title = "Um título longo que precisa deixar o vídeo visível ".repeat(8);
    video.channel = Some("Um canal com um nome muito longo para esta janela".into());
    let mut state = State {
        view: youtfast_core::model::View::Watch,
        watching: Some(video.clone()),
        up_next: vec![video.clone(), video.clone()],
        ..State::default()
    };
    state.settings.sidebar_collapsed = true;
    state.settings.language = Locale::PortugueseBrazil;
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(480.0, 360.0));
    let mut pointer = None;
    let mut details = None;
    let mut actions = Vec::new();
    for frame in 0..12 {
        let mut events = Vec::new();
        if let Some(position) = pointer {
            events.push(egui::Event::PointerMoved(position));
            events.push(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                delta: vec2(0.0, -1000.0),
                modifiers: egui::Modifiers::NONE,
            });
        }
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(frame as f64 / 10.0),
                events,
                ..Default::default()
            },
            |ui| crate::show(ui, &mut state, None, None, &mut actions),
        );
        for shape in &output.shapes {
            let egui::Shape::Text(text) = &shape.shape else {
                continue;
            };
            let label = text.galley.text();
            let rect = Rect::from_min_size(text.pos, text.galley.size());
            if label == video.title || Some(label) == video.channel.as_deref() {
                assert_eq!(
                    text.galley.rows.len(),
                    1,
                    "Short metadata must stay compact"
                );
            }
            if matches!(label, "Comentários" | "Compartilhar") && shape.clip_rect.intersects(rect)
            {
                pointer = Some(shape.clip_rect.intersect(screen).center());
            }
            if label == "Detalhes"
                && shape.clip_rect.contains_rect(rect)
                && screen.contains_rect(rect)
            {
                details = Some(rect.center());
            }
        }
        output.textures_delta.clear();
    }
    let button = details.expect("scrolling the Short rail must reveal Detalhes");
    for (frame, pressed) in [true, false].into_iter().enumerate() {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(2.0 + frame as f64 / 10.0),
                events: vec![
                    egui::Event::PointerMoved(button),
                    egui::Event::PointerButton {
                        pos: button,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| crate::show(ui, &mut state, None, None, &mut actions),
        );
        output.textures_delta.clear();
    }
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(2.2),
            ..Default::default()
        },
        |ui| crate::show(ui, &mut state, None, None, &mut actions),
    );
    assert!(
        output.shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Text(text) if text.galley.text() == "Descrição e comentários"
        )),
        "clicking Detalhes must open the details window"
    );
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::PlayNext | Action::PlayPrevious)),
        "scrolling the action rail must not navigate between Shorts",
    );
    output.textures_delta.clear();
}

#[test]
fn watch_scroll_areas_do_not_share_ids_with_queue_and_recommendations_visible() {
    fn has_scroll_id_clash(shape: &egui::Shape) -> bool {
        match shape {
            egui::Shape::Text(text) => text.galley.text().contains("ScrollArea ID"),
            egui::Shape::Vec(shapes) => shapes.iter().any(has_scroll_id_clash),
            _ => false,
        }
    }

    for (width, theater) in [(1280.0, false), (800.0, false), (1280.0, true)] {
        let videos: Vec<_> = (0..4)
            .map(|index| Video::from_id(format!("synthetic-{index}")))
            .collect();
        let mut state = State {
            view: youtfast_core::model::View::Watch,
            watching: Some(videos[0].clone()),
            queue: videos[1..].to_vec(),
            up_next: videos.clone(),
            details: Fetch::Ready(youtfast_core::model::Details {
                related: videos[1..].to_vec(),
                ..Default::default()
            }),
            comments: Fetch::Ready(Vec::new()),
            ..State::default()
        };
        state.settings.theater = theater;
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        ctx.options_mut(|options| options.warn_on_id_clash = true);
        for _ in 0..3 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 800.0))),
                    ..Default::default()
                },
                |ui| show(ui, &mut state, None, None, &mut Vec::new()),
            );
            assert!(
                !output
                    .shapes
                    .iter()
                    .any(|shape| has_scroll_id_clash(&shape.shape)),
                "watch scroll areas reused an ID at width={width}, theater={theater}",
            );
            output.textures_delta.clear();
        }
    }
}

#[test]
fn scrolling_miniplayer_is_optional_and_returning_reveals_the_video() {
    fn contains_miniplayer(shape: &egui::Shape, radius: u8) -> bool {
        match shape {
            egui::Shape::Rect(rect) => {
                (rect.stroke.width == 3.5
                    && rect.corner_radius == CornerRadius::same(theme::RADIUS))
                    || (rect.stroke.width == 1.0
                        && rect.stroke.color == Color32::from_white_alpha(34)
                        && rect.corner_radius == CornerRadius::same(radius))
            }
            egui::Shape::Vec(shapes) => shapes
                .iter()
                .any(|shape| contains_miniplayer(shape, radius)),
            _ => false,
        }
    }
    for (width, theater) in [(1280.0, false), (600.0, false), (1280.0, true)] {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            view: youtfast_core::model::View::Watch,
            watching: Some(Video::from_id("synthetic".into())),
            details: Fetch::Ready(youtfast_core::model::Details {
                comment_count: Some(30),
                ..Default::default()
            }),
            comments: Fetch::Ready((0..30).map(|i| row(&i.to_string(), 0)).collect()),
            ..Default::default()
        };
        state.settings.theater = theater;
        let status = Status {
            paused: true,
            ..Default::default()
        };
        let draw = |state: &mut State, wheel: f32, time: f64| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 600.0))),
                    time: Some(time),
                    events: vec![
                        egui::Event::PointerMoved(pos2(300.0, 300.0)),
                        egui::Event::MouseWheel {
                            unit: egui::MouseWheelUnit::Point,
                            phase: egui::TouchPhase::Move,
                            source: egui::MouseWheelSource::Unknown,
                            delta: vec2(0.0, wheel),
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| show(ui, state, Some(&status), None, &mut Vec::new()),
            );
            let mini_r = state.settings.interface_style.spec().mini_radius;
            let mini = output
                .shapes
                .iter()
                .any(|shape| contains_miniplayer(&shape.shape, mini_r));
            output.textures_delta.clear();
            mini
        };
        for frame in 0..20 {
            assert!(!draw(&mut state, -120.0, frame as f64 * 0.1));
        }
        state.settings.scroll_miniplayer = true;
        // egui measures a newly opened window before painting it.
        for frame in 0..3 {
            draw(&mut state, 0.0, 2.0 + frame as f64 * 0.1);
        }
        assert!(
            draw(&mut state, 0.0, 2.3),
            "width={width}, theater={theater}"
        );
        state.mini_closed = true;
        assert!(!draw(&mut state, 0.0, 2.4));
        state.mini_closed = false;
        state.watch_scroll_to_video = true;
        for frame in 0..4 {
            assert!(!draw(&mut state, 0.0, 2.5 + frame as f64 * 0.1));
        }
        assert!(!state.watch_scroll_to_video);
    }
}

#[test]
fn save_menu_lists_device_playlists_signed_out_and_toggles_them() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = State {
        view: youtfast_core::model::View::Watch,
        watching: Some(Video::from_id("aaaaaaaaaaa".to_owned())),
        ..State::default()
    };
    let id = state.library.create_playlist("Favorites").unwrap();
    let watching = state.watching.clone().unwrap();
    let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(600.0, 400.0));
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| save_menu(ui, &state, &watching, &mut Vec::new()),
    );
    let save_pos = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Save" => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            _ => None,
        })
        .expect("Save button missing");
    output.textures_delta.clear();
    for pressed in [true, false] {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(save_pos),
                    egui::Event::PointerButton {
                        pos: save_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| save_menu(ui, &state, &watching, &mut Vec::new()),
        );
        out.textures_delta.clear();
    }
    let popup = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| save_menu(ui, &state, &watching, &mut Vec::new()),
    );
    let mut fav_pos = None;
    let mut on_device_seen = false;
    let mut watch_later_seen = false;
    for shape in &popup.shapes {
        if let egui::Shape::Text(text) = &shape.shape {
            if text.galley.text() == "Favorites" {
                fav_pos = Some(text.pos + text.galley.size() / 2.0);
            } else if text.galley.text() == "On this device" {
                on_device_seen = true;
            } else if text.galley.text() == "Watch later on this computer" {
                watch_later_seen = true;
            }
        }
    }
    assert!(watch_later_seen);
    assert!(on_device_seen);
    let fav_pos = fav_pos.expect("device playlist checkbox missing");
    let mut actions = Vec::new();
    for pressed in [true, false] {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(fav_pos),
                    egui::Event::PointerButton {
                        pos: fav_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| save_menu(ui, &state, &watching, &mut actions),
        );
        out.textures_delta.clear();
    }
    assert_eq!(
        actions,
        vec![Action::SetSaved {
            playlist: id,
            saved: true,
        }]
    );
}

#[test]
fn watch_page_shows_dearrow_title_and_original_title_on_hover() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut video = Video::from_id("dQw4w9WgXcQ".into());
    video.title = "CLICKBAIT WATCH TITLE".into();
    let mut state = State {
        view: youtfast_core::model::View::Watch,
        watching: Some(video.clone()),
        details: Fetch::Ready(youtfast_core::model::Details::default()),
        ..State::default()
    };
    state.settings.dearrow_titles = true;
    state.dearrow.insert(
        video.id.clone(),
        youtfast_youtube::dearrow::Branding {
            title: Some("Clear Watch Title".into()),
            thumbnail: None,
        },
    );
    let status = Status {
        paused: true,
        ..Status::default()
    };
    let mut title_pos = None;
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
            ..Default::default()
        },
        |ui| {
            let mut actions = Vec::new();
            show(ui, &mut state, Some(&status), None, &mut actions);
        },
    );
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape
            && text.galley.text() == "Clear Watch Title"
        {
            title_pos = Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center());
        }
    }
    output.textures_delta.clear();
    let pos = title_pos.expect("watch page should render DeArrow title");

    let mut labels = Vec::new();
    for (idx, time) in [0.0, 1.0, 2.0].into_iter().enumerate() {
        let events = if idx == 0 {
            vec![egui::Event::PointerMoved(pos)]
        } else {
            Vec::new()
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                events,
                time: Some(time),
                ..Default::default()
            },
            |ui| {
                let mut actions = Vec::new();
                show(ui, &mut state, Some(&status), None, &mut actions);
            },
        );
        labels = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        output.textures_delta.clear();
    }
    assert!(
        labels
            .iter()
            .any(|l| l == "Original title: CLICKBAIT WATCH TITLE"),
        "hovering watch title should show original title; got {labels:?}"
    );
}

#[test]
fn watch_page_members_only_pill_clears_when_details_confirm_public() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut video = Video::from_id("early000001".into());
    video.title = "Early Access Video".into();
    video.members_only = Some(true);

    let mut state = State {
        view: youtfast_core::model::View::Watch,
        watching: Some(video),
        details: Fetch::Ready(youtfast_core::model::Details {
            id: "early000001".into(),
            title: "Early Access Video".into(),
            members_only: Some(false),
            ..Default::default()
        }),
        ..State::default()
    };
    let status = Status {
        paused: true,
        ..Status::default()
    };
    let labels = |state: &mut State| -> Vec<String> {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                ..Default::default()
            },
            |ui| {
                let mut actions = Vec::new();
                show(ui, state, Some(&status), None, &mut actions);
            },
        );
        let texts = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        out.textures_delta.clear();
        texts
    };

    assert!(!labels(&mut state).iter().any(|l| l == "Members only"));

    if let Fetch::Ready(details) = &mut state.details {
        details.members_only = Some(true);
    }
    assert!(labels(&mut state).iter().any(|l| l == "Members only"));
}
