//! Lists of videos as rows on a page: search results, and every other
//! page that shows videos (the feed, Watch later, liked videos, a
//! playlist, a channel). Each list carries its loading, empty and failed
//! states in its place. Also the page frame the list pages share: the
//! page padding and the bold page title.

use egui::{Align, CornerRadius, Layout, RichText, Stroke, Ui, vec2};
use youtfast_i18n::{format as trf, gettext as tr};

use super::widgets;
use youtfast_app::Action;
use youtfast_app::State;
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme;
use youtfast_core::model::{Listing, Video, View};

// Keys run before layout. Use the previous frame's column count, including
// partial rows at the end of each date group in Home.
#[derive(Clone)]
struct Grid {
    frame: u64,
    view: View,
    columns: usize,
    groups: Vec<usize>,
}

pub(crate) fn grid(ui: &Ui, state: &State, columns: usize, groups: Vec<usize>) {
    let grid = Grid {
        frame: ui.ctx().cumulative_frame_nr(),
        view: state.view,
        columns: columns.max(1),
        groups,
    };
    ui.data_mut(|data| data.insert_temp(egui::Id::new("listing grid"), grid));
}

impl Grid {
    fn step(&self, cursor: usize, count: usize, key: egui::Key) -> usize {
        let i = self.groups.partition_point(|&start| start <= cursor);
        let start = i.checked_sub(1).map_or(0, |n| self.groups[n]);
        let end = self.groups.get(i).copied().unwrap_or(count).min(count);
        let column = (cursor - start) % self.columns;
        let left = cursor - column;
        let right = (left + self.columns).min(end);
        match key {
            egui::Key::H | egui::Key::ArrowLeft => cursor.saturating_sub(1).max(left),
            egui::Key::L | egui::Key::ArrowRight => (cursor + 1).min(right - 1),
            egui::Key::J if right < count => {
                let limit = self
                    .groups
                    .get(i + usize::from(right == end))
                    .copied()
                    .unwrap_or(count);
                (right + column).min(limit.min(count) - 1)
            }
            egui::Key::K if left > start => cursor - self.columns,
            egui::Key::K if start > 0 => {
                let prev = i.checked_sub(2).map_or(0, |n| self.groups[n]);
                let last_row = start - 1 - (start - 1 - prev) % self.columns;
                (last_row + column).min(start - 1)
            }
            _ => cursor,
        }
    }
}

pub(crate) fn listing_keys(
    ctx: &egui::Context,
    state: &mut State,
    actions: &mut Vec<Action>,
) -> bool {
    use egui::Key;
    if state.keys_open || state.player_menu != youtfast_app::PlayerMenu::Closed {
        return false;
    }
    let Some((key, repeated)) = ctx.input(|input| {
        input.events.iter().find_map(|event| {
            let egui::Event::Key {
                key,
                pressed: true,
                repeat,
                modifiers,
                ..
            } = event
            else {
                return None;
            };
            let matches = match key {
                Key::Enter => modifiers.command && !modifiers.shift && !modifiers.alt,
                Key::H | Key::L => state.view != View::Channel && modifiers.is_none(),
                Key::ArrowLeft | Key::ArrowRight | Key::J | Key::K | Key::Q | Key::W | Key::X => {
                    modifiers.is_none()
                }
                _ => false,
            };
            matches.then_some((*key, *repeat))
        })
    }) else {
        return false;
    };
    if matches!(key, Key::Enter | Key::Q | Key::W | Key::X) {
        if !state.cursor_active || repeated {
            return false;
        }
        let Some(Action::Open(video)) = super::open_at(state, state.cursor) else {
            return false;
        };
        let modifiers = if key == Key::Enter {
            egui::Modifiers::COMMAND
        } else {
            egui::Modifiers::NONE
        };
        ctx.input_mut(|input| input.consume_key(modifiers, key));
        actions.push(match key {
            Key::Enter => Action::OpenVideoTab(video),
            Key::Q => Action::Enqueue { video, next: false },
            Key::W => Action::ToggleWatchLater(video),
            _ => Action::SelectVideo {
                id: video.id,
                index: state.cursor,
                range: false,
            },
        });
        return true;
    }
    let Some(grid) = ctx.data(|d| d.get_temp::<Grid>(egui::Id::new("listing grid"))) else {
        return false;
    };
    if grid.frame + 1 != ctx.cumulative_frame_nr() || grid.view != state.view {
        return false;
    }
    let count = super::cursor_count(state);
    if count == 0 {
        return false;
    }
    ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, key));
    if matches!(key, Key::ArrowLeft | Key::ArrowRight) {
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    state.cursor = if state.cursor_active {
        grid.step(state.cursor.min(count - 1), count, key)
    } else {
        0
    };
    state.cursor_moved = true;
    state.cursor_active = true;
    true
}

/// A page's central panel with DESIGN.md's padding: 24 px at the sides,
/// 16 px at the top.
pub fn panel(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    let frame = egui::Frame::central_panel(ui.style()).inner_margin(egui::Margin {
        left: 24,
        right: 24,
        top: 16,
        bottom: 0,
    });
    egui::CentralPanel::default()
        .frame(frame)
        .show(ui, |ui| add_contents(ui));
}

