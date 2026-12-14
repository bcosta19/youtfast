//! The Downloads group: opt-in, folder, quality, concurrency, notifications and tools.

use egui::Ui;
use youtfast_i18n::gettext as tr;

use crate::settings::{CONTROL_WIDTH, combo_width, setting_row, switch_row};
use crate::widgets;
use youtfast_app::{Action, State};

/// The Downloads group: opt-in switch, folder, quality, concurrency, notifications, and tools.
pub(crate) fn downloads(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    use youtfast_core::download::{DownloadQuality, DownloadSpeedLimit};

    let locale = state.settings.language;
    let palette = &state.palette;
    let card = widgets::on_card(palette);
    let dl = &state.settings.downloads;
    let ffmpeg_missing = state.download_tools.is_some_and(|tools| !tools.ffmpeg);

    widgets::section(ui, palette, &tr(locale, "Downloads"), None, |ui| {
        widgets::card(ui, palette, |ui| {
            if switch_row(
                ui,
                palette,
                &tr(locale, "Enable downloads"),
                &tr(
                    locale,
                    "Save local copies of videos for offline playback. Downloads always run signed out.",
                ),
                dl.enabled,
                &tr(locale, "Enable downloads"),
            ) {
                actions.push(Action::SetDownloadsEnabled(!dl.enabled));
            }
            ui.add_space(12.0);
            let folder_display = dl.folder().display().to_string();
            setting_row(
                ui,
                palette,
                &tr(locale, "Download folder"),
                &folder_display,
                120.0,
                |ui| {
                    if widgets::button(
                        ui,
                        &card,
                        &tr(locale, "Change"),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                    {
                        actions.push(Action::PickDownloadFolder);
                    }
                },
            );
            ui.add_space(12.0);
            let effective_quality = state.effective_download_quality(None);
            let quality_width = combo_width(
                ui,
                DownloadQuality::CHOICES
                    .iter()
                    .map(|q| tr(locale, q.label())),
            );
            setting_row(
                ui,
                palette,
                &tr(locale, "Default quality"),
                &tr(
                    locale,
                    "Used by card menus and Download all. Video resolutions above 360p require ffmpeg.",
                ),
                quality_width.max(CONTROL_WIDTH),
                |ui| {
                    egui::ComboBox::from_id_salt("download-quality")
                        .width(quality_width)
                        .selected_text(tr(locale, effective_quality.label()))
                        .show_ui(ui, |ui| {
                            for choice in DownloadQuality::CHOICES {
                                let allowed = !(choice.needs_ffmpeg() && ffmpeg_missing);
                                let mut resp = ui.add_enabled(
                                    allowed,
                                    egui::Button::selectable(
                                        dl.quality == choice,
                                        tr(locale, choice.label()),
                                    ),
                                );
                                if !allowed {
                                    resp = resp.on_disabled_hover_text(tr(
                                        locale,
                                        "Install ffmpeg to merge video and audio.",
                                    ));
                                }
                                if resp.clicked() {
                                    actions.push(Action::SetDownloadQuality(choice));
                                    ui.close();
                                }
                            }
                        });
                },
            );
            ui.add_space(12.0);
            let parallel = dl.parallel.clamp(1, 3);
            setting_row(
                ui,
                palette,
                &tr(locale, "Simultaneous downloads"),
                &tr(
                    locale,
                    "How many videos download at once. Keeping this at 1 reduces the chance of YouTube rate limits.",
                ),
                180.0,
                |ui| {
                    let labels = ["1", "2", "3"];
                    let id = ui.make_persistent_id("download-parallel");
                    if let Some(index) = widgets::segmented_control(
                        ui,
                        palette,
                        id,
                        &labels,
                        usize::from(parallel - 1),
                    ) {
                        actions.push(Action::SetDownloadParallel((index + 1) as u8));
                    }
                },
            );
            ui.add_space(12.0);
            let speed_width = combo_width(
                ui,
                DownloadSpeedLimit::CHOICES
                    .iter()
                    .map(|limit| tr(locale, limit.label())),
            );
            setting_row(
                ui,
                palette,
                &tr(locale, "Speed limit"),
                &tr(
                    locale,
                    "Total download bandwidth cap divided across simultaneous downloads. Applies to jobs started afterwards.",
                ),
                speed_width.max(CONTROL_WIDTH),
                |ui| {
                    egui::ComboBox::from_id_salt("download-speed-limit")
                        .width(speed_width)
                        .selected_text(tr(locale, dl.speed_limit.label()))
                        .show_ui(ui, |ui| {
                            for choice in DownloadSpeedLimit::CHOICES {
                                if ui
                                    .selectable_label(
                                        dl.speed_limit == choice,
                                        tr(locale, choice.label()),
                                    )
                                    .clicked()
                                {
                                    actions.push(Action::SetDownloadSpeedLimit(choice));
                                    ui.close();
                                }
                            }
                        });
                },
            );
            ui.add_space(12.0);
            if switch_row(
                ui,
                palette,
                &tr(locale, "Save subtitles"),
                &tr(
                    locale,
                    "Download captions in your player languages and the original track. Embedded with ffmpeg, or saved as sidecar .vtt files without it.",
                ),
                dl.save_subtitles,
                &tr(locale, "Save subtitles"),
            ) {
                actions.push(Action::SetDownloadSubtitles(!dl.save_subtitles));
            }
            ui.add_space(12.0);
            if switch_row(
                ui,
                palette,
                &tr(locale, "Notify when finished"),
                &tr(
                    locale,
                    "Show a desktop notification when a download finishes.",
                ),
                dl.notify,
                &tr(locale, "Notify when finished"),
            ) {
                actions.push(Action::SetDownloadNotify(!dl.notify));
            }
            ui.add_space(12.0);
            let tools_summary = match state.download_tools {
                Some(tools) => {
                    let ytdlp = if tools.ytdlp {
                        tr(locale, "yt-dlp: found")
                    } else {
                        tr(locale, "yt-dlp: missing")
                    };
                    let ffmpeg = if tools.ffmpeg {
                        tr(locale, "ffmpeg: found")
                    } else {
                        tr(
                            locale,
                            "ffmpeg: missing (needed for 480p, 720p and 1080p downloads)",
                        )
                    };
                    format!("{ytdlp} · {ffmpeg}")
                }
                None => tr(locale, "Checking yt-dlp and ffmpeg…").into_owned(),
            };
            setting_row(
                ui,
                palette,
                &tr(locale, "Required tools"),
                &tools_summary,
                160.0,
                |ui| {
                    if widgets::button(
                        ui,
                        &card,
                        &tr(locale, "Open Downloads"),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                    {
                        actions.push(Action::VisitDownloads);
                    }
                },
            );
        });
    });
}
