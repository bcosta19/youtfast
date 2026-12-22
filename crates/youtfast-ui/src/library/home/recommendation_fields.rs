//! The For you panel's controls: toggles, switches, text fields, choices and summary.

use egui::{Color32, CornerRadius, CursorIcon, Rect, RichText, Sense, Ui, pos2, vec2};
use youtfast_i18n::gettext as tr;

use crate::widgets;
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme;
use youtfast_storage::settings::{
    RecommendationChannels as Channels, RecommendationDuration as Duration,
    RecommendationPriority as Priority, Recommendations,
};

pub(super) fn recommendation_header_toggle(
    ui: &mut Ui,
    palette: &theme::Palette,
    title: &str,
    accent_active: bool,
    open: bool,
) -> egui::Response {
    let galley = ui
        .painter()
        .layout_no_wrap(title.to_owned(), theme::semibold(14.5), palette.text);
    let pip_w = 3.5;
    let pip_gap = 9.0;
    let width = pip_w + pip_gap + galley.size().x + 4.0;
    let height = galley.size().y.max(24.0);
    let (rect, response) = ui.allocate_exact_size(vec2(width, height), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), open, title)
    });
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let pip_color = if accent_active {
        palette.accent
    } else {
        palette.outline
    };
    let pip_rect = Rect::from_min_size(pos2(rect.left(), rect.center().y - 7.5), vec2(pip_w, 15.0));
    ui.painter()
        .rect_filled(pip_rect, CornerRadius::same(2), pip_color);
    ui.painter().galley(
        pos2(
            rect.left() + pip_w + pip_gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        palette.text,
    );
    response
}

pub(super) fn recommendation_subtoggle(
    ui: &mut Ui,
    palette: &theme::Palette,
    title: &str,
    open: bool,
) -> egui::Response {
    let icon_size = 14.0;
    let gap = 6.0;
    let galley = ui.painter().layout_no_wrap(
        title.to_owned(),
        theme::semibold(13.0),
        Color32::PLACEHOLDER,
    );
    let (rect, response) = ui.allocate_exact_size(
        vec2(
            icon_size + gap + galley.size().x + 4.0,
            galley.size().y.max(24.0),
        ),
        Sense::click(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), open, title)
    });
    if ui.is_enabled() && response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let hover = widgets::hover_fade(ui, &response);
    let color = if ui.is_enabled() {
        widgets::mix(
            palette.secondary,
            palette.text,
            if open { 0.7 } else { hover },
        )
    } else {
        palette.dim
    };
    let icon = if open {
        Icon::ChevronUp
    } else {
        Icon::ChevronDown
    };
    icon.image(color, icon_size).paint_at(
        ui,
        Rect::from_center_size(
            pos2(rect.left() + icon_size / 2.0, rect.center().y),
            vec2(icon_size, icon_size),
        ),
    );
    ui.painter().galley_with_override_text_color(
        pos2(
            rect.left() + icon_size + gap,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        color,
    );
    response
}

pub(super) fn recommendation_divider(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::ZERO, color);
}

pub(super) fn recommendation_hint(ui: &mut Ui, palette: &theme::Palette, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (icon_rect, _) = ui.allocate_exact_size(vec2(14.0, 16.0), Sense::hover());
        Icon::Info.image(palette.secondary, 13.0).paint_at(
            ui,
            Rect::from_center_size(icon_rect.center(), vec2(13.0, 13.0)),
        );
        ui.add(
            egui::Label::new(
                RichText::new(text)
                    .font(theme::regular(12.0))
                    .color(palette.secondary),
            )
            .wrap(),
        );
    });
}

pub(super) fn recommendation_switch_row(
    ui: &mut Ui,
    palette: &theme::Palette,
    label: &str,
    value: &mut bool,
) -> bool {
    let mut toggled = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        let (rect, response) = ui.allocate_exact_size(vec2(36.0, 20.0), Sense::click());
        let enabled = ui.is_enabled();
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, *value, label)
        });
        if enabled && response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let hover = widgets::hover_fade(ui, &response);
        let off = widgets::mix(palette.surface_active, palette.outline, hover);
        widgets::paint_switch(ui, rect, &response, *value, off, palette.accent);
        if response.clicked() {
            *value = !*value;
            toggled = true;
        }
        let text_color = if enabled { palette.text } else { palette.dim };
        let label_resp = ui.add(
            egui::Label::new(
                RichText::new(label)
                    .font(theme::regular(13.0))
                    .color(text_color),
            )
            .wrap()
            .sense(Sense::click()),
        );
        if enabled && label_resp.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        if enabled && label_resp.clicked() {
            *value = !*value;
            toggled = true;
        }
    });
    toggled
}

