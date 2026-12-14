use super::*;
use egui::vec2;
use youtfast_app::{Action, State, SyncStatus};
use youtfast_appearance::theme::Palette;
use youtfast_core::model::{SponsorBehavior, SponsorCategory};
use youtfast_storage::settings::{HistorySync, PlaybackBuffer};
use youtfast_storage::sync::SyncNetwork;

fn confirm_popup(
    ctx: &egui::Context,
    actions: &mut Vec<Action>,
    mut draw: impl FnMut(&mut Ui, &mut Vec<Action>),
) {
    assert!(
        actions.is_empty(),
        "the first click must only open the menu"
    );
    let output = ctx.run_ui(egui::RawInput::default(), |ui| draw(ui, actions));
    let mut clear = Vec::new();
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape
            && text.galley.text() == "Clear"
        {
            clear.push(egui::Rect::from_min_size(text.pos, text.galley.size()).center());
        }
    }
    assert_eq!(clear.len(), 2, "the popup needs its own confirmation");
    let pos = clear[1];
    for pressed in [true, false] {
        let _ = ctx.run_ui(
            egui::RawInput {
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
            |ui| draw(ui, actions),
        );
    }
}

#[test]
fn history_reporting_disclosure_is_visible_in_both_themes_and_widths() {
    for light in [false, true] {
        for width in [360.0, 900.0] {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            let mut state = State::default();
            state.settings.history_sync = HistorySync::SendToYoutube;
            state.palette = if light {
                Palette::light()
            } else {
                Palette::dark()
            };
            let mut actions = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| history(ui, &state, &mut actions),
            );
            let labels: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect();
            assert!(labels.contains(&"Merged and sent to YouTube"));
            assert!(labels.contains(&"Combine history and send playback reports to Google from your account. Google may treat this as automated access."));
            assert!(labels.contains(&"Applies to signed-in accounts only."));
            assert!(actions.is_empty());
            output.textures_delta.clear();
        }
    }
}

#[test]
fn playback_buffer_shows_tradeoffs_and_emits_action_on_change() {
    for (buffer, expected_selected, expected_tradeoff) in [
        (
            PlaybackBuffer::Standard,
            "Large — up to 60s (150 / 50 MiB)",
            "Large buffers up to 60s ahead (capped at 150 MiB ahead, 50 MiB back) for smoother playback on unstable connections and quick nearby seeks. Small buffers up to 30s ahead (50 / 20 MiB) for lower RAM and data use.",
        ),
        (
            PlaybackBuffer::Compact,
            "Small — up to 30s (50 / 20 MiB)",
            "Small buffers up to 30s ahead (capped at 50 MiB ahead, 20 MiB back) to keep RAM and data usage low when skipping videos, re-downloading sooner on longer seeks. Large buffers up to 60s ahead (150 / 50 MiB).",
        ),
    ] {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = State::default();
        state.settings.playback_buffer = buffer;
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(900.0, 800.0),
                )),
                ..Default::default()
            },
            |ui| playback(ui, &state, &mut actions),
        );
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(labels.contains(&"Video buffer"));
        assert!(labels.contains(&expected_selected));
        assert!(labels.contains(&expected_tradeoff));
        assert!(actions.is_empty());
        output.textures_delta.clear();
    }
}

