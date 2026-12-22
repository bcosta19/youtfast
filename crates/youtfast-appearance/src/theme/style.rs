//! The interface styles: their geometry, elevation and motion, and the one
//! a context draws with.

/// The visual direction and motion language of the interface.
///
/// Built-in Dark/Light themes adapt their palette to the selected style while
/// custom JSON palettes and Omarchy themes keep their own colours and adopt
/// the style's geometry, surfaces and transitions.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InterfaceStyle {
    /// macOS Sequoia / Apple TV+ precision: hairline dividers, refined corners,
    /// floating player dock, and smooth cubic-out transitions.
    #[default]
    Cupertino,
    /// visionOS / Liquid Glass floating chrome: inset translucent sidebar,
    /// specular top-edge highlights, rounded glass dock, and springy motion.
    LiquidGlass,
    /// Apple Music / editorial focus: compact chrome, tight corners, fast
    /// silky transitions, and maximum space for video and feeds.
    Cinema,
    /// Warm graphite and alabaster surfaces, generous spacing and corners,
    /// and soft tactile response.
    WarmStudio,
    /// GNOME Adwaita HIG: clean Linux header bar, boxed lists, balanced contrast,
    /// and moderate rounded corners.
    Adwaita,
    /// Microsoft Fluent 2 Mica: layered surfaces, subtle top-edge light,
    /// 8 px corners, and crisp active indicators.
    Fluent,
    /// Dieter Rams / Braun studio hardware: sharp 1 px borders, tactile bevels,
    /// and high-visibility tabular readouts.
    Industrial,
    /// Technical tiling-WM style (Hyprland / Zed / Ghostty): compact 44 px chrome,
    /// sharp 4 px corners, 1 px outlines, and fast 100 ms transitions.
    Technical,
    /// Tactile modern surfaces (Things 3 / Nova): physical top highlight and
    /// bottom shade bevels with responsive press depth.
    Tactile,
    /// Google Material 3 Tonal: surfaces tinted with the active accent colour
    /// and generous rounded containers.
    MaterialTonal,
    /// Low-stimulation warm paper and ink tones for comfortable long reading.
    Paper,
    /// Original YouTFast look (v0.9.x): 56 px top bar, 8 px corners, 120 ms fades.
    Classic,
}

/// How settings present a fixed list of time intervals.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntervalPickerStyle {
    /// Individually styled options.
    Chips,
    /// Options share an animated selection track.
    Segmented,
}

impl InterfaceStyle {
    /// Control used for interval settings, independent of divider decoration.
    pub const fn interval_picker(self) -> IntervalPickerStyle {
        match self {
            Self::MaterialTonal | Self::Classic => IntervalPickerStyle::Chips,
            Self::Cupertino
            | Self::LiquidGlass
            | Self::Cinema
            | Self::WarmStudio
            | Self::Adwaita
            | Self::Fluent
            | Self::Industrial
            | Self::Technical
            | Self::Tactile
            | Self::Paper => IntervalPickerStyle::Segmented,
        }
    }

    /// Every style offered in Settings → Appearance, in presentation order.
    pub const ALL: [Self; 12] = [
        Self::Cupertino,
        Self::LiquidGlass,
        Self::Cinema,
        Self::WarmStudio,
        Self::Adwaita,
        Self::Fluent,
        Self::Industrial,
        Self::Technical,
        Self::Tactile,
        Self::MaterialTonal,
        Self::Paper,
        Self::Classic,
    ];

