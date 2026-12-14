use super::*;

#[test]
fn cached_comment_heights_preserve_scroll_geometry_without_requesting_offscreen_avatars() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let state = State::default();
    let comments: Vec<_> = (0..1000)
        .map(|index| {
            let mut comment = row(&format!("comment-{index}"), 0);
            comment.author_avatar = Some(format!("https://i.ytimg.com/synthetic-avatar-{index}"));
            comment.image = Some(format!("https://example.invalid/comment-{index}.gif"));
            comment
        })
        .collect();
    let mut heights = Vec::new();
    for _ in 0..3 {
        let mut height = 0.0;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(900.0, 480.0))),
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let top = ui.next_widget_position().y;
                        for comment in &comments {
                            comment_row(ui, &state, comment, 40.0, &mut Vec::new());
                        }
                        height = ui.next_widget_position().y - top;
                    });
                });
            },
        );
        output.textures_delta.clear();
        heights.push(height);
    }
    assert!(
        heights
            .iter()
            .all(|height| (height - heights[0]).abs() < 1.0),
        "comment heights drifted: {heights:?}"
    );
    let drawn = youtfast_app::images::drawn_count(&ctx);
    assert!(drawn > 0 && drawn < 10, "drawn avatars: {drawn}");
}

/// Replies drawn inside a comment's column, in either layout and
/// either mode, lay out without a NaN or a negative rect (egui's debug
/// assertions panic on either).
#[test]
fn the_watch_page_draws_a_comment_with_its_replies_open() {
    for (width, theater, light) in [
        (480.0, false, true),
        (900.0, false, false),
        (1600.0, false, true),
        (1600.0, true, false),
    ] {
        let mut top = row("top", 1);
        top.text.clear();
        top.image = Some("https://example.invalid/top.gif".into());
        let mut state = State {
            view: youtfast_core::model::View::Watch,
            watching: Some(Video::from_id("aaaaaaaaaaa".to_owned())),
            details: Fetch::Ready(youtfast_core::model::Details {
                comments_token: Some("t".to_owned()),
                comment_count: Some(1),
                ..Default::default()
            }),
            comments: Fetch::Ready(vec![top]),
            palette: if light {
                Palette::light()
            } else {
                Palette::dark()
            },
            ..State::default()
        };
        state.settings.theater = theater;
        let ctx = egui::Context::default();
        // The app's named weights, as `App::new` installs them.
        youtfast_appearance::theme::install_fonts(&ctx);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 3000.0))),
            ..Default::default()
        };
        // The replies on their way, then arrived.
        let mut reply = row("reply", 0);
        reply.image = Some("https://example.invalid/reply.webp".into());
        for replies in [Fetch::Loading, Fetch::Ready(vec![reply])] {
            state.replies.insert("top".to_owned(), replies);
            for _ in 0..3 {
                let mut output = ctx.run_ui(input.clone(), |ui| {
                    let mut actions = Vec::new();
                    show(ui, &mut state, None, None, &mut actions);
                });
                output.textures_delta.clear();
            }
        }
    }
}