#[test]
fn playback_channel_speeds_row_shows_count_and_clears() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);

    let empty_state = State::default();
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(900.0, 800.0),
            )),
            ..Default::default()
        },
        |ui| playback(ui, &empty_state, &mut actions),
    );
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    output.textures_delta.clear();
    assert!(labels.iter().any(|l| l == "Per-channel playback speeds"));
    assert!(labels.iter().any(|l| l == "No channel speeds saved."));
    assert!(actions.is_empty());

    let mut filled_state = State::default();
    filled_state
        .settings
        .set_channel_speed("UC_one".into(), 1.5);
    filled_state
        .settings
        .set_channel_speed("UC_two".into(), 1.25);
    let mut actions = Vec::new();
    let mut clear_pos = None;
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(900.0, 800.0),
            )),
            ..Default::default()
        },
        |ui| playback(ui, &filled_state, &mut actions),
    );
    let mut labels = Vec::new();
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape {
            labels.push(text.galley.text().to_owned());
            if text.galley.text() == "Clear" {
                clear_pos = Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center());
            }
        }
    }
    output.textures_delta.clear();
    assert!(labels.iter().any(|l| l == "2 channels saved."));
    let pos = clear_pos.expect("Clear button should be drawn");

    for pressed in [true, false] {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(900.0, 800.0),
                )),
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
            |ui| playback(ui, &filled_state, &mut actions),
        );
        output.textures_delta.clear();
    }
    confirm_popup(&ctx, &mut actions, |ui, actions| {
        playback(ui, &filled_state, actions)
    });
    assert_eq!(actions, [Action::ClearChannelSpeeds]);
}

#[test]
fn history_backup_and_opml_buttons_render_and_emit_actions() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let state = State::default();

    let render = |events: Vec<egui::Event>, actions: &mut Vec<Action>| {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(900.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ui| history(ui, &state, actions),
        );
        let positions: Vec<(String, egui::Pos2)> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    egui::Rect::from_min_size(text.pos, text.galley.size()).center(),
                )),
                _ => None,
            })
            .collect();
        output.textures_delta.clear();
        positions
    };

    let mut actions = Vec::new();
    let positions = render(Vec::new(), &mut actions);
    assert!(actions.is_empty());
    for expected in [
        "Back up library",
        "Export library (JSON)",
        "Import backup",
        "Export subscriptions",
        "Export OPML",
    ] {
        assert!(
            positions.iter().any(|(label, _)| label == expected),
            "missing label: {expected}"
        );
    }

    for (button, expected_action) in [
        ("Export library (JSON)", Action::ExportLibrary),
        ("Import backup", Action::ImportBackup),
        ("Export OPML", Action::ExportOpml),
    ] {
        let pos = positions
            .iter()
            .find(|(label, _)| label == button)
            .unwrap()
            .1;
        for pressed in [true, false] {
            render(
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                &mut actions,
            );
        }
        assert_eq!(actions, [expected_action]);
        actions.clear();
    }
}

#[test]
fn playback_shows_sponsorblock_category_choices_when_enabled() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);

    let mut state = State::default();
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(900.0, 1200.0),
            )),
            ..Default::default()
        },
        |ui| playback(ui, &state, &mut actions),
    );
    let disabled_labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    output.textures_delta.clear();
    assert!(!disabled_labels.iter().any(|l| l == "Non-music section"));

    state.settings.sponsorblock = true;
    state
        .settings
        .sponsorblock_categories
        .set(SponsorCategory::Filler, SponsorBehavior::Ignore);
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(900.0, 1200.0),
            )),
            ..Default::default()
        },
        |ui| playback(ui, &state, &mut actions),
    );
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    output.textures_delta.clear();
    for cat in SponsorCategory::ALL {
        assert!(
            labels.iter().any(|l| l == cat.display_name()),
            "missing category {}",
            cat.display_name()
        );
    }
    assert!(labels.iter().any(|l| l == "Skip automatically"));
    assert!(labels.iter().any(|l| l == "Show skip button"));
    assert!(labels.iter().any(|l| l == "Ignore"));
}