    /// Short display name for pickers (kept consistent across languages as style titles).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cupertino => "Cupertino Quiet",
            Self::LiquidGlass => "Liquid Glass",
            Self::Cinema => "Cinema Minimal",
            Self::WarmStudio => "Warm Studio",
            Self::Adwaita => "Adwaita (GNOME)",
            Self::Fluent => "Fluent Mica",
            Self::Industrial => "Industrial (Braun)",
            Self::Technical => "Technical (Tiling)",
            Self::Tactile => "Tactile Modern",
            Self::MaterialTonal => "Material Tonal",
            Self::Paper => "Paper",
            Self::Classic => "Classic",
        }
    }

    /// Translatable one-line summary shown under the style picker.
    pub const fn description(self) -> &'static str {
        match self {
            Self::Cupertino => {
                "Quiet precision with hairline dividers, a floating player dock, and smooth transitions."
            }
            Self::LiquidGlass => {
                "Floating sidebar and controls with specular highlights, rounded glass surfaces, and spring motion."
            }
            Self::Cinema => {
                "Compact chrome, crisp corners, and fast silky transitions that keep the focus on video."
            }
            Self::WarmStudio => {
                "Warm graphite and alabaster tones with generous spacing, softer corners, and tactile feedback."
            }
            Self::Adwaita => {
                "Clean Linux desktop look with boxed cards, balanced contrast, and soft corners."
            }
            Self::Fluent => {
                "Layered surfaces with subtle top highlights, 8 px corners, and crisp active indicators."
            }
            Self::Industrial => {
                "Studio-hardware precision with sharp 1 px borders, tactile bevels, and high-visibility tabular readouts."
            }
            Self::Technical => {
                "Compact tiling-friendly chrome with 4 px corners, sharp outlines, and fast keyboard-first transitions."
            }
            Self::Tactile => {
                "Physical button feel with subtle top bevels, crisp short shadows, and responsive press depth."
            }
            Self::MaterialTonal => {
                "Tonal surface elevation tinted by the accent colour with generous rounded containers."
            }
            Self::Paper => {
                "Low-stimulation warm paper and ink tones designed for comfortable long reading sessions."
            }
            Self::Classic => "The original YouTFast appearance and timing.",
        }
    }

    /// Geometry, elevation and motion metrics for this style.
    pub const fn spec(self) -> StyleSpec {
        match self {
            Self::Cupertino => StyleSpec {
                top_bar_height: 50.0,
                tab_bar_height: 34.0,
                sidebar_open: 232.0,
                sidebar_rail: 66.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: true,
                card_radius: 14,
                card_margin: 14,
                thumb_radius: 10,
                ctrl_radius: 8,
                modal_radius: 16,
                pip_radius: 14,
                mini_radius: 14,
                mini_frame_pad: 0,
                animation_time: 0.22,
                floating_dock: true,
                dock_inset: 10.0,
                dock_radius: 12,
                specular_highlight: true,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 1.5,
                press_inset: 0.6,
                nav_accent_pill: true,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: false,
                sharp_borders: false,
            },
            Self::LiquidGlass => StyleSpec {
                top_bar_height: 54.0,
                tab_bar_height: 36.0,
                sidebar_open: 238.0,
                sidebar_rail: 68.0,
                sidebar_inset: 8,
                sidebar_radius: 16,
                sidebar_animate: true,
                card_radius: 18,
                card_margin: 14,
                thumb_radius: 13,
                ctrl_radius: 11,
                modal_radius: 20,
                pip_radius: 18,
                mini_radius: 18,
                mini_frame_pad: 0,
                animation_time: 0.26,
                floating_dock: true,
                dock_inset: 14.0,
                dock_radius: 16,
                specular_highlight: true,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 2.0,
                press_inset: 0.9,
                nav_accent_pill: false,
                floating_chrome: true,
                tonal_elevation: 0.0,
                tactile_bevel: false,
                sharp_borders: false,
            },
            Self::Cinema => StyleSpec {
                top_bar_height: 46.0,
                tab_bar_height: 32.0,
                sidebar_open: 220.0,
                sidebar_rail: 60.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: true,
                card_radius: 10,
                card_margin: 12,
                thumb_radius: 8,
                ctrl_radius: 7,
                modal_radius: 12,
                pip_radius: 10,
                mini_radius: 10,
                mini_frame_pad: 0,
                animation_time: 0.16,
                floating_dock: false,
                dock_inset: 0.0,
                dock_radius: 0,
                specular_highlight: false,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 0.0,
                press_inset: 0.4,
                nav_accent_pill: true,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: false,
                sharp_borders: false,
            },
            Self::WarmStudio => StyleSpec {
                top_bar_height: 54.0,
                tab_bar_height: 36.0,
                sidebar_open: 244.0,
                sidebar_rail: 70.0,
                sidebar_inset: 6,
                sidebar_radius: 14,
                sidebar_animate: true,
                card_radius: 16,
                card_margin: 16,
                thumb_radius: 12,
                ctrl_radius: 10,
                modal_radius: 18,
                pip_radius: 14,
                mini_radius: 14,
                mini_frame_pad: 0,
                animation_time: 0.24,
                floating_dock: true,
                dock_inset: 10.0,
                dock_radius: 14,
                specular_highlight: true,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 1.5,
                press_inset: 0.8,
                nav_accent_pill: false,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: false,
                sharp_borders: false,
            },
            Self::Adwaita => StyleSpec {
                top_bar_height: 48.0,
                tab_bar_height: 34.0,
                sidebar_open: 236.0,
                sidebar_rail: 66.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: true,
                card_radius: 12,
                card_margin: 14,
                thumb_radius: 10,
                ctrl_radius: 8,
                modal_radius: 14,
                pip_radius: 12,
                mini_radius: 12,
                mini_frame_pad: 0,
                animation_time: 0.20,
                floating_dock: false,
                dock_inset: 0.0,
                dock_radius: 0,
                specular_highlight: false,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 1.0,
                press_inset: 0.5,
                nav_accent_pill: false,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: false,
                sharp_borders: false,
            },
            Self::Fluent => StyleSpec {
                top_bar_height: 48.0,
                tab_bar_height: 34.0,
                sidebar_open: 232.0,
                sidebar_rail: 64.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: true,
                card_radius: 8,
                card_margin: 14,
                thumb_radius: 6,
                ctrl_radius: 6,
                modal_radius: 10,
                pip_radius: 8,
                mini_radius: 8,
                mini_frame_pad: 0,
                animation_time: 0.18,
                floating_dock: true,
                dock_inset: 8.0,
                dock_radius: 8,
                specular_highlight: true,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 1.0,
                press_inset: 0.6,
                nav_accent_pill: true,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: false,
                sharp_borders: false,
            },
            Self::Industrial => StyleSpec {
                top_bar_height: 48.0,
                tab_bar_height: 32.0,
                sidebar_open: 224.0,
                sidebar_rail: 64.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: true,
                card_radius: 4,
                card_margin: 12,
                thumb_radius: 3,
                ctrl_radius: 3,
                modal_radius: 6,
                pip_radius: 4,
                mini_radius: 4,
                mini_frame_pad: 0,
                animation_time: 0.14,
                floating_dock: false,
                dock_inset: 0.0,
                dock_radius: 0,
                specular_highlight: false,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 0.0,
                press_inset: 0.8,
                nav_accent_pill: true,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: true,
                sharp_borders: true,
            },
            Self::Technical => StyleSpec {
                top_bar_height: 44.0,
                tab_bar_height: 30.0,
                sidebar_open: 216.0,
                sidebar_rail: 58.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: true,
                card_radius: 4,
                card_margin: 12,
                thumb_radius: 3,
                ctrl_radius: 3,
                modal_radius: 5,
                pip_radius: 4,
                mini_radius: 4,
                mini_frame_pad: 0,
                animation_time: 0.10,
                floating_dock: false,
                dock_inset: 0.0,
                dock_radius: 0,
                specular_highlight: false,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 0.0,
                press_inset: 0.3,
                nav_accent_pill: true,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: false,
                sharp_borders: true,
            },
            Self::Tactile => StyleSpec {
                top_bar_height: 52.0,
                tab_bar_height: 36.0,
                sidebar_open: 236.0,
                sidebar_rail: 68.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: true,
                card_radius: 12,
                card_margin: 14,
                thumb_radius: 9,
                ctrl_radius: 8,
                modal_radius: 14,
                pip_radius: 12,
                mini_radius: 12,
                mini_frame_pad: 0,
                animation_time: 0.20,
                floating_dock: true,
                dock_inset: 10.0,
                dock_radius: 12,
                specular_highlight: true,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 1.5,
                press_inset: 1.0,
                nav_accent_pill: true,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: true,
                sharp_borders: false,
            },
            Self::MaterialTonal => StyleSpec {
                top_bar_height: 54.0,
                tab_bar_height: 36.0,
                sidebar_open: 244.0,
                sidebar_rail: 72.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: true,
                card_radius: 16,
                card_margin: 16,
                thumb_radius: 12,
                ctrl_radius: 10,
                modal_radius: 20,
                pip_radius: 16,
                mini_radius: 16,
                mini_frame_pad: 0,
                animation_time: 0.22,
                floating_dock: true,
                dock_inset: 10.0,
                dock_radius: 16,
                specular_highlight: false,
                hairline_dividers: false,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 1.5,
                press_inset: 0.7,
                nav_accent_pill: false,
                floating_chrome: false,
                tonal_elevation: 0.08,
                tactile_bevel: false,
                sharp_borders: false,
            },
            Self::Paper => StyleSpec {
                top_bar_height: 50.0,
                tab_bar_height: 34.0,
                sidebar_open: 232.0,
                sidebar_rail: 64.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: true,
                card_radius: 10,
                card_margin: 14,
                thumb_radius: 8,
                ctrl_radius: 7,
                modal_radius: 12,
                pip_radius: 10,
                mini_radius: 10,
                mini_frame_pad: 0,
                animation_time: 0.14,
                floating_dock: false,
                dock_inset: 0.0,
                dock_radius: 0,
                specular_highlight: false,
                hairline_dividers: true,
                grouped_palette: true,
                show_search_submit_button: false,
                hover_lift: 0.0,
                press_inset: 0.3,
                nav_accent_pill: false,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: false,
                sharp_borders: false,
            },
            Self::Classic => StyleSpec {
                top_bar_height: 56.0,
                tab_bar_height: 40.0,
                sidebar_open: 240.0,
                sidebar_rail: 72.0,
                sidebar_inset: 0,
                sidebar_radius: 0,
                sidebar_animate: false,
                card_radius: RADIUS + 4,
                card_margin: 12,
                thumb_radius: RADIUS,
                ctrl_radius: RADIUS_SMALL + 2,
                modal_radius: RADIUS + 4,
                pip_radius: 0,
                mini_radius: RADIUS + 1,
                mini_frame_pad: 3,
                animation_time: 0.12,
                floating_dock: false,
                dock_inset: 0.0,
                dock_radius: 0,
                specular_highlight: false,
                hairline_dividers: false,
                grouped_palette: false,
                show_search_submit_button: true,
                hover_lift: 0.0,
                press_inset: 0.0,
                nav_accent_pill: false,
                floating_chrome: false,
                tonal_elevation: 0.0,
                tactile_bevel: false,
                sharp_borders: false,
            },
        }
    }
}

