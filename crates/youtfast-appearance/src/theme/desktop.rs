//! The desktop's palettes (the shared presets and Omarchy's) and the status
//! line the theme setting shows.

use std::borrow::Cow;

use super::{Catalog, OMARCHY_TEMPLATE};

/// Adds the desktop's palettes to a normal launch: the eight shared
/// palettes, installed into the themes folder as files on the first
/// launch, and Omarchy's on Linux, with the packaged template.
pub fn enable_desktop_themes(catalog: &mut Catalog) {
    catalog.enable_desktop_themes(fastframe_theme::DesktopThemes {
        slug: "youtfast",
        omarchy_template: OMARCHY_TEMPLATE,
        // The template has not changed since it first shipped.
        omarchy_previous_templates: &[],
        presets: true,
    });
}

/// The status line under the theme setting, empty when all is well.
pub fn catalog_status(catalog: &Catalog, selected: Option<&str>) -> Cow<'static, str> {
    use fastframe_theme::{Problem, Status};
    match catalog.status(selected) {
        None => Cow::Borrowed(""),
        Some(Status::Loading) => Cow::Borrowed("Loading palettes…"),
        Some(Status::SelectedUnavailable) => Cow::Borrowed(
            "The selected palette is unavailable; keeping the last usable appearance.",
        ),
        Some(Status::Problem(Problem::Unreadable)) => {
            Cow::Borrowed("The themes folder could not be read.")
        }
        Some(Status::Problem(Problem::TooManyEntries)) => {
            Cow::Borrowed("The themes folder has more than 512 entries.")
        }
        Some(Status::Problem(Problem::TooManyThemes)) => {
            Cow::Borrowed("Only the first 128 palettes in the folder are listed.")
        }
        Some(Status::Problem(Problem::OmarchyUnreadable)) => Cow::Borrowed(
            "The Omarchy palette could not be read; keeping the last usable appearance.",
        ),
        Some(Status::Problem(_)) => Cow::Borrowed("The palettes could not be listed."),
    }
}