#[test]
fn history_filters_rows_show_counts_and_emit_clear_and_unblock() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);

    let empty_state = State::default();
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(900.0, 900.0),
            )),
            ..Default::default()
        },
        |ui| history(ui, &empty_state, &mut actions),
    );
    let labels: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        })
        .collect();
    output.textures_delta.clear();
    assert!(labels.iter().any(|l| l == "Hidden videos"));
    assert!(labels.iter().any(|l| l == "No hidden videos."));
    assert!(labels.iter().any(|l| l == "Blocked channels"));
    assert!(labels.iter().any(|l| l == "No blocked channels."));

    let mut filled = State::default();
    filled.library.hide_video("vid00000001".into());
    filled.library.hide_video("vid00000002".into());
    filled.library.block_channel(youtfast_core::model::Channel {
        id: "UC_blocked1".into(),
        name: "Blocked One".into(),
        avatar: None,
    });
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(900.0, 900.0),
            )),
            ..Default::default()
        },
        |ui| history(ui, &filled, &mut Vec::new()),
    );
    let mut clear_pos = None;
    let mut unblock_pos = None;
    let mut labels = Vec::new();
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape {
            labels.push(text.galley.text().to_owned());
            if text.galley.text() == "Clear" {
                clear_pos = Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center());
            } else if text.galley.text() == "Unblock" {
                unblock_pos =
                    Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center());
            }
        }
    }
    output.textures_delta.clear();
    assert!(labels.iter().any(|l| l == "2 videos hidden."));
    assert!(labels.iter().any(|l| l == "1 channel blocked."));
    assert!(labels.iter().any(|l| l == "Blocked One"));

    for (pos, expected) in [
        (clear_pos.expect("Clear button"), Action::ClearHiddenVideos),
        (
            unblock_pos.expect("Unblock button"),
            Action::UnblockChannel("UC_blocked1".into()),
        ),
    ] {
        let mut actions = Vec::new();
        for pressed in [true, false] {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(900.0, 900.0),
                    )),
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
                |ui| history(ui, &filled, &mut actions),
            );
            out.textures_delta.clear();
        }
        if expected == Action::ClearHiddenVideos {
            confirm_popup(&ctx, &mut actions, |ui, actions| {
                history(ui, &filled, actions)
            });
        }
        assert_eq!(actions, [expected]);
    }
}

#[test]
fn dearrow_settings_show_switches_and_video_id_disclosure() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let state = State::default();
    let mut actions = Vec::new();
    let mut titles_pos = None;
    let mut thumbs_pos = None;
    let mut labels = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(900.0, 1200.0),
            )),
            ..Default::default()
        },
        |ui| playback(ui, &state, &mut actions),
    );
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape {
            let label = text.galley.text().to_owned();
            let center = egui::Rect::from_min_size(text.pos, text.galley.size()).center();
            if label == "Community titles (DeArrow)" {
                titles_pos = Some(center);
            } else if label == "Community thumbnails (DeArrow — sends video ID)" {
                thumbs_pos = Some(center);
            }
            labels.push(label);
        }
    }
    output.textures_delta.clear();

    assert!(
        labels.iter().any(|l| l == "Community titles (DeArrow)"),
        "missing DeArrow titles switch"
    );
    assert!(
        labels
            .iter()
            .any(|l| l == "Community thumbnails (DeArrow — sends video ID)"),
        "missing DeArrow thumbnails switch with video ID notice"
    );
    assert!(
        labels
            .iter()
            .any(|l| l.contains("Sends each video's ID directly to dearrow-thumb.ajay.app")),
        "missing DeArrow thumbnails video ID description"
    );
    assert!(actions.is_empty());

    for pos in [titles_pos.unwrap(), thumbs_pos.unwrap()] {
        let mut run = |events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(900.0, 1200.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| playback(ui, &state, &mut actions),
            );
            output.textures_delta.clear();
        };
        run(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            run(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
    }
    assert_eq!(
        actions,
        [
            Action::SetDeArrowTitles(true),
            Action::SetDeArrowThumbnails(true),
        ]
    );
}

