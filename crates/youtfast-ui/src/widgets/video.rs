//! Video thumbnails, list rows, grid cards, and card hover/menu interactions.

use egui::text::LayoutJob;
use egui::{
    Color32, CornerRadius, CursorIcon, FontId, Id, Pos2, Rect, Response, Sense, Stroke, Ui, pos2,
    vec2,
};
use youtfast_i18n::{Locale, format as trf, gettext as tr};

use super::{
    MEMBERS_GOLD, avatar, focus_outline, hover_fade, line, mix, press_fade, row_fill_radius,
    style_spec,
};
use youtfast_app::{Action, State};
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme::{self, Palette, RADIUS, RADIUS_SMALL};
use youtfast_core::model::{Channel, Video};
use youtfast_core::util;
use youtfast_storage::library::Library;

/// A compact overlay icon button over a thumbnail (Watch later, Add to queue).
fn overlay_icon_button(
    ui: &mut Ui,
    rect: Rect,
    id: Id,
    icon: Icon,
    tint: Color32,
    hint: &str,
) -> Response {
    let response = ui
        .interact(rect, id, Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(hint);
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), hint));
    let hover = hover_fade(ui, &response);
    let press = press_fade(ui, &response);
    let radius = CornerRadius::same(RADIUS);
    let bg = Color32::from_black_alpha((195.0 + 40.0 * hover - 15.0 * press) as u8);
    ui.painter().rect_filled(rect, radius, bg);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, Color32::from_white_alpha((32.0 + 36.0 * hover) as u8)),
        egui::StrokeKind::Inside,
    );
    focus_outline(ui, &response, radius);
    let icon_size = 18.0;
    icon.image(tint, icon_size).paint_at(
        ui,
        Rect::from_center_size(rect.center(), vec2(icon_size, icon_size)),
    );
    response
}

/// The duration (or LIVE) in the thumbnail's corner, YouTube's way.
fn badge(
    ui: &Ui,
    thumbnail: Rect,
    video: &Video,
    palette: &Palette,
    locale: Locale,
) -> Option<Rect> {
    let (text, fill, border) = if video.live {
        (tr(locale, "LIVE").into_owned(), palette.red, false)
    } else {
        let seconds = video.duration?;
        (
            util::duration(seconds),
            Color32::from_black_alpha(210),
            true,
        )
    };
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(text, theme::semibold(12.0), Color32::WHITE);
    let size = galley.size() + vec2(10.0, 4.0);
    let rect = Rect::from_min_size(thumbnail.right_bottom() - size - vec2(6.0, 6.0), size);
    let radius = CornerRadius::same(RADIUS_SMALL + 1);
    painter.rect_filled(rect, radius, fill);
    if border {
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, Color32::from_white_alpha(22)),
            egui::StrokeKind::Inside,
        );
    }
    painter.galley(rect.min + vec2(5.0, 2.0), galley, Color32::WHITE);
    Some(rect)
}

/// The "Members only" mark in a thumbnail's lower left. The duration or LIVE
/// badge keeps the other corner; on a thumbnail too small for the label, a
/// gold star stands in so neither mark overflows or covers the other.
fn members_badge(ui: &Ui, thumbnail: Rect, duration: Option<Rect>, locale: Locale) {
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(
        tr(locale, "Members only").into_owned(),
        theme::semibold(11.0),
        MEMBERS_GOLD,
    );
    let size = galley.size() + vec2(10.0, 4.0);
    let left = thumbnail.left() + 6.0;
    let right = duration.map_or(thumbnail.right() - 6.0, |rect| rect.left() - 6.0);
    if left + size.x <= right {
        let rect = Rect::from_min_size(pos2(left, thumbnail.bottom() - size.y - 6.0), size);
        let radius = CornerRadius::same(RADIUS_SMALL + 1);
        painter.rect_filled(rect, radius, Color32::from_black_alpha(210));
        painter.rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, Color32::from_white_alpha(22)),
            egui::StrokeKind::Inside,
        );
        painter.galley(rect.min + vec2(5.0, 2.0), galley, MEMBERS_GOLD);
    } else {
        compact_members_badge(ui, thumbnail);
    }
}

/// A small gold star in a thumbnail's upper left, for thumbnails too small
/// for the text mark. The lower right stays free for the duration.
fn compact_members_badge(ui: &Ui, thumbnail: Rect) {
    let center = pos2(thumbnail.left() + 9.5, thumbnail.top() + 9.5);
    let painter = ui.painter();
    painter.circle_filled(center, 5.5, Color32::from_black_alpha(210));
    let points: [Pos2; 10] = std::array::from_fn(|index| {
        let angle = -std::f32::consts::FRAC_PI_2 + index as f32 * std::f32::consts::PI / 5.0;
        let radius = if index % 2 == 0 { 3.8 } else { 1.6 };
        center + vec2(angle.cos() * radius, angle.sin() * radius)
    });
    for index in 0..points.len() {
        painter.add(egui::Shape::convex_polygon(
            vec![center, points[index], points[(index + 1) % points.len()]],
            MEMBERS_GOLD,
            Stroke::NONE,
        ));
    }
}

