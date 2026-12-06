//! Downloads page, top-bar indicator/popover, batch download button, and modals.

use std::collections::HashSet;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::{Duration, Instant};

use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, Pos2, Rect, RichText, Sense, Stroke, Ui,
    pos2, vec2,
};

use super::{results, widgets, youtube_pause};
use youtfast_app::{Action, DownloadStatus, MAX_BATCH_DOWNLOAD, State};
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme::{self, Palette};
use youtfast_core::download::DownloadProgress;
use youtfast_core::model::Video;
use youtfast_i18n::{Locale, format as trf, gettext as tr};
use youtfast_storage::downloads::{DownloadRecord, DownloadState};

/// Repaint cadence for the top-bar progress ring while transfers are active.
const ACTIVE_REPAINT_INTERVAL: Duration = Duration::from_millis(300);
/// Maximum items listed inside the top-bar downloads popover.
const POPUP_ITEMS_MAX: usize = 5;
/// Uniform row height for virtualized scrolling on the Downloads page.
const ROW_HEIGHT: f32 = 84.0;
const THUMB_SIZE: egui::Vec2 = vec2(116.0, 65.0);

/// Top-bar Downloads indicator button and popover (between Cast and Bell).
pub(super) fn top_bar_indicator(ui: &mut Ui, state: &mut State, actions: &mut Vec<Action>) {
    if !state.settings.downloads.enabled && state.downloads.items.is_empty() {
        return;
    }

    let locale = state.settings.language;
    let palette = state.palette;
    let active_count = state.active_downloads_count();
    let waiting = state.downloads_waiting();
    let unseen = state.downloads_unseen;
    let aggregate = state.aggregate_download_progress();

    if active_count > 0 {
        ui.ctx().request_repaint_after(ACTIVE_REPAINT_INTERVAL);
    }

    let button = widgets::icon_button_lazy(ui, Icon::Download, 20.0, move || {
        top_bar_tooltip(locale, active_count, waiting, aggregate)
    });

    let painter = ui.painter();
    let ring_color = if waiting {
        palette.warning
    } else {
        palette.accent
    };
    if let Some((fraction, _)) = aggregate {
        paint_progress_ring(
            painter,
            button.rect.center(),
            button.rect.width().min(button.rect.height()) * 0.44,
            fraction,
            palette.outline,
            ring_color,
        );
    } else if waiting {
        painter.circle_stroke(
            button.rect.center(),
            button.rect.width().min(button.rect.height()) * 0.44,
            Stroke::new(2.0, palette.warning),
        );
    }

    if active_count > 0 {
        let center = button.rect.right_bottom() + vec2(-6.0, -6.0);
        painter.circle_filled(center, 7.5, ring_color);
        let badge = match active_count {
            1 => "1",
            2 => "2",
            3 => "3",
            4 => "4",
            5 => "5",
            6 => "6",
            7 => "7",
            8 => "8",
            9 => "9",
            _ => "9+",
        };
        painter.text(
            center,
            egui::Align2::CENTER_CENTER,
            badge,
            theme::bold(9.5),
            palette.on_accent,
        );
    } else if unseen {
        painter.circle_filled(
            button.rect.right_top() + vec2(-5.0, 5.0),
            4.0,
            palette.accent,
        );
    }

    let mut open = state.downloads_popup_open;
    if button.clicked() {
        open = !open;
        if open {
            state.downloads_unseen = false;
            state.notifications_popup_open = false;
        } else {
            egui::Popup::close_all(ui.ctx());
        }
    }
    let nested_open = egui::Popup::is_any_open(ui.ctx());
    let popup = egui::Popup::menu(&button)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
        .show(|ui| downloads_popup(ui, state, actions));
    if let Some(popup) = popup
        && !nested_open
        && !egui::Popup::is_any_open(ui.ctx())
        && popup.response.clicked_elsewhere()
        && !button.clicked()
    {
        open = false;
    }
    state.downloads_popup_open = open;
}

fn top_bar_tooltip(
    locale: Locale,
    active_count: usize,
    waiting: bool,
    aggregate: Option<(f32, Option<u64>)>,
) -> String {
    if active_count > 0 {
        let count_s = active_count.to_string();
        let pct_s = aggregate
            .map(|(f, _)| format!("{}%", (f * 100.0).round() as u32))
            .unwrap_or_else(|| "0%".to_owned());
        if let Some(eta) = aggregate.and_then(|(_, eta)| eta) {
            let eta_s = format_eta(locale, eta);
            trf(
                locale,
                "{count} downloading · {percent} · {eta}",
                &[
                    ("count", count_s.as_str()),
                    ("percent", pct_s.as_str()),
                    ("eta", eta_s.as_str()),
                ],
            )
        } else {
            trf(
                locale,
                "{count} downloading · {percent}",
                &[("count", count_s.as_str()), ("percent", pct_s.as_str())],
            )
        }
    } else if waiting {
        tr(locale, "Downloads · Waiting for YouTube").into_owned()
    } else {
        tr(locale, "Downloads").into_owned()
    }
}

