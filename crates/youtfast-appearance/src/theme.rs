//! The interface's colours: YouTFast's own dark and light, the palettes
//! the themes folder and the shared presets add, and Omarchy's live
//! palette.
//! fastframe-theme reads the files; [`Palette`] is what a file can set and
//! [`apply`] puts on egui.

mod derive;
mod desktop;
mod fonts;
mod palette;
mod style;
#[cfg(test)]
mod tests;

use egui::{Color32, Stroke};

pub use desktop::{catalog_status, enable_desktop_themes};
use fonts::text_rendering;
pub use fonts::{
    InterfaceFont, SystemFonts, bold, face_missing, fonts_epoch, install_fonts, installed_families,
    medium, regular, semibold, tabular,
};
use style::set_current_style;
pub use style::{
    InterfaceStyle, IntervalPickerStyle, RADIUS, RADIUS_SMALL, StyleSpec, current_style,
};

/// A palette file from the themes directory.
pub type CustomTheme = fastframe_theme::CustomTheme<Palette>;
/// The palette files, and the Omarchy palette where the desktop has one.
pub type Catalog = fastframe_theme::Catalog<Palette>;

/// The template Omarchy renders `youtfast.json` from, when neither Omarchy
/// nor the user has installed one.
pub const OMARCHY_TEMPLATE: &str = include_str!("../../../contrib/omarchy/youtfast.json.tpl");

#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Palette {
    pub dark: bool,
    pub window: Color32,
    pub panel: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub surface_active: Color32,
    pub outline: Color32,
    pub text: Color32,
    pub secondary: Color32,
    pub dim: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    pub on_accent: Color32,
    pub danger: Color32,
    pub warning: Color32,
    pub overlay: Color32,
    pub shadow: Color32,
    /// ANSI colours for data, the way `ls --color` uses them: LIVE and
    /// errors, watched progress, durations, channels, key hints, links.
    /// `red` and `yellow` follow `danger` and `warning` unless a file says
    /// otherwise (see `derive`).
    pub red: Color32,
    pub green: Color32,
    pub yellow: Color32,
    pub blue: Color32,
    pub magenta: Color32,
    pub cyan: Color32,
}

/// Applies the palette to egui's own widgets using the active [`InterfaceStyle`].
pub fn apply(ctx: &egui::Context, palette: &Palette) {
    apply_style(ctx, palette, current_style(ctx));
}

/// Applies `palette` and `interface_style` to egui's own widgets so dialogs,
/// menus, shadows, radii, and animation timing agree with the chosen style.
pub fn apply_style(ctx: &egui::Context, palette: &Palette, interface_style: InterfaceStyle) {
    set_current_style(ctx, interface_style);
    let spec = interface_style.spec();
    let (theme, mut visuals) = if palette.dark {
        (egui::Theme::Dark, egui::Visuals::dark())
    } else {
        (egui::Theme::Light, egui::Visuals::light())
    };
    // First: `set_visuals` writes the style of the theme in effect.
    ctx.set_theme(theme);
    visuals.dark_mode = palette.dark;
    text_rendering().apply_to_visuals(&mut visuals);
    visuals.panel_fill = palette.window;
    visuals.window_fill = palette.overlay;
    visuals.extreme_bg_color = palette.surface;
    visuals.faint_bg_color = palette.surface;
    visuals.code.bg_color = palette.surface;
    visuals.override_text_color = Some(palette.text);
    visuals.weak_text_color = Some(palette.secondary);
    visuals.hyperlink_color = palette.blue;
    visuals.selection.bg_fill = palette.accent.gamma_multiply(0.35);
    visuals.selection.stroke = Stroke::new(1.0, palette.accent);
    visuals.window_stroke = Stroke::new(1.0, palette.outline);
    visuals.window_corner_radius = egui::CornerRadius::same(spec.modal_radius);
    visuals.menu_corner_radius = egui::CornerRadius::same(spec.card_radius.min(14));
    visuals.window_shadow = egui::epaint::Shadow {
        offset: [
            0,
            if spec.sharp_borders {
                3
            } else if spec.floating_chrome {
                10
            } else {
                6
            },
        ],
        blur: if spec.sharp_borders {
            10
        } else if spec.floating_chrome {
            32
        } else {
            24
        },
        spread: 0,
        color: palette.shadow,
    };
    visuals.popup_shadow = egui::epaint::Shadow {
        offset: [
            0,
            if spec.sharp_borders {
                2
            } else if spec.floating_chrome {
                8
            } else {
                4
            },
        ],
        blur: if spec.sharp_borders {
            8
        } else if spec.floating_chrome {
            24
        } else {
            16
        },
        spread: 0,
        color: palette.shadow,
    };
    let corner = egui::CornerRadius::same(spec.ctrl_radius);
    let widget_stroke = if spec.sharp_borders {
        Stroke::new(1.0, palette.outline)
    } else {
        Stroke::NONE
    };
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = corner;
        widget.bg_stroke = widget_stroke;
        widget.fg_stroke = Stroke::new(1.0, palette.text);
        widget.expansion = 0.0;
    }
    visuals.widgets.noninteractive.corner_radius = corner;
    visuals.widgets.noninteractive.bg_fill = palette.panel;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, palette.outline);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, palette.text);
    visuals.widgets.inactive.bg_fill = palette.surface;
    visuals.widgets.inactive.weak_bg_fill = palette.surface;
    visuals.widgets.hovered.bg_fill = palette.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = palette.surface_hover;
    visuals.widgets.active.bg_fill = palette.surface_active;
    visuals.widgets.active.weak_bg_fill = palette.surface_active;
    visuals.widgets.open.bg_fill = palette.surface_hover;
    visuals.widgets.open.weak_bg_fill = palette.surface_hover;
    visuals.text_cursor.stroke = Stroke::new(2.0, palette.accent);
    visuals.grid.striped = false;
    visuals.table.striped = false;
    visuals.slider_trailing_fill = true;
    visuals.handle_shape = egui::style::HandleShape::Circle;
    ctx.set_visuals(visuals);
    ctx.all_styles_mut(|style| {
        use egui::FontFamily::{Monospace, Proportional};
        use egui::{FontId, TextStyle};
        style.text_styles = [
            (TextStyle::Small, FontId::new(12.0, Proportional)),
            (TextStyle::Body, FontId::new(14.0, Proportional)),
            (TextStyle::Button, FontId::new(14.0, Proportional)),
            (TextStyle::Heading, FontId::new(20.0, Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, Monospace)),
        ]
        .into();
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.button_padding = egui::vec2(12.0, 6.0);
        style.spacing.interact_size = egui::vec2(40.0, 28.0);
        style.spacing.menu_margin = egui::Margin::same(6);
        style.spacing.window_margin = egui::Margin::same(16);
        style.spacing.scroll = egui::style::ScrollStyle {
            bar_width: 7.0,
            floating_width: 5.0,
            floating_allocated_width: 10.0,
            handle_min_length: 28.0,
            bar_inner_margin: 3.0,
            bar_outer_margin: 2.0,
            dormant_background_opacity: 0.0,
            dormant_handle_opacity: 0.0,
            active_background_opacity: 0.0,
            active_handle_opacity: 0.55,
            interact_handle_opacity: 0.85,
            foreground_color: true,
            ..egui::style::ScrollStyle::floating()
        };
        style.interaction.selectable_labels = true;
        style.interaction.tooltip_delay = 0.4;
        style.animation_time = spec.animation_time;
        style.url_in_tooltip = false;
    });
}
