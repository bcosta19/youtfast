//! The Downloads page: tool notices, sectioned rows, reordering and per-row actions.

use std::time::Instant;

use egui::{
    Align, Color32, CornerRadius, Frame, Layout, Margin, RichText, Sense, Stroke, Ui, vec2,
};

use super::{display_title, format_progress_line, paint_progress_bar, record_subtitle};
use crate::{results, widgets, youtube_pause};
use youtfast_app::{Action, DownloadStatus, State};
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme::{self, Palette};
use youtfast_i18n::gettext as tr;
use youtfast_storage::downloads::{DownloadRecord, DownloadState};

/// Uniform row height for virtualized scrolling on the Downloads page.
const ROW_HEIGHT: f32 = 84.0;
const THUMB_SIZE: egui::Vec2 = vec2(116.0, 65.0);

/// Full `View::Downloads` page.
pub(crate) fn show(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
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