fn paint_progress_ring(
    painter: &egui::Painter,
    center: Pos2,
    radius: f32,
    fraction: f32,
    track: Color32,
    accent: Color32,
) {
    painter.circle_stroke(center, radius, Stroke::new(2.0, track));
    let frac = fraction.clamp(0.02, 1.0);
    let steps = ((frac * 32.0).ceil() as usize).max(2);
    let mut points = Vec::with_capacity(steps + 1);
    for i in 0..=steps {
        let angle = -FRAC_PI_2 + TAU * frac * (i as f32 / steps as f32);
        points.push(pos2(
            center.x + radius * angle.cos(),
            center.y + radius * angle.sin(),
        ));
    }
    painter.add(egui::Shape::line(points, Stroke::new(2.2, accent)));
}

fn downloads_popup(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;
    let palette = &state.palette;
    ui.set_width(340.0);
    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);

    ui.horizontal(|ui| {
        ui.label(
            RichText::new(tr(locale, "Downloads").as_ref())
                .font(theme::bold(15.0))
                .color(palette.text),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if state.has_pausable_downloads() {
                if widgets::button(
                    ui,
                    palette,
                    tr(locale, "Pause all").as_ref(),
                    widgets::ButtonStyle::Normal,
                )
                .clicked()
                {
                    actions.push(Action::PauseAllDownloads);
                }
            } else if state.has_resumable_downloads()
                && widgets::button(
                    ui,
                    palette,
                    tr(locale, "Resume all").as_ref(),
                    widgets::ButtonStyle::Normal,
                )
                .clicked()
            {
                actions.push(Action::ResumeAllDownloads);
            }
        });
    });

    ui.separator();

    let items = popup_records(state);
    if items.is_empty() {
        ui.label(
            RichText::new(tr(locale, "No downloads yet").as_ref())
                .font(theme::regular(13.0))
                .color(palette.secondary),
        );
    } else {
        for record in items {
            popup_row(ui, state, record, actions);
        }
    }

    ui.separator();
    ui.horizontal(|ui| {
        if widgets::button(
            ui,
            palette,
            tr(locale, "See all downloads").as_ref(),
            widgets::ButtonStyle::Primary,
        )
        .clicked()
        {
            actions.push(Action::VisitDownloads);
            ui.close();
        }
    });
}

fn popup_records(state: &State) -> Vec<&DownloadRecord> {
    let mut ranked: Vec<(u8, usize, &DownloadRecord)> = state
        .downloads
        .items
        .iter()
        .enumerate()
        .map(|(index, record)| {
            let bucket = match state.download_status.get(&record.id) {
                Some(DownloadStatus::Downloading(_) | DownloadStatus::Merging) => 0,
                Some(DownloadStatus::Waiting) => 1,
                None => match record.state {
                    DownloadState::Queued => 2,
                    DownloadState::Paused => 3,
                    DownloadState::Failed { .. } => 4,
                    DownloadState::Finished { .. } => 5,
                },
            };
            (bucket, index, record)
        })
        .collect();
    ranked.sort_by_key(|(bucket, index, record)| {
        let tie = if *bucket >= 4 {
            -record.added_at
        } else {
            *index as i64
        };
        (*bucket, tie)
    });
    ranked
        .into_iter()
        .take(POPUP_ITEMS_MAX)
        .map(|(_, _, record)| record)
        .collect()
}

