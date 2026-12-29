//! Drawing the command palette modal and its rows.

use egui::text::LayoutJob;
use egui::{CornerRadius, CursorIcon, Rect, Sense, Stroke, Ui, pos2, vec2};
use youtfast_app::{Action, State};
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme;
use youtfast_i18n::gettext as tr;
use youtfast_mpv::Status;

use super::focus::{
    cancel, clear_queue_id, close, focus_pending_id, mark_cursor_moved, take_cursor_moved,
    was_open_id,
};
use super::navigation::{Keys, execute_item};
use super::{PaletteItem, input_id, matching_items_cached};
use crate::widgets;

const ROW_HEIGHT: f32 = 38.0;

/// Renders the command palette modal overlay when `state.palette_open` is `true`.
pub(crate) fn show(
    ctx: &egui::Context,
    state: &mut State,
    status: Option<&Status>,
    keys: Keys,
    actions: &mut Vec<Action>,
) {
    if !state.palette_open {
        ctx.data_mut(|data| {
            data.insert_temp(was_open_id(), false);
            data.insert_temp(focus_pending_id(), false);
        });
        return;
    }
    let focus_input = ctx.data_mut(|data| {
        let was_open = data.get_temp::<bool>(was_open_id()).unwrap_or(false);
        let pending = data.get_temp::<bool>(focus_pending_id()).unwrap_or(false);
        data.insert_temp(was_open_id(), true);
        data.insert_temp(focus_pending_id(), false);
        !was_open || pending
    });

    let locale = state.settings.language;
    let palette = state.palette;
    let spec = state.applied_interface_style.spec();
    let raised = widgets::on_card(&palette);
    let id = egui::Id::unique("command-palette");
    let width = (ctx.content_rect().width() - 48.0).clamp(260.0, 560.0);
    let max_list_height = (ctx.content_rect().height() - 180.0).clamp(140.0, 380.0);

    let mut chosen: Option<PaletteItem> = None;
    let response = egui::Modal::new(id)
        .frame(
            egui::Frame::popup(&ctx.style_of(ctx.theme()))
                .fill(palette.overlay)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(spec.modal_radius))
                .inner_margin(egui::Margin::same(14)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            if ctx.data(|d| d.get_temp::<bool>(clear_queue_id()).unwrap_or(false)) {
                ui.label(tr(locale, "Clear queue?"));
                ui.horizontal(|ui| {
                    if ui.button(tr(locale, "Clear")).clicked() || keys.enter {
                        actions.push(Action::ClearQueue);
                        close(ctx, state);
                    } else if ui.button(tr(locale, "Cancel")).clicked() {
                        cancel(ctx, state);
                    }
                });
                return;
            }
            let field = widgets::search_field(
                ui,
                &raised,
                &mut state.palette_query,
                tr(locale, "Type a command or search…").as_ref(),
                locale,
                widgets::SearchField::new(input_id(), width).keep_focus_on_enter(),
            );
            if focus_input {
                field.request_focus();
            }
            if field.changed() {
                state.palette_cursor = 0;
                mark_cursor_moved(ui.ctx());
            }
            let items = matching_items_cached(ui.ctx(), state, status);
            if items.is_empty() {
                state.palette_cursor = 0;
                ui.add_space(16.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(tr(locale, "No matching commands").as_ref())
                            .font(theme::regular(14.0))
                            .color(palette.secondary),
                    );
                    let query = state.palette_query.trim();
                    if !query.is_empty()
                        && (ui
                            .button(format!("{} (Ctrl/Cmd+Enter)", tr(locale, "Search YouTube")))
                            .clicked()
                            || keys.search)
                    {
                        chosen = Some(PaletteItem {
                            category: String::new(),
                            label: query.to_owned(),
                            detail: None,
                            keywords: None,
                            shortcut: None,
                            icon: Icon::Search,
                            actions: vec![Action::Search(query.to_owned())],
                            search_query: Some(query.to_owned()),
                        });
                    }
                });
                ui.add_space(12.0);
                return;
            }
            state.palette_cursor = state.palette_cursor.min(items.len() - 1);
            if keys.down != 0 || keys.up != 0 {
                state.palette_cursor = (state.palette_cursor + keys.down)
                    .min(items.len() - 1)
                    .saturating_sub(keys.up);
                mark_cursor_moved(ui.ctx());
            }
            if keys.enter {
                chosen = items.get(state.palette_cursor).cloned();
                return;
            }
            let cursor_moved = take_cursor_moved(ui.ctx());
            ui.add_space(8.0);
            let grouped = spec.grouped_palette && state.palette_query.trim().is_empty();
            egui::ScrollArea::vertical()
                .id_salt("command-palette-list")
                .max_height(max_list_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let row_width = ui.available_width().max(120.0);
                    let mut last_category: Option<&str> = None;
                    for (index, item) in items.iter().enumerate() {
                        if grouped && last_category != Some(item.category.as_str()) {
                            if last_category.is_some() {
                                ui.add_space(6.0);
                            }
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                ui.label(
                                    egui::RichText::new(item.category.to_uppercase())
                                        .font(theme::semibold(11.0))
                                        .color(palette.secondary),
                                );
                            });
                            last_category = Some(item.category.as_str());
                        }
                        let selected = index == state.palette_cursor;
                        let response =
                            draw_row(ui, &palette, &raised, item, selected, !grouped, row_width);
                        if selected && cursor_moved {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            state.palette_cursor = index;
                            chosen = Some(item.clone());
                        }
                    }
                });
        });

    if let Some(item) = chosen {
        if item.actions == [Action::ClearQueue] {
            ctx.data_mut(|d| d.insert_temp(clear_queue_id(), true));
            ctx.request_repaint();
        } else {
            execute_item(ctx, state, item, actions);
        }
    } else if state.palette_open && response.should_close() {
        cancel(ctx, state);
    }
}

