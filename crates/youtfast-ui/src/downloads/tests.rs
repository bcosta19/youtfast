use super::indicator::top_bar_tooltip;
use super::*;
use egui::Pos2;
use std::path::PathBuf;
use youtfast_app::DownloadStatus;
use youtfast_appearance::theme;
use youtfast_core::download::{DownloadError, DownloadQuality, DownloadTools};

fn sample_record(n: usize, state: DownloadState) -> DownloadRecord {
    let id = format!("{n:011}");
    let mut video = Video::from_id(id.clone());
    video.title = format!("Sample video {n}");
    video.channel = Some("Creator".into());
    DownloadRecord {
        id,
        video,
        quality: DownloadQuality::Video(1080),
        added_at: n as i64,
        state,
        meta: None,
        thumbnail: None,
        subtitles: Vec::new(),
        deletion_retry_files: Vec::new(),
    }
}

#[test]
fn top_bar_indicator_renders_idle_active_waiting_and_unseen_states() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);

    let mut state = State::default();
    state.settings.downloads.notice_accepted = true;
    state.settings.downloads.enabled = true;
    state
        .downloads
        .insert(sample_record(1, DownloadState::Queued));
    state.download_status.insert(
        "00000000001".into(),
        DownloadStatus::Downloading(DownloadProgress {
            downloaded: 5_000_000,
            total: Some(10_000_000),
            speed: Some(1_000_000.0),
            eta: Some(5),
            fraction: Some(0.5),
        }),
    );

    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 80.0))),
            ..Default::default()
        },
        |ui| top_bar_indicator(ui, &mut state, &mut actions),
    );
    // Active badge "1" should be painted.
    let has_badge = output
        .shapes
        .iter()
        .any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "1"));
    output.textures_delta.clear();
    assert!(has_badge);

    // Waiting state tooltip
    assert_eq!(
        top_bar_tooltip(Locale::default(), 0, true, None),
        "Downloads · Waiting for YouTube"
    );
    // Active tooltip includes percentage and ETA
    let active_tip = top_bar_tooltip(Locale::default(), 2, false, Some((0.41, Some(120))));
    assert!(active_tip.contains("2 downloading"));
    assert!(active_tip.contains("41%"));
    assert!(active_tip.contains("2 min left"));
}

#[test]
fn downloads_page_renders_all_sections_and_tool_notices() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);

    let mut state = State::default();
    state.settings.downloads.notice_accepted = true;
    state.settings.downloads.enabled = true;
    state.download_tools = Some(DownloadTools {
        ytdlp: true,
        ffmpeg: false,
    });
    state
        .downloads
        .insert(sample_record(1, DownloadState::Queued));
    state.download_status.insert(
        "00000000001".into(),
        DownloadStatus::Downloading(DownloadProgress {
            downloaded: 2048,
            total: Some(4096),
            speed: Some(1024.0),
            eta: Some(2),
            fraction: Some(0.5),
        }),
    );
    state
        .downloads
        .insert(sample_record(2, DownloadState::Queued));
    state
        .downloads
        .insert(sample_record(3, DownloadState::Paused));
    state.downloads.insert(sample_record(
        4,
        DownloadState::Finished {
            path: PathBuf::from("done.mp4"),
            bytes: 8_388_608,
            finished_at: 100,
        },
    ));
    state.downloads.insert(sample_record(
        5,
        DownloadState::Failed {
            error: DownloadError::Network,
        },
    ));

    let mut actions = Vec::new();
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 1200.0))),
            ..Default::default()
        },
        |ui| show(ui, &state, &mut actions),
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
    for expected in [
        "Downloads",
        "Downloading (1)",
        "Queued (1)",
        "Paused (1)",
        "Finished (1)",
        "Failed (1)",
    ] {
        assert!(
            texts.iter().any(|t| t == expected),
            "missing section {expected:?} in {texts:?}"
        );
    }
    assert!(
        texts.iter().any(|t| t.contains("ffmpeg was not found")),
        "missing ffmpeg notice"
    );
}

#[test]
fn queued_rows_expose_reorder_controls_for_multiple_pending_items() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    theme::install_fonts(&ctx);

    let mut state = State::default();
    state.settings.downloads.notice_accepted = true;
    state.settings.downloads.enabled = true;
    state
        .downloads
        .insert(sample_record(1, DownloadState::Queued));
    state
        .downloads
        .insert(sample_record(2, DownloadState::Queued));

    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1100.0, 900.0))),
            ..Default::default()
        },
        |ui| show(ui, &state, &mut Vec::new()),
    );
    output.textures_delta.clear();
    let tree = output.platform_output.accesskit_update.unwrap();
    for label in ["Move up", "Move down", "Move to top"] {
        assert!(
            tree.nodes
                .iter()
                .any(|(_, node)| node.label() == Some(label)),
            "missing reorder control {label}"
        );
    }
}
