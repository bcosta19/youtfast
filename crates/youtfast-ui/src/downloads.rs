//! Downloads page, top-bar indicator/popover, batch download button, and modals.

mod indicator;
mod listing;
mod modals;
mod popup;

pub(super) use indicator::top_bar_indicator;
pub(super) use listing::show;
pub(super) use modals::modals;

use std::collections::HashSet;

use egui::{Color32, CornerRadius, Rect, Sense, Ui, vec2};

use crate::widgets;
use youtfast_app::{Action, MAX_BATCH_DOWNLOAD, State};
use youtfast_appearance::theme::Palette;
use youtfast_core::download::DownloadProgress;
use youtfast_core::model::Video;
use youtfast_i18n::{Locale, format as trf, gettext as tr};
use youtfast_storage::downloads::{DownloadRecord, DownloadState};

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
mod tests;