/// A page's own title in bold 24, with a secondary count after it.
pub fn title(ui: &mut Ui, state: &State, title: &str, count: Option<usize>) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .font(theme::bold(24.0))
                .color(state.palette.text),
        );
        if let Some(count) = count {
            ui.label(
                RichText::new(youtfast_core::util::thousands(count as u64))
                    .font(theme::regular(14.0))
                    .color(state.palette.secondary),
            );
        }
    });
    ui.add_space(12.0);
}

/// Toggle chip that enters or leaves multi-select mode in a video listing header.
pub fn select_toggle(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;
    if widgets::toggle_chip(
        ui,
        &state.palette,
        tr(locale, "Select").as_ref(),
        state.is_selecting(),
    )
    .clicked()
    {
        actions.push(Action::ToggleSelectionMode);
    }
}

/// Top selection bar shown above a video listing while multi-select is active.
/// Returns immediately with zero allocations when selection mode is inactive.
pub fn selection_bar(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    if !state.is_selecting() {
        return;
    }
    let locale = state.settings.language;
    let palette = &state.palette;
    let count = state.selection.len();
    let count_str = count.to_string();
    let selected_label = trf(locale, "{count} selected", &[("count", &count_str)]);

    egui::Frame::new()
        .fill(palette.panel)
        .corner_radius(CornerRadius::same(theme::RADIUS + 2))
        .stroke(Stroke::new(1.0, palette.accent.gamma_multiply(0.45)))
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
                ui.label(
                    RichText::new(selected_label)
                        .font(theme::semibold(13.5))
                        .color(palette.text),
                );
                ui.add_enabled_ui(count > 0, |ui| {
                    if state.settings.downloads.enabled
                        && widgets::button(
                            ui,
                            palette,
                            tr(locale, "Download").as_ref(),
                            widgets::ButtonStyle::Primary,
                        )
                        .clicked()
                    {
                        actions.push(Action::DownloadSelected);
                    }
                    if widgets::button(
                        ui,
                        palette,
                        tr(locale, "Add to queue").as_ref(),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                    {
                        actions.push(Action::EnqueueSelected);
                    }
                    if widgets::button(
                        ui,
                        palette,
                        tr(locale, "Watch later").as_ref(),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                    {
                        actions.push(Action::AddSelectedToWatchLater);
                    }
                    if widgets::button(
                        ui,
                        palette,
                        tr(locale, "Clear").as_ref(),
                        widgets::ButtonStyle::Normal,
                    )
                    .clicked()
                    {
                        actions.push(Action::ClearSelection);
                    }
                });
                if widgets::icon_button(ui, Icon::Close, 16.0, tr(locale, "Cancel").as_ref())
                    .clicked()
                {
                    actions.push(Action::ExitSelectionMode);
                }
            });
        });
    ui.add_space(10.0);
}

pub fn show(ui: &mut Ui, state: &State, actions: &mut Vec<Action>) {
    let locale = state.settings.language;

    panel(ui, |ui| {
        super::discovery::filters(ui, state, actions);
        if state.search_options.kind != youtfast_youtube::innertube::SearchKind::Videos {
            title(ui, state, tr(locale, "Search results").as_ref(), None);
            super::discovery::other_results(ui, state, actions);
            return;
        }
        let listing = &state.results;
        let has_videos = !listing.items().is_empty();
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(tr(locale, "Search results").as_ref())
                    .font(theme::bold(24.0))
                    .color(state.palette.text),
            );
            ui.label(
                RichText::new(youtfast_core::util::thousands(listing.items().len() as u64))
                    .font(theme::regular(14.0))
                    .color(state.palette.secondary),
            );
            if has_videos {
                ui.add_space(8.0);
                select_toggle(ui, state, actions);
            }
        });
        ui.add_space(12.0);
        if has_videos {
            selection_bar(ui, state, actions);
        }
        match listing {
            Listing::Idle => {}
            Listing::Loading => loading(ui, state, "results"),
            Listing::Failed(error) => failed(ui, state, error, actions),
            Listing::Ready(videos) if videos.is_empty() => nothing(
                ui,
                state,
                tr(locale, "Search for a video, channel or playlist").as_ref(),
            ),
            Listing::Ready(videos) => rows(ui, state, videos, true, true, actions),
        }
    });
}

/// The rows themselves, in a scroll area.
pub fn video_rows<'a>(
    ui: &mut Ui,
    state: &State,
    videos: impl IntoIterator<Item = &'a Video>,
    actions: &mut Vec<Action>,
) {
    rows(ui, state, videos, false, false, actions);
}

/// [`video_rows`] with the larger thumbnail and taller row the watch page's
/// widened Up next column uses.
pub fn video_rows_large<'a>(
    ui: &mut Ui,
    state: &State,
    videos: impl IntoIterator<Item = &'a Video>,
    actions: &mut Vec<Action>,
) {
    rows(ui, state, videos, true, false, actions);
}