impl<'de> serde::Deserialize<'de> for InterfaceStyle {
    /// Unknown style names saved by a newer version fall back to the default
    /// instead of discarding the settings file.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Known {
            Cupertino,
            LiquidGlass,
            Cinema,
            WarmStudio,
            Adwaita,
            Fluent,
            Industrial,
            Technical,
            Tactile,
            MaterialTonal,
            Paper,
            Classic,
        }
        #[derive(serde::Deserialize)]
        #[serde(untagged)]
        enum Saved {
            Known(Known),
            Other(serde::de::IgnoredAny),
        }
        Ok(match Saved::deserialize(deserializer)? {
            Saved::Known(Known::Cupertino) => Self::Cupertino,
            Saved::Known(Known::LiquidGlass) => Self::LiquidGlass,
            Saved::Known(Known::Cinema) => Self::Cinema,
            Saved::Known(Known::WarmStudio) => Self::WarmStudio,
            Saved::Known(Known::Adwaita) => Self::Adwaita,
            Saved::Known(Known::Fluent) => Self::Fluent,
            Saved::Known(Known::Industrial) => Self::Industrial,
            Saved::Known(Known::Technical) => Self::Technical,
            Saved::Known(Known::Tactile) => Self::Tactile,
            Saved::Known(Known::MaterialTonal) => Self::MaterialTonal,
            Saved::Known(Known::Paper) => Self::Paper,
            Saved::Known(Known::Classic) => Self::Classic,
            Saved::Other(_) => Self::default(),
        })
    }
}

