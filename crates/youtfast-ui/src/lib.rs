//! The views. They draw from [`State`] and the player's status and push
//! [`Action`]s; `App::apply` carries them out after the frame. The only
//! state a view changes itself is its own (the search text, the seek bar
//! while it is dragged).
//!
//! The shell is the siblings' (Spotifast, ZapFast): a top bar with the
//! search field, a sidebar of views and subscribed channels, notices as
//! toasts at the bottom right, and `?` for the keyboard shortcuts.

use std::borrow::Cow;

use youtfast_i18n::{format as trf, gettext as tr};
mod account;
#[cfg(test)]
mod bench;
mod cast;
mod discovery;
mod downloads;
mod extras;
mod keys;
pub use player::release_speed_hold;
mod channel;
mod library;
mod notifications;
mod palette;
mod player;
mod results;
mod settings;
mod video_tabs;
mod watch;
mod widgets;
mod youtube_pause;

use egui::{
    Align, CornerRadius, Frame, Key, Layout, Margin, RichText, Sense, Stroke, UiBuilder, vec2,
};

use youtfast_app::Action;
use youtfast_app::{AccountState, State};
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme::{self, RADIUS};
use youtfast_core::model::{ChannelTab, Fetch, View};
use youtfast_mpv::{Status, VideoSurface};
use youtfast_storage::settings::SidebarButton;

/// The search field's widget id, so `/` can focus it.
fn command_line_id() -> egui::Id {
    egui::Id::new("command-line")
}

/// One frame of the views: everything drawn, then a held speed-up released
/// (the [`youtfast_app::Views`] the application calls).
pub fn frame(
    ui: &mut egui::Ui,
    state: &mut State,
    status: Option<&Status>,
    surface: Option<&VideoSurface>,
    actions: &mut Vec<Action>,
) {
    show(ui, state, status, surface, actions);
    palette::restore_focus(ui.ctx(), state);
    keys::remember_editor(ui.ctx());
    ui.ctx()
        .data_mut(|d| d.remove::<bool>(egui::Id::new("focus-filter")));
    release_speed_hold(ui.ctx(), state, actions);
}

pub fn show(
    ui: &mut egui::Ui,
    state: &mut State,
    status: Option<&Status>,
    surface: Option<&VideoSurface>,
    actions: &mut Vec<Action>,
) {
    state.scrolling.apply(ui.ctx());
    if !state.cast.open {
        keys::handle(ui.ctx(), state, status, actions);
    }
    let palette_keys = palette::take_keys(ui.ctx(), state);
    if let Some(group) = state.settings_group.take() {
        settings::jump_to(ui.ctx(), group);
    }
    if state.view == View::Watch && state.fullscreen {
        watch::fullscreen(ui, state, status, surface, actions);
        if state.keys_open {
            keys_overlay(ui.ctx(), state);
        }
        if state.palette_open {
            palette::show(ui.ctx(), state, status, palette_keys, actions);
        }
        cast::show(ui.ctx(), state, actions);
        return;
    }
    top_bar(ui, state, actions);
    youtube_pause::show(ui, state);
    video_tabs::show(ui, state, actions);
    if !(state.view == View::Watch && state.settings.theater) {
        sidebar(ui, state, actions);
    }
    ui.push_id(state.navigation_key(), |ui| {
        let page_scroll = std::mem::take(&mut state.page_scroll);
        if page_scroll != 0.0 {
            ui.scroll_with_delta_animation(
                vec2(0.0, page_scroll),
                egui::style::ScrollAnimation::none(),
            );
            ui.ctx().request_discard("key scroll");
        }
        match state.view {
            View::Home => library::home(ui, state, actions),
            View::Results => results::show(ui, state, actions),
            View::Watch => watch::show(ui, state, status, surface, actions),
            View::Subscriptions => library::subscriptions(ui, state, actions),
            View::History => library::history(ui, state, actions),
            View::WatchLater => library::watch_later(ui, state, actions),
            View::Downloads => downloads::show(ui, state, actions),
            View::Liked => library::liked(ui, state, actions),
            View::Playlists => library::playlists(ui, state, actions),
            View::Playlist => library::page(ui, state, actions),
            View::Notifications => notifications::show(ui, state, actions),
            View::Channel => {
                if let Some(youtfast_app::Page::Channel(channel)) = &state.page {
                    channel::show(ui, state, channel, actions);
                }
            }
            View::Account => account::show(ui, state, actions),
            View::Settings => settings::show(ui, state, actions),
        }
    });
    // The video goes on in the corner while other pages show.
    if state.view != View::Watch && !state.mini_closed && !state.pip_open {
        player::mini(ui.ctx(), state, status, surface, actions);
    }
    if state.pip_open && state.watching.is_some() {
        player::pip(ui.ctx(), state, surface);
    }
    notice_toast(ui.ctx(), state, actions);
    if state.keys_open {
        keys_overlay(ui.ctx(), state);
    }
    if state.palette_open {
        palette::show(ui.ctx(), state, status, palette_keys, actions);
    }
    cast::show(ui.ctx(), state, actions);
    downloads::modals(ui.ctx(), state, actions);
}