/// [`video_rows`]; `large` draws search's big thumbnails, and `more` ends
/// the list with the continuation's row.
fn rows<'a>(
    ui: &mut Ui,
    state: &State,
    videos: impl IntoIterator<Item = &'a Video>,
    large: bool,
    more: bool,
    actions: &mut Vec<Action>,
) {
    let locale = state.settings.language;

    let videos: Vec<&Video> = videos.into_iter().collect();
    let mut draw = |ui: &mut Ui| {
        let height = if large {
            (ui.available_width() / 2.0).clamp(168.0, 360.0) * 9.0 / 16.0 + 12.0
        } else {
            106.0
        };
        virtual_rows(
            ui,
            height,
            videos.len(),
            state.cursor_moved.then_some(state.cursor),
            |ui, index| {
                let video = videos[index];
                let selected = state.is_cursor(index);
                let watched = widgets::watched(&state.library, video);
                let response = if large {
                    widgets::video_row_large(ui, state, video, watched, selected, locale)
                } else {
                    widgets::video_row(ui, state, video, None, watched, selected, locale)
                };
                if selected && state.cursor_moved {
                    response.clone().scroll_to_me(None);
                }
                let selectable = (state.view != View::Watch).then_some(index);
                widgets::video_interactions_at(ui, &response, state, video, selectable, actions);
            },
        );
        if more {
            widgets::more_row(
                ui,
                state,
                &state.results_more_state,
                state.results_more.is_some(),
                actions,
            );
        }
    };
    // Up next and Related share the watch page's own scroll offset.
    if state.view == View::Watch {
        draw(ui);
    } else {
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(ui, draw);
    }
}

pub fn virtual_rows(
    ui: &mut Ui,
    height: f32,
    count: usize,
    selected: Option<usize>,
    mut row: impl FnMut(&mut Ui, usize),
) {
    if count == 0 {
        return;
    }
    let stride = height + ui.spacing().item_spacing.y;
    let top = ui.next_widget_position().y;
    let range = visible_rows(
        ui.clip_rect().top() - top,
        ui.clip_rect().bottom() - top,
        stride,
        count,
    );
    let total = egui::Rect::from_min_size(
        egui::pos2(ui.next_widget_position().x, top),
        egui::vec2(
            ui.available_width(),
            stride * count as f32 - ui.spacing().item_spacing.y,
        ),
    );
    if let Some(index) = selected.filter(|index| *index < count) {
        let rect = egui::Rect::from_min_size(
            total.min + egui::vec2(0.0, index as f32 * stride),
            egui::vec2(total.width(), height),
        );
        ui.scroll_to_rect(rect, None);
    }
    if !range.is_empty() {
        let rect = egui::Rect::from_min_max(
            total.min + egui::vec2(0.0, range.start as f32 * stride),
            egui::pos2(total.right(), top + range.end as f32 * stride),
        );
        let mut rows = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        rows.skip_ahead_auto_ids(range.start);
        for index in range {
            let rect = egui::Rect::from_min_size(
                total.min + egui::vec2(0.0, index as f32 * stride),
                egui::vec2(total.width(), height),
            );
            let mut item = rows.new_child(egui::UiBuilder::new().id_salt(index).max_rect(rect));
            row(&mut item, index);
        }
    }
    ui.advance_cursor_after_rect(total);
}

fn visible_rows(top: f32, bottom: f32, stride: f32, count: usize) -> std::ops::Range<usize> {
    let first = ((top / stride).floor().max(0.0) as usize)
        .saturating_sub(1)
        .min(count);
    let last = (((bottom / stride).ceil() + 1.0).max(0.0) as usize).min(count);
    first..last.max(first)
}

/// A video's right-click menu: the queue, and this device's Watch later.
pub fn video_menu(
    response: &egui::Response,
    state: &State,
    video: &Video,
    actions: &mut Vec<Action>,
) {
    if !state.is_selecting() && response.middle_clicked() {
        actions.push(Action::OpenVideoTab(video.clone()));
    }
    response.context_menu(|ui| video_menu_items(ui, state, video, actions));
}

pub(crate) fn video_menu_items(
    ui: &mut Ui,
    state: &State,
    video: &Video,
    actions: &mut Vec<Action>,
) {
    let locale = state.settings.language;
    if ui.button(tr(locale, "Open in new tab").as_ref()).clicked() {
        actions.push(Action::OpenVideoTab(video.clone()));
        ui.close();
    }
    if ui.button(tr(locale, "Play next").as_ref()).clicked() {
        actions.push(Action::Enqueue {
            video: video.clone(),
            next: true,
        });
        ui.close();
    }
    if ui.button(tr(locale, "Add to queue").as_ref()).clicked() {
        actions.push(Action::Enqueue {
            video: video.clone(),
            next: false,
        });
        ui.close();
    }
    let later = state.library.in_watch_later(&video.id);
    let label = if later {
        "Remove from Watch later"
    } else {
        "Watch later on this device"
    };
    if ui.button(tr(locale, label).as_ref()).clicked() {
        actions.push(Action::ToggleWatchLater(video.clone()));
        ui.close();
    }
    if state.settings.downloads.enabled && !video.live {
        match state.download_button_state(&video.id) {
            youtfast_app::DownloadButtonState::Deleting => {
                ui.add_enabled(false, egui::Button::new(tr(locale, "Deleting…").as_ref()));
            }
            youtfast_app::DownloadButtonState::Finished => {
                ui.add_enabled(
                    false,
                    egui::Button::new(tr(locale, "Downloaded ✓").as_ref()),
                );
            }
            youtfast_app::DownloadButtonState::None | youtfast_app::DownloadButtonState::Failed => {
                if ui.button(tr(locale, "Download").as_ref()).clicked() {
                    actions.push(Action::Download {
                        video: video.clone(),
                        quality: None,
                    });
                    ui.close();
                }
            }
            _ => {
                ui.add_enabled(false, egui::Button::new(tr(locale, "Queued").as_ref()));
            }
        }
    }
    video_filter_menu_items(ui, state, video, actions);
    widgets::save_to_playlist_menu(ui, state, video, actions);
    if ui.button(tr(locale, "Copy link")).clicked() {
        actions.push(Action::CopyLink(video.url()));
        ui.close();
    }
    if ui.button(tr(locale, "Open in browser")).clicked() {
        actions.push(Action::OpenUrl(video.url()));
        ui.close();
    }
}

