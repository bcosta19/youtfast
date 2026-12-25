use super::*;
use crate::widgets::video_count_label;
use youtfast_app::Action;
use youtfast_core::model::Channel;

#[test]
fn watched_progress_keeps_short_positions_while_watched_applies_resume_margin() {
    let mut state = State::default();
    let mut video = Video::from_id("shortprog01".into());
    video.duration = Some(100.0);
    state.library.record_watch(video.clone(), 1);
    state.library.set_position(&video.id, 10.0, 100.0);
    assert_eq!(watched(&state, &video), None);
    assert_eq!(watched_progress(&state, &video), Some(0.1));

    state.library.set_position(&video.id, 25.0, 100.0);
    assert_eq!(watched(&state, &video), Some(0.25));
    assert_eq!(watched_progress(&state, &video), Some(0.25));
}

#[test]
fn thumbnail_draws_only_positive_watched_progress() {
    for watched in [None, Some(0.0), Some(0.5), Some(1.5)] {
        let ctx = egui::Context::default();
        let state = State::default();
        let palette = state.palette;
        let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(168.0, 94.0));
        let video = Video::from_id("thumbnail00".into());
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            thumbnail(ui, &state, &video, rect, watched, Locale::English);
        });
        output.textures_delta.clear();
        let bars: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| {
                if let egui::Shape::Rect(shape) = &shape.shape {
                    assert_ne!(shape.fill, Color32::from_white_alpha(70));
                    (shape.fill == palette.accent).then_some(shape.rect)
                } else {
                    None
                }
            })
            .collect();
        if let Some(fraction) = watched.filter(|fraction| *fraction > 0.0) {
            assert_eq!(bars.len(), 1);
            assert_eq!(bars[0].width(), rect.width() * fraction.min(1.0));
        } else {
            assert!(bars.is_empty());
        }
    }
}

#[test]
fn a_members_badge_stays_clear_of_the_duration_on_small_thumbnails() {
    for locale in [
        Locale::English,
        Locale::PortugueseBrazil,
        Locale::French,
        Locale::German,
    ] {
        for live in [false, true] {
            for size in [vec2(74.0, 42.0), vec2(168.0, 94.5)] {
                let ctx = egui::Context::default();
                theme::install_fonts(&ctx);
                let state = State::default();
                let rect = Rect::from_min_size(pos2(10.0, 10.0), size);
                let mut video = Video::from_id("members0000".into());
                video.members_only = Some(true);
                video.live = live;
                video.duration = (!live).then_some(f64::from(3_723));
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    thumbnail(ui, &state, &video, rect, None, locale);
                });
                output.textures_delta.clear();
                let expected_text = tr(locale, "Members only");
                let rect_badges: Vec<Rect> = output
                    .shapes
                    .iter()
                    .filter_map(|shape| {
                        if let egui::Shape::Rect(shape) = &shape.shape
                            && (shape.fill == Color32::from_black_alpha(210)
                                || (live && shape.fill == state.palette.red))
                        {
                            Some(shape.rect)
                        } else {
                            None
                        }
                    })
                    .collect();
                let star_circles: Vec<Rect> = output
                    .shapes
                    .iter()
                    .filter_map(|shape| {
                        if let egui::Shape::Circle(circle) = &shape.shape
                            && circle.fill == Color32::from_black_alpha(210)
                        {
                            Some(Rect::from_center_size(
                                circle.center,
                                vec2(circle.radius * 2.0, circle.radius * 2.0),
                            ))
                        } else {
                            None
                        }
                    })
                    .collect();
                let star_gold_polys: Vec<&egui::epaint::PathShape> = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Path(path) if path.fill == MEMBERS_GOLD => Some(path),
                        _ => None,
                    })
                    .collect();
                let has_members_text = output.shapes.iter().any(|shape| {
                    matches!(
                        &shape.shape,
                        egui::Shape::Text(text) if text.galley.text() == expected_text.as_ref()
                    )
                });

                let duration_or_live_rect = rect_badges
                    .iter()
                    .copied()
                    .find(|badge| (badge.right() - (rect.right() - 6.0)).abs() < 0.1)
                    .expect("duration or LIVE badge");
                let members_rect = if let Some(star) = star_circles.first().copied() {
                    assert_eq!(
                        star_circles.len(),
                        1,
                        "{locale:?} live={live} {size:?}: expected single compact star backdrop"
                    );
                    assert_eq!(
                        star_gold_polys.len(),
                        10,
                        "{locale:?} live={live} {size:?}: expected 10-part gold star"
                    );
                    assert_eq!(rect_badges.len(), 1);
                    assert!(!has_members_text);
                    star
                } else {
                    assert!(
                        has_members_text,
                        "{locale:?} live={live} {size:?}: expected members mark"
                    );
                    assert_eq!(rect_badges.len(), 2);
                    rect_badges
                        .iter()
                        .copied()
                        .find(|badge| (badge.left() - (rect.left() + 6.0)).abs() < 0.1)
                        .expect("left-anchored members text badge")
                };

                if size.x < 100.0 {
                    assert!(
                        !star_circles.is_empty(),
                        "{locale:?} live={live} {size:?}: expected compact star on 74px thumbnail"
                    );
                }

                for poly in &star_gold_polys {
                    for point in &poly.points {
                        assert!(
                            rect.contains(*point),
                            "{locale:?} live={live} {size:?}: star vertex {point:?} leaves thumbnail"
                        );
                    }
                }

                assert!(
                    rect.contains_rect(members_rect),
                    "{locale:?} live={live} {size:?}: members badge {members_rect:?} leaves the thumbnail"
                );
                if !live || size.x > 100.0 {
                    assert!(
                        rect.contains_rect(duration_or_live_rect),
                        "{locale:?} live={live} {size:?}: duration/LIVE badge {duration_or_live_rect:?} leaves the thumbnail"
                    );
                }
                assert!(
                    !members_rect.intersects(duration_or_live_rect),
                    "{locale:?} live={live} {size:?}: badges overlap: {members_rect:?} and {duration_or_live_rect:?}"
                );
            }
        }
    }
}