#[test]
fn device_sync_switch_hides_controls_when_off_and_emits_enable() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let state = State::default();
    let mut actions = Vec::new();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 1400.0));
    let mut labels = Vec::new();
    let mut switch_pos = None;
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| history(ui, &state, &mut actions),
    );
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape {
            let label = text.galley.text().to_owned();
            if label == "Device sync" {
                switch_pos = Some(egui::Rect::from_min_size(text.pos, text.galley.size()).center());
            }
            labels.push(label);
        }
    }
    output.textures_delta.clear();

    assert!(labels.iter().any(|l| l == "Device sync"));
    assert!(!labels.iter().any(|l| l == "Pairing key"));
    assert!(!labels.iter().any(|l| l == "Other device address"));
    assert!(actions.is_empty());

    let pos = switch_pos.expect("Device sync switch label rendered");
    let mut run = |events: Vec<egui::Event>| {
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| history(ui, &state, &mut actions),
        );
        out.textures_delta.clear();
    };
    run(vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        run(vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
    }
    assert_eq!(actions, [Action::SetDeviceSyncEnabled(true)]);
}

#[test]
fn device_sync_enabled_renders_controls_and_emits_actions() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = State {
        sync_port_draft: "38452".to_owned(),
        sync_addresses: vec![
            youtfast_storage::sync::LocalSyncAddress {
                ip: "100.64.0.10".parse().unwrap(),
                network: SyncNetwork::Tailscale,
            },
            youtfast_storage::sync::LocalSyncAddress {
                ip: "192.168.1.25".parse().unwrap(),
                network: SyncNetwork::LocalNetwork,
            },
        ],
        sync_status: SyncStatus::Idle,
        ..Default::default()
    };
    state.settings.device_sync.enabled = true;
    state.settings.device_sync.pairing_key = youtfast_storage::sync::generate_pairing_key();
    state.settings.device_sync.every_minutes = 15;

    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 1500.0));
    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ui| history(ui, &state, &mut actions),
    );
    let mut positions = std::collections::HashMap::new();
    let mut rects = std::collections::HashMap::new();
    let mut labels = Vec::new();
    for shape in &output.shapes {
        if let egui::Shape::Text(text) = &shape.shape {
            let label = text.galley.text().to_owned();
            let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
            positions.entry(label.clone()).or_insert(rect.center());
            rects.entry(label.clone()).or_insert(rect);
            labels.push(label);
        }
    }
    output.textures_delta.clear();

    assert!(
        !labels
            .iter()
            .any(|label| label.contains(&state.settings.device_sync.pairing_key))
    );
    for expected in [
        "Device sync",
        "This device",
        "100.64.0.10:38452",
        "192.168.1.25:38452",
        "Pairing key",
        "Copy key",
        "New key",
        "Other device address",
        "Listen port",
        "Sync every",
        "Sync status",
        "Ready to sync.",
        "Sync now",
    ] {
        assert!(
            labels.iter().any(|l| l == expected),
            "missing label {expected:?}; got {labels:?}"
        );
    }

    let lan_rect = *rects.get("192.168.1.25:38452").expect("LAN endpoint rect");
    // The copy icon button sits immediately to the right of the endpoint text.
    let lan_copy_btn = egui::pos2(lan_rect.right() + 20.0, lan_rect.center().y);
    let click_targets = [
        *positions
            .get("100.64.0.10:38452")
            .expect("Tailscale endpoint"),
        lan_copy_btn,
        *positions.get("New key").expect("New key"),
        *positions.get("Copy key").expect("Copy key"),
        *positions.get("30 min").expect("30 min"),
        *positions.get("Sync now").expect("Sync now"),
    ];
    for pos in click_targets {
        let mut run = |events: Vec<egui::Event>| {
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| history(ui, &state, &mut actions),
            );
            out.textures_delta.clear();
        };
        run(vec![egui::Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            run(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
    }
    assert_eq!(
        actions,
        [
            Action::CopySyncAddress("100.64.0.10:38452".to_owned()),
            Action::CopySyncAddress("192.168.1.25:38452".to_owned()),
            Action::GenerateDeviceSyncKey,
            Action::CopySyncKey,
            Action::SetDeviceSyncEvery(30),
            Action::SyncDevicesNow,
        ]
    );
}