/// Feed-filtering items ("Not interested" and "Don't recommend channel") shared
/// by the card overflow menu and right-click menu; omitted on Channel pages.
pub(crate) fn video_filter_menu_items(
    ui: &mut Ui,
    state: &State,
    video: &Video,
    actions: &mut Vec<Action>,
) {
    if state.view == youtfast_core::model::View::Channel {
        return;
    }
    let locale = state.settings.language;
    let can_hide = !state.library.is_video_hidden(&video.id);
    let block_channel = video
        .channel_id
        .as_deref()
        .filter(|id| !id.is_empty() && !state.library.is_channel_blocked(id));
    if !can_hide && block_channel.is_none() {
        return;
    }
    ui.separator();
    if can_hide && ui.button(tr(locale, "Not interested").as_ref()).clicked() {
        actions.push(Action::HideVideo(video.id.clone()));
        ui.close();
    }
    if let Some(channel_id) = block_channel
        && ui
            .button(tr(locale, "Don't recommend channel").as_ref())
            .clicked()
    {
        actions.push(Action::BlockChannel(youtfast_core::model::Channel {
            id: channel_id.to_owned(),
            name: video.channel.clone().unwrap_or_default(),
            avatar: video.channel_avatar.clone(),
        }));
        ui.close();
    }
}

/// Keep the list's proportions in place while its first page is loading.
pub fn loading(ui: &mut Ui, state: &State, what: &'static str) {
    let locale = state.settings.language;

    ui.label(
        RichText::new(trf(
            locale,
            "Loading {what}…",
            &[("what", tr(locale, what).as_ref())],
        ))
        .color(state.palette.secondary),
    );
    ui.add_space(12.0);
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            loading_placeholders(ui, state);
        });
}

/// The placeholder content and label of [`loading`], without a scroll area.
pub fn loading_content(ui: &mut Ui, state: &State, what: &'static str) {
    let locale = state.settings.language;

    ui.label(
        RichText::new(trf(
            locale,
            "Loading {what}…",
            &[("what", tr(locale, what).as_ref())],
        ))
        .color(state.palette.secondary),
    );
    ui.add_space(12.0);
    loading_placeholders(ui, state);
}

fn loading_placeholders(ui: &mut Ui, state: &State) -> Vec<egui::Rect> {
    use youtfast_core::model::{ChannelTab, View};
    let cards = state.view == View::Home
        || (state.view == View::Channel
            && matches!(
                state.channel_tab,
                ChannelTab::Videos | ChannelTab::Shorts | ChannelTab::Live | ChannelTab::Search(_)
            ));
    let mut rects = Vec::new();
    if cards {
        let gap = 16.0;
        let (columns, width) = widgets::grid_columns(ui.available_width(), 280.0, gap, 5);
        for _ in 0..3 {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for _ in 0..columns {
                    let height = widgets::video_card_height(ui, width);
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
                    let thumb =
                        egui::Rect::from_min_size(rect.min, egui::vec2(width, width * 9.0 / 16.0));
                    placeholder(ui, state, thumb);
                    placeholder(
                        ui,
                        state,
                        egui::Rect::from_min_size(
                            thumb.left_bottom() + egui::vec2(0.0, 12.0),
                            egui::vec2(width * 0.9, 14.0),
                        ),
                    );
                    placeholder(
                        ui,
                        state,
                        egui::Rect::from_min_size(
                            thumb.left_bottom() + egui::vec2(0.0, 36.0),
                            egui::vec2(width * 0.6, 12.0),
                        ),
                    );
                    rects.push(rect);
                }
            });
            ui.add_space(gap);
        }
    } else {
        let channels = state.view == View::Subscriptions
            || (state.view == View::Results
                && state.search_options.kind == youtfast_youtube::innertube::SearchKind::Channels);
        let large = state.view == View::Results
            && state.search_options.kind == youtfast_youtube::innertube::SearchKind::Videos;
        let width = ui.available_width();
        let thumbnail_width = if channels {
            48.0
        } else if large {
            (width / 2.0).clamp(168.0, 360.0)
        } else {
            168.0
        };
        let height = if channels {
            64.0
        } else if large {
            thumbnail_width * 9.0 / 16.0 + 12.0
        } else {
            106.0
        };
        for _ in 0..6 {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
            let thumb = egui::Rect::from_min_size(
                rect.min + egui::vec2(0.0, 8.0),
                egui::vec2(thumbnail_width, if channels { 48.0 } else { height - 12.0 }),
            );
            if channels {
                ui.painter()
                    .circle_filled(thumb.center(), 24.0, state.palette.surface);
            } else {
                placeholder(ui, state, thumb);
            }
            let text_left = thumb.right() + 16.0;
            let available = (rect.right() - text_left).max(0.0);
            placeholder(
                ui,
                state,
                egui::Rect::from_min_size(
                    egui::pos2(text_left, rect.top() + 16.0),
                    egui::vec2(available * 0.85, 14.0),
                ),
            );
            placeholder(
                ui,
                state,
                egui::Rect::from_min_size(
                    egui::pos2(text_left, rect.top() + 40.0),
                    egui::vec2(available * 0.55, 12.0),
                ),
            );
            rects.push(rect);
        }
    }
    rects
}

