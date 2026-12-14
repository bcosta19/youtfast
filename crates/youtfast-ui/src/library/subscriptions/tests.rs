use super::*;
use egui::{Color32, Rect};
use youtfast_app::AccountState;
use youtfast_core::model::{ChannelMeta, Video, View};
use youtfast_i18n::Locale;

#[test]
fn blocked_account_page_still_offers_its_continuation() {
    use youtfast_youtube::innertube::{ContinuationEndpoint, More};

    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let channel = Channel {
        id: "UC_blocked".into(),
        name: "Blocked Channel".into(),
        avatar: None,
    };
    let mut state = State {
        view: View::Subscriptions,
        account: AccountState::SignedIn(1),
        source: Source::Account,
        account_subscriptions: Listing::Ready(vec![channel.clone()]),
        subscriptions_more: Some(More {
            ctoken: "next-page".into(),
            endpoint: ContinuationEndpoint::Browse,
            visitor_data: None,
            authenticated: true,
            ours: false,
            owner: None,
        }),
        ..State::default()
    };
    assert!(state.library.block_channel(channel));
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
            ..Default::default()
        },
        |ui| subscriptions(ui, &state, &mut Vec::new()),
    );
    let has_text = |label| {
        output.shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == label),
        )
    };
    assert!(!has_text("Blocked Channel"));
    assert!(!has_text("Clear filter"));
    assert!(has_text("Load more"));
    output.textures_delta.clear();
}

#[test]
fn subscriptions_cards_display_channel_meta_bio_and_clickable_latest_video() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        view: View::Subscriptions,
        account: AccountState::SignedIn(1),
        source: Source::Account,
        account_subscriptions: Listing::Ready(vec![Channel {
            id: "UC_comp".into(),
            name: "Computerphile".into(),
            avatar: None,
        }]),
        feed: Listing::Ready(vec![Video {
            title: "Inside Modern Compilers".into(),
            channel: Some("Computerphile".into()),
            channel_id: Some("UC_comp".into()),
            views: Some(85_000),
            published: Some("3 hours ago".into()),
            ..Video::from_id("vid_latest1".into())
        }]),
        ..State::default()
    };
    state.merge_channel_meta(
        "UC_comp".into(),
        ChannelMeta {
            handle: Some("@Computerphile".into()),
            subscribers: Some(2_640_000),
            videos: Some(850),
            description: Some("Videos all about computers and software.".into()),
            verified: true,
        },
    );

    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
            ..Default::default()
        },
        |ui| subscriptions(ui, &state, &mut Vec::new()),
    );
    let mut texts: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    output.textures_delta.clear();
    texts.sort();
    assert!(texts.iter().any(|t| t == "Computerphile"));
    assert!(texts.iter().any(|t| t == "@Computerphile"));
    assert!(texts.iter().any(|t| t.contains("2.6M subscribers")));
    assert!(texts.iter().any(|t| t.contains("850 videos")));
    assert!(
        texts
            .iter()
            .any(|t| t == "Videos all about computers and software.")
    );
    assert!(texts.iter().any(|t| t == "Inside Modern Compilers"));
    assert!(texts.iter().any(|t| t.starts_with("Latest ·")));
    let pos = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Inside Modern Compilers" => {
                Some(Rect::from_min_size(text.pos, text.galley.size()).center())
            }
            _ => None,
        })
        .expect("preview title");
    let video = &state.feed.items()[0];
    for (button, modifiers, expected) in [
        (
            egui::PointerButton::Primary,
            egui::Modifiers::NONE,
            Action::Open(video.clone()),
        ),
        (
            egui::PointerButton::Primary,
            egui::Modifiers::COMMAND,
            Action::OpenVideoTab(video.clone()),
        ),
        (
            egui::PointerButton::Middle,
            egui::Modifiers::NONE,
            Action::OpenVideoTab(video.clone()),
        ),
    ] {
        let mut actions = Vec::new();
        for pressed in [true, false] {
            let _ = ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::ModifiersChanged(modifiers),
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button,
                            pressed,
                            modifiers,
                        },
                    ],
                    ..Default::default()
                },
                |ui| subscriptions(ui, &state, &mut actions),
            );
        }
        assert_eq!(actions, [expected]);
    }
}