fn popup_row(ui: &mut Ui, state: &State, record: &DownloadRecord, actions: &mut Vec<Action>) {
    let locale = state.settings.language;
    let palette = &state.palette;
    let status = state.download_status.get(&record.id);

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 72.0).max(120.0));
            ui.add(
                egui::Label::new(
                    RichText::new(display_title(record))
                        .font(theme::medium(13.0))
                        .color(palette.text),
                )
                .truncate(),
            );
            if let Some(DownloadStatus::Downloading(progress)) = status {
                paint_progress_bar(
                    ui,
                    palette,
                    progress.fraction.unwrap_or(0.0),
                    palette.accent,
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(format_progress_line(locale, *progress))
                            .font(theme::regular(11.5))
                            .color(palette.secondary),
                    )
                    .truncate(),
                );
            } else if let Some(DownloadStatus::Merging) = status {
                paint_progress_bar(ui, palette, 0.99, palette.accent);
                ui.label(
                    RichText::new(tr(locale, "Merging streams…").as_ref())
                        .font(theme::regular(11.5))
                        .color(palette.secondary),
                );
            } else if let Some(DownloadStatus::Waiting) = status {
                ui.label(
                    RichText::new(tr(locale, "Waiting for YouTube").as_ref())
                        .font(theme::regular(11.5))
                        .color(palette.warning),
                );
            } else {
                ui.add(
                    egui::Label::new(
                        RichText::new(record_subtitle(locale, record))
                            .font(theme::regular(11.5))
                            .color(if matches!(record.state, DownloadState::Failed { .. }) {
                                palette.red
                            } else {
                                palette.secondary
                            }),
                    )
                    .truncate(),
                );
            }
        });

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if state.deleting.contains(&record.id) {
                ui.label(tr(locale, "Deleting…").as_ref());
                return;
            }
            match (status, &record.state) {
                (Some(_), _) | (None, DownloadState::Queued) => {
                    if widgets::icon_button(ui, Icon::Close, 16.0, tr(locale, "Cancel").as_ref())
                        .clicked()
                    {
                        actions.push(Action::CancelDownload(record.id.clone()));
                    }
                    if widgets::icon_button(ui, Icon::Pause, 16.0, tr(locale, "Pause").as_ref())
                        .clicked()
                    {
                        actions.push(Action::PauseDownload(record.id.clone()));
                    }
                }
                (None, DownloadState::Paused) => {
                    if widgets::icon_button(ui, Icon::Close, 16.0, tr(locale, "Cancel").as_ref())
                        .clicked()
                    {
                        actions.push(Action::CancelDownload(record.id.clone()));
                    }
                    if widgets::icon_button(ui, Icon::Play, 16.0, tr(locale, "Resume").as_ref())
                        .clicked()
                    {
                        actions.push(Action::ResumeDownload(record.id.clone()));
                    }
                }
                (None, DownloadState::Finished { .. }) => {
                    if widgets::icon_button(ui, Icon::Play, 16.0, tr(locale, "Watch").as_ref())
                        .clicked()
                    {
                        actions.push(Action::PlayDownload(record.id.clone()));
                        ui.close();
                    }
                }
                (None, DownloadState::Failed { .. }) => {
                    if widgets::icon_button(ui, Icon::Refresh, 16.0, tr(locale, "Retry").as_ref())
                        .clicked()
                    {
                        actions.push(Action::RetryDownload(record.id.clone()));
                    }
                }
            }
        });
    });
}