fn draw_row(
    ui: &mut Ui,
    palette: &youtfast_appearance::theme::Palette,
    raised: &youtfast_appearance::theme::Palette,
    item: &PaletteItem,
    selected: bool,
    show_category: bool,
    width: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, true, selected, &item.label)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let spec = widgets::style_spec(ui);
    let radius = CornerRadius::same(spec.ctrl_radius);
    widgets::row_fill_radius(ui, palette, rect, &response, selected, radius);
    if selected {
        let bar = Rect::from_center_size(pos2(rect.left() + 4.0, rect.center().y), vec2(3.0, 18.0));
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), palette.accent);
    }

    let icon_color = if selected {
        palette.text
    } else {
        palette.secondary
    };
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), vec2(16.0, 16.0));
    item.icon.image(icon_color, 16.0).paint_at(ui, icon_rect);

    let mut right = rect.right() - 10.0;
    if let Some(shortcut) = &item.shortcut {
        let galley =
            ui.painter()
                .layout_no_wrap(shortcut.clone(), theme::medium(12.0), palette.secondary);
        let pill_w = (galley.size().x + 12.0).max(22.0);
        let pill_h = 22.0;
        let pill_rect = Rect::from_center_size(
            pos2(right - pill_w / 2.0, rect.center().y),
            vec2(pill_w, pill_h),
        );
        let key_radius = if spec.sharp_borders {
            CornerRadius::same(spec.ctrl_radius)
        } else if spec.hairline_dividers {
            CornerRadius::same(5)
        } else {
            CornerRadius::same(11)
        };
        ui.painter()
            .rect_filled(pill_rect, key_radius, raised.surface);
        if spec.sharp_borders || spec.hairline_dividers {
            let stroke_color = if spec.sharp_borders {
                palette.outline
            } else {
                widgets::hairline_color(palette)
            };
            ui.painter().rect_stroke(
                pill_rect,
                key_radius,
                Stroke::new(1.0, stroke_color),
                egui::StrokeKind::Inside,
            );
        }
        ui.painter().galley(
            pill_rect.center() - galley.size() / 2.0,
            galley,
            palette.secondary,
        );
        right = pill_rect.left() - 8.0;
    }

    if show_category {
        let cat_galley = ui.painter().layout_no_wrap(
            item.category.clone(),
            theme::medium(12.0),
            palette.secondary,
        );
        let cat_pos = pos2(
            right - cat_galley.size().x,
            rect.center().y - cat_galley.size().y / 2.0,
        );
        ui.painter().galley(cat_pos, cat_galley, palette.secondary);
        right = (cat_pos.x - 12.0).max(icon_rect.right() + 24.0);
    }

    let text_left = icon_rect.right() + 10.0;
    let max_text_width = (right - text_left).max(16.0);
    let label_font = if selected {
        theme::semibold(14.0)
    } else {
        theme::medium(14.0)
    };
    let mut label_job = LayoutJob::default();
    label_job.append(
        &item.label,
        0.0,
        egui::TextFormat::simple(label_font, palette.text),
    );
    label_job.wrap.max_width = max_text_width;
    label_job.wrap.max_rows = 1;
    label_job.wrap.overflow_character = Some('…');
    let label_galley = ui.painter().layout_job(label_job);
    let label_width = label_galley.size().x;
    ui.painter().galley(
        pos2(text_left, rect.center().y - label_galley.size().y / 2.0),
        label_galley,
        palette.text,
    );

    if let Some(detail) = &item.detail {
        let detail_left = text_left + label_width + 8.0;
        let detail_room = right - detail_left;
        if detail_room >= 28.0 {
            let mut detail_job = LayoutJob::default();
            detail_job.append(
                detail,
                0.0,
                egui::TextFormat::simple(theme::regular(13.0), palette.secondary),
            );
            detail_job.wrap.max_width = detail_room;
            detail_job.wrap.max_rows = 1;
            detail_job.wrap.overflow_character = Some('…');
            let detail_galley = ui.painter().layout_job(detail_job);
            ui.painter().galley(
                pos2(detail_left, rect.center().y - detail_galley.size().y / 2.0),
                detail_galley,
                palette.secondary,
            );
        }
    }

    response
}
