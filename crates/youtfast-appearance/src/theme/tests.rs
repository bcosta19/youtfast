use super::fonts::{
    TABULAR, add_tabular, draws_with_inter, font_definitions, looked_up, same_font,
};
use super::*;
use crate::desktop_font;

fn luminance(color: Color32) -> f64 {
    let linear = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}

#[test]
fn built_in_text_and_letter_avatars_meet_wcag_aa() {
    for style in InterfaceStyle::ALL {
        for dark in [true, false] {
            let palette = Palette::for_style(style, dark);
            let check_contrast = |foreground, background| {
                let a = luminance(foreground);
                let b = luminance(background);
                let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    contrast >= 4.5,
                    "{style:?} dark={dark}: {foreground:?} on {background:?}: {contrast}"
                );
            };
            for foreground in [palette.text, palette.secondary] {
                for background in [
                    palette.window,
                    palette.surface,
                    palette.surface_hover,
                    palette.surface_active,
                    palette.overlay,
                ] {
                    check_contrast(foreground, background);
                }
            }
            check_contrast(palette.on_accent, palette.accent);
            // Window/surface steps stay ordered: hover, then selected.
            let steps = [
                palette.surface,
                palette.surface_hover,
                palette.surface_active,
            ]
            .map(luminance);
            assert!(
                if palette.dark {
                    steps[0] < steps[1] && steps[1] < steps[2]
                } else {
                    steps[0] > steps[1] && steps[1] > steps[2]
                },
                "{style:?} dark={dark}: {steps:?}"
            );
        }
    }
}

#[test]
fn every_interface_style_has_valid_spec_and_metadata() {
    for style in InterfaceStyle::ALL {
        let spec = style.spec();
        assert!(!style.label().is_empty());
        assert!(!style.description().is_empty());
        assert!(spec.top_bar_height >= 40.0);
        assert!(spec.sidebar_open > spec.sidebar_rail);
        assert!(spec.animation_time > 0.0);
    }
}

#[test]
fn a_palette_file_overrides_its_base() {
    let palette: Palette = fastframe_theme::parse_palette(
        r##"{"base":"light","colors":{"accent":"#907aa9","surface":"#102030"}}"##,
    )
    .unwrap();
    assert!(!palette.dark);
    assert_eq!(palette.window, Palette::light().window);
    assert_eq!(palette.accent, Color32::from_rgb(0x90, 0x7a, 0xa9));
    assert_eq!(palette.surface, Color32::from_rgb(0x10, 0x20, 0x30));
}

