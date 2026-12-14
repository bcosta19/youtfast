//! Which palette the interface draws with.

use serde::{Deserialize, Serialize};

use youtfast_appearance::theme::Palette;

use super::Settings;

/// Which colours the interface draws with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeChoice {
    /// The desktop's palette where it has one (Omarchy), dark otherwise.
    #[default]
    Auto,
    Dark,
    Light,
    /// A palette file from the themes folder, by its filename.
    Custom(String),
}

impl Settings {
    /// The colours the interface draws with now: the selected palette's
    /// cache when it has one, else the active interface style's built-in.
    pub fn palette(&self) -> Palette {
        let style = self.interface_style;
        let tonal = style.spec().tonal_elevation;
        match &self.theme {
            ThemeChoice::Custom(filename) => self
                .custom_theme_cache
                .as_ref()
                .filter(|theme| &theme.filename == filename)
                .map(|theme| theme.palette.with_tonal_elevation(tonal))
                .unwrap_or_else(|| Palette::for_style(style, true)),
            ThemeChoice::Auto => self
                .system_theme_cache
                .as_ref()
                .map(|theme| theme.palette.with_tonal_elevation(tonal))
                .unwrap_or_else(|| Palette::for_style(style, true)),
            ThemeChoice::Dark => Palette::for_style(style, true),
            ThemeChoice::Light => Palette::for_style(style, false),
        }
    }
}
