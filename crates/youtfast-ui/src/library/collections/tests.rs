use super::*;
use egui::Rect;
use youtfast_app::AccountState;
use youtfast_core::model::{Video, View};

#[test]
fn filtered_device_playlists_do_not_hide_the_account_load_or_retry() {
    let mut state = State {
        view: View::Playlists,
        account: AccountState::SignedIn(1),
        source: Source::Account,
        playlists_query: "no match".into(),
        ..State::default()
    };
    state.library.create_playlist("Device").unwrap();
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);

    for (listing, expected) in [
        (Listing::Loading, "Loading playlists…"),
        (Listing::Failed("Account unavailable".into()), "Retry"),
        (Listing::Ready(Vec::new()), "No playlists found"),
    ] {
        state.playlists = listing;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
                ..Default::default()
            },
            |ui| playlists(ui, &state, &mut Vec::new()),
        );
        output.textures_delta.clear();
        let has_text = |wanted: &str| {
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == wanted)
            })
        };
        assert!(has_text(expected), "missing {expected}");
        assert_eq!(
            has_text("No playlists found"),
            expected == "No playlists found"
        );
    }
}

#[test]
fn library_views_render_filter_play_all_and_playlist_cards() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let videos = vec![
        Video {
            title: "Rust Async Internals".into(),
            channel: Some("Systems Lab".into()),
            duration: Some(600.0),
            views: Some(25_000),
            ..Video::from_id("lib00000001".into())
        },
        Video {
            title: "SQL Tuning Guide".into(),
            channel: Some("Postgres TV".into()),
            duration: Some(900.0),
            views: Some(42_000),
            ..Video::from_id("lib00000002".into())
        },
    ];
    let mut state = State {
        account: AccountState::SignedIn(1),
        source: Source::Account,
        account_watch_later: Listing::Ready(videos.clone()),
        liked: Listing::Ready(videos),
        playlists: Listing::Ready(vec![youtfast_core::model::PlaylistSummary {
            id: "PL_demo".into(),
            name: "Deep Systems Architecture".into(),
            thumbnail: None,
            channel: Some("Fabio Akita".into()),
            videos: Some(14),
        }]),
        ..State::default()
    };

    type ViewDrawer = fn(&mut Ui, &State, &mut Vec<Action>);
    let views: [(View, ViewDrawer); 3] = [
        (View::WatchLater, watch_later),
        (View::Liked, liked),
        (View::Playlists, playlists),
    ];
    for (view, draw) in views {
        state.view = view;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
                ..Default::default()
            },
            |ui| draw(ui, &state, &mut Vec::new()),
        );
        let texts: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        output.textures_delta.clear();
        if view == View::Playlists {
            assert!(texts.iter().any(|t| t == "Deep Systems Architecture"));
            assert!(texts.iter().any(|t| t == "14 videos"));
        } else {
            assert!(texts.iter().any(|t| t == "Play all"));
            assert!(texts.iter().any(|t| t.contains("25:00")));
            assert!(texts.iter().any(|t| t == "Rust Async Internals"));
        }
    }
}

fn collect_texts(output: &egui::FullOutput) -> Vec<String> {
    fn push(shape: &egui::Shape, out: &mut Vec<String>) {
        match shape {
            egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
            egui::Shape::Vec(shapes) => {
                for s in shapes {
                    push(s, out);
                }
            }
            _ => {}
        }
    }
    let mut texts = Vec::new();
    for shape in &output.shapes {
        push(&shape.shape, &mut texts);
    }
    texts
}

fn find_text_center(output: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
    fn search(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.pos + text.galley.size() / 2.0)
            }
            egui::Shape::Vec(shapes) => shapes.iter().find_map(|s| search(s, label)),
            _ => None,
        }
    }
    output
        .shapes
        .iter()
        .find_map(|shape| search(&shape.shape, label))
}

fn click_at(
    ctx: &egui::Context,
    state: &State,
    draw: fn(&mut Ui, &State, &mut Vec<Action>),
    pos: egui::Pos2,
) -> Vec<Action> {
    let mut actions = Vec::new();
    for pressed in [true, false] {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
                events: vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                ..Default::default()
            },
            |ui| draw(ui, state, &mut actions),
        );
        output.textures_delta.clear();
    }
    actions
}

