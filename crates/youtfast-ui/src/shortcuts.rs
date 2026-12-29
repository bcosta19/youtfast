//! The card cursor and the `?` keyboard shortcuts overlay.

use super::{
    Action, Align, ChannelTab, CornerRadius, Icon, Layout, RichText, Sense, State, View, theme, tr,
    vec2, widgets,
};

/// How many rows the current view's list has (0 = no cursor there).
pub(super) fn cursor_count(state: &State) -> usize {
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
pub(super) fn open_at(state: &State, index: usize) -> Option<Action> {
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
pub(super) fn keys_overlay(ctx: &egui::Context, state: &mut State) {
    let locale = state.settings.language;

    let palette = state.palette;
    let mut close = false;
    let id = egui::Id::unique("keys");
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
                ("← / → · h / l", "Grid columns"),
                ("Ctrl/Cmd+A", "Select all"),
                ("Shift+click", "Select range"),
                ("Ctrl/Cmd+click", "Open in new tab"),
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
pub(super) fn key_pill(ui: &mut egui::Ui, palette: &theme::Palette, key: &str) {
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
