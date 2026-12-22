use super::*;
use youtfast_core::model::Video;

#[test]
fn banner_cover_crops_the_centre_without_stretching() {
    for (image, target, expected) in [
        (vec2(1200.0, 200.0), vec2(600.0, 100.0), vec2(1.0, 1.0)),
        (vec2(1200.0, 200.0), vec2(600.0, 200.0), vec2(0.5, 1.0)),
        (vec2(600.0, 400.0), vec2(600.0, 100.0), vec2(1.0, 0.25)),
    ] {
        let uv = banner_uv(image, target);
        assert_eq!(uv.center(), egui::pos2(0.5, 0.5));
        assert_eq!(uv.size(), expected);
        let cropped = image * uv.size();
        assert!((cropped.x / cropped.y - target.x / target.y).abs() < 0.001);
    }
}

/// A channel with a Shorts tab but no Live tab.
fn header() -> ChannelHeader {
    ChannelHeader {
        has_shorts: true,
        ..ChannelHeader::default()
    }
}

#[test]
fn only_the_tabs_the_channel_has_show() {
    // Unknown header: no Shorts or Live.
    assert_eq!(
        tabs(None, &ChannelTab::Videos),
        vec![ChannelTab::Videos, ChannelTab::Playlists, ChannelTab::About,]
    );
    let header = header();
    assert_eq!(
        tabs(Some(&header), &ChannelTab::Videos),
        vec![
            ChannelTab::Videos,
            ChannelTab::Shorts,
            ChannelTab::Playlists,
            ChannelTab::About,
        ]
    );
    // A live search keeps its entry at the end.
    assert_eq!(
        tabs(Some(&header), &ChannelTab::Search("rust".to_owned())),
        vec![
            ChannelTab::Videos,
            ChannelTab::Shorts,
            ChannelTab::Playlists,
            ChannelTab::About,
            ChannelTab::Search("rust".to_owned()),
        ]
    );
}

#[test]
fn the_tab_keys_walk_and_wrap() {
    let visible = tabs(Some(&header()), &ChannelTab::Videos);
    assert_eq!(
        cycle_tab(&visible, &ChannelTab::Videos, 1),
        ChannelTab::Shorts
    );
    assert_eq!(
        cycle_tab(&visible, &ChannelTab::About, 1),
        ChannelTab::Videos
    );
    assert_eq!(
        cycle_tab(&visible, &ChannelTab::Videos, -1),
        ChannelTab::About
    );
    // Cycling stops on the search tab's query unchanged.
    let with_search = tabs(Some(&header()), &ChannelTab::Search("rust".to_owned()));
    assert_eq!(
        cycle_tab(&with_search, &ChannelTab::About, 1),
        ChannelTab::Search("rust".to_owned())
    );
}

#[test]
fn narrow_channel_keeps_tabs_and_search_in_the_available_width() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let state = State {
        channel_header: Some(ChannelHeader {
            has_shorts: true,
            has_live: true,
            ..Default::default()
        }),
        channel_tab: ChannelTab::Search("a very long search query which must not overflow".into()),
        ..Default::default()
    };
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(280.0, 800.0),
            )),
            ..Default::default()
        },
        |ui| tab_bar(ui, &state, &mut actions),
    );
    output.textures_delta.clear();
    for tab in tabs(state.channel_header.as_ref(), &state.channel_tab) {
        let label = tab_label(&tab, state.settings.language);
        let text = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text() == label => Some(text),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing tab {label}"));
        assert!(
            text.pos.x >= 0.0 && text.pos.x + text.galley.size().x <= 280.0,
            "tab {label} extends outside the window"
        );
    }
    ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique("channel search")));
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                pos2(0.0, 0.0),
                vec2(280.0, 800.0),
            )),
            events: vec![egui::Event::Text("rust".into())],
            ..Default::default()
        },
        |ui| tab_bar(ui, &state, &mut actions),
    );
    output.textures_delta.clear();
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::SetChannelQuery(query) if query == "rust"))
    );
}

#[test]
fn mouse_wheel_outside_video_box_scrolls_channel() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
    let channel = Channel {
        id: "UC123".into(),
        name: "Test Channel".into(),
        avatar: None,
    };
    let state = State {
        view: youtfast_core::model::View::Channel,
        page: Some(youtfast_app::Page::Channel(channel.clone())),
        channel_header: Some(ChannelHeader {
            name: "Test Channel".into(),
            banner: Some("https://example.com/banner.jpg".into()),
            ..Default::default()
        }),
        page_videos: Listing::Ready(
            (0..30)
                .map(|i| Video::from_id(format!("{i:011}")))
                .collect(),
        ),
        ..Default::default()
    };

    // Find the channel name text position in an output.
    let get_title_y = |output: &egui::FullOutput| {
        output.shapes.iter().find_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) if text.galley.text() == "Test Channel" => {
                Some(text.pos.y)
            }
            _ => None,
        })
    };

    // Frame 0: render initial state
    let mut first = ctx.run_ui(
        egui::RawInput {
            time: Some(0.0),
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| show(ui, &state, &channel, &mut Vec::new()),
    );
    first.textures_delta.clear();
    let y0 = get_title_y(&first).expect("title found in frame 0");

    // The banner / header is at y < 300. We place pointer on the header (pos2(300.0, 100.0)).
    // This is outside the box with videos.
    let mut last = first;
    for frame in 1..3 {
        let scroll_event = egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Unknown,
            delta: egui::vec2(0.0, -20.0),
            modifiers: egui::Modifiers::NONE,
        };
        last = ctx.run_ui(
            egui::RawInput {
                time: Some(frame as f64 / 10.0),
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(egui::pos2(300.0, 100.0)),
                    scroll_event,
                ],
                ..Default::default()
            },
            |ui| show(ui, &state, &channel, &mut Vec::new()),
        );
        last.textures_delta.clear();
    }

    let y1 = get_title_y(&last).expect("title found in last frame");
    assert!(
        y1 < y0,
        "Channel content should have scrolled up when mouse wheeled over header: y0={y0}, y1={y1}"
    );
}
