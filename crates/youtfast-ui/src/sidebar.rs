//! The sidebar of views and subscribed channels.

use super::{
    AccountState, Action, CornerRadius, Cow, Frame, Icon, Margin, RichText, SidebarButton, State,
    Stroke, View, results, theme, tr, widgets,
};

/// The sidebar: the `YouTFast` wordmark and the collapse toggle, the
/// views as nav items (icon and label), then the channels subscribed to.
/// Collapsed (`b`), it is a rail of the views' icons and the channels'
/// avatars, each named on hover.
pub(super) fn sidebar(ui: &mut egui::Ui, state: &State, actions: &mut Vec<Action>) {
    // The watch page and narrow windows start folded to the rail; from the
    // toggle's first press the saved choice rules every page (#25).
    let automatic_rail =
        youtfast_app::sidebar_uses_automatic_rail(state, ui.ctx().content_rect().width());
    let collapsed = state.settings.sidebar_collapsed || (!state.sidebar_toggled && automatic_rail);
    let palette = &state.palette;
    let spec = state.applied_interface_style.spec();
    let width = if spec.sidebar_animate {
        let collapsed_t = ui.ctx().animate_bool_with_easing(
            egui::Id::unique("sidebar-collapsed-t"),
            collapsed,
            egui::emath::easing::cubic_out,
        );
        egui::lerp(spec.sidebar_open..=spec.sidebar_rail, collapsed_t)
    } else if collapsed {
        spec.sidebar_rail
    } else {
        spec.sidebar_open
    };
    let draw_collapsed = width < (spec.sidebar_open + spec.sidebar_rail) * 0.5;
    let inset = spec.sidebar_inset;
    let outer_frame = if inset > 0 {
        Frame::new().fill(palette.window).inner_margin(Margin {
            left: inset,
            right: 0,
            top: inset,
            bottom: inset,
        })
    } else {
        Frame::new()
            .fill(palette.panel)
            .inner_margin(Margin::symmetric(12, 8))
    };
    let panel_response = egui::Panel::left("sidebar")
        .exact_size(width + f32::from(inset))
        .resizable(false)
        .show_separator_line(false)
        .frame(outer_frame)
        .show(ui, |ui| {
            let mut draw_contents = |ui: &mut egui::Ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (index, (icon, view, label, count)) in
                    sidebar_items(state).into_iter().enumerate()
                {
                    let selected = state.view == view
                        || (view == View::Playlists && state.view == View::Playlist)
                        || (view == View::Subscriptions && state.view == View::Channel);
                    if view == View::Account && index > 0 {
                        ui.add_space(12.0);
                    }
                    if widgets::nav_item(ui, palette, icon, &label, count, selected, draw_collapsed)
                        .clicked()
                    {
                        actions.push(Action::Navigate(view));
                    }
                }
                sidebar_channels(ui, state, draw_collapsed, actions);
            };
            if inset > 0 {
                let card = Frame::new()
                    .fill(palette.panel)
                    .stroke(Stroke::new(1.0, widgets::hairline_color(palette)))
                    .corner_radius(CornerRadius::same(spec.sidebar_radius))
                    .inner_margin(Margin::symmetric(10, 10))
                    .show(ui, |ui| {
                        ui.set_min_size(ui.available_size());
                        draw_contents(ui);
                    });
                widgets::paint_specular_top(ui, palette, card.response.rect, spec.sidebar_radius);
            } else {
                draw_contents(ui);
            }
        });
    if inset == 0 && spec.hairline_dividers {
        let rect = panel_response.response.rect;
        ui.painter().vline(
            rect.right() - 0.5,
            rect.top()..=rect.bottom(),
            Stroke::new(1.0, widgets::hairline_color(palette)),
        );
    }
}

/// The buttons the sidebar draws, in the order the user chose (the number
/// keys' order too): hidden ones are left out, and Liked videos needs a
/// signed-in account whatever the setting says. The stored list is already
/// sanitized (on load, by default and by `SetSidebar`).
pub(super) fn sidebar_buttons(state: &State) -> impl Iterator<Item = SidebarButton> + '_ {
    state
        .settings
        .sidebar
        .iter()
        .filter(|entry| entry.visible)
        .map(|entry| entry.button)
        .filter(|button| match button {
            SidebarButton::Liked => state.signed_in(),
            SidebarButton::Downloads => state.settings.downloads.enabled,
            _ => true,
        })
}