/// The top bar: back, forward and refresh, the search field centred (Enter
/// searches or opens a link, Esc leaves it), and the keyboard shortcuts'
/// button at the right.
fn top_bar(ui: &mut egui::Ui, state: &mut State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;

    let palette = state.palette;
    let spec = state.applied_interface_style.spec();
    let panel_response = egui::Panel::top("top-bar")
        .exact_size(spec.top_bar_height)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            Frame::new()
                .fill(palette.panel)
                .inner_margin(Margin::symmetric(16, 0)),
        )
        .show(ui, |ui| {
            let bar = ui.max_rect();
            let wide = bar.width() > 760.0;
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(bar)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    if widgets::icon_button(
                        ui,
                        Icon::PanelLeft,
                        20.0,
                        tr(locale, "Sidebar (b)").as_ref(),
                    )
                    .clicked()
                    {
                        actions.push(Action::ToggleSidebar);
                    }
                    if wide && brand_mark(ui, &palette).clicked() {
                        actions.push(Action::Navigate(View::Home));
                    }
                    ui.add_enabled_ui(state.can_go_back, |ui| {
                        if widgets::icon_button(
                            ui,
                            Icon::Back,
                            18.0,
                            tr(
                                locale,
                                if cfg!(target_os = "macos") {
                                    "Back (Cmd+[)"
                                } else {
                                    "Back (Alt+←)"
                                },
                            )
                            .as_ref(),
                        )
                        .clicked()
                        {
                            actions.push(Action::Back);
                        }
                    });
                    ui.add_enabled_ui(state.can_go_forward, |ui| {
                        if widgets::icon_button(
                            ui,
                            Icon::Forward,
                            18.0,
                            tr(
                                locale,
                                if cfg!(target_os = "macos") {
                                    "Forward (Cmd+])"
                                } else {
                                    "Forward (Alt+→)"
                                },
                            )
                            .as_ref(),
                        )
                        .clicked()
                        {
                            actions.push(Action::Forward);
                        }
                    });
                    if widgets::icon_button(
                        ui,
                        Icon::Refresh,
                        18.0,
                        tr(
                            locale,
                            if cfg!(target_os = "macos") {
                                "Refresh page (Cmd+R)"
                            } else {
                                "Refresh page (Ctrl+R)"
                            },
                        )
                        .as_ref(),
                    )
                    .clicked()
                    {
                        actions.push(Action::Refresh);
                    }
                },
            );
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(bar)
                    .layout(Layout::right_to_left(Align::Center)),
                |ui| {
                    if widgets::icon_button(ui, Icon::User, 20.0, tr(locale, "Account").as_ref())
                        .clicked()
                    {
                        actions.push(Action::Navigate(View::Account));
                    }
                    let cast_button = widgets::icon_button(
                        ui,
                        Icon::Cast,
                        20.0,
                        tr(locale, "Cast to TV").as_ref(),
                    );
                    if state.cast.session.is_some() {
                        ui.painter().circle_filled(
                            cast_button.rect.right_top() + vec2(-5.0, 5.0),
                            3.0,
                            palette.accent,
                        );
                    }
                    if cast_button.clicked() {
                        actions.push(Action::Cast(youtfast_cast::Action::Open));
                    }
                    downloads::top_bar_indicator(ui, state, actions);
                    let alerts_count = state.alerts.len();
                    let bell = widgets::icon_button_lazy(ui, Icon::Bell, 20.0, move || {
                        let count = alerts_count.to_string();
                        trf(
                            locale,
                            "Notifications: {count} new",
                            &[("count", count.as_str())],
                        )
                    });
                    if !state.alerts.is_empty() {
                        ui.painter().circle_filled(
                            bell.rect.right_top() + vec2(-5.0, 5.0),
                            4.0,
                            palette.accent,
                        );
                    }
                    let mut open = state.notifications_popup_open;
                    if bell.clicked() {
                        open = !open;
                        if open {
                            state.downloads_popup_open = false;
                            actions.push(Action::VisitNotifications);
                        } else {
                            egui::Popup::close_all(ui.ctx());
                        }
                    }
                    let nested_open = egui::Popup::is_any_open(ui.ctx());
                    let popup = egui::Popup::menu(&bell)
                        .open_bool(&mut open)
                        .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
                        .show(|ui| notifications::popup(ui, state, actions));
                    if let Some(popup) = popup
                        && !nested_open
                        && !egui::Popup::is_any_open(ui.ctx())
                        && popup.response.clicked_elsewhere()
                        && !bell.clicked()
                    {
                        open = false;
                    }
                    state.notifications_popup_open = open;
                    if widgets::icon_button(
                        ui,
                        Icon::Info,
                        20.0,
                        tr(locale, "Keyboard shortcuts (?)").as_ref(),
                    )
                    .clicked()
                    {
                        state.keys_open = !state.keys_open;
                    }
                },
            );
            // Room for the sidebar, the brand mark when wide, and the three
            // navigation buttons.
            let left = bar.left() + if wide { 296.0 } else { 160.0 };
            let downloads_shown =
                state.settings.downloads.enabled || !state.downloads.items.is_empty();
            let right = bar.right() - if downloads_shown { 196.0 } else { 156.0 };
            let submit_reserve = if spec.show_search_submit_button {
                44.0
            } else {
                0.0
            };
            let width = (right - left - submit_reserve).clamp(80.0, 560.0);
            let center = egui::pos2((left + right - submit_reserve) / 2.0, bar.center().y);
            let field_rect = egui::Rect::from_center_size(center, vec2(width, 36.0));
            ui.scope_builder(
                UiBuilder::new()
                    .max_rect(field_rect)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    let submit_label = tr(locale, "Search (Enter)");
                    let mut search = widgets::SearchField::new(command_line_id(), width);
                    if !spec.show_search_submit_button {
                        search = search.submit_icon(submit_label.as_ref());
                    }
                    let (field, clicked_submit) = widgets::search_field_with_submit(
                        ui,
                        &palette,
                        &mut state.query,
                        tr(locale, "Search or paste a link").as_ref(),
                        locale,
                        search,
                    );
                    if field.has_focus() && ui.input(|i| i.key_pressed(Key::Escape)) {
                        field.surrender_focus();
                        state.suggestions.clear();
                    }
                    if field.changed() {
                        state.suggestions.clear();
                        state.suggestion_cursor = None;
                    }
                    if field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                        if let Some(text) = state
                            .suggestion_cursor
                            .and_then(|at| state.suggestions.get(at))
                        {
                            state.query = text.clone();
                        }
                        actions.push(Action::Search(state.query.clone()));
                    } else if clicked_submit {
                        actions.push(Action::Search(state.query.clone()));
                    }
                    suggestions(ui, state, &field, field_rect, actions);
                },
            );
            if spec.show_search_submit_button {
                let button = egui::Rect::from_center_size(
                    egui::pos2(field_rect.right() + 24.0, bar.center().y),
                    vec2(36.0, 36.0),
                );
                ui.scope_builder(
                    UiBuilder::new()
                        .max_rect(button)
                        .layout(Layout::left_to_right(Align::Center)),
                    |ui| {
                        if search_submit_button(ui, &palette, tr(locale, "Search (Enter)").as_ref())
                            .clicked()
                        {
                            actions.push(Action::Search(state.query.clone()));
                        }
                    },
                );
            }
        });
    if spec.hairline_dividers {
        let rect = panel_response.response.rect;
        ui.painter().hline(
            rect.left()..=rect.right(),
            rect.bottom() - 0.5,
            Stroke::new(1.0, widgets::hairline_color(&palette)),
        );
    }
}

/// Brand mark in the top bar: YouTFast's circular fast-forward emblem beside the wordmark.
fn brand_mark(ui: &mut egui::Ui, palette: &youtfast_appearance::theme::Palette) -> egui::Response {
    const BRAND_PURPLE: egui::Color32 = egui::Color32::from_rgb(0x8f, 0x6b, 0xff);
    const BRAND_INK: egui::Color32 = egui::Color32::from_rgb(0x0b, 0x0e, 0x0c);

    let galley =
        ui.painter()
            .layout_no_wrap("YouTFast".to_owned(), theme::bold(17.0), palette.text);
    let badge_d = 18.0;
    let gap = 6.0;
    let pad_x = 4.0;
    let total = vec2(pad_x * 2.0 + badge_d + gap + galley.size().x, 32.0);
    let (rect, response) = ui.allocate_exact_size(total, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "YouTFast"));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let hover = widgets::hover_fade(ui, &response);
    if hover > 0.0 {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(RADIUS),
            palette.surface_hover.gamma_multiply(hover * 0.7),
        );
    }
    widgets::focus_outline(ui, &response, CornerRadius::same(RADIUS));
    let center = egui::pos2(rect.left() + pad_x + badge_d / 2.0, rect.center().y);
    let radius = badge_d / 2.0;
    let painter = ui.painter();
    painter.circle_filled(center, radius, BRAND_PURPLE);
    // Double fast-forward triangles matching packaging/icons/youtfast-small.svg.
    let s = badge_d / 128.0;
    let pt =
        |x: f32, y: f32| egui::pos2(center.x + (x - 64.0 + 3.0) * s, center.y + (y - 64.0) * s);
    for (x0, x1) in [(30.0, 60.0), (62.0, 92.0)] {
        painter.add(egui::Shape::convex_polygon(
            vec![pt(x0, 42.0), pt(x1, 64.0), pt(x0, 86.0)],
            BRAND_INK,
            Stroke::NONE,
        ));
    }
    painter.galley(
        egui::pos2(
            center.x + radius + gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        palette.text,
    );
    response
}

/// Circular pill search button beside the search input.
fn search_submit_button(
    ui: &mut egui::Ui,
    palette: &youtfast_appearance::theme::Palette,
    hint: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, hint));
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let hover = widgets::hover_fade(ui, &response);
    let press = widgets::press_fade(ui, &response);
    let fill = widgets::mix(
        widgets::mix(palette.surface, palette.surface_hover, hover),
        palette.surface_active,
        press,
    );
    let painter = ui.painter();
    painter.circle_filled(rect.center(), 18.0, fill);
    painter.circle_stroke(
        rect.center(),
        18.0,
        Stroke::new(1.0, palette.outline.gamma_multiply(0.75)),
    );
    widgets::focus_outline(ui, &response, CornerRadius::same(18));
    Icon::Search
        .image(widgets::mix(palette.secondary, palette.text, hover), 18.0)
        .paint_at(
            ui,
            egui::Rect::from_center_size(rect.center(), vec2(18.0, 18.0)),
        );
    response.on_hover_text(hint)
}

