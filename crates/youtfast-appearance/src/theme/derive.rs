//! What a palette file can set, and the colours derived from those it leaves
//! out.

use egui::Color32;

use super::Palette;

impl fastframe_theme::Palette for Palette {
    fn base(base: fastframe_theme::Base) -> Self {
        match base {
            fastframe_theme::Base::Dark => Self::dark(),
            fastframe_theme::Base::Light => Self::light(),
        }
    }

    fn set(&mut self, name: &str, color: Color32) -> bool {
        match name {
            "window" => self.window = color,
            "panel" => self.panel = color,
            "surface" => self.surface = color,
            "surface_hover" => self.surface_hover = color,
            "surface_active" => self.surface_active = color,
            "outline" => self.outline = color,
            "text" => self.text = color,
            "secondary" => self.secondary = color,
            "dim" => self.dim = color,
            "accent" => self.accent = color,
            "accent_hover" => self.accent_hover = color,
            "on_accent" => self.on_accent = color,
            "danger" => self.danger = color,
            "warning" => self.warning = color,
            "overlay" => self.overlay = color,
            "shadow" => self.shadow = color,
            "red" => self.red = color,
            "green" => self.green = color,
            "yellow" => self.yellow = color,
            "blue" => self.blue = color,
            "magenta" => self.magenta = color,
            "cyan" => self.cyan = color,
            _ => return false,
        }
        true
    }

    /// A file that gives a base colour but not the ANSI role reuses it:
    /// red and yellow read as danger and warning, links as the accent.
    /// Green and magenta keep the base defaults when not given.
    fn derive(&mut self, given: &std::collections::BTreeSet<&str>) {
        if !given.contains("red") {
            self.red = self.danger;
        }
        if !given.contains("yellow") {
            self.yellow = self.warning;
        }
        if !given.contains("blue") {
            self.blue = self.accent;
        }
        if !given.contains("cyan") {
            self.cyan = self.accent;
        }
    }
}