/// Uses a community thumbnail only after egui has decoded and uploaded it.
pub(crate) fn video_thumbnail(ui: &Ui, state: &State, video: &Video) -> egui::Image<'static> {
    if let Some(url) = state.dearrow_thumbnail_url(video) {
        let (dearrow, status) = youtfast_app::images::remote_with_status(ui, &url);
        if matches!(status, Some(Ok(_)))
            && matches!(
                dearrow.load_for_size(ui.ctx(), egui::Vec2::ZERO),
                Ok(egui::load::TexturePoll::Ready { .. })
            )
        {
            return dearrow;
        }
    }
    const HEAD: &str = "https://i.ytimg.com/vi/";
    const TAIL: &str = "/mqdefault.jpg";
    let mut stack = [0u8; 96];
    let needed = HEAD.len() + video.id.len() + TAIL.len();
    if needed <= stack.len() {
        stack[..HEAD.len()].copy_from_slice(HEAD.as_bytes());
        let mid = HEAD.len() + video.id.len();
        stack[HEAD.len()..mid].copy_from_slice(video.id.as_bytes());
        stack[mid..needed].copy_from_slice(TAIL.as_bytes());
        if let Ok(url) = std::str::from_utf8(&stack[..needed]) {
            return youtfast_app::images::remote(ui, url);
        }
    }
    youtfast_app::images::remote(ui, &video.thumbnail())
}

/// The thumbnail, rounded, with its corner badge, and the part watched
/// (0..1) as YouTube's red bar along its bottom edge.
pub(crate) fn thumbnail(
    ui: &mut Ui,
    state: &State,
    video: &Video,
    rect: Rect,
    watched: Option<f32>,
    locale: Locale,
) {
    let palette = &state.palette;
    if !ui.is_rect_visible(rect) {
        return;
    }
    let thumb_r = style_spec(ui).thumb_radius;
    let radius = CornerRadius::same(thumb_r);
    ui.painter().rect_filled(rect, radius, palette.surface);
    video_thumbnail(ui, state, video)
        .fit_to_exact_size(rect.size())
        .corner_radius(radius)
        .paint_at(ui, rect);
    let hairline = thumbnail_hairline(palette);
    ui.painter().rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, hairline),
        egui::StrokeKind::Inside,
    );
    let duration = badge(ui, rect, video, palette, locale);
    if video.is_members_only() {
        members_badge(ui, rect, duration, locale);
    }
    if let Some(watched) = watched.filter(|fraction| *fraction > 0.0) {
        let track = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 4.0), rect.right_bottom());
        ui.painter().rect_filled(
            track,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: thumb_r,
                se: thumb_r,
            },
            Color32::from_black_alpha(165),
        );
        let fraction = watched.clamp(0.0, 1.0);
        let played = Rect::from_min_size(track.min, vec2(track.width() * fraction, track.height()));
        ui.painter().rect_filled(
            played,
            CornerRadius {
                nw: 0,
                ne: 0,
                sw: thumb_r,
                se: if fraction >= 0.99 { thumb_r } else { 0 },
            },
            palette.accent,
        );
    }
}

thread_local! {
    /// Hands the most recently drawn video card/row's channel and avatar hit
    /// rects directly to [`video_interactions`] without locking `ctx.data`.
    static LAST_LINK_RECTS: std::cell::Cell<(Id, Option<Rect>, Option<Rect>)> =
        const { std::cell::Cell::new((Id::NULL, None, None)) };
}

fn record_link_rects(id: Id, channel_rect: Option<Rect>, avatar_rect: Option<Rect>) {
    LAST_LINK_RECTS.set((id, channel_rect, avatar_rect));
}

fn take_link_rects(id: Id) -> Option<(Option<Rect>, Option<Rect>)> {
    let (cached_id, channel, avatar) = LAST_LINK_RECTS.get();
    (cached_id == id).then(|| {
        LAST_LINK_RECTS.set((Id::NULL, None, None));
        (channel, avatar)
    })
}

/// The text YouTube puts beside or under a thumbnail: the title on up to
/// two lines, the channel, then `views · age` (and the note). Drawn from
/// `at`, `width` wide. Returns the channel link rect when drawn.
#[allow(
    clippy::too_many_arguments,
    reason = "Explicit language alongside drawing geometry, identity and presentation"
)]
fn video_text(
    ui: &Ui,
    state: &State,
    video: &Video,
    note: Option<&str>,
    at: Pos2,
    width: f32,
    locale: Locale,
) -> Option<Rect> {
    let palette = &state.palette;
    let painter = ui.painter();
    let lines = |text: &str, font: FontId, color: Color32, rows: usize| {
        let mut job = LayoutJob::default();
        job.append(text, 0.0, egui::TextFormat::simple(font, color));
        job.wrap.max_width = width;
        job.wrap.max_rows = rows;
        job.wrap.overflow_character = Some('…');
        painter.layout_job(job)
    };
    let mut y = at.y;
    let title = lines(
        state.display_title(video),
        theme::semibold(14.0),
        palette.text,
        2,
    );
    y += title.rect.height() + 5.0;
    painter.galley(at, title, palette.text);
    let mut channel_rect = None;
    if let Some(channel) = video.channel.as_deref().filter(|name| !name.is_empty()) {
        let galley = lines(channel, theme::regular(13.0), palette.secondary, 1);
        let height = galley.rect.height();
        if video.channel_id.is_some() {
            channel_rect = Some(Rect::from_min_size(
                pos2(at.x, y),
                vec2(galley.size().x, height),
            ));
        }
        painter.galley(pos2(at.x, y), galley, palette.secondary);
        y += height + 2.0;
    }
    let mut rest = meta(video, locale);
    if let Some(note) = note.filter(|note| !note.is_empty()) {
        if !rest.is_empty() {
            rest.push_str(" · ");
        }
        rest.push_str(note);
    }
    if !rest.is_empty() {
        let galley = lines(&rest, theme::regular(13.0), palette.secondary, 1);
        painter.galley(pos2(at.x, y), galley, palette.secondary);
    }
    channel_rect
}

/// The part of `video` watched (0..1), from its resume position.
pub fn watched(library: &Library, video: &Video) -> Option<f32> {
    video
        .duration
        .and_then(|duration| {
            library
                .resume_position(&video.id)
                .map(|left| left / duration)
        })
        .map(|fraction| fraction as f32)
}