/// YouTube's suggestions under the search field while it is focused; ↑/↓
/// pick one for Enter, a click searches it.
fn suggestions(
    ui: &mut egui::Ui,
    state: &mut State,
    field: &egui::Response,
    field_rect: egui::Rect,
    actions: &mut Vec<Action>,
) {
    let id = egui::Id::new("search-suggestions");
    // A click on a row takes the focus from the field first; the list stays
    // for that frame while the pointer is over it.
    let hovered_last = ui
        .ctx()
        .data(|data| data.get_temp::<egui::Rect>(id))
        .is_some_and(|rect| ui.rect_contains_pointer(rect));
    if state.suggestions.is_empty() || state.query.trim().is_empty() {
        return;
    }
    if !field.has_focus() && !hovered_last {
        return;
    }
    if field.has_focus() {
        let (down, up) = ui.input(|input| {
            (
                input.key_pressed(Key::ArrowDown),
                input.key_pressed(Key::ArrowUp),
            )
        });
        let last = state.suggestions.len() - 1;
        if down {
            state.suggestion_cursor =
                Some(state.suggestion_cursor.map_or(0, |at| (at + 1).min(last)));
        }
        if up {
            state.suggestion_cursor = state.suggestion_cursor.and_then(|at| at.checked_sub(1));
        }
    }
    let palette = state.palette;
    let area = egui::Area::new(id.with("area"))
        .order(egui::Order::Foreground)
        .fixed_pos(field_rect.left_bottom() + vec2(0.0, 4.0))
        .show(ui.ctx(), |ui| {
            Frame::new()
                .fill(palette.overlay)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(RADIUS + 4))
                .inner_margin(Margin::same(6))
                .shadow(ui.visuals().popup_shadow)
                .show(ui, |ui| {
                    let row_width = (field_rect.width() - 12.0).max(40.0);
                    ui.set_width(row_width);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (index, text) in state.suggestions.iter().enumerate() {
                        let (rect, response) =
                            ui.allocate_exact_size(vec2(row_width, 34.0), Sense::click());
                        let selected = state.suggestion_cursor == Some(index);
                        let hover = widgets::hover_fade(ui, &response);
                        if selected || hover > 0.0 {
                            let fill = if selected {
                                palette.surface_active
                            } else {
                                palette.surface_hover.gamma_multiply(hover)
                            };
                            ui.painter().rect_filled(
                                rect,
                                CornerRadius::same(theme::RADIUS_SMALL + 2),
                                fill,
                            );
                        }
                        let icon = egui::Rect::from_center_size(
                            egui::pos2(rect.left() + 14.0, rect.center().y),
                            vec2(14.0, 14.0),
                        );
                        Icon::Search
                            .image(widgets::mix(palette.secondary, palette.text, hover), 14.0)
                            .paint_at(ui, icon);
                        ui.painter().text(
                            egui::pos2(rect.left() + 34.0, rect.center().y),
                            egui::Align2::LEFT_CENTER,
                            text,
                            theme::regular(14.0),
                            palette.text,
                        );
                        if response
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .clicked()
                        {
                            actions.push(Action::Search(text.clone()));
                        }
                    }
                });
        });
    ui.ctx()
        .data_mut(|data| data.insert_temp(id, area.response.rect));
    if let Some(Action::Search(text)) = actions.last() {
        state.query.clone_from(text);
    }
}