#[test]
fn hide_watched_chip_emits_toggle_and_suppresses_last_watched_preview() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        view: View::Subscriptions,
        library: youtfast_storage::library::Library::default(),
        ..State::default()
    };
    state.library.set_subscriptions(vec![Channel {
        id: "UC_ok".into(),
        name: "OK Channel".into(),
        avatar: None,
    }]);
    let mut watched_vid = Video::from_id("wat00000001".into());
    watched_vid.title = "Already Watched Video".into();
    watched_vid.channel = Some("OK Channel".into());
    watched_vid.channel_id = Some("UC_ok".into());
    state.library.record_watch(watched_vid.clone(), 10);
    state.feed = Listing::Ready(vec![watched_vid]);
    state.settings.hide_watched = true;

    let mut chip_pos = None;
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
            ..Default::default()
        },
        |ui| subscriptions(ui, &state, &mut Vec::new()),
    );
    let texts: Vec<String> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => {
                if text.galley.text() == "Hide watched" {
                    chip_pos = Some(Rect::from_min_size(text.pos, text.galley.size()).center());
                }
                Some(text.galley.text().to_owned())
            }
            _ => None,
        })
        .collect();
    output.textures_delta.clear();
    assert!(!texts.iter().any(|t| t == "Already Watched Video"));
    assert!(!texts.iter().any(|t| t == "Last watched"));

    let pos = chip_pos.expect("Hide watched chip");
    let mut actions = Vec::new();
    for pressed in [true, false] {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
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
            |ui| subscriptions(ui, &state, &mut actions),
        );
        out.textures_delta.clear();
    }
    assert_eq!(actions, [Action::SetHideWatched(false)]);
}

#[test]
fn subscriptions_preview_labels_and_tooltips_members_only_videos() {
    for (locale, expected_badge) in [
        (Locale::English, "Members only"),
        (Locale::PortugueseBrazil, "Somente para membros"),
    ] {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        ctx.enable_accesskit();

        let mut state = State {
            view: View::Subscriptions,
            account: AccountState::SignedIn(1),
            source: Source::Account,
            account_subscriptions: Listing::Ready(vec![Channel {
                id: "UC_mem".into(),
                name: "Members Channel".into(),
                avatar: None,
            }]),
            feed: Listing::Ready(vec![Video {
                title: "Exclusive Episode".into(),
                channel: Some("Members Channel".into()),
                channel_id: Some("UC_mem".into()),
                duration: Some(300.0),
                members_only: Some(true),
                published: Some("1 hour ago".into()),
                ..Video::from_id("mem_vid0001".into())
            }]),
            ..State::default()
        };
        state.settings.language = locale;

        let mut preview_pos = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
                ..Default::default()
            },
            |ui| subscriptions(ui, &state, &mut Vec::new()),
        );
        let has_star_circle = output.shapes.iter().any(|shape| {
            matches!(
                &shape.shape,
                egui::Shape::Circle(circle)
                    if circle.fill == Color32::from_black_alpha(210)
            )
        });
        assert!(has_star_circle, "{locale:?}: expected compact star circle");
        let has_gold_star = output.shapes.iter().any(|shape| {
            matches!(
                &shape.shape,
                egui::Shape::Path(path) if path.fill == widgets::MEMBERS_GOLD
            )
        });
        assert!(has_gold_star, "{locale:?}: expected compact gold star");

        for shape in &output.shapes {
            if let egui::Shape::Text(text) = &shape.shape
                && text.galley.text() == "Exclusive Episode"
            {
                preview_pos = Some(Rect::from_min_size(text.pos, text.galley.size()).center());
            }
        }
        let expected_label = format!("Exclusive Episode — {expected_badge}");
        let tree = output.platform_output.accesskit_update.take().unwrap();
        let has_accessible_label = tree.nodes.iter().any(|(_, node)| {
            node.role() == egui::accesskit::Role::Button
                && node.label() == Some(expected_label.as_str())
        });
        assert!(
            has_accessible_label,
            "{locale:?}: missing accessible label {expected_label:?}"
        );
        output.textures_delta.clear();

        let pos = preview_pos.expect("preview strip title");
        let mut tooltip_texts = Vec::new();
        for (idx, time) in [0.0, 1.0, 2.0].into_iter().enumerate() {
            let events = if idx == 0 {
                vec![egui::Event::PointerMoved(pos)]
            } else {
                Vec::new()
            };
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1200.0, 800.0))),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ui| subscriptions(ui, &state, &mut Vec::new()),
            );
            tooltip_texts = out
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            out.textures_delta.clear();
        }
        assert!(
            tooltip_texts.iter().any(|t| t == &expected_label),
            "{locale:?}: tooltip {expected_label:?} missing in {tooltip_texts:?}"
        );
    }
}