/// A video as a list row, the way YouTube's Up next column draws it: a
/// 168x94 thumbnail, the title on up to two lines, the channel, then
/// `views · age` and the note when there is one. `watched` is the part
/// watched (0..1). `selected` marks the keyboard's cursor.
pub fn video_row(
    ui: &mut Ui,
    state: &State,
    video: &Video,
    note: Option<&str>,
    watched: Option<f32>,
    selected: bool,
    locale: Locale,
) -> Response {
    video_row_sized(
        ui,
        state,
        video,
        note,
        watched,
        selected,
        vec2(168.0, 94.0),
        locale,
    )
}

/// [`video_row`] with a larger thumbnail, as search results show them.
pub fn video_row_large(
    ui: &mut Ui,
    state: &State,
    video: &Video,
    watched: Option<f32>,
    selected: bool,
    locale: Locale,
) -> Response {
    // Up to 360x202, and never more than half the row.
    let width = (ui.available_width() / 2.0).clamp(168.0, 360.0);
    let thumb = vec2(width, width * 9.0 / 16.0);
    video_row_sized(ui, state, video, None, watched, selected, thumb, locale)
}

#[allow(
    clippy::too_many_arguments,
    reason = "Explicit language alongside thumbnail geometry and row presentation"
)]
fn video_row_sized(
    ui: &mut Ui,
    state: &State,
    video: &Video,
    note: Option<&str>,
    watched: Option<f32>,
    selected: bool,
    thumb: egui::Vec2,
    locale: Locale,
) -> Response {
    let palette = &state.palette;
    let pad = 6.0;
    let (rect, mut response) = ui.allocate_exact_size(
        vec2(ui.available_width(), thumb.y + 2.0 * pad),
        Sense::click(),
    );
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let spec = style_spec(ui);
    row_fill_radius(
        ui,
        palette,
        rect,
        &response,
        selected,
        CornerRadius::same(spec.card_radius),
    );
    let hover = hover_fade(ui, &response);
    let lift = vec2(0.0, -spec.hover_lift * hover);
    let thumb_rect = Rect::from_min_size(rect.min + vec2(pad, pad) + lift, thumb);
    thumbnail(ui, state, video, thumb_rect, watched, locale);
    let text_x = thumb_rect.right() + 12.0;
    let width = (rect.right() - text_x - pad - 34.0).max(20.0);
    let channel_rect = video_text(
        ui,
        state,
        video,
        note,
        pos2(text_x, thumb_rect.top() + 2.0),
        width,
        locale,
    );
    record_link_rects(response.id, channel_rect, None);
    if state.dearrow_replacement_title(video).is_some() && !video.title.is_empty() {
        response = response.on_hover_text(trf(
            locale,
            "Original title: {title}",
            &[("title", &video.title)],
        ));
    }
    response
}

pub fn video_card_height(ui: &Ui, width: f32) -> f32 {
    (width - 12.0) * 9.0 / 16.0 + 4.0 * line(ui) + 28.0
}

/// Accessible name for a video card or preview strip, including membership
/// status when marked.
pub(crate) fn video_accessible_label(state: &State, video: &Video, locale: Locale) -> String {
    let title = state.display_title(video);
    if !video.is_members_only() {
        return title.to_owned();
    }
    let badge = tr(locale, "Members only");
    if title.is_empty() {
        badge.into_owned()
    } else {
        format!("{title} — {badge}")
    }
}

/// Paints the selection checkbox and selected highlight overlay on a video card/row.
/// Performs only an O(1) `HashSet` lookup (zero allocations).
pub(crate) fn paint_selection_overlay(
    ui: &mut Ui,
    response: &Response,
    state: &State,
    video: &Video,
) {
    let checked = state.selection.contains(&video.id);
    let spec = style_spec(ui);
    if checked {
        let radius = CornerRadius::same(spec.card_radius);
        ui.painter().rect_filled(
            response.rect,
            radius,
            state.palette.accent.gamma_multiply(0.08),
        );
        ui.painter().rect_stroke(
            response.rect,
            radius,
            Stroke::new(2.0, state.palette.accent),
            egui::StrokeKind::Inside,
        );
    }
    let cb_rect = Rect::from_min_size(
        response.rect.left_top() + vec2(12.0, 12.0),
        vec2(22.0, 22.0),
    );
    let cb_radius = CornerRadius::same(5);
    if checked {
        ui.painter()
            .rect_filled(cb_rect, cb_radius, state.palette.accent);
        Icon::Check.image(state.palette.on_accent, 14.0).paint_at(
            ui,
            Rect::from_center_size(cb_rect.center(), vec2(14.0, 14.0)),
        );
    } else {
        let hover = hover_fade(ui, response);
        ui.painter().rect_filled(
            cb_rect,
            cb_radius,
            Color32::from_black_alpha((165.0 + 45.0 * hover) as u8),
        );
        ui.painter().rect_stroke(
            cb_rect,
            cb_radius,
            Stroke::new(1.5, Color32::from_white_alpha((200.0 + 55.0 * hover) as u8)),
            egui::StrokeKind::Inside,
        );
    }
}

/// Shared card/row actions. Child hit targets never also open the video.
pub fn video_interactions(
    ui: &mut Ui,
    response: &Response,
    state: &State,
    video: &Video,
    actions: &mut Vec<Action>,
) {
    video_interactions_at(ui, response, state, video, None, actions);
}