/// The sidebar: the `YouTFast` wordmark and the collapse toggle, the
/// views as nav items (icon and label), then the channels subscribed to.
/// Collapsed (`b`), it is a rail of the views' icons and the channels'
/// avatars, each named on hover.
fn sidebar(ui: &mut egui::Ui, state: &State, actions: &mut Vec<Action>) {
    // The watch page and narrow windows start folded to the rail; from the
    // toggle's first press the saved choice rules every page (#25).
    let automatic_rail =
        youtfast_app::sidebar_uses_automatic_rail(state, ui.ctx().content_rect().width());
    let collapsed = state.settings.sidebar_collapsed || (!state.sidebar_toggled && automatic_rail);
    let palette = &state.palette;
    let spec = state.applied_interface_style.spec();
    let width = if spec.sidebar_animate {
        let collapsed_t = ui.ctx().animate_bool_with_easing(
            egui::Id::new("sidebar-collapsed-t"),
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
fn sidebar_buttons(state: &State) -> impl Iterator<Item = SidebarButton> + '_ {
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
fn sidebar_views(state: &State) -> Vec<View> {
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
fn sidebar_items(state: &State) -> Vec<(Icon, View, Cow<'_, str>, Option<usize>)> {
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
fn sidebar_channels(ui: &mut egui::Ui, state: &State, collapsed: bool, actions: &mut Vec<Action>) {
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

/// The last notice as a toast at the bottom right: an icon (the alert one
/// for a failure), the text, and a button that dismisses it.
fn notice_toast(ctx: &egui::Context, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;

    let reveal = ctx.animate_bool_with_easing(
        egui::Id::new("notice-visible"),
        state.notice.is_some(),
        egui::emath::easing::cubic_out,
    );
    let Some(notice) = &state.notice else {
        return;
    };
    let palette = &state.palette;
    let spec = state.applied_interface_style.spec();
    let is_error = notice.starts_with("Could not");
    let (icon, tint, border) = if is_error {
        (Icon::Alert, palette.red, palette.red.gamma_multiply(0.55))
    } else {
        (Icon::Info, palette.secondary, palette.outline)
    };
    let lift = player::mini_rect(ctx).map_or(0.0, |rect| {
        let screen = ctx.content_rect();
        if rect.right() > screen.right() - 400.0 && rect.bottom() > screen.bottom() - 160.0 {
            (screen.bottom() - rect.top() - 8.0).max(0.0)
        } else {
            0.0
        }
    });
    egui::Area::new(egui::Id::new("notice"))
        .order(egui::Order::Foreground)
        .anchor(
            egui::Align2::RIGHT_BOTTOM,
            vec2(-20.0, -20.0 - lift + 12.0 * (1.0 - reveal)),
        )
        .show(ctx, |ui| {
            Frame::new()
                .fill(palette.overlay)
                .stroke(Stroke::new(1.0, border))
                .corner_radius(CornerRadius::same(spec.card_radius))
                .inner_margin(Margin::symmetric(14, 10))
                .shadow(ui.visuals().popup_shadow)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(icon.image(tint, 18.0));
                        ui.add_space(4.0);
                        ui.vertical(|ui| {
                            ui.set_max_width(320.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(youtfast_i18n::message(locale, notice).as_ref())
                                        .font(theme::medium(13.5))
                                        .color(palette.text),
                                )
                                .wrap(),
                            );
                        });
                        match &state.update {
                            youtfast_desktop::updater::UpdateState::Available(release)
                                if matches!(
                                    notice.as_str(),
                                    "A new version of YouTFast is available."
                                        | "A new major version of YouTFast is available."
                                ) =>
                            {
                                let raised = widgets::on_card(palette);
                                if release.can_self_update()
                                    && widgets::button(
                                        ui,
                                        &raised,
                                        tr(locale, "Update now").as_ref(),
                                        widgets::ButtonStyle::Primary,
                                    )
                                    .clicked()
                                {
                                    actions.push(Action::InstallUpdate);
                                }
                                if state.view != View::Settings
                                    && widgets::button(
                                        ui,
                                        &raised,
                                        tr(locale, "About").as_ref(),
                                        if release.can_self_update() {
                                            widgets::ButtonStyle::Normal
                                        } else {
                                            widgets::ButtonStyle::Primary
                                        },
                                    )
                                    .clicked()
                                {
                                    actions.push(Action::Navigate(View::Settings));
                                }
                            }
                            youtfast_desktop::updater::UpdateState::Installed { .. }
                                if matches!(
                                    notice.as_str(),
                                    "Update installed. Restart YouTFast to use the new version."
                                        | "Update ready. Restart YouTFast to finish installing."
                                ) =>
                            {
                                let raised = widgets::on_card(palette);
                                if widgets::button(
                                    ui,
                                    &raised,
                                    tr(locale, "Restart now").as_ref(),
                                    widgets::ButtonStyle::Primary,
                                )
                                .clicked()
                                {
                                    actions.push(Action::RestartToUpdate);
                                }
                            }
                            _ => {}
                        }
                        if widgets::icon_button(ui, Icon::Close, 16.0, tr(locale, "Close").as_ref())
                            .clicked()
                        {
                            actions.push(Action::DismissNotice);
                        }
                    });
                });
        });
}

/// How many rows the current view's list has (0 = no cursor there).
fn cursor_count(state: &State) -> usize {
    match state.view {
        View::Home => state.visible_feed().len(),
        View::Results => match state.search_options.kind {
            youtfast_youtube::innertube::SearchKind::Videos => state.results.items().len(),
            youtfast_youtube::innertube::SearchKind::Channels => {
                state.results_channels.items().len()
            }
            youtfast_youtube::innertube::SearchKind::Playlists => {
                state.results_playlists.items().len()
            }
        },
        View::Subscriptions => state.visible_subscriptions().len(),
        View::History => state.history_rows().len(),
        View::WatchLater => state.visible_watch_later().len(),
        View::Liked => state.visible_liked().len(),
        View::Playlists => state.visible_playlists().len(),
        View::Playlist => state.page_videos.items().len(),
        View::Notifications => state.alerts_visit.len(),
        View::Channel => match state.channel_tab {
            ChannelTab::Playlists => state.page_playlists.items().len(),
            ChannelTab::About => 0,
            _ => state.page_videos.items().len(),
        },
        _ => 0,
    }
}

/// What Enter does on the cursor's row.
fn open_at(state: &State, index: usize) -> Option<Action> {
    let video =
        |videos: &[youtfast_core::model::Video]| videos.get(index).cloned().map(Action::Open);
    match state.view {
        View::Home => state
            .visible_feed()
            .get(index)
            .map(|video| Action::Open((*video).clone())),
        View::Results => match state.search_options.kind {
            youtfast_youtube::innertube::SearchKind::Videos => video(state.results.items()),
            youtfast_youtube::innertube::SearchKind::Channels => state
                .results_channels
                .items()
                .get(index)
                .cloned()
                .map(Action::OpenChannel),
            youtfast_youtube::innertube::SearchKind::Playlists => state
                .results_playlists
                .items()
                .get(index)
                .map(|p| Action::OpenPlaylist {
                    id: p.id.clone(),
                    name: p.name.clone(),
                }),
        },
        View::Subscriptions => state
            .visible_subscriptions()
            .get(index)
            .cloned()
            .cloned()
            .map(Action::OpenChannel),
        View::History => state
            .history_rows()
            .get(index)
            .map(|row| Action::Open(row.video.clone())),
        View::WatchLater => state
            .visible_watch_later()
            .get(index)
            .map(|video| Action::Open((*video).clone())),
        View::Liked => state
            .visible_liked()
            .get(index)
            .map(|video| Action::Open((*video).clone())),
        View::Playlists => {
            state
                .visible_playlists()
                .get(index)
                .map(|playlist| Action::OpenPlaylist {
                    id: playlist.id.clone(),
                    name: playlist.name.clone(),
                })
        }
        View::Playlist => video(state.page_videos.items()),
        View::Notifications => video(&state.alerts_visit),
        View::Channel => match state.channel_tab {
            ChannelTab::Playlists => {
                state
                    .page_playlists
                    .items()
                    .get(index)
                    .map(|playlist| Action::OpenPlaylist {
                        id: playlist.id.clone(),
                        name: playlist.name.clone(),
                    })
            }
            ChannelTab::About => None,
            _ => video(state.page_videos.items()),
        },
        _ => None,
    }
}

/// The `?` modal over a dimmed window: every binding in two columns, the
/// key in a pill and what it does beside it.
fn keys_overlay(ctx: &egui::Context, state: &mut State) {
    let locale = state.settings.language;

    let palette = state.palette;
    let mut close = false;
    let id = egui::Id::new("keys");
    // The area's first sizing pass otherwise caps the modal at egui's
    // default height, so the list below would scroll despite the room.
    let height = (ctx.content_rect().height() - 64.0).clamp(240.0, 720.0);
    let margin_y = 16;
    let response = egui::Modal::new(id)
        .area(egui::Modal::default_area(id).default_height(height))
        .frame(
            egui::Frame::popup(&ctx.style_of(ctx.theme()))
                .inner_margin(egui::Margin::symmetric(20, margin_y)),
        )
        .show(ctx, |ui| {
            let shell: &[(&'static str, &'static str)] = &[
                ("Ctrl/Cmd+K", "Command palette"),
                ("/ · Ctrl/Cmd+L", "Focus search"),
                ("Ctrl/Cmd+F", "Focus filter"),
                ("Tab", "Fill suggestion"),
                ("Enter", "Search or open link"),
                ("1–9", "Views (outside the video)"),
                ("? / F1", "Show this list"),
                ("Esc", "Close or go back"),
                (
                    if cfg!(target_os = "macos") {
                        "Cmd+[ / ]"
                    } else {
                        "Alt+← / →"
                    },
                    "Back / forward",
                ),
                ("Ctrl+Tab / Ctrl+Shift+Tab", "Next / previous video tab"),
                ("Ctrl/Cmd+W", "Close tab"),
                ("Space", "Play/pause in miniplayer"),
                ("Ctrl/Cmd+R", "Refresh page"),
                ("↑ / ↓", "Scroll page"),
                ("j", "Next item"),
                ("k", "Previous item"),
                ("g / G", "First / last item"),
                ("Enter", "Open item"),
                ("h / l", "Channel tabs"),
                ("a", "Next account"),
                ("b", "Sidebar"),
            ];
            let gestures: &[(&str, &str)] = &[
                ("Ctrl/Cmd+T", "New video tab"),
                ("Ctrl/Cmd+Shift+T", "Reopen tab"),
                ("Ctrl/Cmd+1–9", "Video tabs"),
                ("Shift+Esc", "Close miniplayer"),
                ("PageUp / PageDown", "Scroll page"),
                ("Mouse 4 / 5", "Back / forward"),
                ("Ctrl/Cmd+Enter", "Open in new tab"),
                ("q", "Add to queue"),
                ("w", "Watch later"),
                ("x", "Select"),
                ("← / →", "Grid columns"),
                ("Ctrl/Cmd+A", "Select all"),
                ("Shift+click", "Select range"),
                ("Ctrl+click", "Open in new tab"),
                ("Middle click", "Open or close tab"),
            ];
            let player: &[(&'static str, &'static str)] = &[
                ("Space / k", "Play or pause"),
                ("Hold Space / click", "Temporary 2×"),
                ("Double click", "Full screen"),
                ("s", "Skip segment"),
                ("Enter", "Play now"),
                ("=", "1×"),
                ("← / →", "Back / forward 5 s"),
                ("j / l", "Back / forward 10 s"),
                ("0–9", "Seek to 0–90%"),
                (", / .", "Previous / next frame"),
                ("< / >", "Playback speed"),
                ("m", "Mute"),
                ("c", "Captions"),
                ("Shift+N / P", "Next / previous"),
                ("i", "Miniplayer"),
                ("p", "Picture-in-picture"),
                ("Home / End", "Start / end"),
                ("Ctrl+← / →", "Chapters (Option on Mac)"),
                ("↑ / ↓", "Volume: 5%; switch Shorts"),
                ("f", "Full screen"),
                ("t", "Theater mode"),
                ("Shift+A", "Audio-only mode"),
            ];
            let measured = |bindings: &[(&'static str, &'static str)]| {
                let key = bindings
                    .iter()
                    .map(|(key, _)| {
                        ui.painter()
                            .layout_no_wrap(
                                tr(locale, key).into_owned(),
                                theme::medium(13.0),
                                palette.text,
                            )
                            .size()
                            .x
                            + 16.0
                    })
                    .fold(24.0, f32::max);
                let body = egui::TextStyle::Body.resolve(ui.style());
                let label = bindings
                    .iter()
                    .map(|(_, label)| {
                        ui.painter()
                            .layout_no_wrap(
                                tr(locale, label).into_owned(),
                                body.clone(),
                                palette.text,
                            )
                            .size()
                            .x
                    })
                    .fold(0.0, f32::max);
                key + 12.0 + label
            };
            let shell_width = measured(shell).max(measured(gestures));
            let player_width = measured(player);
            let gap = 48.0;
            let natural = shell_width + gap + player_width;
            let available = ctx.content_rect().width() - 64.0;
            let two_columns = natural <= available;
            let width = if two_columns {
                // Room for the floating vertical scrollbar on shorter windows.
                natural + 24.0
            } else {
                available.clamp(280.0, 1040.0)
            };
            ui.set_width(width);
            // `default_height` seeds only the first sizing pass, so pin the
            // height every frame or a smaller window keeps the old size.
            ui.set_height(height - 2.0 * f32::from(margin_y));
            ui.horizontal(|ui| {
                ui.heading(tr(locale, "Keyboard shortcuts").as_ref());
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    close =
                        widgets::icon_button(ui, Icon::Close, 18.0, tr(locale, "Close").as_ref())
                            .clicked();
                });
            });
            ui.add_space(12.0);
            let column = |ui: &mut egui::Ui,
                          id: &str,
                          title: &'static str,
                          bindings: &[(&'static str, &'static str)]| {
                ui.label(
                    RichText::new(tr(locale, title))
                        .font(theme::medium(13.0))
                        .color(palette.secondary),
                );
                ui.add_space(6.0);
                egui::Grid::new(id)
                    .num_columns(2)
                    .spacing([12.0, 3.0])
                    .show(ui, |ui| {
                        for (key, label) in bindings {
                            key_pill(ui, &palette, tr(locale, key).as_ref());
                            ui.add(egui::Label::new(tr(locale, label).as_ref()).wrap());
                            ui.end_row();
                        }
                    });
            };
            let general = |ui: &mut egui::Ui| {
                column(ui, "keys-shell", "General", shell);
                ui.add_space(20.);
                column(ui, "keys-gestures", "Tabs and lists", gestures);
            };
            egui::ScrollArea::vertical()
                // The floating scrollbar sits on this margin instead of
                // against the longest description.
                .content_margin(egui::Margin {
                    right: 24,
                    ..egui::Margin::ZERO
                })
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if two_columns {
                        ui.horizontal_top(|ui| {
                            ui.allocate_ui_with_layout(
                                vec2(shell_width, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| general(ui),
                            );
                            ui.add_space((gap - ui.spacing().item_spacing.x).max(0.0));
                            ui.allocate_ui_with_layout(
                                vec2(player_width, 0.0),
                                Layout::top_down(Align::Min),
                                |ui| column(ui, "keys-player", "Player", player),
                            );
                        });
                    } else if width > 740.0 {
                        ui.columns(2, |columns| {
                            general(&mut columns[0]);
                            column(&mut columns[1], "keys-player", "Player", player);
                        });
                    } else {
                        general(ui);
                        ui.add_space(20.0);
                        column(ui, "keys-player", "Player", player);
                    }
                });
        });
    if close || response.should_close() {
        state.keys_open = false;
    }
}