/// Geometry, elevation and motion parameters resolved from [`InterfaceStyle`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StyleSpec {
    pub top_bar_height: f32,
    pub tab_bar_height: f32,
    pub sidebar_open: f32,
    pub sidebar_rail: f32,
    pub sidebar_inset: i8,
    pub sidebar_radius: u8,
    pub sidebar_animate: bool,
    pub card_radius: u8,
    pub card_margin: i8,
    pub thumb_radius: u8,
    pub ctrl_radius: u8,
    pub modal_radius: u8,
    pub pip_radius: u8,
    pub mini_radius: u8,
    pub mini_frame_pad: i8,
    pub animation_time: f32,
    pub floating_dock: bool,
    pub dock_inset: f32,
    pub dock_radius: u8,
    pub specular_highlight: bool,
    pub hairline_dividers: bool,
    pub grouped_palette: bool,
    pub show_search_submit_button: bool,
    pub hover_lift: f32,
    pub press_inset: f32,
    pub nav_accent_pill: bool,
    pub floating_chrome: bool,
    pub tonal_elevation: f32,
    pub tactile_bevel: bool,
    pub sharp_borders: bool,
}

fn style_id() -> egui::Id {
    egui::Id::unique("youtfast-interface-style")
}

/// The active [`InterfaceStyle`] stored on `ctx`, defaulting to [`InterfaceStyle::default`].
pub fn current_style(ctx: &egui::Context) -> InterfaceStyle {
    ctx.data(|data| data.get_temp::<InterfaceStyle>(style_id()))
        .unwrap_or_default()
}

/// Stores `style` on `ctx` so widgets can adapt without threading it through every signature.
pub(super) fn set_current_style(ctx: &egui::Context, style: InterfaceStyle) {
    ctx.data_mut(|data| data.insert_temp(style_id(), style));
}

/// The corner radius of cards, menus and thumbnails; small for badges.
pub const RADIUS: u8 = 8;
pub const RADIUS_SMALL: u8 = 4;