/// Shared card/row actions with optional listing row `index` for multi-select.
pub fn video_interactions_at(
    ui: &mut Ui,
    response: &Response,
    state: &State,
    video: &Video,
    index: Option<usize>,
    actions: &mut Vec<Action>,
) {
    let locale = state.settings.language;

    if !ui.is_rect_visible(response.rect) {
        return;
    }
    let selecting = state.is_selecting();
    if selecting {
        // Consume any stashed link rects so they never leak to the next card.
        let _ = take_link_rects(response.id);
        if let Some(index) = index {
            let checked = state.selection.contains(&video.id);
            response.widget_info(|| {
                let label = video_accessible_label(state, video, locale);
                egui::WidgetInfo::selected(
                    egui::WidgetType::Checkbox,
                    ui.is_enabled(),
                    checked,
                    label,
                )
            });
            paint_selection_overlay(ui, response, state, video);
            if response.hovered() {
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            if response.clicked() {
                let range = ui.input(|i| i.modifiers.shift);
                actions.push(Action::SelectVideo {
                    id: video.id.clone(),
                    index,
                    range,
                });
            }
        }
        return;
    }

    let mut handled = false;
    response.widget_info(|| {
        let label = video_accessible_label(state, video, locale);
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    // `put` advances its Ui's layout cursor. These controls overlay a card
    // already allocated by the parent, so keep their layout and automatic
    // widget IDs in a stable child instead of moving the next card/row.
    let mut overlay = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(response.id.with("video-actions"))
            .max_rect(response.rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    let ui = &mut overlay;
    if let Some(id) = &video.channel_id {
        let (channel_rect, avatar_rect) = take_link_rects(response.id).unwrap_or_else(|| {
            ui.ctx().data(|d| {
                (
                    d.get_temp::<Rect>(response.id.with("channel-rect")),
                    d.get_temp::<Rect>(response.id.with("avatar-rect")),
                )
            })
        });
        for (part, rect) in [("channel-rect", channel_rect), ("avatar-rect", avatar_rect)] {
            let Some(rect) = rect else {
                continue;
            };
            let link = ui
                .interact(
                    rect,
                    response.id.with(("open-channel", part)),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(tr(locale, "Open channel").as_ref());
            if link.clicked() {
                handled = true;
                actions.push(Action::OpenChannel(Channel {
                    id: id.clone(),
                    name: video.channel.clone().unwrap_or_default(),
                    avatar: video.channel_avatar.clone(),
                }));
            }
        }
    }
    let menu_rect = Rect::from_center_size(
        pos2(response.rect.right() - 16.0, response.rect.bottom() - 48.0),
        vec2(30.0, 30.0),
    );
    let menu = ui
        .interact(menu_rect, response.id.with("more-menu"), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(tr(locale, "More actions").as_ref());
    menu.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            tr(locale, "More actions").as_ref(),
        )
    });
    let menu_hover = hover_fade(ui, &menu);
    if menu_hover > 0.0 {
        let circle_fill = mix(
            state.palette.surface_hover,
            state.palette.surface_active,
            press_fade(ui, &menu),
        );
        ui.painter().circle_filled(
            menu_rect.center(),
            15.0,
            circle_fill.gamma_multiply(menu_hover),
        );
    }
    focus_outline(ui, &menu, CornerRadius::same(15));
    let menu_tint = mix(state.palette.secondary, state.palette.text, menu_hover);
    Icon::More.image(menu_tint, 18.0).paint_at(
        ui,
        Rect::from_center_size(menu_rect.center(), vec2(18.0, 18.0)),
    );
    handled |= menu.clicked();
    egui::Popup::menu(&menu).show(|ui| {
        for (label, action) in [
            (
                "Play next",
                Action::Enqueue {
                    video: video.clone(),
                    next: true,
                },
            ),
            (
                "Add to queue",
                Action::Enqueue {
                    video: video.clone(),
                    next: false,
                },
            ),
            (
                if state.library.in_watch_later(&video.id) {
                    "Remove from Watch later"
                } else {
                    "Watch later on this device"
                },
                Action::ToggleWatchLater(video.clone()),
            ),
            ("Open in new tab", Action::OpenVideoTab(video.clone())),
            ("Copy link", Action::CopyLink(video.url())),
            ("Open in browser", Action::OpenUrl(video.url())),
        ] {
            if ui.button(tr(locale, label).as_ref()).clicked() {
                actions.push(action);
                ui.close();
            }
        }
        crate::results::video_filter_menu_items(ui, state, video, actions);
        save_to_playlist_menu(ui, state, video, actions);
    });
    if response.hovered() || response.has_focus() || ui.rect_contains_pointer(response.rect) {
        let clock = Rect::from_min_size(
            response.rect.left_top() + vec2(10.0, 10.0),
            vec2(32.0, 32.0),
        );
        let add = Rect::from_min_size(clock.min + vec2(36.0, 0.0), clock.size());
        let in_later = state.library.in_watch_later(&video.id);
        let later_hint = if in_later {
            tr(locale, "Remove from Watch later")
        } else {
            tr(locale, "Watch later on this device")
        };
        if overlay_icon_button(
            ui,
            clock,
            response.id.with("watch-later"),
            Icon::Clock,
            if in_later {
                state.palette.accent
            } else {
                Color32::WHITE
            },
            later_hint.as_ref(),
        )
        .clicked()
        {
            handled = true;
            actions.push(Action::ToggleWatchLater(video.clone()));
        }
        if overlay_icon_button(
            ui,
            add,
            response.id.with("add-queue"),
            Icon::Queue,
            Color32::WHITE,
            tr(locale, "Add to queue").as_ref(),
        )
        .clicked()
        {
            handled = true;
            actions.push(Action::Enqueue {
                video: video.clone(),
                next: false,
            });
        }
    }
    crate::results::video_menu(response, state, video, actions);
    if response.clicked() && !handled {
        actions.push(if ui.input(|i| i.modifiers.command) {
            Action::OpenVideoTab(video.clone())
        } else {
            Action::Open(video.clone())
        });
    }
}

/// Submenu for adding or removing `video` from device-local playlists.
pub(crate) fn save_to_playlist_menu(
    ui: &mut Ui,
    state: &State,
    video: &Video,
    actions: &mut Vec<Action>,
) {
    let locale = state.settings.language;
    ui.menu_button(tr(locale, "Save to playlist").as_ref(), |ui| {
        if state.library.playlists().next().is_none() {
            ui.label(
                egui::RichText::new(tr(locale, "No playlists on this device"))
                    .font(theme::regular(13.0))
                    .color(state.palette.secondary),
            );
            return;
        }
        egui::ScrollArea::vertical()
            .max_height((ui.ctx().content_rect().height() * 0.4).min(320.0))
            .show(ui, |ui| {
                for playlist in state.library.playlists() {
                    ui.horizontal(|ui| {
                        if device_playlist_checkbox(ui, playlist, &video.id, locale).is_some() {
                            actions.push(Action::TogglePlaylistVideo {
                                playlist: playlist.id.clone(),
                                video: video.clone(),
                            });
                        }
                    });
                }
            });
    });
}

/// The changed membership of a device playlist, if the checkbox was toggled.
pub(crate) fn device_playlist_checkbox(
    ui: &mut Ui,
    playlist: &youtfast_storage::library::DevicePlaylist,
    video_id: &str,
    locale: Locale,
) -> Option<bool> {
    let mut saved = playlist.contains_video(video_id);
    let can_toggle = saved || !playlist.is_full();
    let changed = ui
        .add_enabled(
            can_toggle,
            egui::Checkbox::new(
                &mut saved,
                egui::RichText::new(&playlist.name).font(theme::regular(14.0)),
            ),
        )
        .changed();
    if !can_toggle {
        ui.label(tr(locale, "Playlist is full"));
    }
    changed.then_some(saved)
}

/// A video as a card in a grid, the way YouTube's home draws it: the
/// thumbnail across the card's width, the text under it. `width` is the
/// card's.
pub fn video_card(
    ui: &mut Ui,
    state: &State,
    video: &Video,
    watched: Option<f32>,
    selected: bool,
    width: f32,
    locale: Locale,
) -> Response {
    let palette = &state.palette;
    let pad = 6.0;
    let thumb = vec2(width - 2.0 * pad, (width - 2.0 * pad) * 9.0 / 16.0);
    // Room for two title lines, the channel and the meta line.
    let text = 2.0 * line(ui) + 2.0 * line(ui) + 10.0;
    let (rect, mut response) =
        ui.allocate_exact_size(vec2(width, thumb.y + text + 3.0 * pad), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let spec = style_spec(ui);
    row_fill_radius(
        ui,
        palette,
        rect,
        &response,
        selected,
        CornerRadius::same(spec.card_radius),
    );
    let hover = hover_fade(ui, &response);
    let lift = vec2(0.0, -spec.hover_lift * hover);
    let thumb_rect = Rect::from_min_size(rect.min + vec2(pad, pad) + lift, thumb);
    thumbnail(ui, state, video, thumb_rect, watched, locale);
    let avatar_rect = Rect::from_min_size(
        pos2(thumb_rect.left(), thumb_rect.bottom() + 10.0),
        vec2(36.0, 36.0),
    );
    avatar(
        ui,
        palette,
        video.channel_avatar.as_deref(),
        video.channel.as_deref().unwrap_or(""),
        avatar_rect,
    );
    let channel_rect = video_text(
        ui,
        state,
        video,
        None,
        pos2(thumb_rect.left() + 46.0, thumb_rect.bottom() + 10.0),
        (thumb.x - 78.0).max(20.0),
        locale,
    );
    record_link_rects(
        response.id,
        channel_rect,
        video.channel_id.is_some().then_some(avatar_rect),
    );
    if state.dearrow_replacement_title(video).is_some() && !video.title.is_empty() {
        response = response.on_hover_text(trf(
            locale,
            "Original title: {title}",
            &[("title", &video.title)],
        ));
    }
    response
}

pub(crate) fn thumbnail_hairline(palette: &Palette) -> Color32 {
    if palette.dark {
        Color32::from_white_alpha(18)
    } else {
        Color32::from_black_alpha(16)
    }
}

/// The uv rect that crops a 16:9 thumbnail (`/mqdefault.jpg`) to 9:16, centered.
pub fn short_uv() -> Rect {
    // A 16:9 source's width fraction for 9:16 tall is (9/16) / (16/9) = 81/256.
    let width = (9.0 / 16.0) / (16.0 / 9.0);
    let left = (1.0 - width) / 2.0;
    Rect::from_min_max(pos2(left, 0.0), pos2(left + width, 1.0))
}

/// "1.2M views · 2 days ago", or "Live now".
pub(crate) fn meta(video: &Video, locale: Locale) -> String {
    if video.live {
        return tr(locale, "Live now").into_owned();
    }
    let mut meta = String::new();
    if let Some(count) = video.views {
        meta.push_str(&util::views(count, locale));
    }
    let published = video.published.as_deref().map(std::borrow::Cow::Borrowed);
    let published = published.or_else(|| {
        video
            .published_at
            .map(|at| std::borrow::Cow::Owned(util::ago(at, util::now(), locale)))
    });
    if let Some(published) = published {
        if video.views.is_some() {
            meta.push_str(" · ");
        }
        meta.push_str(&published);
    }
    meta
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::video_count_label;

    #[test]
    fn thumbnail_draws_only_positive_watched_progress() {
        for watched in [None, Some(0.0), Some(0.5), Some(1.5)] {
            let ctx = egui::Context::default();
            let state = State::default();
            let palette = state.palette;
            let rect = Rect::from_min_size(pos2(10.0, 10.0), vec2(168.0, 94.0));
            let video = Video::from_id("thumbnail00".into());
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                thumbnail(ui, &state, &video, rect, watched, Locale::English);
            });
            output.textures_delta.clear();
            let bars: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|shape| {
                    if let egui::Shape::Rect(shape) = &shape.shape {
                        assert_ne!(shape.fill, Color32::from_white_alpha(70));
                        (shape.fill == palette.accent).then_some(shape.rect)
                    } else {
                        None
                    }
                })
                .collect();
            if let Some(fraction) = watched.filter(|fraction| *fraction > 0.0) {
                assert_eq!(bars.len(), 1);
                assert_eq!(bars[0].width(), rect.width() * fraction.min(1.0));
            } else {
                assert!(bars.is_empty());
            }
        }
    }

    #[test]
    fn a_members_badge_stays_clear_of_the_duration_on_small_thumbnails() {
        for locale in [
            Locale::English,
            Locale::PortugueseBrazil,
            Locale::French,
            Locale::German,
        ] {
            for live in [false, true] {
                for size in [vec2(74.0, 42.0), vec2(168.0, 94.5)] {
                    let ctx = egui::Context::default();
                    theme::install_fonts(&ctx);
                    let state = State::default();
                    let rect = Rect::from_min_size(pos2(10.0, 10.0), size);
                    let mut video = Video::from_id("members0000".into());
                    video.members_only = Some(true);
                    video.live = live;
                    video.duration = (!live).then_some(f64::from(3_723));
                    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                        thumbnail(ui, &state, &video, rect, None, locale);
                    });
                    output.textures_delta.clear();
                    let expected_text = tr(locale, "Members only");
                    let rect_badges: Vec<Rect> = output
                        .shapes
                        .iter()
                        .filter_map(|shape| {
                            if let egui::Shape::Rect(shape) = &shape.shape
                                && (shape.fill == Color32::from_black_alpha(210)
                                    || (live && shape.fill == state.palette.red))
                            {
                                Some(shape.rect)
                            } else {
                                None
                            }
                        })
                        .collect();
                    let star_circles: Vec<Rect> = output
                        .shapes
                        .iter()
                        .filter_map(|shape| {
                            if let egui::Shape::Circle(circle) = &shape.shape
                                && circle.fill == Color32::from_black_alpha(210)
                            {
                                Some(Rect::from_center_size(
                                    circle.center,
                                    vec2(circle.radius * 2.0, circle.radius * 2.0),
                                ))
                            } else {
                                None
                            }
                        })
                        .collect();
                    let star_gold_polys: Vec<&egui::epaint::PathShape> = output
                        .shapes
                        .iter()
                        .filter_map(|shape| match &shape.shape {
                            egui::Shape::Path(path) if path.fill == MEMBERS_GOLD => Some(path),
                            _ => None,
                        })
                        .collect();
                    let has_members_text = output.shapes.iter().any(|shape| {
                        matches!(
                            &shape.shape,
                            egui::Shape::Text(text) if text.galley.text() == expected_text.as_ref()
                        )
                    });

                    let duration_or_live_rect = rect_badges
                        .iter()
                        .copied()
                        .find(|badge| (badge.right() - (rect.right() - 6.0)).abs() < 0.1)
                        .expect("duration or LIVE badge");
                    let members_rect = if let Some(star) = star_circles.first().copied() {
                        assert_eq!(
                            star_circles.len(),
                            1,
                            "{locale:?} live={live} {size:?}: expected single compact star backdrop"
                        );
                        assert_eq!(
                            star_gold_polys.len(),
                            10,
                            "{locale:?} live={live} {size:?}: expected 10-part gold star"
                        );
                        assert_eq!(rect_badges.len(), 1);
                        assert!(!has_members_text);
                        star
                    } else {
                        assert!(
                            has_members_text,
                            "{locale:?} live={live} {size:?}: expected members mark"
                        );
                        assert_eq!(rect_badges.len(), 2);
                        rect_badges
                            .iter()
                            .copied()
                            .find(|badge| (badge.left() - (rect.left() + 6.0)).abs() < 0.1)
                            .expect("left-anchored members text badge")
                    };

                    if size.x < 100.0 {
                        assert!(
                            !star_circles.is_empty(),
                            "{locale:?} live={live} {size:?}: expected compact star on 74px thumbnail"
                        );
                    }

                    for poly in &star_gold_polys {
                        for point in &poly.points {
                            assert!(
                                rect.contains(*point),
                                "{locale:?} live={live} {size:?}: star vertex {point:?} leaves thumbnail"
                            );
                        }
                    }

                    assert!(
                        rect.contains_rect(members_rect),
                        "{locale:?} live={live} {size:?}: members badge {members_rect:?} leaves the thumbnail"
                    );
                    if !live || size.x > 100.0 {
                        assert!(
                            rect.contains_rect(duration_or_live_rect),
                            "{locale:?} live={live} {size:?}: duration/LIVE badge {duration_or_live_rect:?} leaves the thumbnail"
                        );
                    }
                    assert!(
                        !members_rect.intersects(duration_or_live_rect),
                        "{locale:?} live={live} {size:?}: badges overlap: {members_rect:?} and {duration_or_live_rect:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn explicit_locale_changes_app_counts_without_translating_video_content() {
        let mut video = Video::from_id("aaaaaaaaaaa".into());
        video.title = "Settings".into();
        video.channel = Some("Home".into());
        video.published = Some("The creator's own date wording".into());
        assert_eq!(
            meta(&video, Locale::English),
            "The creator's own date wording"
        );
        assert_eq!(
            meta(&video, Locale::PortugueseBrazil),
            "The creator's own date wording"
        );
        assert_eq!(video_count_label(1, Locale::English), "1 video");
        assert_eq!(video_count_label(2, Locale::English), "2 videos");
        assert_eq!(video_count_label(1, Locale::PortugueseBrazil), "1 vídeo");
        assert_eq!(video_count_label(2, Locale::PortugueseBrazil), "2 vídeos");
        assert_eq!(video_count_label(1, Locale::Spanish), "1 vídeo");
        assert_eq!(video_count_label(2, Locale::Spanish), "2 vídeos");
        assert_eq!(video_count_label(1, Locale::French), "1 vidéo");
        assert_eq!(video_count_label(2, Locale::French), "2 vidéos");
        assert_eq!(video_count_label(1, Locale::German), "1 Video");
        assert_eq!(video_count_label(2, Locale::German), "2 Videos");
        assert_eq!(video_count_label(1, Locale::Italian), "1 video");
        assert_eq!(video_count_label(2, Locale::Italian), "2 video");
        video.live = true;
        assert_eq!(meta(&video, Locale::English), "Live now");
        assert_eq!(meta(&video, Locale::PortugueseBrazil), "Ao vivo agora");
        assert_eq!(meta(&video, Locale::Spanish), "En directo ahora");
        assert_eq!(meta(&video, Locale::French), "En direct");
        assert_eq!(meta(&video, Locale::German), "Jetzt live");
        assert_eq!(meta(&video, Locale::Italian), "In diretta ora");
        assert_eq!(video.title, "Settings");
        assert_eq!(video.channel.as_deref(), Some("Home"));
    }

    fn draw_action_cards(
        ctx: &egui::Context,
        state: &State,
        videos: &[Video],
        columns: usize,
        width: f32,
        events: Vec<egui::Event>,
    ) -> (Vec<(Id, Rect)>, Vec<Action>) {
        let locale = state.settings.language;

        let mut cards = Vec::new();
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 1000.0))),
                events,
                ..Default::default()
            },
            |ui| {
                let gap = 16.0;
                let card_width =
                    (ui.available_width() - gap * (columns - 1) as f32) / columns as f32;
                for row in videos.chunks(columns) {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;
                        for video in row {
                            let response =
                                video_card(ui, state, video, None, false, card_width, locale);
                            cards.push((response.id, response.rect));
                            video_interactions(ui, &response, state, video, &mut actions);
                        }
                    });
                    ui.add_space(gap);
                }
            },
        );
        output.textures_delta.clear();
        (cards, actions)
    }

    fn action_videos(count: usize) -> Vec<Video> {
        (0..count)
            .map(|index| Video {
                title: format!("Vídeo de teste {index} com título em duas linhas"),
                channel: Some(format!("Canal {index}")),
                channel_id: Some(format!("UCsynthetic{index}")),
                ..Video::from_id(format!("demo{index:07}"))
            })
            .collect()
    }

    #[test]
    fn middle_and_command_click_open_background_video_tabs() {
        for (button, modifiers) in [
            (egui::PointerButton::Middle, egui::Modifiers::NONE),
            (egui::PointerButton::Primary, egui::Modifiers::COMMAND),
        ] {
            let ctx = egui::Context::default();
            youtfast_appearance::theme::install_fonts(&ctx);
            let state = State::default();
            let videos = action_videos(1);
            let (cards, _) = draw_action_cards(&ctx, &state, &videos, 1, 480.0, Vec::new());
            let pos = cards[0].1.center();
            let mut actions = Vec::new();
            for pressed in [true, false] {
                let (_, emitted) = draw_action_cards(
                    &ctx,
                    &state,
                    &videos,
                    1,
                    480.0,
                    vec![
                        egui::Event::ModifiersChanged(modifiers),
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button,
                            pressed,
                            modifiers,
                        },
                    ],
                );
                actions.extend(emitted);
            }
            assert_eq!(actions, vec![Action::OpenVideoTab(videos[0].clone())]);
        }
    }

    #[test]
    fn hover_actions_keep_card_positions_and_ids_stable_across_the_grid() {
        for light in [false, true] {
            for (width, columns) in [(480.0, 1), (960.0, 3), (1512.0, 4)] {
                let ctx = egui::Context::default();
                youtfast_appearance::theme::install_fonts(&ctx);
                let state = State {
                    palette: if light {
                        Palette::light()
                    } else {
                        Palette::dark()
                    },
                    ..Default::default()
                };
                youtfast_appearance::theme::apply(&ctx, &state.palette);
                let videos = action_videos(columns * 2);
                let (baseline, _) =
                    draw_action_cards(&ctx, &state, &videos, columns, width, Vec::new());
                for &(_, hovered) in &baseline {
                    for _ in 0..3 {
                        let (actual, _) = draw_action_cards(
                            &ctx,
                            &state,
                            &videos,
                            columns,
                            width,
                            vec![egui::Event::PointerMoved(hovered.center())],
                        );
                        assert_eq!(
                            actual, baseline,
                            "hover changed grid geometry or IDs: width={width}, light={light}"
                        );
                        for row in actual.chunks(columns) {
                            for pair in row.windows(2) {
                                assert!(pair[0].1.right() <= pair[1].1.left());
                            }
                        }
                    }
                }
                let (after, _) = draw_action_cards(
                    &ctx,
                    &state,
                    &videos,
                    columns,
                    width,
                    vec![egui::Event::PointerGone],
                );
                assert_eq!(after, baseline);
            }
        }
    }

    #[test]
    fn video_targets_keep_their_own_actions_without_moving_siblings() {
        for target in ["later", "queue", "channel", "menu", "video"] {
            let ctx = egui::Context::default();
            youtfast_appearance::theme::install_fonts(&ctx);
            let state = State::default();
            let videos = action_videos(3);
            let (baseline, _) = draw_action_cards(&ctx, &state, &videos, 3, 960.0, Vec::new());
            let (id, rect) = baseline[0];
            let pointer = match target {
                "later" => rect.min + vec2(26.0, 26.0),
                "queue" => rect.min + vec2(62.0, 26.0),
                "channel" => ctx
                    .read_response(id.with(("open-channel", "channel-rect")))
                    .expect("the channel link must have a hit target")
                    .rect
                    .center(),
                "menu" => rect.right_bottom() - vec2(16.0, 48.0),
                _ => rect.center(),
            };
            for _ in 0..2 {
                draw_action_cards(
                    &ctx,
                    &state,
                    &videos,
                    3,
                    960.0,
                    vec![egui::Event::PointerMoved(pointer)],
                );
            }
            let mut actions = Vec::new();
            for pressed in [true, false] {
                let (cards, emitted) = draw_action_cards(
                    &ctx,
                    &state,
                    &videos,
                    3,
                    960.0,
                    vec![
                        egui::Event::PointerMoved(pointer),
                        egui::Event::PointerButton {
                            pos: pointer,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
                assert_eq!(cards, baseline);
                actions.extend(emitted);
            }
            let expected = match target {
                "later" => vec![Action::ToggleWatchLater(videos[0].clone())],
                "queue" => vec![Action::Enqueue {
                    video: videos[0].clone(),
                    next: false,
                }],
                "channel" => vec![Action::OpenChannel(Channel {
                    id: videos[0].channel_id.clone().unwrap(),
                    name: videos[0].channel.clone().unwrap(),
                    avatar: None,
                })],
                "menu" => {
                    assert!(egui::Popup::is_any_open(&ctx));
                    Vec::new()
                }
                _ => vec![Action::Open(videos[0].clone())],
            };
            assert_eq!(actions, expected, "unexpected action for {target}");
        }
    }

    #[test]
    fn the_shorts_crop_is_centered_9_of_16() {
        let uv = super::short_uv();
        // 9:16 tall in a 16:9 source is 81/256 of the width, centered.
        assert!((uv.width() - 81.0 / 256.0).abs() < 1e-6);
        assert!((uv.left() - (1.0 - 81.0 / 256.0) / 2.0).abs() < 1e-6);
        assert_eq!(uv.top(), 0.0);
        assert_eq!(uv.bottom(), 1.0);
    }

    #[test]
    fn card_more_menu_offers_not_interested_and_block_channel_except_on_channel_view() {
        for view in [
            youtfast_core::model::View::Home,
            youtfast_core::model::View::Channel,
        ] {
            let ctx = egui::Context::default();
            youtfast_appearance::theme::install_fonts(&ctx);
            let state = State {
                view,
                ..State::default()
            };
            let videos = action_videos(1);
            let run_frame = |events: Vec<egui::Event>| {
                let mut actions = Vec::new();
                let mut rect = Rect::NOTHING;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480.0, 1000.0))),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        let response = video_card(
                            ui,
                            &state,
                            &videos[0],
                            None,
                            false,
                            468.0,
                            state.settings.language,
                        );
                        rect = response.rect;
                        video_interactions(ui, &response, &state, &videos[0], &mut actions);
                    },
                );
                let texts: Vec<(String, Pos2)> = output
                    .shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) => Some((
                            text.galley.text().to_owned(),
                            Rect::from_min_size(text.pos, text.galley.size()).center(),
                        )),
                        _ => None,
                    })
                    .collect();
                output.textures_delta.clear();
                (rect, texts, actions)
            };

            let (card_rect, _, _) = run_frame(Vec::new());
            let menu_pos = card_rect.right_bottom() - vec2(16.0, 48.0);
            run_frame(vec![egui::Event::PointerMoved(menu_pos)]);
            for pressed in [true, false] {
                run_frame(vec![
                    egui::Event::PointerMoved(menu_pos),
                    egui::Event::PointerButton {
                        pos: menu_pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ]);
            }
            let (_, texts, _) = run_frame(Vec::new());
            let not_interested_pos = texts
                .iter()
                .find(|(label, _)| label == "Not interested")
                .map(|(_, pos)| *pos);
            let block_channel_pos = texts
                .iter()
                .find(|(label, _)| label == "Don't recommend channel")
                .map(|(_, pos)| *pos);

            if view == youtfast_core::model::View::Channel {
                assert!(not_interested_pos.is_none());
                assert!(block_channel_pos.is_none());
            } else {
                let pos = not_interested_pos.expect("Not interested menu item");
                assert!(block_channel_pos.is_some());
                let mut actions = Vec::new();
                for pressed in [true, false] {
                    let (_, _, emitted) = run_frame(vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ]);
                    actions.extend(emitted);
                }
                assert_eq!(actions, [Action::HideVideo(videos[0].id.clone())]);
            }
        }
    }

    #[test]
    fn dearrow_title_renders_and_hover_shows_original_title() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State::default();
        state.settings.dearrow_titles = true;
        let mut video = Video::from_id("dQw4w9WgXcQ".into());
        video.title = "YOU WON'T BELIEVE THIS!".into();
        state.dearrow.insert(
            video.id.clone(),
            youtfast_youtube::dearrow::Branding {
                title: Some("Clear descriptive title".into()),
                thumbnail: None,
            },
        );

        let (cards, _) = draw_action_cards(&ctx, &state, &[video.clone()], 1, 480.0, Vec::new());
        let pos = cards[0].1.center();
        let mut labels = Vec::new();
        for (idx, time) in [0.0, 1.0, 2.0].into_iter().enumerate() {
            let events = if idx == 0 {
                vec![egui::Event::PointerMoved(pos)]
            } else {
                Vec::new()
            };
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(480.0, 600.0))),
                    events,
                    time: Some(time),
                    ..Default::default()
                },
                |ui| {
                    let _ = video_card(ui, &state, &video, None, false, 400.0, Locale::English);
                },
            );
            labels = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            output.textures_delta.clear();
        }
        assert!(labels.iter().any(|l| l == "Clear descriptive title"));
        assert!(
            labels
                .iter()
                .any(|l| l == "Original title: YOU WON'T BELIEVE THIS!"),
            "hovering a DeArrow-titled card should show the original title; got {labels:?}"
        );
    }
}