/// Full `View::Downloads` page.
pub(super) fn show(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;
    let palette = &state.palette;

    results::panel(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            results::title(
                ui,
                state,
                tr(locale, "Downloads").as_ref(),
                Some(state.downloads.items.len()),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if state.clear_finished_confirmation_count().is_none()
                    && state.has_finished_downloads()
                    && widgets::button(
                        ui,
                        palette,
                        tr(locale, "Clear finished").as_ref(),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                {
                    actions.push(Action::ClearFinishedDownloads);
                }
                if state.has_resumable_downloads()
                    && state.settings.downloads.enabled
                    && widgets::button(
                        ui,
                        palette,
                        tr(locale, "Resume all").as_ref(),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                {
                    actions.push(Action::ResumeAllDownloads);
                }
                if state.has_pausable_downloads()
                    && widgets::button(
                        ui,
                        palette,
                        tr(locale, "Pause all").as_ref(),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                {
                    actions.push(Action::PauseAllDownloads);
                }
            });
        });

        if let Some(count) = state.clear_finished_confirmation_count() {
            let question = youtfast_i18n::ngettext(
                locale,
                "Delete the files for {count} finished download?",
                "Delete the files for {count} finished downloads?",
                count,
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(youtfast_i18n::interpolate(
                        &question,
                        &[("count", &count.to_string())],
                    ))
                    .color(palette.text),
                );
                if widgets::button(
                    ui,
                    palette,
                    &tr(locale, "Delete"),
                    widgets::ButtonStyle::Primary,
                )
                .clicked()
                {
                    actions.push(Action::ConfirmClearFinishedDownloads);
                }
                if widgets::button(
                    ui,
                    palette,
                    &tr(locale, "Cancel"),
                    widgets::ButtonStyle::Normal,
                )
                .clicked()
                    || ui.input(|input| input.key_pressed(egui::Key::Escape))
                {
                    actions.push(Action::CancelClearFinishedDownloads);
                }
            });
        }

        ui.add_space(6.0);
        let folder = state.settings.downloads.folder();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 4.0);
            ui.add(Icon::FolderOpen.image(palette.secondary, 16.0));
            ui.label(
                RichText::new(folder.display().to_string())
                    .font(theme::regular(13.0))
                    .color(palette.secondary),
            );
            if widgets::button(
                ui,
                palette,
                tr(locale, "Open folder").as_ref(),
                widgets::ButtonStyle::Normal,
            )
            .clicked()
            {
                actions.push(Action::OpenDownloadsFolder);
            }
            if widgets::button(
                ui,
                palette,
                tr(locale, "Change").as_ref(),
                widgets::ButtonStyle::Normal,
            )
            .clicked()
            {
                actions.push(Action::PickDownloadFolder);
            }
        });

        if let Some(tools) = state.download_tools {
            if !tools.ytdlp {
                ui.add_space(8.0);
                notice_banner(
                    ui,
                    palette,
                    palette.red,
                    tr(locale, "Install yt-dlp to download videos.").as_ref(),
                    None,
                );
            } else if !tools.ffmpeg {
                ui.add_space(8.0);
                notice_banner(
                    ui,
                    palette,
                    palette.warning,
                    tr(
                        locale,
                        "ffmpeg was not found. Only 360p (single file) and Audio only downloads are available.",
                    )
                    .as_ref(),
                    None,
                );
            }
        }

        if state.downloads_waiting() {
            ui.add_space(8.0);
            let now = Instant::now();
            let can_retry = youtube_pause::retry_enabled(state.youtube_requests, now);
            let hint = youtube_pause::retry_hint(ui.ctx(), state, now);
            let text = match hint {
                Some(hint) => format!("{} · {hint}", tr(locale, "Waiting for YouTube")),
                None => tr(locale, "Waiting for YouTube").into_owned(),
            };
            notice_banner(
                ui,
                palette,
                palette.warning,
                &text,
                Some((can_retry, tr(locale, "Try now").into_owned(), actions)),
            );
        }

        ui.add_space(12.0);

        let rows = build_section_rows(state);
        if rows.is_empty() {
            let empty_msg = if state.settings.downloads.enabled {
                tr(
                    locale,
                    "Download videos from their watch page or card menu.",
                )
            } else {
                tr(locale, "Enable downloads in Settings to save videos.")
            };
            results::nothing(ui, state, empty_msg.as_ref());
            return;
        }

        egui::ScrollArea::vertical()
            .id_salt("downloads-page-list")
            .auto_shrink(false)
            .show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
                for row in &rows[range] {
                    match row {
                        ListRow::Header(title, count) => {
                            let (rect, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), ROW_HEIGHT),
                                Sense::hover(),
                            );
                            let mut child = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect)
                                    .layout(Layout::left_to_right(Align::BOTTOM)),
                            );
                            child.add_space(4.0);
                            child.label(
                                RichText::new(format!("{} ({count})", tr(locale, title)))
                                    .font(theme::bold(16.0))
                                    .color(palette.text),
                            );
                        }
                        ListRow::Item { index, queued_pos } => {
                            let record = &state.downloads.items[*index];
                            let (rect, _) = ui.allocate_exact_size(
                                vec2(ui.available_width(), ROW_HEIGHT),
                                Sense::hover(),
                            );
                            let mut child = ui.new_child(
                                egui::UiBuilder::new()
                                    .max_rect(rect.shrink2(vec2(0.0, 4.0)))
                                    .layout(Layout::left_to_right(Align::Center)),
                            );
                            download_page_row(&mut child, state, record, *queued_pos, actions);
                        }
                    }
                }
            });
    });
}

#[derive(Clone, Debug)]
struct DownloadDrag(String);

