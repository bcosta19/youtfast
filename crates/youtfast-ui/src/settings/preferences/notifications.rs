//! The Notifications group: the check, desktop popups and the interval.

use egui::Ui;
use youtfast_i18n::gettext as tr;

use super::{INTERVAL_PICKER_WIDTH, interval_picker};
use crate::settings::{CONTROL_WIDTH, setting_row, switch, switch_row};
use crate::widgets;
use youtfast_app::{Action, State};

/// The Notifications group: the check, desktop popups, the interval.
pub(crate) fn notifications(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;
    let palette = &state.palette;
    widgets::section(ui, palette, &tr(locale, "Notifications"), None, |ui| {
        widgets::card(ui, palette, |ui| {
            let on = state.settings.alerts;
            if switch_row(
                ui,
                palette,
                &tr(locale, "Check for new uploads"),
                &tr(
                    locale,
                    "Checks the same sources as Home. YouTube's notifications have no API, so the app watches subscribed channels instead.",
                ),
                on,
                &tr(locale, "Check for new uploads"),
            ) {
                actions.push(Action::SetAlerts(!on));
            }
            ui.add_space(12.0);
            let desktop = state.settings.desktop_notifications;
            setting_row(
                ui,
                palette,
                &tr(locale, "Desktop notifications"),
                &tr(
                    locale,
                    "Shows a desktop notification for each new video found.",
                ),
                CONTROL_WIDTH,
                |ui| {
                    // Greyed: it only matters while the checks run.
                    let response = ui
                        .add_enabled_ui(on, |ui| {
                            switch(ui, palette, desktop, &tr(locale, "Desktop notifications"))
                        })
                        .inner;
                    if on && response.clicked() {
                        actions.push(Action::SetDesktopNotifications(!desktop));
                    }
                },
            );
            widgets::hairline_divider(ui, palette);
            let minutes = state.settings.alerts_every_minutes;
            setting_row(
                ui,
                palette,
                &tr(locale, "Check every"),
                &tr(locale, "Time between checks."),
                INTERVAL_PICKER_WIDTH,
                |ui| {
                    if let Some(chosen) =
                        interval_picker(ui, palette, locale, "alerts-interval", minutes)
                    {
                        actions.push(Action::SetAlertsEvery(chosen));
                    }
                },
            );
        });
    });
}
