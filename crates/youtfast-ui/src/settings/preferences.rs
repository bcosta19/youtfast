//! Playback, History sync, and Notifications settings groups.

mod downloads;
mod history;
mod notifications;
mod playback;
mod sync;

pub(super) use downloads::downloads;
pub(super) use history::history;
pub(super) use notifications::notifications;
pub(super) use playback::playback;

use egui::Ui;
use youtfast_i18n::{Locale, format as trf};

use crate::widgets;
use youtfast_appearance::theme;

/// How often the checks may run, in minutes.
const INTERVALS: [u32; 4] = [5, 15, 30, 60];
const INTERVAL_PICKER_WIDTH: f32 = INTERVALS.len() as f32 * 80.0 - 8.0;

fn interval_picker(
    ui: &mut Ui,
    palette: &theme::Palette,
    locale: Locale,
    id_salt: &'static str,
    minutes: u32,
) -> Option<u32> {
    let labels =
        INTERVALS.map(|value| trf(locale, "{minutes} min", &[("minutes", &value.to_string())]));
    match theme::current_style(ui.ctx()).interval_picker() {
        theme::IntervalPickerStyle::Chips => {
            let palette = widgets::on_card(palette);
            let mut chosen = None;
            // Right to left: add the longest interval first.
            for (value, label) in INTERVALS.into_iter().zip(labels.iter()).rev() {
                if widgets::chip(ui, &palette, label, minutes == value).clicked() {
                    chosen = Some(value);
                }
            }
            chosen
        }
        theme::IntervalPickerStyle::Segmented => {
            let selected = INTERVALS
                .iter()
                .position(|&value| value == minutes)
                .unwrap_or(1);
            let id = ui.make_persistent_id(id_salt);
            let labels = labels.each_ref().map(String::as_str);
            widgets::segmented_control(ui, palette, id, &labels, selected)
                .map(|index| INTERVALS[index])
        }
    }
}

fn button_row_width(ui: &Ui, labels: &[&str]) -> f32 {
    let mut total = 0.0f32;
    for (index, label) in labels.iter().enumerate() {
        if index > 0 {
            total += 8.0;
        }
        let width = (ui
            .painter()
            .layout_no_wrap(
                (*label).to_owned(),
                theme::medium(14.0),
                egui::Color32::WHITE,
            )
            .size()
            .x
            + 28.0)
            .max(34.0);
        total += width;
    }
    total.ceil()
}

#[cfg(test)]
mod tests;
