//! The Subscriptions page and channel card grid shared with discovery.

mod card;

use std::collections::HashMap;

use egui::{RichText, Ui, vec2};
use youtfast_i18n::gettext as tr;

use super::{awaiting_account, controls, filtered_empty_state};
use crate::{results, widgets};
use card::channel_card;
use youtfast_app::{Action, ChannelActivity, State};
use youtfast_appearance::theme;
use youtfast_core::model::{Channel, Listing, Source, SubscriptionSort};

const CHANNEL_CARD_WIDTH: f32 = 360.0;
const CHANNEL_CARD_HEIGHT: f32 = 194.0;
const CHANNEL_GRID_GAP: f32 = 14.0;

pub fn subscriptions(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;
    let activity = state.subscription_activity();
    let total = state.subscription_list().len();

    results::panel(ui, |ui| {
        results::title(ui, state, tr(locale, "Subscriptions").as_ref(), Some(total));
        controls(ui, state, actions, |ui, actions| {
            if widgets::button(
                ui,
                &state.palette,
                tr(locale, "Import from Takeout").as_ref(),
                widgets::ButtonStyle::Normal,
            )
            .on_hover_text(
                tr(
                    locale,
                    "Adds channels from a Takeout subscriptions.csv to this device",
                )
                .as_ref(),
            )
            .clicked()
            {
                actions.push(Action::ImportTakeout);
            }
        });
        let has_items = total > 0 || !state.subscriptions_query.is_empty();
        let ready_account = matches!(
            (state.source(), &state.account_subscriptions),
            (Source::Account, Listing::Ready(channels))
                if !(channels.is_empty() && state.subscriptions_more.is_none())
        );
        let ready_device =
            state.source() == Source::Device && !state.library.subscriptions().is_empty();
        let visible = (ready_account || ready_device)
            .then(|| state.visible_subscriptions_with_activity(&activity));
        if has_items {
            subscription_toolbar(
                ui,
                state,
                &activity,
                total,
                visible.as_deref().map(<[_]>::len),
                actions,
            );
        }
        match state.source() {
            Source::Account => match &state.account_subscriptions {
                Listing::Idle => {}
                Listing::Loading => results::loading(ui, state, "subscriptions"),
                Listing::Failed(error) => results::failed(ui, state, error, actions),
                Listing::Ready(channels)
                    if channels.is_empty() && state.subscriptions_more.is_none() =>
                {
                    results::nothing(
                        ui,
                        state,
                        tr(locale, "The account's subscriptions").as_ref(),
                    );
                }
                Listing::Ready(_) => {
                    let visible = visible.expect("ready account has visible subscriptions");
                    subscription_body(ui, state, &visible, &activity, false, true, actions);
                }
            },
            Source::Device
                if state.library.subscriptions().is_empty() && awaiting_account(state) =>
            {
                results::loading(ui, state, "subscriptions")
            }
            Source::Device if state.library.subscriptions().is_empty() => results::nothing(
                ui,
                state,
                tr(locale, "Subscribe from a video's page or import a Takeout").as_ref(),
            ),
            Source::Device => {
                let visible = visible.expect("ready device has visible subscriptions");
                subscription_body(ui, state, &visible, &activity, true, false, actions);
            }
        }
    });
}

fn subscription_toolbar(
    ui: &mut Ui,
    state: &State,
    activity: &HashMap<&str, ChannelActivity<'_>>,
    total: usize,
    visible_count: Option<usize>,
    actions: &mut Vec<Action>,
) {
    let locale = state.settings.language;
    let palette = &state.palette;
    let active_channels = state
        .subscription_list()
        .iter()
        .filter(|channel| {
            !state.library.is_channel_blocked(&channel.id)
                && activity
                    .get(channel.id.as_str())
                    .is_some_and(|act| act.recent_count > 0)
        })
        .count();

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
        let mut query = state.subscriptions_query.clone();
        widgets::search_field(
            ui,
            palette,
            &mut query,
            tr(locale, "Filter channels").as_ref(),
            locale,
            widgets::SearchField::new(
                egui::Id::unique("subscriptions search"),
                260.0_f32.min(ui.available_width()),
            ),
        );
        if query != state.subscriptions_query {
            actions.push(Action::SetSubscriptionsQuery(query));
        }
        ui.add_space(4.0);

        for sort in SubscriptionSort::ALL {
            let label = match sort {
                SubscriptionSort::Name => "Name",
                SubscriptionSort::Recent => "Recent",
                SubscriptionSort::Watched => "Most watched",
            };
            if widgets::chip(
                ui,
                palette,
                tr(locale, label).as_ref(),
                state.subscriptions_sort == sort,
            )
            .clicked()
            {
                actions.push(Action::SetSubscriptionsSort(sort));
            }
        }
        ui.add_space(4.0);
        if widgets::toggle_chip(
            ui,
            palette,
            tr(locale, "Hide watched").as_ref(),
            state.settings.hide_watched,
        )
        .clicked()
        {
            actions.push(Action::SetHideWatched(!state.settings.hide_watched));
        }

        let summary = if !state.subscriptions_query.trim().is_empty() {
            let visible_count = visible_count
                .unwrap_or_else(|| state.visible_subscriptions_with_activity(activity).len());
            Some(widgets::compact_count_label(
                visible_count as u64,
                "{count} matching",
                "{count} matching",
                locale,
            ))
        } else if active_channels > 0 && total > 0 {
            Some(widgets::compact_count_label(
                active_channels as u64,
                "{count} active",
                "{count} active",
                locale,
            ))
        } else {
            None
        };
        if let Some(summary) = summary {
            ui.add_space(4.0);
            ui.label(
                RichText::new(summary)
                    .font(theme::regular(13.0))
                    .color(palette.secondary),
            );
        }
    });
    ui.add_space(12.0);
}

