//! The top-bar Downloads button: its progress ring, badge, tooltip and popover toggle.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use egui::{Color32, Pos2, Stroke, Ui, pos2, vec2};

use super::format_eta;
use super::popup::downloads_popup;
use crate::widgets;
use youtfast_app::{Action, State};
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme;
use youtfast_i18n::{Locale, format as trf, gettext as tr};

/// Repaint cadence for the top-bar progress ring while transfers are active.
const ACTIVE_REPAINT_INTERVAL: Duration = Duration::from_millis(300);

/// Top-bar Downloads indicator button and popover (between Cast and Bell).
pub(crate) fn top_bar_indicator(ui: &mut Ui, state: &mut State, actions: &mut Vec<Action>) {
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

pub(super) fn top_bar_tooltip(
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
