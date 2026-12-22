use super::*;
use egui::Id;
use youtfast_i18n::Locale;

#[test]
fn search_clear_button_has_a_localized_accessible_name() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut query = "texto".to_owned();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        search_field(
            ui,
            &Palette::dark(),
            &mut query,
            "Pesquisar",
            Locale::PortugueseBrazil,
            SearchField::new(Id::unique("search"), 240.0),
        );
    });
    output.textures_delta.clear();
    let tree = output
        .platform_output
        .accesskit_update
        .expect("accessibility tree");
    assert!(
        tree.nodes
            .iter()
            .any(|(_, node)| node.label() == Some("Limpar: Pesquisar"))
    );
    assert!(
        !tree
            .nodes
            .iter()
            .any(|(_, node)| node.role() == egui::accesskit::Role::Button
                && node.label().is_some_and(|label| label.contains("Enter")))
    );
}

#[test]
fn embedded_search_button_has_a_name_and_submits_on_click_or_enter() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    theme::install_fonts(&ctx);
    let locale = Locale::PortugueseBrazil;
    let label = tr(locale, "Search (Enter)");
    let id = Id::unique("embedded search");
    let mut query = "texto".to_owned();
    let mut draw = |events| {
        let mut result = (pos2(0.0, 0.0), false);
        let mut output = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                let origin = ui.next_widget_position();
                let (_, submitted) = search_field_with_submit(
                    ui,
                    &Palette::dark(),
                    &mut query,
                    "Pesquisar",
                    locale,
                    SearchField::new(id, 240.0).submit_icon(label.as_ref()),
                );
                result = (origin + vec2(20.0, 18.0), submitted);
            },
        );
        output.textures_delta.clear();
        (result, output.platform_output.accesskit_update)
    };

    let ((pos, submitted), tree) = draw(vec![]);
    assert!(!submitted);
    let tree = tree.expect("accessibility tree");
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.role() == egui::accesskit::Role::Button && node.label() == Some("Pesquisar (Enter)")
    }));
    draw(vec![egui::Event::PointerMoved(pos)]);
    let pointer = |pressed| {
        vec![egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }]
    };
    let ((_, pressed), _) = draw(pointer(true));
    let ((_, clicked), _) = draw(pointer(false));
    assert!(!pressed);
    assert!(clicked);

    ctx.memory_mut(|memory| memory.request_focus(id.with("submit")));
    let ((_, submitted), _) = draw(vec![egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }]);
    assert!(submitted);
    assert_eq!(query, "texto");
}

#[test]
fn status_pill_wraps_but_exposes_the_full_status_as_one_label() {
    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    theme::install_fonts(&ctx);
    let status = "Could not synchronize histories because the other device is not reachable.";
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.set_max_width(150.0);
        status_pill(ui, status, Color32::WHITE);
    });
    output.textures_delta.clear();
    assert!(output.shapes.iter().any(|shape| {
        matches!(&shape.shape, egui::Shape::Text(text)
            if text.galley.text() == status && text.galley.rows.len() > 1)
    }));
    let tree = output
        .platform_output
        .accesskit_update
        .expect("accessibility tree");
    assert!(tree.nodes.iter().any(|(_, node)| {
        node.role() == egui::accesskit::Role::Label && node.value() == Some(status)
    }));
}

#[test]
fn label_pill_text_meets_wcag_aa_in_both_themes() {
    fn luminance(color: Color32) -> f32 {
        fn linear(value: u8) -> f32 {
            let value = f32::from(value) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
    }
    for palette in [Palette::dark(), Palette::light()] {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            label_pill(ui, &palette, "Members only", crate::widgets::MEMBERS_GOLD);
        });
        output.textures_delta.clear();
        let fill = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) => Some(rect.fill),
                _ => None,
            })
            .expect("pill fill");
        let text = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => text
                    .galley
                    .job
                    .sections
                    .first()
                    .map(|section| section.format.color),
                _ => None,
            })
            .expect("pill text");
        let (a, b) = (luminance(text), luminance(fill));
        let contrast = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        assert!(
            contrast >= 4.5,
            "dark={}: {text:?} on {fill:?}: {contrast}",
            palette.dark
        );
    }
}

#[test]
fn segmented_thumb_moves_with_track_without_waiting_for_animation() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let palette = Palette::dark();
    let thumb = |space| {
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.horizontal(|ui| {
                ui.add_space(space);
                segmented_control(
                    ui,
                    &palette,
                    Id::unique("segments"),
                    &["5 min", "15 min"],
                    1,
                );
            });
        });
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Rect(rect) if rect.fill == palette.surface_hover => Some(rect.rect),
                _ => None,
            })
            .expect("selected segment thumb")
    };
    let first = thumb(10.0);
    let moved = thumb(110.0);
    assert!((moved.left() - first.left() - 100.0).abs() < 0.1);
    assert!((moved.width() - first.width()).abs() < 0.1);
}

#[test]
fn segmented_control_width_matches_rendered_track_width() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let palette = Palette::dark();
    let labels = ["Any duration", "Under 4 minutes", "4–20 minutes"];
    let mut empty_width = f32::NAN;
    let mut measured = 0.0;
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        empty_width = segmented_control_width(ui, &[], 0);
        measured = segmented_control_width(ui, &labels, 1);
        segmented_control(ui, &palette, Id::unique("measured-segments"), &labels, 1);
    });
    output.textures_delta.clear();
    assert_eq!(empty_width, 0.0);
    let track = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if (rect.rect.height() - 32.0).abs() < 0.1 => Some(rect.rect),
            _ => None,
        })
        .expect("segmented control track");
    assert!(
        (measured - track.width()).abs() < 0.01,
        "measured width {measured} differed from rendered track width {}",
        track.width()
    );
}

#[test]
fn chip_uses_pill_corners() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        chip(ui, &Palette::dark(), "All", false);
    });
    output.textures_delta.clear();
    assert!(output.shapes.iter().any(|shape| {
        matches!(
            &shape.shape,
            egui::Shape::Rect(rect) if rect.corner_radius == CornerRadius::same(16)
        )
    }));
}