enum ListRow {
    Header(&'static str, usize),
    Item {
        index: usize,
        queued_pos: Option<(usize, usize)>,
    },
}

fn build_section_rows(state: &State) -> Vec<ListRow> {
    let mut active = Vec::new();
    let mut queued = Vec::new();
    let mut paused = Vec::new();
    let mut finished = Vec::new();
    let mut failed = Vec::new();
    let mut deleting = Vec::new();

    for (index, record) in state.downloads.items.iter().enumerate() {
        if state.deleting.contains(&record.id) {
            deleting.push(index);
        } else if state.download_status.contains_key(&record.id) {
            active.push(index);
        } else {
            match record.state {
                DownloadState::Queued => queued.push(index),
                DownloadState::Paused => paused.push(index),
                DownloadState::Finished { .. } => finished.push(index),
                DownloadState::Failed { .. } => failed.push(index),
            }
        }
    }
    // Show newest finished/failed first.
    finished.reverse();
    failed.reverse();

    let mut rows = Vec::new();
    for (title, list, is_queued) in [
        ("Downloading", active, false),
        ("Queued", queued, true),
        ("Paused", paused, false),
        ("Finished", finished, false),
        ("Failed", failed, false),
        ("Deleting…", deleting, false),
    ] {
        if !list.is_empty() {
            let len = list.len();
            rows.push(ListRow::Header(title, len));
            for (pos, idx) in list.into_iter().enumerate() {
                rows.push(ListRow::Item {
                    index: idx,
                    queued_pos: is_queued.then_some((pos, len)),
                });
            }
        }
    }
    rows
}

fn download_page_row(
    ui: &mut Ui,
    state: &State,
    record: &DownloadRecord,
    queued_pos: Option<(usize, usize)>,
    actions: &mut Vec<Action>,
) {
    let locale = state.settings.language;
    let palette = &state.palette;
    let status = state.download_status.get(&record.id);
    let deleting = state.deleting.contains(&record.id);
    let reorderable = queued_pos.is_some_and(|(_, len)| len > 1);

    let row = Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .stroke(Stroke::new(1.0, palette.outline))
        .inner_margin(Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = vec2(12.0, 4.0);
                let thumb = ui.add(
                    youtfast_app::images::remote(ui, &record.video.thumbnail())
                        .fit_to_exact_size(THUMB_SIZE)
                        .corner_radius(CornerRadius::same(6)),
                );
                if !deleting
                    && matches!(record.state, DownloadState::Finished { .. })
                    && thumb.clicked()
                {
                    actions.push(Action::PlayDownload(record.id.clone()));
                }

                let action_reserve = match (status, &record.state) {
                    (None, DownloadState::Finished { .. }) => 290.0,
                    (None, DownloadState::Queued) if reorderable => 360.0,
                    _ => 170.0,
                };
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - action_reserve).max(140.0));
                    ui.add(
                        egui::Label::new(
                            RichText::new(display_title(record))
                                .font(theme::medium(14.0))
                                .color(palette.text),
                        )
                        .truncate(),
                    );
                    if let Some(channel) = &record.video.channel {
                        ui.add(
                            egui::Label::new(
                                RichText::new(channel)
                                    .font(theme::regular(12.0))
                                    .color(palette.secondary),
                            )
                            .truncate(),
                        );
                    }
                    match status {
                        Some(DownloadStatus::Downloading(progress)) => {
                            paint_progress_bar(
                                ui,
                                palette,
                                progress.fraction.unwrap_or(0.0),
                                palette.accent,
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "{} · {}",
                                        tr(locale, record.quality.label()),
                                        format_progress_line(locale, *progress)
                                    ))
                                    .font(theme::regular(12.0))
                                    .color(palette.secondary),
                                )
                                .truncate(),
                            );
                        }
                        Some(DownloadStatus::Merging) => {
                            paint_progress_bar(ui, palette, 0.99, palette.accent);
                            ui.label(
                                RichText::new(format!(
                                    "{} · {}",
                                    tr(locale, record.quality.label()),
                                    tr(locale, "Merging streams…")
                                ))
                                .font(theme::regular(12.0))
                                .color(palette.secondary),
                            );
                        }
                        Some(DownloadStatus::Waiting) => {
                            ui.label(
                                RichText::new(format!(
                                    "{} · {}",
                                    tr(locale, record.quality.label()),
                                    tr(locale, "Waiting for YouTube")
                                ))
                                .font(theme::regular(12.0))
                                .color(palette.warning),
                            );
                        }
                        None => {
                            let color = if matches!(record.state, DownloadState::Failed { .. }) {
                                palette.red
                            } else {
                                palette.secondary
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(record_subtitle(locale, record))
                                        .font(theme::regular(12.0))
                                        .color(color),
                                )
                                .truncate(),
                            );
                        }
                    }
                });

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                    if deleting {
                        return;
                    }
                    match (status, &record.state) {
                        (Some(_), _) | (None, DownloadState::Queued) => {
                            if widgets::button(
                                ui,
                                palette,
                                tr(locale, "Remove").as_ref(),
                                widgets::ButtonStyle::Normal,
                            )
                            .clicked()
                            {
                                actions.push(Action::RemoveDownload {
                                    id: record.id.clone(),
                                    delete_file: false,
                                });
                            }
                            if widgets::button(
                                ui,
                                palette,
                                tr(locale, "Pause").as_ref(),
                                widgets::ButtonStyle::Normal,
                            )
                            .clicked()
                            {
                                actions.push(Action::PauseDownload(record.id.clone()));
                            }
                            if let Some((pos, len)) = queued_pos
                                && len > 1
                            {
                                ui.add_enabled_ui(pos + 1 < len, |ui| {
                                    if widgets::icon_button(
                                        ui,
                                        Icon::ChevronDown,
                                        16.0,
                                        tr(locale, "Move down").as_ref(),
                                    )
                                    .clicked()
                                    {
                                        actions.push(Action::MoveDownload {
                                            id: record.id.clone(),
                                            to: pos + 1,
                                        });
                                    }
                                });
                                ui.add_enabled_ui(pos > 0, |ui| {
                                    if widgets::icon_button(
                                        ui,
                                        Icon::ChevronUp,
                                        16.0,
                                        tr(locale, "Move up").as_ref(),
                                    )
                                    .clicked()
                                    {
                                        actions.push(Action::MoveDownload {
                                            id: record.id.clone(),
                                            to: pos - 1,
                                        });
                                    }
                                });
                                ui.add_enabled_ui(pos > 0, |ui| {
                                    if widgets::button(
                                        ui,
                                        palette,
                                        tr(locale, "Move to top").as_ref(),
                                        widgets::ButtonStyle::Normal,
                                    )
                                    .clicked()
                                    {
                                        actions.push(Action::MoveDownload {
                                            id: record.id.clone(),
                                            to: 0,
                                        });
                                    }
                                });
                                let handle = ui
                                    .add(
                                        Icon::More
                                            .image(palette.secondary, 16.0)
                                            .sense(Sense::drag()),
                                    )
                                    .on_hover_text(tr(locale, "Drag to reorder").as_ref());
                                handle.dnd_set_drag_payload(DownloadDrag(record.id.clone()));
                            }
                        }
                        (None, DownloadState::Paused) => {
                            if widgets::button(
                                ui,
                                palette,
                                tr(locale, "Remove").as_ref(),
                                widgets::ButtonStyle::Normal,
                            )
                            .clicked()
                            {
                                actions.push(Action::RemoveDownload {
                                    id: record.id.clone(),
                                    delete_file: false,
                                });
                            }
                            if state.settings.downloads.enabled
                                && widgets::button(
                                    ui,
                                    palette,
                                    tr(locale, "Resume").as_ref(),
                                    widgets::ButtonStyle::Primary,
                                )
                                .clicked()
                            {
                                actions.push(Action::ResumeDownload(record.id.clone()));
                            }
                        }
                        (None, DownloadState::Finished { .. }) => {
                            if widgets::icon_button(
                                ui,
                                Icon::Trash,
                                16.0,
                                tr(locale, "Delete file").as_ref(),
                            )
                            .clicked()
                            {
                                actions.push(Action::RemoveDownload {
                                    id: record.id.clone(),
                                    delete_file: true,
                                });
                            }
                            if widgets::icon_button(
                                ui,
                                Icon::Close,
                                16.0,
                                tr(locale, "Remove from list").as_ref(),
                            )
                            .clicked()
                            {
                                actions.push(Action::RemoveDownload {
                                    id: record.id.clone(),
                                    delete_file: false,
                                });
                            }
                            if widgets::icon_button(
                                ui,
                                Icon::FolderOpen,
                                16.0,
                                tr(locale, "Show in folder").as_ref(),
                            )
                            .clicked()
                            {
                                actions.push(Action::ShowDownloadInFolder(record.id.clone()));
                            }
                            if widgets::button(
                                ui,
                                palette,
                                tr(locale, "Watch").as_ref(),
                                widgets::ButtonStyle::Primary,
                            )
                            .clicked()
                            {
                                actions.push(Action::PlayDownload(record.id.clone()));
                            }
                        }
                        (None, DownloadState::Failed { .. }) => {
                            if widgets::button(
                                ui,
                                palette,
                                tr(locale, "Remove").as_ref(),
                                widgets::ButtonStyle::Normal,
                            )
                            .clicked()
                            {
                                actions.push(Action::RemoveDownload {
                                    id: record.id.clone(),
                                    delete_file: false,
                                });
                            }
                            if state.settings.downloads.enabled
                                && widgets::button(
                                    ui,
                                    palette,
                                    tr(locale, "Retry").as_ref(),
                                    widgets::ButtonStyle::Primary,
                                )
                                .clicked()
                            {
                                actions.push(Action::RetryDownload(record.id.clone()));
                            }
                        }
                    }
                });
            });
        });
    if let Some((pos, len)) = queued_pos
        && len > 1
    {
        if row.response.dnd_hover_payload::<DownloadDrag>().is_some() {
            ui.painter().hline(
                row.response.rect.x_range(),
                row.response.rect.top(),
                Stroke::new(2.0, palette.accent),
            );
        }
        if let Some(payload) = row.response.dnd_release_payload::<DownloadDrag>()
            && payload.0 != record.id
        {
            actions.push(Action::MoveDownload {
                id: payload.0.clone(),
                to: pos,
            });
        }
    }
}