#[test]
fn device_playlists_render_signed_out_and_signed_in_with_on_this_device_marker() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        view: View::Playlists,
        ..State::default()
    };
    let id = state.library.create_playlist("Offline Mix").unwrap();
    state.library.add_to_playlist(
        &id,
        Video {
            title: "First Song".into(),
            ..Video::from_id("loc00000001".into())
        },
    );
    // Signed out: shows device playlist and "On this device" + "New playlist".
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            ..Default::default()
        },
        |ui| playlists(ui, &state, &mut Vec::new()),
    );
    let texts = collect_texts(&output);
    output.textures_delta.clear();
    assert!(texts.iter().any(|t| t == "Offline Mix"));
    assert!(texts.iter().any(|t| t == "On this device"));
    assert!(texts.iter().any(|t| t == "New playlist"));

    // Clicking "New playlist", typing a name, and clicking "Create" emits CreatePlaylist.
    let new_btn = find_text_center(&output, "New playlist").unwrap();
    click_at(&ctx, &state, playlists, new_btn);
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            events: vec![egui::Event::Text("Study List".into())],
            ..Default::default()
        },
        |ui| playlists(ui, &state, &mut Vec::new()),
    );
    let create_btn = find_text_center(&output, "Create").unwrap();
    output.textures_delta.clear();
    let actions = click_at(&ctx, &state, playlists, create_btn);
    assert_eq!(actions, vec![Action::CreatePlaylist("Study List".into())]);

    // Signed in: shows both device and account playlists.
    state.account = AccountState::SignedIn(1);
    state.playlists = Listing::Ready(vec![PlaylistSummary {
        id: "PL_cloud".into(),
        name: "Cloud Mix".into(),
        thumbnail: None,
        channel: Some("Creator".into()),
        videos: Some(4),
    }]);
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            ..Default::default()
        },
        |ui| playlists(ui, &state, &mut Vec::new()),
    );
    let texts = collect_texts(&output);
    output.textures_delta.clear();
    assert!(texts.iter().any(|t| t == "Offline Mix"));
    assert!(texts.iter().any(|t| t == "On this device"));
    assert!(texts.iter().any(|t| t == "Cloud Mix"));
}

#[test]
fn local_playlist_page_renders_controls_and_reorder_remove_actions() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        view: View::Playlist,
        ..State::default()
    };
    let id = state.library.create_playlist("My Local List").unwrap();
    let v1 = Video {
        title: "Alpha Video".into(),
        ..Video::from_id("loc00000001".into())
    };
    let v2 = Video {
        title: "Beta Video".into(),
        ..Video::from_id("loc00000002".into())
    };
    state.library.add_to_playlist(&id, v1.clone());
    state.library.add_to_playlist(&id, v2.clone());
    state.page = Some(Page::Playlist {
        id: id.clone(),
        name: "My Local List".into(),
    });
    state.page_videos = Listing::Ready(vec![v1, v2]);

    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            ..Default::default()
        },
        |ui| page(ui, &state, &mut Vec::new()),
    );
    let texts = collect_texts(&output);
    output.textures_delta.clear();
    assert!(texts.iter().any(|t| t == "My Local List"));
    assert!(texts.iter().any(|t| t == "On this device · 2 videos"));
    assert!(texts.iter().any(|t| t == "Play all"));
    assert!(texts.iter().any(|t| t == "Rename"));
    assert!(texts.iter().any(|t| t == "Delete"));

    // Test Play all action.
    let play_btn = find_text_center(&output, "Play all").unwrap();
    assert_eq!(
        click_at(&ctx, &state, page, play_btn),
        vec![Action::PlayPlaylist]
    );

    // Test Delete confirmation flow.
    let del_btn = find_text_center(&output, "Delete").unwrap();
    click_at(&ctx, &state, page, del_btn);
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            ..Default::default()
        },
        |ui| page(ui, &state, &mut Vec::new()),
    );
    let confirm_btn = find_text_center(&output, "Delete").unwrap();
    output.textures_delta.clear();
    assert_eq!(
        click_at(&ctx, &state, page, confirm_btn),
        vec![Action::DeletePlaylist(id.clone())]
    );

    // Test Rename flow.
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            ..Default::default()
        },
        |ui| page(ui, &state, &mut Vec::new()),
    );
    let rename_btn = find_text_center(&output, "Rename").unwrap();
    output.textures_delta.clear();
    click_at(&ctx, &state, page, rename_btn);
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0))),
            events: vec![egui::Event::Text(" Renamed".into())],
            ..Default::default()
        },
        |ui| page(ui, &state, &mut Vec::new()),
    );
    let save_btn = find_text_center(&output, "Save").unwrap();
    output.textures_delta.clear();
    assert_eq!(
        click_at(&ctx, &state, page, save_btn),
        vec![Action::RenamePlaylist {
            id,
            name: "My Local List Renamed".into(),
        }]
    );
}