#[test]
fn explicit_locale_changes_app_counts_without_translating_video_content() {
    let mut video = Video::from_id("aaaaaaaaaaa".into());
    video.title = "Settings".into();
    video.channel = Some("Home".into());
    video.published = Some("The creator's own date wording".into());
    assert_eq!(
        meta(&video, Locale::English),
        "The creator's own date wording"
    );
    assert_eq!(
        meta(&video, Locale::PortugueseBrazil),
        "The creator's own date wording"
    );
    assert_eq!(video_count_label(1, Locale::English), "1 video");
    assert_eq!(video_count_label(2, Locale::English), "2 videos");
    assert_eq!(video_count_label(1, Locale::PortugueseBrazil), "1 vídeo");
    assert_eq!(video_count_label(2, Locale::PortugueseBrazil), "2 vídeos");
    assert_eq!(video_count_label(1, Locale::Spanish), "1 vídeo");
    assert_eq!(video_count_label(2, Locale::Spanish), "2 vídeos");
    assert_eq!(video_count_label(1, Locale::French), "1 vidéo");
    assert_eq!(video_count_label(2, Locale::French), "2 vidéos");
    assert_eq!(video_count_label(1, Locale::German), "1 Video");
    assert_eq!(video_count_label(2, Locale::German), "2 Videos");
    assert_eq!(video_count_label(1, Locale::Italian), "1 video");
    assert_eq!(video_count_label(2, Locale::Italian), "2 video");
    video.live = true;
    assert_eq!(meta(&video, Locale::English), "Live now");
    assert_eq!(meta(&video, Locale::PortugueseBrazil), "Ao vivo agora");
    assert_eq!(meta(&video, Locale::Spanish), "En directo ahora");
    assert_eq!(meta(&video, Locale::French), "En direct");
    assert_eq!(meta(&video, Locale::German), "Jetzt live");
    assert_eq!(meta(&video, Locale::Italian), "In diretta ora");
    assert_eq!(video.title, "Settings");
    assert_eq!(video.channel.as_deref(), Some("Home"));
}

fn draw_action_cards(
    ctx: &egui::Context,
    state: &State,
    videos: &[Video],
    columns: usize,
    width: f32,
    events: Vec<egui::Event>,
) -> (Vec<(Id, Rect)>, Vec<Action>) {
    let locale = state.settings.language;

    let mut cards = Vec::new();
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 1000.0))),
            events,
            ..Default::default()
        },
        |ui| {
            let gap = 16.0;
            let card_width = (ui.available_width() - gap * (columns - 1) as f32) / columns as f32;
            for row in videos.chunks(columns) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for video in row {
                        let response =
                            video_card(ui, state, video, None, false, card_width, locale);
                        cards.push((response.id, response.rect));
                        video_interactions(ui, &response, state, video, &mut actions);
                    }
                });
                ui.add_space(gap);
            }
        },
    );
    output.textures_delta.clear();
    (cards, actions)
}