fn notice_banner(
    ui: &mut Ui,
    palette: &Palette,
    accent: Color32,
    text: &str,
    retry: Option<(bool, String, &mut Vec<Action>)>,
) {
    Frame::new()
        .fill(palette.surface)
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .stroke(Stroke::new(1.0, accent))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.add(Icon::Alert.image(accent, 16.0));
                ui.label(
                    RichText::new(text)
                        .font(theme::regular(13.0))
                        .color(palette.text),
                );
                if let Some((enabled, label, actions)) = retry {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add_enabled_ui(enabled, |ui| {
                                widgets::button(ui, palette, &label, widgets::ButtonStyle::Normal)
                            })
                            .inner
                            .clicked()
                        {
                            actions.push(Action::RetryDownloadsNow);
                        }
                    });
                }
            });
        });
}

/// Reusable "Download all (N)" button for playlists, Watch later, and channel Videos.
pub(crate) fn download_all_button<V: std::borrow::Borrow<Video>>(
    ui: &mut Ui,
    state: &State,
    videos: &[V],
    actions: &mut Vec<Action>,
) {
    if !state.settings.downloads.enabled {
        return;
    }
    let count = eligible_batch_count(state, videos);
    if count == 0 {
        return;
    }
    let locale = state.settings.language;
    let label = trf(
        locale,
        "Download all ({count})",
        &[("count", &count.to_string())],
    );
    if widgets::button(ui, &state.palette, &label, widgets::ButtonStyle::Normal).clicked() {
        actions.push(Action::DownloadAll {
            videos: videos.iter().map(|v| v.borrow().clone()).collect(),
            quality: None,
        });
    }
}

