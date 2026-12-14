//! The top-bar Downloads popover: the latest transfers and a link to the page.

use egui::{Align, Layout, RichText, Ui, vec2};

use super::{display_title, format_progress_line, paint_progress_bar, record_subtitle};
use crate::widgets;
use youtfast_app::{Action, DownloadStatus, State};
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme;
use youtfast_i18n::gettext as tr;
use youtfast_storage::downloads::{DownloadRecord, DownloadState};

/// Maximum items listed inside the top-bar downloads popover.
const POPUP_ITEMS_MAX: usize = 5;

pub(super) fn downloads_popup(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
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