fn placeholder(ui: &Ui, state: &State, rect: egui::Rect) {
    if ui.is_rect_visible(rect) {
        ui.painter()
            .rect_filled(rect, theme::RADIUS, state.palette.surface);
    }
}

/// The empty state: a centred title, then what would fill the list.
pub fn nothing(ui: &mut Ui, state: &State, hint: &str) {
    let locale = state.settings.language;

    empty(ui, state, tr(locale, "Nothing here").as_ref(), hint);
}

/// An empty state with its own title.
pub fn empty(ui: &mut Ui, state: &State, title: &str, hint: &str) {
    centered(ui, |ui| {
        ui.label(
            RichText::new(title)
                .font(theme::semibold(16.0))
                .color(state.palette.text),
        );
        ui.label(
            RichText::new(hint)
                .font(theme::regular(14.0))
                .color(state.palette.secondary),
        );
    });
}

/// The error in red, and Retry.
pub fn failed(ui: &mut Ui, state: &State, error: &str, actions: &mut Vec<Action>) {
    let locale = state.settings.language;

    centered(ui, |ui| {
        ui.label(
            RichText::new(youtfast_i18n::message(locale, error).as_ref())
                .font(theme::regular(14.0))
                .color(state.palette.red),
        );
        ui.add_space(8.0);
        if super::youtube_pause::request_button(ui, state, "Retry") {
            actions.push(Action::Refresh);
        }
    });
}

