//! The one-time Downloads notice and the "Download all" confirmation.

use egui::{Align, Layout, RichText, vec2};

use crate::widgets;
use youtfast_app::{Action, State};
use youtfast_appearance::theme;
use youtfast_i18n::{format as trf, gettext as tr};

/// Draws the one-time Downloads notice modal and the "Download all" confirmation modal.
pub(crate) fn modals(ctx: &egui::Context, state: &State, actions: &mut Vec<Action>) {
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