fn action_videos(count: usize) -> Vec<Video> {
    (0..count)
        .map(|index| Video {
            title: format!("Vídeo de teste {index} com título em duas linhas"),
            channel: Some(format!("Canal {index}")),
            channel_id: Some(format!("UCsynthetic{index}")),
            ..Video::from_id(format!("demo{index:07}"))
        })
        .collect()
}

#[test]
fn middle_and_command_click_open_background_video_tabs() {
    for (button, modifiers) in [
        (egui::PointerButton::Middle, egui::Modifiers::NONE),
        (egui::PointerButton::Primary, egui::Modifiers::COMMAND),
    ] {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let state = State::default();
        let videos = action_videos(1);
        let (cards, _) = draw_action_cards(&ctx, &state, &videos, 1, 480.0, Vec::new());
        let pos = cards[0].1.center();
        let mut actions = Vec::new();
        for pressed in [true, false] {
            let (_, emitted) = draw_action_cards(
                &ctx,
                &state,
                &videos,
                1,
                480.0,
                vec![
                    egui::Event::ModifiersChanged(modifiers),
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers,
                    },
                ],
            );
            actions.extend(emitted);
        }
        assert_eq!(actions, vec![Action::OpenVideoTab(videos[0].clone())]);
    }
}

#[test]
fn hover_actions_keep_card_positions_and_ids_stable_across_the_grid() {
    for light in [false, true] {
        for (width, columns) in [(480.0, 1), (960.0, 3), (1512.0, 4)] {
            let ctx = egui::Context::default();
            youtfast_appearance::theme::install_fonts(&ctx);
            let state = State {
                palette: if light {
                    Palette::light()
                } else {
                    Palette::dark()
                },
                ..Default::default()
            };
            youtfast_appearance::theme::apply(&ctx, &state.palette);
            let videos = action_videos(columns * 2);
            let (baseline, _) =
                draw_action_cards(&ctx, &state, &videos, columns, width, Vec::new());
            for &(_, hovered) in &baseline {
                for _ in 0..3 {
                    let (actual, _) = draw_action_cards(
                        &ctx,
                        &state,
                        &videos,
                        columns,
                        width,
                        vec![egui::Event::PointerMoved(hovered.center())],
                    );
                    assert_eq!(
                        actual, baseline,
                        "hover changed grid geometry or IDs: width={width}, light={light}"
                    );
                    for row in actual.chunks(columns) {
                        for pair in row.windows(2) {
                            assert!(pair[0].1.right() <= pair[1].1.left());
                        }
                    }
                }
            }
            let (after, _) = draw_action_cards(
                &ctx,
                &state,
                &videos,
                columns,
                width,
                vec![egui::Event::PointerGone],
            );
            assert_eq!(after, baseline);
        }
    }
}