/// A key's name in a small `surface` pill, for the shortcuts' list.
fn key_pill(ui: &mut egui::Ui, palette: &theme::Palette, key: &str) {
    let galley = ui
        .painter()
        .layout_no_wrap(key.to_owned(), theme::medium(13.0), palette.text);
    let height = 24.0;
    let size = vec2((galley.size().x + 16.0).max(height), height);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same((height / 2.0) as u8),
        palette.surface,
    );
    ui.painter()
        .galley(rect.center() - galley.size() / 2.0, galley, palette.text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use youtfast_core::model::{Listing, Video};
    use youtfast_storage::settings::{SidebarEntry, default_sidebar, sanitize_sidebar};

    fn screen(width: f32, height: f32) -> egui::Rect {
        egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(width, height))
    }

    fn views(state: &State) -> Vec<View> {
        sidebar_items(state)
            .into_iter()
            .map(|item| item.1)
            .collect()
    }

    #[test]
    fn the_default_sidebar_keeps_its_original_buttons_and_order() {
        let mut state = State::default();
        assert_eq!(
            views(&state),
            [
                View::Home,
                View::Subscriptions,
                View::History,
                View::WatchLater,
                View::Playlists,
                View::Notifications,
                View::Account,
                View::Settings,
            ]
        );
        state.account = youtfast_app::AccountState::SignedIn(1);
        assert_eq!(views(&state).len(), 9);
        assert_eq!(views(&state)[4..6], [View::Liked, View::Playlists]);
    }

    #[test]
    fn the_sidebar_hides_and_reorders_buttons_and_keeps_signed_in_ones_gated() {
        let mut state = State::default();
        let mut entries = default_sidebar();
        entries.swap(0, 2);
        entries[1].visible = false;
        entries[4].visible = true;
        state.settings.sidebar = sanitize_sidebar(entries);
        assert_eq!(
            views(&state),
            [
                View::History,
                View::Home,
                View::WatchLater,
                View::Playlists,
                View::Notifications,
                View::Account,
                View::Settings,
            ]
        );
        // Shown in the setting, but still only for a signed-in account.
        state.account = youtfast_app::AccountState::SignedIn(1);
        assert!(views(&state).contains(&View::Liked));
        assert!(!views(&state).contains(&View::Subscriptions));
    }

    #[test]
    fn account_and_settings_stay_in_a_sidebar_saved_with_them_hidden() {
        let mut state = State::default();
        state.settings.sidebar = sanitize_sidebar(
            default_sidebar()
                .into_iter()
                .map(|e| SidebarEntry {
                    visible: false,
                    ..e
                })
                .collect(),
        );
        assert_eq!(views(&state), [View::Account, View::Settings]);
    }

    #[test]
    fn the_badges_follow_their_buttons_when_moved() {
        let mut state = State::default();
        let mut entries = default_sidebar();
        entries.reverse();
        state.settings.sidebar = entries;
        let items = sidebar_items(&state);
        assert_eq!(items[0].1, View::Settings);
        assert_eq!(items[0].3, None);
        let notifications = items.iter().find(|i| i.1 == View::Notifications).unwrap();
        assert_eq!(notifications.3, Some(0));
    }

    #[test]
    fn the_shortcuts_modal_fits_its_columns_and_keeps_the_padding() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0));
        let mut state = State {
            keys_open: true,
            ..State::default()
        };
        let mut output = egui::FullOutput::default();
        for _ in 0..3 {
            output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(0.0),
                    ..Default::default()
                },
                |_| keys_overlay(&ctx, &mut state),
            );
            output.textures_delta.clear();
        }
        let text_x = |wanted: &str| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == wanted => Some(text.pos.x),
                _ => None,
            })
        };
        let general = text_x("General").expect("the general column is named");
        let player = text_x("Player").expect("the player column is named");
        let rect = ctx
            .memory(|memory| memory.area_rect(egui::Id::new("keys")))
            .expect("the modal has an area");
        let right = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.pos.y > rect.top() + 60.0 => {
                    Some(text.pos.x + text.galley.size().x)
                }
                _ => None,
            })
            .fold(0.0, f32::max);
        assert!(
            (general - rect.left() - 20.0).abs() < 6.0,
            "the list keeps the modal's left padding"
        );
        assert!(
            player > general + 300.0,
            "the player column is beside the first list instead of below it"
        );
        assert!(
            rect.width() < 900.0,
            "the modal shrinks to its content instead of leaving a gap"
        );
        assert!(
            (40.0..55.0).contains(&(rect.right() - right)),
            "the labels stop at the scrollbar gutter instead of the modal edge"
        );
        assert!(
            rect.height() > 500.0,
            "the modal is tall enough to show the list without scrolling"
        );
        assert!(
            screen.contains_rect(rect),
            "the modal stays inside the window"
        );
        assert!(
            text_x("Sidebar").is_some(),
            "the last General row is visible instead of scrolled away"
        );
        assert!(
            text_x("Audio-only mode").is_some(),
            "the last Player row is visible instead of scrolled away"
        );
    }

    #[test]
    fn the_shortcuts_modal_follows_a_resized_window() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            keys_open: true,
            ..State::default()
        };
        let mut run = |screen: egui::Rect, open: bool| {
            for _ in 0..3 {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(0.0),
                        ..Default::default()
                    },
                    |_| {
                        if open {
                            keys_overlay(&ctx, &mut state);
                        }
                    },
                );
                output.textures_delta.clear();
            }
            ctx.memory(|memory| memory.area_rect(egui::Id::new("keys")))
                .expect("the modal has an area")
        };

        let tall = run(screen(1280.0, 800.0), true);
        let short = run(screen(1280.0, 500.0), true);
        assert!(
            short.height() < tall.height(),
            "the modal shrinks with the window instead of keeping its first size"
        );
        assert!(
            screen(1280.0, 500.0).contains_rect(short),
            "the shrunk modal stays inside the window"
        );

        let grown = run(screen(800.0, 800.0), true);
        assert!(
            grown.height() > short.height(),
            "the modal grows again after the window does"
        );
        assert!(
            screen(800.0, 800.0).contains_rect(grown),
            "the grown modal stays inside the window"
        );

        let stacked = run(screen(600.0, 600.0), true);
        assert!(
            stacked.width() < 600.0,
            "a narrow window gets the stacked layout instead of overflowing"
        );
        assert!(
            screen(600.0, 600.0).contains_rect(stacked),
            "the stacked modal stays inside the window"
        );

        let _ = run(screen(1280.0, 800.0), false);
        let reopened = run(screen(1280.0, 500.0), true);
        assert!(
            reopened.height() < tall.height(),
            "reopening on a short window does not restore the old tall size"
        );
        assert!(
            screen(1280.0, 500.0).contains_rect(reopened),
            "the reopened modal stays inside the short window"
        );
    }

    fn top_bar_frame(
        ctx: &egui::Context,
        state: &mut State,
        events: Vec<egui::Event>,
        actions: &mut Vec<Action>,
    ) -> egui::FullOutput {
        top_bar_frame_at(ctx, state, events, actions, 1280.0)
    }

    fn top_bar_frame_at(
        ctx: &egui::Context,
        state: &mut State,
        events: Vec<egui::Event>,
        actions: &mut Vec<Action>,
        width: f32,
    ) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ui| top_bar(ui, state, actions),
        );
        output.textures_delta.clear();
        output
    }

    fn pointer_click(
        ctx: &egui::Context,
        state: &mut State,
        pos: egui::Pos2,
        button: egui::PointerButton,
        actions: &mut Vec<Action>,
    ) {
        pointer_click_at(ctx, state, pos, button, actions, 1280.0);
    }

    fn pointer_click_at(
        ctx: &egui::Context,
        state: &mut State,
        pos: egui::Pos2,
        button: egui::PointerButton,
        actions: &mut Vec<Action>,
        width: f32,
    ) {
        for pressed in [true, false] {
            let _ = top_bar_frame_at(
                ctx,
                state,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                actions,
                width,
            );
        }
    }

    #[test]
    fn the_embedded_search_button_uses_the_applied_style_and_submits_the_query() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = State {
            query: "live music".into(),
            ..State::default()
        };
        // A saved selection can differ from the current appearance while it is captured.
        state.settings.interface_style = theme::InterfaceStyle::Classic;
        let mut actions = Vec::new();
        let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
        pointer_click(
            &ctx,
            &mut state,
            egui::pos2(450.0, 25.0),
            egui::PointerButton::Primary,
            &mut actions,
        );
        assert!(matches!(actions.as_slice(), [Action::Search(query)] if query == "live music"));
    }

    #[test]
    fn refresh_button_asks_the_page_to_reload() {
        // 800 is just above the wide layout's threshold, where the search
        // field is narrowest and closest to the navigation buttons.
        for width in [1280.0, 800.0] {
            let ctx = egui::Context::default();
            youtfast_appearance::theme::install_fonts(&ctx);
            let mut state = State::default();
            let mut actions = Vec::new();
            let _ = top_bar_frame_at(&ctx, &mut state, Vec::new(), &mut actions, width);
            pointer_click_at(
                &ctx,
                &mut state,
                egui::pos2(267.0, 28.0),
                egui::PointerButton::Primary,
                &mut actions,
                width,
            );
            assert_eq!(
                actions
                    .iter()
                    .filter(|action| matches!(action, Action::Refresh))
                    .count(),
                1,
                "the refresh button should ask for one reload at {width}px"
            );
        }
    }

    #[test]
    fn refresh_button_stays_clickable_in_a_narrow_window() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State::default();
        let mut actions = Vec::new();
        let _ = top_bar_frame_at(&ctx, &mut state, Vec::new(), &mut actions, 760.0);
        pointer_click_at(
            &ctx,
            &mut state,
            egui::pos2(164.0, 28.0),
            egui::PointerButton::Primary,
            &mut actions,
            760.0,
        );
        assert_eq!(
            actions
                .iter()
                .filter(|action| matches!(action, Action::Refresh))
                .count(),
            1,
            "the search field must not cover the refresh button"
        );
    }

    #[test]
    fn bell_opens_notifications_without_navigating_and_closes_on_second_click() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State::default();
        state.alerts.push(Video::from_id("test-video".into()));
        let bell = egui::pos2(1168.0, 28.0);
        let mut actions = Vec::new();
        let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
        pointer_click(
            &ctx,
            &mut state,
            bell,
            egui::PointerButton::Primary,
            &mut actions,
        );
        assert!(state.notifications_popup_open, "bell should open the popup");
        pointer_click(
            &ctx,
            &mut state,
            bell,
            egui::PointerButton::Primary,
            &mut actions,
        );
        assert!(
            !state.notifications_popup_open,
            "second click should close it"
        );
        assert_eq!(state.view, View::Home, "opening the bell must not navigate");
        assert_eq!(
            actions
                .iter()
                .filter(|action| matches!(action, Action::VisitNotifications))
                .count(),
            1,
            "only opening marks alerts visited"
        );
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Navigate(_)))
        );
    }

    #[test]
    fn notifications_popup_closes_on_outside_click() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            notifications_popup_open: true,
            ..State::default()
        };
        let mut actions = Vec::new();
        let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
        let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
        pointer_click(
            &ctx,
            &mut state,
            egui::pos2(300.0, 500.0),
            egui::PointerButton::Primary,
            &mut actions,
        );
        assert!(!state.notifications_popup_open);
    }

    #[test]
    fn notification_context_menu_remains_usable() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut video = Video::from_id("test-video".into());
        video.title = "A notification video".into();
        let mut state = State {
            notifications_popup_open: true,
            alerts_visit: vec![video],
            ..State::default()
        };
        let mut actions = Vec::new();
        let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
        let output = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
        let row = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "A notification video" => {
                    Some(text.pos + vec2(3.0, 3.0))
                }
                _ => None,
            })
            .expect("notification row is visible");
        pointer_click(
            &ctx,
            &mut state,
            row,
            egui::PointerButton::Secondary,
            &mut actions,
        );
        let output = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
        assert!(
            state.notifications_popup_open,
            "context menu must not close the notification list"
        );
        let play_next = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Play next" => {
                    Some(text.pos + vec2(3.0, 3.0))
                }
                _ => None,
            })
            .expect("context menu remains visible on the next frame");
        pointer_click(
            &ctx,
            &mut state,
            play_next,
            egui::PointerButton::Primary,
            &mut actions,
        );
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, Action::Enqueue { next: true, .. }))
        );
    }

    /// Draws one frame and reports the left edge of the sidebar's nav label:
    /// `Some` only when the sidebar is open, `None` on the rail.
    fn sidebar_label_x(
        ctx: &egui::Context,
        state: &mut State,
        frame: usize,
        events: Vec<egui::Event>,
        actions: &mut Vec<Action>,
    ) -> Option<f32> {
        sidebar_label_x_at_width(ctx, state, frame, 1512.0, events, actions)
    }

    fn sidebar_label_x_at_width(
        ctx: &egui::Context,
        state: &mut State,
        frame: usize,
        width: f32,
        events: Vec<egui::Event>,
        actions: &mut Vec<Action>,
    ) -> Option<f32> {
        let mut found = None;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(width, 906.0),
                )),
                time: Some(frame as f64 / 10.0),
                events,
                ..Default::default()
            },
            |ui| show(ui, state, None, None, actions),
        );
        output.textures_delta.clear();
        for shape in &output.shapes {
            let egui::Shape::Text(text) = &shape.shape else {
                continue;
            };
            if text.galley.text() == "Subscriptions" && text.pos.x < 240.0 {
                found = Some(text.pos.x);
            }
        }
        found
    }

    /// The frame's events for pressing `b`.
    fn toggle_press() -> Vec<egui::Event> {
        vec![
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
            egui::Event::Key {
                key: egui::Key::B,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]
    }

    #[test]
    fn slash_selects_unicode_query_and_tab_completes_without_submission() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = State {
            query: "café 🦀".into(),
            ..Default::default()
        };
        let mut actions = Vec::new();
        let key = |key| {
            vec![egui::Event::Key {
                key,
                physical_key: None,
                repeat: false,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }]
        };
        sidebar_label_x(&ctx, &mut state, 0, vec![], &mut actions);
        sidebar_label_x(&ctx, &mut state, 1, key(Key::Slash), &mut actions);
        sidebar_label_x(
            &ctx,
            &mut state,
            2,
            vec![egui::Event::Text("rust".into())],
            &mut actions,
        );
        assert_eq!(state.query, "rust");
        state.suggestions = vec!["rust egui".into()];
        state.suggestion_cursor = Some(0);
        sidebar_label_x(&ctx, &mut state, 3, key(Key::Tab), &mut actions);
        sidebar_label_x(
            &ctx,
            &mut state,
            4,
            vec![egui::Event::Text("!".into())],
            &mut actions,
        );
        assert_eq!(state.query, "rust egui!");
        assert!(!actions.iter().any(|a| matches!(a, Action::Search(_))));
    }

    #[test]
    fn editing_search_clears_stale_suggestions_before_the_next_response() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            query: "old".into(),
            suggestions: vec!["old suggestion".into()],
            suggestion_cursor: Some(0),
            ..Default::default()
        };
        let mut actions = Vec::new();
        sidebar_label_x(&ctx, &mut state, 0, Vec::new(), &mut actions);
        ctx.memory_mut(|memory| memory.request_focus(command_line_id()));
        sidebar_label_x(
            &ctx,
            &mut state,
            1,
            vec![egui::Event::Text("x".into())],
            &mut actions,
        );
        assert_ne!(state.query, "old");
        assert!(state.suggestions.is_empty());
        assert!(state.suggestion_cursor.is_none());
        assert!(
            !actions
                .iter()
                .any(|action| matches!(action, Action::Search(_)))
        );
    }

    #[test]
    fn notice_toast_lifts_above_watch_scroll_miniplayer_and_returns_when_hidden() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0));
        let state = State {
            view: View::Watch,
            watching: Some(youtfast_core::model::Video::from_id("abcdefghijk".into())),
            notice: Some("Link copied".into()),
            ..Default::default()
        };
        let status = Status {
            idle: false,
            ..Status::default()
        };
        let mut actions = Vec::new();
        for _ in 0..2 {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| {
                    player::mini(ui.ctx(), &state, Some(&status), None, &mut actions);
                    notice_toast(ui.ctx(), &state, &mut actions);
                },
            )
            .textures_delta
            .clear();
        }
        let mini = ctx
            .memory(|m| m.area_rect(egui::Id::new("mini-player")))
            .expect("miniplayer area");
        let lifted = ctx
            .memory(|m| m.area_rect(egui::Id::new("notice")))
            .expect("notice area");
        assert!(
            lifted.bottom() <= mini.top(),
            "notice {lifted:?} overlapped miniplayer {mini:?}"
        );
        // Without miniplayer drawn on this frame, the notice sits back at the bottom-right.
        for _ in 0..2 {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| notice_toast(ui.ctx(), &state, &mut actions),
            )
            .textures_delta
            .clear();
        }
        let resting = ctx
            .memory(|m| m.area_rect(egui::Id::new("notice")))
            .expect("resting notice area");
        assert!(resting.bottom() > mini.top());
    }

    #[test]
    fn the_watch_page_rail_yields_to_the_toggle() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            view: View::Watch,
            watching: Some(Video::from_id("aaaaaaaaaaa".into())),
            settings: youtfast_storage::settings::Settings {
                sidebar_collapsed: true,
                ..Default::default()
            },
            ..State::default()
        };
        let mut actions = Vec::new();

        // Untouched, the watch page folds the sidebar to its rail.
        let mut label = None;
        for frame in 0..3 {
            label = sidebar_label_x(&ctx, &mut state, frame, Vec::new(), &mut actions);
        }
        assert_eq!(label, None, "the watch page starts on the rail");

        // The toggle's first press there opens it (#25).
        assert!(sidebar_label_x(&ctx, &mut state, 3, toggle_press(), &mut actions).is_none());
        let action = actions.pop().expect("the `b` key emits the toggle action");
        assert!(
            state.settings.sidebar_collapsed,
            "the flag waits for the action to apply"
        );
        assert!(youtfast_app::apply_sidebar_action(
            &mut state, action, 1512.0
        ));
        assert!(!state.settings.sidebar_collapsed);
        assert!(state.sidebar_toggled);
        let mut label = None;
        for frame in 4..7 {
            label = sidebar_label_x(&ctx, &mut state, frame, Vec::new(), &mut actions);
        }
        assert!(label.is_some(), "the sidebar opens on the watch page");

        let restart_ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&restart_ctx);
        let mut restarted = State {
            view: View::Watch,
            settings: state.settings.clone(),
            ..State::default()
        };
        let mut restart_actions = Vec::new();
        assert_eq!(
            sidebar_label_x(
                &restart_ctx,
                &mut restarted,
                0,
                Vec::new(),
                &mut restart_actions
            ),
            None,
            "the automatic Watch rail returns on a new run"
        );

        state.view = View::Home;
        assert!(
            sidebar_label_x_at_width(&ctx, &mut state, 7, 800.0, Vec::new(), &mut actions)
                .is_some(),
            "the open choice overrides Home's narrow-window rail"
        );
        state.view = View::Watch;
        assert!(
            sidebar_label_x(&ctx, &mut state, 8, Vec::new(), &mut actions).is_some(),
            "the open choice persists when returning to watch"
        );

        // The next press folds it back; it applies after the frame, so the
        // visuals are read on the frames that follow. The choice then rules
        // every page.
        sidebar_label_x(&ctx, &mut state, 9, toggle_press(), &mut actions);
        let action = actions
            .pop()
            .expect("the second `b` emits the toggle action");
        assert!(youtfast_app::apply_sidebar_action(
            &mut state, action, 1512.0
        ));
        assert!(state.settings.sidebar_collapsed);
        let mut label = Some(0.0);
        for frame in 10..12 {
            label = sidebar_label_x(&ctx, &mut state, frame, Vec::new(), &mut actions);
        }
        assert_eq!(label, None, "the next press folds it back");
        state.view = View::Home;
        assert_eq!(
            sidebar_label_x(&ctx, &mut state, 12, Vec::new(), &mut actions),
            None,
            "the saved fold rules home too"
        );
    }

    #[test]
    fn the_first_toggle_on_wide_home_folds_and_the_next_opens() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State::default();
        let mut actions = Vec::new();

        assert!(
            sidebar_label_x(&ctx, &mut state, 0, Vec::new(), &mut actions).is_some(),
            "wide Home starts open"
        );
        sidebar_label_x(&ctx, &mut state, 1, toggle_press(), &mut actions);
        let action = actions.pop().expect("the `b` key emits the toggle action");
        assert!(youtfast_app::apply_sidebar_action(
            &mut state, action, 1512.0
        ));
        assert_eq!(
            sidebar_label_x(&ctx, &mut state, 2, Vec::new(), &mut actions),
            None,
            "the first press folds wide Home"
        );

        sidebar_label_x(&ctx, &mut state, 3, toggle_press(), &mut actions);
        let action = actions
            .pop()
            .expect("the second `b` emits the toggle action");
        assert!(youtfast_app::apply_sidebar_action(
            &mut state, action, 1512.0
        ));
        assert!(
            sidebar_label_x(&ctx, &mut state, 4, Vec::new(), &mut actions).is_some(),
            "the second press opens it again"
        );
    }

    #[test]
    fn first_sidebar_toggle_opens_the_automatic_rail_in_a_narrow_window() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State::default();
        let mut actions = Vec::new();

        assert_eq!(
            sidebar_label_x_at_width(&ctx, &mut state, 0, 800.0, Vec::new(), &mut actions),
            None,
            "a narrow window starts on the rail"
        );
        assert!(youtfast_app::apply_sidebar_action(
            &mut state,
            Action::ToggleSidebar,
            800.0
        ));
        assert!(
            sidebar_label_x_at_width(&ctx, &mut state, 1, 800.0, Vec::new(), &mut actions)
                .is_some(),
            "the first toggle opens the rail even while narrow"
        );
    }

    #[test]
    fn wheel_notches_scroll_at_the_platform_step() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State::default();
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    vec2(1280.0, 800.0),
                )),
                time: Some(0.0),
                ..Default::default()
            },
            |ui| show(ui, &mut state, None, None, &mut actions),
        );
        output.textures_delta.clear();
        assert_eq!(
            ctx.options(|options| options.input_options.line_scroll_speed),
            fastframe_scroll::WHEEL_STEP,
            "ui::show must apply fastframe_scroll's 120-point wheel step"
        );
    }

    #[test]
    fn arrow_keys_scroll_the_active_page_vertically_without_moving_the_card_cursor() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 600.0));
        let videos: Vec<Video> = (0..40)
            .map(|i| Video {
                title: format!("Video card {i}"),
                ..Video::from_id(format!("{i:011}"))
            })
            .collect();
        let mut state = State {
            view: View::Home,
            for_you: Listing::Ready(videos.clone()),
            feed: Listing::Ready(videos),
            feed_shown: 40,
            ..State::default()
        };
        state
            .library
            .push_subscription(youtfast_core::model::Channel {
                id: "UC123".into(),
                name: "Channel".into(),
                avatar: None,
            });
        let mut actions = Vec::new();
        let card_top = |output: &egui::FullOutput| {
            output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Video card 0" => Some(text.pos.y),
                _ => None,
            })
        };

        let mut initial = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                time: Some(0.0),
                ..Default::default()
            },
            |ui| show(ui, &mut state, None, None, &mut actions),
        );
        initial.textures_delta.clear();
        let y0 = card_top(&initial).expect("first card rendered on frame 0");

        let mut after_down = initial;
        for (frame, events) in [
            (
                1,
                vec![egui::Event::Key {
                    key: Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            ),
            (2, Vec::new()),
        ] {
            after_down = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(frame as f64 / 10.0),
                    events,
                    ..Default::default()
                },
                |ui| show(ui, &mut state, None, None, &mut actions),
            );
            after_down.textures_delta.clear();
        }
        let y_down = card_top(&after_down).expect("first card still visible after scrolling down");
        assert!(
            y_down < y0,
            "ArrowDown must scroll the page vertically down: y0={y0}, y_down={y_down}"
        );
        assert_eq!(state.cursor, 0, "ArrowDown must not move the card cursor");

        let mut after_up = after_down;
        for (frame, events) in [
            (
                3,
                vec![egui::Event::Key {
                    key: Key::ArrowUp,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            ),
            (4, Vec::new()),
        ] {
            after_up = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(frame as f64 / 10.0),
                    events,
                    ..Default::default()
                },
                |ui| show(ui, &mut state, None, None, &mut actions),
            );
            after_up.textures_delta.clear();
        }
        let y_up = card_top(&after_up).expect("first card visible after scrolling back up");
        assert!(
            y_up > y_down && (y_up - y0).abs() < 1.0,
            "ArrowUp must scroll the page back up: y0={y0}, y_down={y_down}, y_up={y_up}"
        );
        assert_eq!(state.cursor, 0, "ArrowUp must not move the card cursor");
    }

    #[test]
    fn update_notice_toast_shows_restart_now_and_hides_update_now_for_flatpak() {
        use youtfast_desktop::updater::{InstallMethod, ReleaseInfo, UpdateKind, UpdateState};

        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0));
        let mut actions = Vec::new();

        let run_toast = |state: &State, actions: &mut Vec<Action>| {
            let mut out = egui::FullOutput::default();
            for frame in 0..3 {
                out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(frame as f64 / 10.0),
                        ..Default::default()
                    },
                    |_ui| notice_toast(&ctx, state, actions),
                );
                out.textures_delta.clear();
            }
            out.shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };

        // Sandboxed Flatpak hides "Update now" and leaves "About" in the toast.
        let flatpak_state = State {
            view: View::Home,
            notice: Some("A new version of YouTFast is available.".into()),
            update: UpdateState::Available(ReleaseInfo {
                version: "0.9.0".into(),
                kind: UpdateKind::Minor,
                method: InstallMethod::Flatpak,
                install_supported: false,
                changelog: String::new(),
                html_url: "https://github.com/bcosta19/youtfast/releases/tag/v0.9.0".into(),
                asset_name: Some("youtfast-v0.9.0-x86_64.flatpak".into()),
                asset_url: Some("https://github.com/bcosta19/youtfast/releases/download/v0.9.0/youtfast-v0.9.0-x86_64.flatpak".into()),
                checksums_url: Some("https://github.com/bcosta19/youtfast/releases/download/v0.9.0/checksums.txt".into()),
            }),
            ..Default::default()
        };
        let texts = run_toast(&flatpak_state, &mut actions);
        assert!(!texts.contains(&"Update now".to_owned()));
        assert!(texts.contains(&"About".to_owned()));

        // Installed/staged update offers a direct "Restart now" button in the toast.
        let installed_state = State {
            view: View::Home,
            notice: Some("Update ready. Restart YouTFast to finish installing.".into()),
            update: UpdateState::Installed {
                version: "0.9.0".into(),
                kind: UpdateKind::Minor,
                changelog: String::new(),
                auto: false,
                pending_apply_on_exit: true,
            },
            ..Default::default()
        };
        let texts = run_toast(&installed_state, &mut actions);
        assert!(texts.contains(&"Restart now".to_owned()));
    }
}