pub(super) fn recommendation_text_field(
    ui: &mut Ui,
    palette: &theme::Palette,
    id: egui::Id,
    label: &str,
    value: &mut String,
    width: f32,
) -> bool {
    let mut submitted = false;
    ui.vertical(|ui| {
        ui.set_width(width);
        let label_resp = ui.label(
            RichText::new(label)
                .font(theme::medium(12.5))
                .color(palette.secondary),
        );
        ui.add_space(4.0);
        let response = widgets::text_input(
            ui,
            palette,
            value,
            widgets::TextInputConfig {
                id,
                width,
                hint: "",
                password: false,
                monospace: false,
                char_limit: Some(Recommendations::MAX_TEXT_CHARS),
            },
        )
        .labelled_by(label_resp.id);
        if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
            submitted = true;
        }
    });
    submitted
}

pub(super) fn recommendation_summary(
    locale: youtfast_i18n::Locale,
    saved: &Recommendations,
) -> String {
    let mut parts = Vec::new();
    for topic in saved.topics.iter().take(3) {
        parts.push(tr(locale, topic.label()).into_owned());
    }
    if saved.topics.len() > 3 {
        parts.push(format!("+{}", saved.topics.len() - 3));
    }
    if saved.duration != Duration::Any {
        let label = match saved.duration {
            Duration::Any => "",
            Duration::Short => "Under 4 minutes",
            Duration::Medium => "4–20 minutes",
            Duration::Long => "Over 20 minutes",
        };
        parts.push(tr(locale, label).into_owned());
    }
    if saved.channels != Channels::Balanced {
        let label = match saved.channels {
            Channels::Balanced => "",
            Channels::Discover => "Discover new channels",
            Channels::Familiar => "Favor familiar channels",
        };
        parts.push(tr(locale, label).into_owned());
    }
    if saved.priority != Priority::Balanced {
        let label = match saved.priority {
            Priority::Balanced => "",
            Priority::Recent => "Recent uploads",
            Priority::FewerViews => "Fewer views",
        };
        parts.push(tr(locale, label).into_owned());
    }
    parts.join(" · ")
}

pub(super) fn recommendation_choice<T: Copy + PartialEq>(
    ui: &mut Ui,
    palette: &theme::Palette,
    locale: youtfast_i18n::Locale,
    label: &'static str,
    current: &mut T,
    choices: &[(T, &'static str)],
) {
    let translated: Vec<std::borrow::Cow<'static, str>> =
        choices.iter().map(|(_, text)| tr(locale, text)).collect();
    let refs: Vec<&str> = translated.iter().map(std::borrow::Cow::as_ref).collect();
    let selected = choices
        .iter()
        .position(|(value, _)| value == current)
        .unwrap_or(0);

    let heading = tr(locale, label);
    let label_width = ui
        .painter()
        .layout_no_wrap(
            heading.as_ref().to_owned(),
            theme::semibold(12.0),
            Color32::PLACEHOLDER,
        )
        .size()
        .x;
    let max_row_width = ui.max_rect().width().max(1.0);
    let control_width = widgets::segmented_control_width(ui, &refs, selected);
    let desired_width = if control_width <= max_row_width {
        control_width.max(label_width)
    } else {
        label_width.max(160.0)
    }
    .ceil()
    .min(max_row_width);

    ui.allocate_ui_with_layout(
        vec2(desired_width, 0.0),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            ui.label(
                RichText::new(heading.as_ref())
                    .font(theme::semibold(12.0))
                    .color(palette.secondary),
            );
            ui.add_space(4.0);
            if let Some(chosen) = widgets::segmented_control_if_fits(
                ui,
                palette,
                egui::Id::unique(("recommendation-choice", label)),
                &refs,
                selected,
            ) {
                if let Some(index) = chosen {
                    *current = choices[index].0;
                }
            } else {
                egui::ComboBox::from_id_salt(("recommendation-choice-combo", label))
                    .selected_text(refs[selected])
                    .show_ui(ui, |ui| {
                        for (&(value, _), &text) in choices.iter().zip(&refs) {
                            ui.selectable_value(current, value, text);
                        }
                    });
            }
        },
    );
}
