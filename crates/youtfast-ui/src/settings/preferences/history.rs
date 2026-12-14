//! The History group: account reporting, filters, backups and the device sync card.

use egui::{RichText, Ui};
use youtfast_i18n::{gettext as tr, interpolate, ngettext};

use super::button_row_width;
use super::sync::device_sync_card;
use crate::settings::{CONTROL_WIDTH, combo_width, setting_row};
use crate::widgets;
use youtfast_app::{Action, State};
use youtfast_appearance::theme;
use youtfast_storage::settings::HistorySync;

/// History keeps the account reporting choice visible beside its control.
pub(crate) fn history(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;
    let palette = &state.palette;
    widgets::section(ui, palette, &tr(locale, "History"), None, |ui| {
        widgets::card(ui, palette, |ui| {
            let choices = [
                (HistorySync::Separate, "Separate"),
                (HistorySync::Merged, "Merged in YouTFast"),
                (HistorySync::SendToYoutube, "Merged and sent to YouTube"),
            ];
            let current = state.settings.history_sync;
            let description = match current {
                HistorySync::Separate => {
                    "Keep account and device history separate. Nothing is sent to YouTube."
                }
                HistorySync::Merged => {
                    "Combine account and device history in YouTFast. Nothing is sent to YouTube."
                }
                HistorySync::SendToYoutube => {
                    "Combine history and send playback reports to Google from your account. Google may treat this as automated access."
                }
            };
            let sync_width = combo_width(ui, choices.iter().map(|(_, label)| tr(locale, label)));
            setting_row(
                ui,
                palette,
                &tr(locale, "History sync"),
                &tr(locale, description),
                sync_width.max(CONTROL_WIDTH),
                |ui| {
                    egui::ComboBox::from_id_salt("history-sync")
                        .width(sync_width)
                        .selected_text(tr(
                            locale,
                            choices
                                .iter()
                                .find(|(choice, _)| *choice == current)
                                .unwrap()
                                .1,
                        ))
                        .show_ui(ui, |ui| {
                            for (choice, label) in choices {
                                if ui
                                    .selectable_label(current == choice, tr(locale, label))
                                    .clicked()
                                {
                                    actions.push(Action::SetHistorySync(choice));
                                    ui.close();
                                }
                            }
                        });
                },
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(tr(locale, "Applies to signed-in accounts only."))
                    .font(theme::regular(13.0))
                    .color(palette.secondary),
            );
            ui.add_space(16.0);
            let card = widgets::on_card(palette);
            let export_json = tr(locale, "Export library (JSON)");
            let import_backup = tr(locale, "Import backup");
            let backup_width =
                button_row_width(ui, &[export_json.as_ref(), import_backup.as_ref()])
                    .max(CONTROL_WIDTH);
            setting_row(
                ui,
                palette,
                &tr(locale, "Back up library"),
                &tr(
                    locale,
                    "Export your device subscriptions, watch history with resume positions, and Watch later as JSON, or merge a backup file. Accounts and sessions are never exported.",
                ),
                backup_width,
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if widgets::button(ui, &card, &import_backup, widgets::ButtonStyle::Normal)
                        .clicked()
                    {
                        actions.push(Action::ImportBackup);
                    }
                    if widgets::button(ui, &card, &export_json, widgets::ButtonStyle::Normal)
                        .clicked()
                    {
                        actions.push(Action::ExportLibrary);
                    }
                },
            );
            ui.add_space(12.0);
            let export_opml = tr(locale, "Export OPML");
            let opml_width = button_row_width(ui, &[export_opml.as_ref()]).max(CONTROL_WIDTH);
            setting_row(
                ui,
                palette,
                &tr(locale, "Export subscriptions"),
                &tr(
                    locale,
                    "Export your device subscriptions as an OPML file for RSS readers and other apps.",
                ),
                opml_width,
                |ui| {
                    if widgets::button(ui, &card, &export_opml, widgets::ButtonStyle::Normal)
                        .clicked()
                    {
                        actions.push(Action::ExportOpml);
                    }
                },
            );
            ui.add_space(12.0);
            let card = widgets::on_card(palette);
            let hidden_count = state.library.hidden_videos().len();
            let hidden_text = if hidden_count == 0 {
                tr(locale, "No hidden videos.").into_owned()
            } else {
                let template = ngettext(
                    locale,
                    "{count} video hidden.",
                    "{count} videos hidden.",
                    hidden_count.min(u32::MAX as usize) as u32,
                );
                interpolate(&template, &[("count", &hidden_count.to_string())])
            };
            setting_row(
                ui,
                palette,
                &tr(locale, "Hidden videos"),
                &hidden_text,
                CONTROL_WIDTH,
                |ui| {
                    ui.add_enabled_ui(hidden_count > 0, |ui| {
                        if widgets::confirm_clear(
                            widgets::button(
                                ui,
                                &card,
                                &tr(locale, "Clear"),
                                widgets::ButtonStyle::Normal,
                            ),
                            locale,
                            "Hidden videos",
                        ) {
                            actions.push(Action::ClearHiddenVideos);
                        }
                    });
                },
            );
            ui.add_space(12.0);
            let blocked = state.library.blocked_channels();
            if blocked.is_empty() {
                setting_row(
                    ui,
                    palette,
                    &tr(locale, "Blocked channels"),
                    &tr(locale, "No blocked channels."),
                    CONTROL_WIDTH,
                    |_| {},
                );
            } else {
                let template = ngettext(
                    locale,
                    "{count} channel blocked.",
                    "{count} channels blocked.",
                    blocked.len().min(u32::MAX as usize) as u32,
                );
                let blocked_text = interpolate(&template, &[("count", &blocked.len().to_string())]);
                crate::settings::row_text(
                    ui,
                    palette,
                    &tr(locale, "Blocked channels"),
                    &blocked_text,
                );
                ui.add_space(8.0);
                for channel in blocked.iter().rev() {
                    let name = if channel.name.is_empty() {
                        channel.id.as_str()
                    } else {
                        channel.name.as_str()
                    };
                    ui.push_id(&channel.id, |ui| {
                        setting_row(ui, palette, name, "", CONTROL_WIDTH, |ui| {
                            if widgets::button(
                                ui,
                                &card,
                                &tr(locale, "Unblock"),
                                widgets::ButtonStyle::Normal,
                            )
                            .clicked()
                            {
                                actions.push(Action::UnblockChannel(channel.id.clone()));
                            }
                        });
                    });
                    ui.add_space(4.0);
                }
            }
        });
        ui.add_space(12.0);
        device_sync_card(ui, state, actions);
    });
}