#[test]
fn an_unknown_colour_is_rejected() {
    assert_eq!(
        fastframe_theme::parse_palette::<Palette>(r##"{"colors":{"typo":"#ffffff"}}"##)
            .unwrap_err(),
        "unknown color: typo"
    );
}

#[test]
fn the_omarchy_template_fills_the_ansi_roles() {
    let colors = "mode\tdark\nbackground\t#101418\nforeground\t#e8eef2\
        \naccent\t#4f9fdd\nred\t#e05a5a\ngreen\t#7fb069\nyellow\t#d9a440\
        \nblue\t#5b9bd5\nmagenta\t#b48ead\ncyan\t#6fb3b8\n";
    let rendered =
        fastframe_theme::omarchy::render_seed::<Palette>(OMARCHY_TEMPLATE, colors).unwrap();
    let palette: Palette = fastframe_theme::parse_palette(&rendered).unwrap();
    assert_eq!(palette.window, Color32::from_rgb(0x10, 0x14, 0x18));
    assert_eq!(palette.green, Color32::from_rgb(0x7f, 0xb0, 0x69));
    assert_eq!(palette.magenta, Color32::from_rgb(0xb4, 0x8e, 0xad));
    assert_eq!(palette.blue, Color32::from_rgb(0x5b, 0x9b, 0xd5));
}

#[test]
fn the_ansi_roles_derive_from_the_base_colours() {
    // A file that leaves them out gets red and yellow from danger and
    // warning, links from the accent, and keeps the base's green and
    // magenta.
    let palette: Palette = fastframe_theme::parse_palette(
        r##"{"colors":{"danger":"#112233","warning":"#445566","accent":"#778899"}}"##,
    )
    .unwrap();
    assert_eq!(palette.red, Color32::from_rgb(0x11, 0x22, 0x33));
    assert_eq!(palette.yellow, Color32::from_rgb(0x44, 0x55, 0x66));
    assert_eq!(palette.blue, Color32::from_rgb(0x77, 0x88, 0x99));
    assert_eq!(palette.cyan, Color32::from_rgb(0x77, 0x88, 0x99));
    assert_eq!(palette.green, Palette::dark().green);
    assert_eq!(palette.magenta, Palette::dark().magenta);
    // A file that gives them keeps them.
    let given: Palette =
        fastframe_theme::parse_palette(r##"{"colors":{"red":"#aabbcc"}}"##).unwrap();
    assert_eq!(given.red, Color32::from_rgb(0xaa, 0xbb, 0xcc));
}

#[test]
fn the_omarchy_hook_is_the_crate_one() {
    assert_eq!(
        include_str!("../../../../contrib/omarchy/youtfast-theme"),
        fastframe_theme::omarchy::hook_script("youtfast")
    );
}

fn fonts_in(ctx: &egui::Context) -> egui::FontDefinitions {
    // Fonts given to egui take effect from the next pass.
    let mut output = ctx.run_ui(egui::RawInput::default(), |_| {});
    output.textures_delta.clear();
    ctx.fonts(|fonts| fonts.definitions().clone())
}

#[test]
fn inter_is_told_from_another_face_by_its_bytes() {
    let inter = fastframe_fonts::INTER;
    assert!(same_font(inter, inter));
    let copy = inter.to_vec();
    assert!(same_font(&copy, inter));
    assert!(!same_font(&inter[1..], inter));
    let mut changed = inter.to_vec();
    let middle = changed.len() / 2;
    changed[middle] ^= 0xff;
    assert!(!same_font(&changed, inter));
    assert!(!same_font(&[], inter));
}

#[test]
fn the_interface_face_is_inter_unless_another_took_its_place() {
    let mut fonts = font_definitions(&InterfaceFont::Inter, false);
    assert!(draws_with_inter(&fonts));
    // What the library registers when the system face was found: the
    // same key, another face.
    fonts.font_data.insert(
        fastframe_fonts::INTER_REGULAR.to_owned(),
        std::sync::Arc::new(egui::FontData::from_owned(vec![0, 1, 0, 0])),
    );
    assert!(!draws_with_inter(&fonts));
    fonts.font_data.clear();
    assert!(!draws_with_inter(&fonts));
}

#[test]
fn counting_figures_keep_inters_digits_with_either_face() {
    let tabular_family = || egui::FontFamily::Name(TABULAR.into());
    let inter = font_definitions(&InterfaceFont::Inter, false);
    assert_eq!(
        inter.families[&tabular_family()],
        inter.families[&egui::FontFamily::Proportional]
    );
    assert!(!inter.font_data.contains_key(TABULAR));

    let mut other = font_definitions(&InterfaceFont::Inter, false);
    other.font_data.insert(
        fastframe_fonts::INTER_REGULAR.to_owned(),
        std::sync::Arc::new(egui::FontData::from_owned(vec![0, 1, 0, 0])),
    );
    add_tabular(&mut other);
    let family = &other.families[&tabular_family()];
    assert_eq!(family[0], TABULAR);
    assert_eq!(
        family[1..],
        other.families[&egui::FontFamily::Proportional][..]
    );
    assert!(same_font(
        other.font_data[TABULAR].bytes(),
        fastframe_fonts::INTER
    ));
}

#[test]
fn the_system_choice_builds_fonts_with_the_same_families() {
    let system = font_definitions(&InterfaceFont::System, false); // nothing looked for
    let inter = font_definitions(&InterfaceFont::Inter, false);
    assert_eq!(
        system
            .families
            .keys()
            .collect::<std::collections::HashSet<_>>(),
        inter
            .families
            .keys()
            .collect::<std::collections::HashSet<_>>()
    );
    // The notice follows what happened to the lookup: Inter drew
    // because neither the desktop's font nor the platform's was found.
    let (searched, missing) = looked_up(&InterfaceFont::System, true);
    assert_eq!(
        missing,
        Some(desktop_font::cached().is_none() && draws_with_inter(&searched))
    );
    assert_eq!(looked_up(&InterfaceFont::System, false).1, None);
}

#[test]
fn a_family_that_is_not_installed_draws_with_inter_and_says_so() {
    let choice = InterfaceFont::Family("YouTFast test family nobody installs".into());
    // Before the search: Inter, and nothing to say yet.
    let (fonts, missing) = looked_up(&choice, false);
    assert!(draws_with_inter(&fonts));
    assert_eq!(missing, None);
    let (fonts, missing) = looked_up(&choice, true);
    assert!(draws_with_inter(&fonts));
    assert_eq!(missing, Some(true));
    // Inter itself is never missing.
    assert_eq!(looked_up(&InterfaceFont::Inter, true).1, Some(false));
}

#[test]
fn the_window_opens_without_installed_faces_and_takes_them_once_found() {
    let ctx = egui::Context::default();
    let (sender, fonts) = SystemFonts::channel(InterfaceFont::Inter);
    assert!(!fonts.install(&ctx));
    assert!(!fonts.poll(&ctx));
    assert!(fonts_in(&ctx) == font_definitions(&InterfaceFont::Inter, false));
    // What the search found, told apart by a family of its own.
    let mut found = font_definitions(&InterfaceFont::Inter, false);
    found.families.insert(
        egui::FontFamily::Name("found".into()),
        vec![fastframe_fonts::INTER_REGULAR.to_owned()],
    );
    sender.send(found.clone()).unwrap();
    assert!(fonts.poll(&ctx));
    assert!(fonts_in(&ctx) == found);
}

#[test]
fn a_search_that_never_answers_is_done_on_the_spot() {
    let ctx = egui::Context::default();
    let (sender, fonts) = SystemFonts::channel(InterfaceFont::Inter);
    drop(sender);
    assert!(fonts.install(&ctx));
    assert!(fonts_in(&ctx) == font_definitions(&InterfaceFont::Inter, true));
}