/// Counts how many videos in `videos` are eligible for a new batch download.
pub(crate) fn eligible_batch_count<V: std::borrow::Borrow<Video>>(
    state: &State,
    videos: &[V],
) -> usize {
    let mut seen = HashSet::new();
    let mut count = 0usize;
    for video in videos {
        if count >= MAX_BATCH_DOWNLOAD {
            break;
        }
        let video = video.borrow();
        if !state.batch_download_eligible(video) || !seen.insert(video.id.as_str()) {
            continue;
        }
        count += 1;
    }
    count
}

/// Draws the one-time Downloads notice modal and the "Download all" confirmation modal.
pub(super) fn modals(ctx: &egui::Context, state: &State, actions: &mut Vec<Action>) {
    if state.downloads_notice_open {
        notice_modal(ctx, state, actions);
    } else if let Some(batch) = &state.pending_download_all {
        confirm_download_all_modal(ctx, state, batch.videos.len(), batch.quality, actions);
    }
}

fn notice_modal(ctx: &egui::Context, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;
    let palette = &state.palette;
    egui::Window::new(tr(locale, "Enable downloads").as_ref())
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .default_width(440.0)
        .max_width(440.0)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 12.0);
            ui.add(
                egui::Label::new(
                    RichText::new(tr(
                        locale,
                        "Download only what you have the right to keep: your own uploads, Creative Commons or public-domain videos. YouTube's terms do not allow downloading other content.",
                    ))
                    .font(theme::regular(14.0))
                    .color(palette.text),
                )
                .wrap(),
            );
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::button(
                        ui,
                        palette,
                        tr(locale, "I understand").as_ref(),
                        widgets::ButtonStyle::Primary,
                    )
                    .clicked()
                    {
                        actions.push(Action::AcceptDownloadsNotice);
                    }
                    if widgets::button(
                        ui,
                        palette,
                        tr(locale, "Cancel").as_ref(),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                    {
                        actions.push(Action::CancelDownloadsNotice);
                    }
                });
            });
        });
}