#[test]
fn video_targets_keep_their_own_actions_without_moving_siblings() {
    for target in ["later", "queue", "channel", "menu", "video"] {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let state = State::default();
        let videos = action_videos(3);
        let (baseline, _) = draw_action_cards(&ctx, &state, &videos, 3, 960.0, Vec::new());
        let (id, rect) = baseline[0];
        let pointer = match target {
            "later" => rect.min + vec2(26.0, 26.0),
            "queue" => rect.min + vec2(62.0, 26.0),
            "channel" => ctx
                .read_response(id.with(("open-channel", "channel-rect")))
                .expect("the channel link must have a hit target")
                .rect
                .center(),
            "menu" => rect.right_bottom() - vec2(16.0, 48.0),
            _ => rect.center(),
        };
        for _ in 0..2 {
            draw_action_cards(
                &ctx,
                &state,
                &videos,
                3,
                960.0,
                vec![egui::Event::PointerMoved(pointer)],
            );
        }
        let mut actions = Vec::new();
        for pressed in [true, false] {
            let (cards, emitted) = draw_action_cards(
                &ctx,
                &state,
                &videos,
                3,
                960.0,
                vec![
                    egui::Event::PointerMoved(pointer),
                    egui::Event::PointerButton {
                        pos: pointer,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            assert_eq!(cards, baseline);
            actions.extend(emitted);
        }
        let expected = match target {
            "later" => vec![Action::ToggleWatchLater(videos[0].clone())],
            "queue" => vec![Action::Enqueue {
                video: videos[0].clone(),
                next: false,
            }],
            "channel" => vec![Action::OpenChannel(Channel {
                id: videos[0].channel_id.clone().unwrap(),
                name: videos[0].channel.clone().unwrap(),
                avatar: None,
            })],
            "menu" => {
                assert!(egui::Popup::is_any_open(&ctx));
                Vec::new()
            }
            _ => vec![Action::Open(videos[0].clone())],
        };
        assert_eq!(actions, expected, "unexpected action for {target}");
    }
}

#[test]
fn the_shorts_crop_is_centered_9_of_16() {
    let uv = super::short_uv();
    // 9:16 tall in a 16:9 source is 81/256 of the width, centered.
    assert!((uv.width() - 81.0 / 256.0).abs() < 1e-6);
    assert!((uv.left() - (1.0 - 81.0 / 256.0) / 2.0).abs() < 1e-6);
    assert_eq!(uv.top(), 0.0);
    assert_eq!(uv.bottom(), 1.0);
}

#[test]
fn card_more_menu_offers_not_interested_and_block_channel_except_on_channel_view() {
    for view in [
        youtfast_core::model::View::Home,
        youtfast_core::model::View::Channel,
    ] {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let state = State {
            view,
            ..State::default()
        };
        let videos = action_videos(1);
        let run_frame = |events: Vec<egui::Event>| {
            let mut actions = Vec::new();
            let mut rect = Rect::NOTHING;
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480.0, 1000.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let response = video_card(
                        ui,
                        &state,
                        &videos[0],
                        None,
                        false,
                        468.0,
                        state.settings.language,
                    );
                    rect = response.rect;
                    video_interactions(ui, &response, &state, &videos[0], &mut actions);
                },
            );
            let texts: Vec<(String, Pos2)> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some((
                        text.galley.text().to_owned(),
                        Rect::from_min_size(text.pos, text.galley.size()).center(),
                    )),
                    _ => None,
                })
                .collect();
            output.textures_delta.clear();
            (rect, texts, actions)
        };

        let (card_rect, _, _) = run_frame(Vec::new());
        let menu_pos = card_rect.right_bottom() - vec2(16.0, 48.0);
        run_frame(vec![egui::Event::PointerMoved(menu_pos)]);
        for pressed in [true, false] {
            run_frame(vec![
                egui::Event::PointerMoved(menu_pos),
                egui::Event::PointerButton {
                    pos: menu_pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        let (_, texts, _) = run_frame(Vec::new());
        let not_interested_pos = texts
            .iter()
            .find(|(label, _)| label == "Not interested")
            .map(|(_, pos)| *pos);
        let block_channel_pos = texts
            .iter()
            .find(|(label, _)| label == "Don't recommend channel")
            .map(|(_, pos)| *pos);

        if view == youtfast_core::model::View::Channel {
            assert!(not_interested_pos.is_none());
            assert!(block_channel_pos.is_none());
        } else {
            let pos = not_interested_pos.expect("Not interested menu item");
            assert!(block_channel_pos.is_some());
            let mut actions = Vec::new();
            for pressed in [true, false] {
                let (_, _, emitted) = run_frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
                actions.extend(emitted);
            }
            assert_eq!(actions, [Action::HideVideo(videos[0].id.clone())]);
        }
    }
}

#[test]
fn dearrow_title_renders_and_hover_shows_original_title() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State::default();
    state.settings.dearrow_titles = true;
    let mut video = Video::from_id("dQw4w9WgXcQ".into());
    video.title = "YOU WON'T BELIEVE THIS!".into();
    state.dearrow.insert(
        video.id.clone(),
        youtfast_youtube::dearrow::Branding {
            title: Some("Clear descriptive title".into()),
            thumbnail: None,
        },
    );

    let (cards, _) = draw_action_cards(&ctx, &state, &[video.clone()], 1, 480.0, Vec::new());
    let pos = cards[0].1.center();
    let mut labels = Vec::new();
    for (idx, time) in [0.0, 1.0, 2.0].into_iter().enumerate() {
        let events = if idx == 0 {
            vec![egui::Event::PointerMoved(pos)]
        } else {
            Vec::new()
        };
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480.0, 600.0))),
                events,
                time: Some(time),
                ..Default::default()
            },
            |ui| {
                let _ = video_card(ui, &state, &video, None, false, 400.0, Locale::English);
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
    assert!(labels.iter().any(|l| l == "Clear descriptive title"));
    assert!(
        labels
            .iter()
            .any(|l| l == "Original title: YOU WON'T BELIEVE THIS!"),
        "hovering a DeArrow-titled card should show the original title; got {labels:?}"
    );
}