/// The views of [`sidebar_buttons`], for the number keys.
pub(super) fn sidebar_views(state: &State) -> Vec<View> {
    sidebar_buttons(state)
        .filter_map(|button| match button {
            SidebarButton::Home => Some(View::Home),
            SidebarButton::Subscriptions => Some(View::Subscriptions),
            SidebarButton::History => Some(View::History),
            SidebarButton::WatchLater => Some(View::WatchLater),
            SidebarButton::Downloads => Some(View::Downloads),
            SidebarButton::Liked => Some(View::Liked),
            SidebarButton::Playlists => Some(View::Playlists),
            SidebarButton::Notifications => Some(View::Notifications),
            SidebarButton::Account => Some(View::Account),
            SidebarButton::Settings => Some(View::Settings),
            SidebarButton::Unknown => None,
        })
        .collect()
}

/// The sidebar's views: icon, view, label and a count to show.
pub(super) fn sidebar_items(state: &State) -> Vec<(Icon, View, Cow<'_, str>, Option<usize>)> {
    let locale = state.settings.language;
    sidebar_buttons(state)
        .filter_map(|button| {
            let item = |icon, view, label: &'static str, count| {
                Some((icon, view, tr(locale, label), count))
            };
            match button {
                SidebarButton::Home => item(Icon::Home, View::Home, "Home", None),
                SidebarButton::Subscriptions => item(
                    Icon::Subscriptions,
                    View::Subscriptions,
                    "Subscriptions",
                    None,
                ),
                SidebarButton::History => item(Icon::History, View::History, "History", None),
                SidebarButton::WatchLater => {
                    item(Icon::Clock, View::WatchLater, "Watch later", None)
                }
                SidebarButton::Downloads => {
                    let active = state.active_downloads_count();
                    let badge = (active > 0).then_some(active);
                    item(Icon::Download, View::Downloads, "Downloads", badge)
                }
                SidebarButton::Liked => item(Icon::ThumbsUp, View::Liked, "Liked videos", None),
                SidebarButton::Playlists => {
                    item(Icon::Playlists, View::Playlists, "Playlists", None)
                }
                SidebarButton::Notifications => item(
                    Icon::Bell,
                    View::Notifications,
                    "Notifications",
                    Some(state.alerts.len()),
                ),
                SidebarButton::Account => {
                    let name = state.active_account().map_or_else(
                        || match &state.account {
                            AccountState::SigningIn => tr(locale, "Signing in"),
                            _ => tr(locale, "Sign in"),
                        },
                        |account| Cow::Borrowed(account.name.as_str()),
                    );
                    Some((Icon::User, View::Account, name, None))
                }
                SidebarButton::Settings => {
                    let update_badge = matches!(
                        state.update,
                        youtfast_desktop::updater::UpdateState::Available(_)
                    )
                    .then_some(1);
                    item(Icon::Settings, View::Settings, "Settings", update_badge)
                }
                SidebarButton::Unknown => None,
            }
        })
        .collect()
}

/// YouTube's sidebar lists the channels subscribed to under the views:
/// the account's when signed in and loaded, this device's otherwise.
/// `collapsed` draws only their avatars, without the heading.
pub(super) fn sidebar_channels(
    ui: &mut egui::Ui,
    state: &State,
    collapsed: bool,
    actions: &mut Vec<Action>,
) {
    let locale = state.settings.language;

    let channels = match state.account_subscriptions.items() {
        channels if state.signed_in() && !channels.is_empty() => channels,
        _ => state.library.subscriptions(),
    };
    if channels.is_empty() {
        return;
    }
    let open = match &state.page {
        Some(youtfast_app::Page::Channel(channel)) if state.view == View::Channel => {
            Some(channel.id.as_str())
        }
        _ => None,
    };
    ui.add_space(16.0);
    if !collapsed {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new(tr(locale, "Subscriptions").as_ref())
                    .font(theme::semibold(14.0))
                    .color(state.palette.secondary),
            );
        });
        ui.add_space(4.0);
    }
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .show(ui, |ui| {
            results::virtual_rows(
                ui,
                if collapsed { 38.0 } else { 36.0 },
                channels.len(),
                None,
                |ui, index| {
                    let channel = &channels[index];
                    let selected = open == Some(channel.id.as_str());
                    let response = if collapsed {
                        widgets::channel_avatar(ui, &state.palette, channel, selected)
                            .on_hover_text(&channel.name)
                    } else {
                        widgets::channel_item(ui, &state.palette, channel, selected)
                    };
                    if response.clicked() {
                        actions.push(Action::OpenChannel(channel.clone()));
                    }
                },
            );
        });
}