fn subscription_body(
    ui: &mut Ui,
    state: &State,
    visible: &[&Channel],
    activity: &HashMap<&str, ChannelActivity<'_>>,
    removable: bool,
    with_more: bool,
    actions: &mut Vec<Action>,
) {
    let locale = state.settings.language;
    let draw_more = |ui: &mut Ui, actions: &mut Vec<Action>| {
        if with_more {
            widgets::more_row(
                ui,
                state,
                &state.subscriptions_more_state,
                state.subscriptions_more.is_some(),
                actions,
            );
        }
    };
    if visible.is_empty() {
        if state.subscriptions_query.trim().is_empty() {
            results::nothing(
                ui,
                state,
                tr(locale, "No channels match this filter").as_ref(),
            );
        } else {
            filtered_empty_state(
                ui,
                &state.palette,
                tr(locale, "No channels match this filter").as_ref(),
                tr(locale, "Clear filter").as_ref(),
                || actions.push(Action::SetSubscriptionsQuery(String::new())),
            );
        }
        draw_more(ui, actions);
        return;
    }
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            channel_grid_content(ui, state, visible, activity, removable, actions);
            draw_more(ui, actions);
        });
}

#[cfg(test)]
pub(crate) fn channel_rows(
    ui: &mut Ui,
    state: &State,
    channels: &[Channel],
    removable: bool,
    actions: &mut Vec<Action>,
) {
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            channel_rows_content(ui, state, channels, removable, actions);
        });
}

/// Draw channels as a responsive card grid so callers can keep continuation controls in the same scroll area.
pub(crate) fn channel_rows_content(
    ui: &mut Ui,
    state: &State,
    channels: &[Channel],
    removable: bool,
    actions: &mut Vec<Action>,
) {
    let activity = state.subscription_activity();
    let refs: Vec<&Channel> = channels.iter().collect();
    channel_grid_content(ui, state, &refs, &activity, removable, actions);
}

fn channel_grid_content(
    ui: &mut Ui,
    state: &State,
    channels: &[&Channel],
    activity: &HashMap<&str, ChannelActivity<'_>>,
    removable: bool,
    actions: &mut Vec<Action>,
) {
    let (columns, width) = widgets::grid_columns(
        ui.available_width(),
        CHANNEL_CARD_WIDTH,
        CHANNEL_GRID_GAP,
        4,
    );
    results::grid(ui, state, columns, Vec::new());
    let selected_row = state.cursor_moved.then(|| state.cursor / columns);
    results::virtual_rows(
        ui,
        CHANNEL_CARD_HEIGHT + CHANNEL_GRID_GAP,
        channels.len().div_ceil(columns),
        selected_row,
        |ui, row| {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = CHANNEL_GRID_GAP;
                let start = row * columns;
                let end = (start + columns).min(channels.len());
                for (offset, channel) in channels[start..end].iter().enumerate() {
                    let index = start + offset;
                    channel_card(
                        ui,
                        state,
                        channel,
                        state.channel_info.get(&channel.id),
                        activity
                            .get(channel.id.as_str())
                            .copied()
                            .unwrap_or_default(),
                        state.is_cursor(index),
                        removable,
                        width,
                        actions,
                    );
                }
            });
            ui.add_space(CHANNEL_GRID_GAP);
        },
    );
}

#[cfg(test)]
mod tests;