fn confirm_download_all_modal(
    ctx: &egui::Context,
    state: &State,
    count: usize,
    quality: youtfast_core::download::DownloadQuality,
    actions: &mut Vec<Action>,
) {
    let locale = state.settings.language;
    let palette = &state.palette;
    let quality_label = tr(locale, quality.label());
    let parallel = state.settings.downloads.parallel;
    let message = if parallel <= 1 {
        trf(
            locale,
            "{count} videos will be queued in {quality} and download one at a time.",
            &[
                ("count", &count.to_string()),
                ("quality", quality_label.as_ref()),
            ],
        )
    } else {
        trf(
            locale,
            "{count} videos will be queued in {quality} ({parallel} at a time).",
            &[
                ("count", &count.to_string()),
                ("quality", quality_label.as_ref()),
                ("parallel", &parallel.to_string()),
            ],
        )
    };

    egui::Window::new(tr(locale, "Download all").as_ref())
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, vec2(0.0, 0.0))
        .default_width(420.0)
        .max_width(420.0)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 12.0);
            ui.add(
                egui::Label::new(
                    RichText::new(message)
                        .font(theme::regular(14.0))
                        .color(palette.text),
                )
                .wrap(),
            );
            ui.horizontal(|ui| {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::button(
                        ui,
                        palette,
                        tr(locale, "Download").as_ref(),
                        widgets::ButtonStyle::Primary,
                    )
                    .clicked()
                    {
                        actions.push(Action::ConfirmDownloadAll);
                    }
                    if widgets::button(
                        ui,
                        palette,
                        tr(locale, "Cancel").as_ref(),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                    {
                        actions.push(Action::CancelDownloadAll);
                    }
                });
            });
        });
}

fn paint_progress_bar(ui: &mut Ui, palette: &Palette, fraction: f32, fill: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.0), Sense::hover());
    let radius = CornerRadius::same(2);
    ui.painter().rect_filled(rect, radius, palette.outline);
    let filled_width = (rect.width() * fraction.clamp(0.0, 1.0)).max(0.0);
    if filled_width > 0.0 {
        let filled = Rect::from_min_size(rect.min, vec2(filled_width, rect.height()));
        ui.painter().rect_filled(filled, radius, fill);
    }
}

fn display_title(record: &DownloadRecord) -> &str {
    if record.video.title.is_empty() {
        &record.id
    } else {
        &record.video.title
    }
}

fn record_subtitle(locale: Locale, record: &DownloadRecord) -> String {
    let quality = tr(locale, record.quality.label());
    match &record.state {
        DownloadState::Queued => format!("{quality} · {}", tr(locale, "Queued")),
        DownloadState::Paused => format!("{quality} · {}", tr(locale, "Paused")),
        DownloadState::Finished { bytes, .. } => {
            if *bytes > 0 {
                format!("{quality} · {}", format_bytes(*bytes))
            } else {
                quality.into_owned()
            }
        }
        DownloadState::Failed { error } => {
            format!("{quality} · {}", tr(locale, error.message()))
        }
    }
}

fn format_progress_line(locale: Locale, progress: DownloadProgress) -> String {
    let mut parts = Vec::with_capacity(4);
    if let Some(fraction) = progress.fraction {
        parts.push(format!("{}%", (fraction * 100.0).round() as u32));
    }
    match progress.total {
        Some(total) if total > 0 => {
            parts.push(trf(
                locale,
                "{downloaded} of {total}",
                &[
                    ("downloaded", &format_bytes(progress.downloaded)),
                    ("total", &format_bytes(total)),
                ],
            ));
        }
        _ if progress.downloaded > 0 => {
            parts.push(format_bytes(progress.downloaded));
        }
        _ => {}
    }
    if let Some(speed) = progress.speed.filter(|s| s.is_finite() && *s > 0.0) {
        parts.push(format!("{}/s", format_bytes(speed.round() as u64)));
    }
    if let Some(eta) = progress.eta {
        parts.push(format_eta(locale, eta));
    }
    parts.join(" · ")
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.1} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.0} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

fn format_eta(locale: Locale, seconds: u64) -> String {
    if seconds >= 3600 {
        let hours = seconds / 3600;
        let minutes = (seconds % 3600) / 60;
        trf(
            locale,
            "{hours} h {minutes} min left",
            &[
                ("hours", &hours.to_string()),
                ("minutes", &minutes.to_string()),
            ],
        )
    } else if seconds >= 60 {
        let minutes = seconds.div_ceil(60);
        trf(
            locale,
            "{minutes} min left",
            &[("minutes", &minutes.to_string())],
        )
    } else {
        trf(
            locale,
            "{seconds} s left",
            &[("seconds", &seconds.to_string())],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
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
        let has_badge = output.shapes.iter().any(
            |shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "1"),
        );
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
}