pub fn centered(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui)) {
    ui.with_layout(Layout::top_down(Align::Center), |ui| {
        ui.add_space(ui.available_height() * 0.25);
        add_contents(ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use egui::Key;

    #[test]
    fn moving_across_dates_respects_partial_rows() {
        let grid = Grid {
            frame: 0,
            view: View::Home,
            columns: 3,
            groups: vec![0, 5, 6],
        };
        for (from, key, to) in [
            (2, Key::J, 4),
            (4, Key::J, 5),
            (5, Key::J, 6),
            (8, Key::K, 5),
            (5, Key::K, 3),
            (4, Key::L, 4),
            (6, Key::H, 6),
            (6, Key::L, 7),
            (7, Key::J, 7),
            (0, Key::K, 0),
        ] {
            assert_eq!(grid.step(from, 9, key), to);
        }
    }

    #[test]
    fn grid_shortcuts_target_the_video_in_the_rendered_column() {
        let videos: Vec<_> = (0..5).map(|i| Video::from_id(format!("{i:011}"))).collect();
        let target = videos[4].clone();
        let mut state = State {
            view: View::Channel,
            page_videos: Listing::Ready(videos),
            cursor: 1,
            cursor_active: true,
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut actions = Vec::new();
        ctx.run_ui(Default::default(), |ui| grid(ui, &state, 3, vec![]))
            .textures_delta
            .clear();
        for key in [Key::J, Key::Q, Key::W, Key::X, Key::Enter] {
            let modifiers = if key == Key::Enter {
                egui::Modifiers::COMMAND
            } else {
                egui::Modifiers::NONE
            };
            ctx.run_ui(
                egui::RawInput {
                    events: vec![
                        egui::Event::ModifiersChanged(modifiers),
                        egui::Event::Key {
                            key,
                            physical_key: None,
                            pressed: true,
                            repeat: false,
                            modifiers,
                        },
                    ],
                    ..Default::default()
                },
                |ui| {
                    crate::keys::handle(ui.ctx(), &mut state, None, &mut actions);
                    grid(ui, &state, 3, vec![]);
                },
            )
            .textures_delta
            .clear();
        }
        assert!(state.is_cursor(4));
        assert_eq!(
            actions,
            [
                Action::Enqueue {
                    video: target.clone(),
                    next: false
                },
                Action::ToggleWatchLater(target.clone()),
                Action::SelectVideo {
                    id: target.id.clone(),
                    index: 4,
                    range: false
                },
                Action::OpenVideoTab(target)
            ]
        );
    }

    #[test]
    fn fresh_grid_activates_first_card_consumes_keys_and_clamps_zero_columns() {
        let videos: Vec<_> = (0..6).map(|i| Video::from_id(format!("{i:011}"))).collect();
        let mut state = State {
            view: View::Channel,
            page_videos: Listing::Ready(videos),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let mut actions = Vec::new();
        let step_key = |state: &mut State, actions: &mut Vec<Action>, cols: usize, key: Key| {
            let mut still_pressed = false;
            ctx.run_ui(
                egui::RawInput {
                    events: vec![egui::Event::Key {
                        key,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: egui::Modifiers::NONE,
                    }],
                    ..Default::default()
                },
                |ui| {
                    crate::keys::handle(ui.ctx(), state, None, actions);
                    still_pressed = ui.input(|i| i.key_pressed(key));
                    let _ = ui.button("focusable");
                    grid(ui, state, cols, vec![]);
                },
            )
            .textures_delta
            .clear();
            still_pressed
        };

        // Zero columns clamps to 1 instead of panicking on division.
        ctx.run_ui(Default::default(), |ui| grid(ui, &state, 0, vec![]))
            .textures_delta
            .clear();
        assert!(!step_key(&mut state, &mut actions, 3, Key::J));
        assert!(state.is_cursor(0));

        // Second J advances by one row (3 columns) to card 3.
        assert!(!step_key(&mut state, &mut actions, 3, Key::J));
        assert!(state.is_cursor(3));

        // ArrowRight moves horizontally, consumes the key, and leaves focus unset.
        assert!(!step_key(&mut state, &mut actions, 3, Key::ArrowRight));
        assert!(state.is_cursor(4));
        assert!(ctx.memory(|m| m.focused().is_none()));
    }

    #[test]
    fn recommendations_contribute_their_full_virtual_height_to_watch() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let state = State {
            view: View::Watch,
            ..Default::default()
        };
        let videos: Vec<_> = (0..100)
            .map(|i| Video::from_id(format!("{i:011}")))
            .collect();
        for large in [false, true] {
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(640., 480.),
                    )),
                    ..Default::default()
                },
                |ui| {
                    let page = egui::ScrollArea::vertical().show(ui, |ui| {
                        rows(ui, &state, &videos, large, false, &mut Vec::new())
                    });
                    assert!(page.content_size.y >= 106. * videos.len() as f32);
                },
            )
            .textures_delta
            .clear();
        }
    }

    #[test]
    fn loading_placeholders_keep_stable_geometry_at_phone_and_desktop_widths() {
        for width in [480.0, 1280.0] {
            for view in [
                youtfast_core::model::View::Home,
                youtfast_core::model::View::Results,
                youtfast_core::model::View::Channel,
                youtfast_core::model::View::Subscriptions,
                youtfast_core::model::View::Playlist,
            ] {
                let ctx = egui::Context::default();
                youtfast_appearance::theme::install_fonts(&ctx);
                let state = State {
                    view,
                    ..Default::default()
                };
                let mut previous = Vec::new();
                for frame in 0..3 {
                    let mut rects = Vec::new();
                    let mut output = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(width, 720.0),
                            )),
                            ..Default::default()
                        },
                        |ui| {
                            egui::CentralPanel::default().show(ui, |ui| {
                                rects = loading_placeholders(ui, &state);
                            });
                        },
                    );
                    output.textures_delta.clear();
                    assert!(!rects.is_empty());
                    assert!(rects.iter().all(|rect| rect.is_finite()
                        && rect.width() > 0.0
                        && rect.height() > 0.0
                        && rect.left() >= 0.0
                        && rect.right() <= width));
                    if frame == 2 {
                        assert_eq!(
                            rects, previous,
                            "loading geometry moved for {view:?} at {width}"
                        );
                    }
                    previous = rects;
                }
                assert_eq!(
                    youtfast_app::images::drawn_count(&ctx),
                    0,
                    "placeholders must not request real thumbnails"
                );
            }
        }
    }

    fn click_label(
        state: &State,
        label: &str,
        hint: Option<&str>,
        render: fn(&mut Ui, &State, &mut Vec<Action>),
    ) -> Vec<Action> {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let mut first = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| render(ui, state, &mut Vec::new()),
        );
        if let Some(hint) = hint {
            assert!(
                first.shapes.iter().any(|shape| matches!(&shape.shape,
                    egui::epaint::Shape::Text(text) if text.galley.text() == hint
                )),
                "missing {hint}"
            );
        }
        let position = first
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) if text.galley.text().contains(label) => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("button {label} missing"));
        first.textures_delta.clear();
        let mut actions = Vec::new();
        for pressed in [true, false] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(position),
                        egui::Event::PointerButton {
                            pos: position,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| render(ui, state, &mut actions),
            );
            output.textures_delta.clear();
        }
        actions
    }

    #[test]
    fn retry_on_failed_typed_search_requests_a_refresh() {
        let mut state = State {
            view: youtfast_core::model::View::Results,
            search_query: "Rust".into(),
            ..Default::default()
        };
        state.search_options.kind = youtfast_youtube::innertube::SearchKind::Channels;
        state.results_channels = Listing::Failed("Falha temporária".into());
        assert_eq!(click_label(&state, "Retry", None, show), [Action::Refresh]);
    }

    #[test]
    fn a_youtube_pause_disables_listing_retry_and_pagination_but_not_local_rows() {
        use std::time::{Duration, Instant};
        use youtfast_app::YouTubeRequestStatus;
        use youtfast_core::model::{Channel, FeedFilter, Fetch, View};

        let mut state = State {
            view: View::Results,
            results: Listing::Failed("Synthetic failure".into()),
            youtube_requests: YouTubeRequestStatus::PausedUntil(
                Instant::now() + Duration::from_secs(120),
            ),
            ..Default::default()
        };
        let countdown = Some("Try again in 2 min");
        assert!(click_label(&state, "Retry", countdown, show).is_empty());
        assert!(
            click_label(&state, "Load more", countdown, |ui, state, actions| {
                widgets::more_row(ui, state, &Fetch::Idle, true, actions);
            })
            .is_empty()
        );
        assert!(
            click_label(&state, "Retry", countdown, |ui, state, actions| {
                widgets::more_row(
                    ui,
                    state,
                    &Fetch::Failed("Synthetic failure".into()),
                    true,
                    actions,
                );
            })
            .is_empty()
        );
        state.view = View::Home;
        state.feed_filter = FeedFilter::All;
        state.feed = Listing::Ready(vec![Video::from_id("synthetic00".into())]);
        state.feed_shown = 0;
        state.library.push_subscription(Channel::default());
        assert_eq!(
            click_label(&state, "Load more", None, super::super::library::home),
            [Action::LoadMore]
        );
    }

    #[test]
    fn playlist_with_metadata_exposes_play_all_as_an_action() {
        let state = State {
            view: youtfast_core::model::View::Playlist,
            page: Some(youtfast_app::Page::Playlist {
                id: "synthetic-playlist".into(),
                name: "Título anterior".into(),
            }),
            playlist_details: Some(youtfast_youtube::innertube::PlaylistDetails {
                name: "Aulas de Rust".into(),
                channel: Some("Canal".into()),
                description: "Aprenda Rust".into(),
                videos: Some(30),
                ..Default::default()
            }),
            page_videos: Listing::Ready(vec![Video::from_id("aaaaaaaaaaa".into())]),
            ..Default::default()
        };
        assert_eq!(
            click_label(&state, "Play all", None, super::super::library::page),
            [Action::PlayPlaylist]
        );
    }

    fn scroll_to_footer_and_click(
        state: &State,
        width: f32,
        render: fn(&mut Ui, &State, &mut Vec<Action>),
    ) {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 720.0));
        let mut button = None;
        for frame in 0..40 {
            let mut events = vec![egui::Event::PointerMoved(egui::pos2(width / 2.0, 560.0))];
            if frame > 0 {
                events.push(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    phase: egui::TouchPhase::Move,
                    delta: egui::vec2(0.0, -1000.0),
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(frame as f64 / 10.0),
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| render(ui, state, &mut Vec::new()),
            );
            button = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text)
                    if matches!(text.galley.text(), "Load more" | "Carregar mais") =>
                {
                    let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                    (shape.clip_rect.contains_rect(rect) && screen.contains_rect(rect))
                        .then_some(rect)
                }
                _ => None,
            });
            output.textures_delta.clear();
            if button.is_some() {
                break;
            }
        }
        let rect =
            button.unwrap_or_else(|| panic!("continuation footer is unreachable at width {width}"));
        assert!(rect.bottom() <= screen.bottom() && rect.right() <= screen.right());
        let mut actions = Vec::new();
        for (frame, pressed) in [true, false].into_iter().enumerate() {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(5.0 + frame as f64 / 10.0),
                    screen_rect: Some(screen),
                    events: vec![
                        egui::Event::PointerMoved(rect.center()),
                        egui::Event::PointerButton {
                            pos: rect.center(),
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ui| render(ui, state, &mut actions),
            );
            output.textures_delta.clear();
        }
        assert_eq!(
            actions,
            [Action::LoadMore],
            "footer did not receive the click at width {width}"
        );
    }

    #[test]
    fn channel_search_and_playlist_footers_are_reachable_and_clickable_after_long_lists() {
        let more = youtfast_youtube::innertube::More {
            ctoken: "synthetic-next-page".into(),
            endpoint: youtfast_youtube::innertube::ContinuationEndpoint::Browse,
            visitor_data: None,
            authenticated: false,
            ours: false,
            owner: None,
        };
        let mut channels = State {
            view: youtfast_core::model::View::Results,
            results_more: Some(more.clone()),
            ..Default::default()
        };
        channels.search_options.kind = youtfast_youtube::innertube::SearchKind::Channels;
        channels.results_channels = Listing::Ready(
            (0..60)
                .map(|index| youtfast_core::model::Channel {
                    id: format!("UC{index:022}"),
                    name: format!("Canal {index}"),
                    avatar: None,
                })
                .collect(),
        );
        let playlist = State {
            view: youtfast_core::model::View::Playlist,
            page: Some(youtfast_app::Page::Playlist {
                id: "synthetic-playlist".into(),
                name: "Playlist sintética".into(),
            }),
            page_more: Some(more),
            page_videos: Listing::Ready(
                (0..60)
                    .map(|index| Video::from_id(format!("{index:011}")))
                    .collect(),
            ),
            ..Default::default()
        };
        for width in [480.0, 1280.0] {
            scroll_to_footer_and_click(&channels, width, show);
            scroll_to_footer_and_click(&playlist, width, super::super::library::page);
            let mut empty = State {
                view: youtfast_core::model::View::Playlist,
                page: playlist.page.clone(),
                page_videos: Listing::Ready(Vec::new()),
                ..State::default()
            };
            empty.page_more = playlist.page_more.clone();
            scroll_to_footer_and_click(&empty, width, super::super::library::page);
        }
    }

    #[test]
    fn rows_with_nested_controls_keep_their_identity_when_scrolled() {
        let ctx = egui::Context::default();
        let mut ids = Vec::new();
        for offset in [0.0, 200.0] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .vertical_scroll_offset(offset)
                            .show(ui, |ui| {
                                virtual_rows(ui, 32.0, 1000, None, |ui, index| {
                                    let (rect, response) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 32.0),
                                        egui::Sense::click(),
                                    );
                                    let mut inner =
                                        ui.new_child(egui::UiBuilder::new().max_rect(rect));
                                    inner.label("nested control");
                                    if index == 7 {
                                        ids.push(response.id);
                                    }
                                });
                            });
                    });
                },
            );
            output.textures_delta.clear();
        }
        assert_eq!(ids.len(), 2);
        assert_eq!(ids[0], ids[1]);
    }

    #[test]
    fn only_visible_rows_and_a_small_margin_are_laid_out() {
        assert_eq!(visible_rows(0.0, 400.0, 100.0, 1000), 0..5);
        assert_eq!(visible_rows(99000.0, 100000.0, 100.0, 1000), 989..1000);
        assert_eq!(visible_rows(-500.0, -100.0, 100.0, 1000), 0..0);
        assert_eq!(visible_rows(-500.0, -10.0, 100.0, 1000), 0..1);
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let state = State::default();
        let videos: Vec<_> = (0..1000)
            .map(|index| Video::from_id(format!("{index:011}")))
            .collect();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 480.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default()
                    .show(ctx, |ui| video_rows(ui, &state, &videos, &mut Vec::new()));
            },
        );
        output.textures_delta.clear();
        let drawn = youtfast_app::images::drawn_count(&ctx);
        assert!(drawn > 0 && drawn < 10, "drawn thumbnails: {drawn}");
    }

    #[test]
    fn keyboard_selection_reaches_an_offscreen_row_and_the_footer_stays_in_the_flow() {
        let ctx = egui::Context::default();
        let mut seen = false;
        let mut footer = false;
        for frame in 0..60 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(frame as f64 / 10.0),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            virtual_rows(
                                ui,
                                106.0,
                                1000,
                                (frame == 1).then_some(999),
                                |ui, index| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::vec2(ui.available_width(), 106.0),
                                        egui::Sense::hover(),
                                    );
                                    if index == 999 && ui.is_rect_visible(rect) {
                                        seen = true;
                                    }
                                },
                            );
                            let (rect, _) = ui.allocate_exact_size(
                                egui::vec2(ui.available_width(), 32.0),
                                egui::Sense::hover(),
                            );
                            footer |= ui.is_rect_visible(rect);
                            if frame == 30 {
                                ui.scroll_to_rect(rect, Some(egui::Align::BOTTOM));
                            }
                        });
                    });
                },
            );
            output.textures_delta.clear();
        }
        assert!(seen, "the selected row never reached the viewport");
        assert!(footer, "the continuation footer never reached the viewport");
    }

    #[test]
    fn selection_mode_toggles_cards_instead_of_opening_and_shows_top_bar() {
        let mut videos = vec![
            Video::from_id("sel00000001".into()),
            Video::from_id("sel00000002".into()),
        ];
        videos[0].title = "First selectable video".into();
        videos[1].title = "Second selectable video".into();
        let mut state = State {
            view: View::Results,
            results: Listing::Ready(videos),
            ..Default::default()
        };

        // Clicking Select in the header toggles selection mode.
        assert_eq!(
            click_label(&state, "Select", None, show),
            [Action::ToggleSelectionMode]
        );

        // Enter selection mode and select the first row: top bar appears and clicking a card
        // emits SelectVideo instead of Open.
        state.selection.enter(View::Results);
        let actions = click_label(&state, "First selectable video", Some("0 selected"), show);
        assert_eq!(
            actions,
            [Action::SelectVideo {
                id: "sel00000001".into(),
                index: 0,
                range: false,
            }]
        );

        state.select_video("sel00000001", 0, false);
        assert_eq!(
            click_label(&state, "Add to queue", Some("1 selected"), show),
            [Action::EnqueueSelected]
        );
        assert_eq!(
            click_label(&state, "Watch later", Some("1 selected"), show),
            [Action::AddSelectedToWatchLater]
        );
        assert_eq!(
            click_label(&state, "Clear", Some("1 selected"), show),
            [Action::ClearSelection]
        );

        // Download button in selection bar appears only when downloads are enabled.
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| show(ui, &state, &mut Vec::new()),
        );
        out.textures_delta.clear();
        assert!(
            !out.shapes.iter().any(|shape| matches!(&shape.shape, egui::epaint::Shape::Text(text) if text.galley.text() == "Download")),
            "Download button must be hidden while downloads are disabled"
        );

        state.settings.downloads.notice_accepted = true;
        state.settings.downloads.enabled = true;
        assert_eq!(
            click_label(&state, "Download", Some("1 selected"), show),
            [Action::DownloadSelected]
        );
    }
}
