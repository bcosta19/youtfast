use super::*;

#[test]
fn the_embedded_search_button_uses_the_applied_style_and_submits_the_query() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = State {
        query: "live music".into(),
        ..State::default()
    };
    // A saved selection can differ from the current appearance while it is captured.
    state.settings.interface_style = theme::InterfaceStyle::Classic;
    let mut actions = Vec::new();
    let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
    pointer_click(
        &ctx,
        &mut state,
        egui::pos2(450.0, 25.0),
        egui::PointerButton::Primary,
        &mut actions,
    );
    assert!(matches!(actions.as_slice(), [Action::Search(query)] if query == "live music"));
}

#[test]
fn refresh_button_asks_the_page_to_reload() {
    // 800 is just above the wide layout's threshold, where the search
    // field is narrowest and closest to the navigation buttons.
    for width in [1280.0, 800.0] {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State::default();
        let mut actions = Vec::new();
        let _ = top_bar_frame_at(&ctx, &mut state, Vec::new(), &mut actions, width);
        pointer_click_at(
            &ctx,
            &mut state,
            egui::pos2(267.0, 28.0),
            egui::PointerButton::Primary,
            &mut actions,
            width,
        );
        assert_eq!(
            actions
                .iter()
                .filter(|action| matches!(action, Action::Refresh))
                .count(),
            1,
            "the refresh button should ask for one reload at {width}px"
        );
    }
}

#[test]
fn refresh_button_stays_clickable_in_a_narrow_window() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State::default();
    let mut actions = Vec::new();
    let _ = top_bar_frame_at(&ctx, &mut state, Vec::new(), &mut actions, 760.0);
    pointer_click_at(
        &ctx,
        &mut state,
        egui::pos2(164.0, 28.0),
        egui::PointerButton::Primary,
        &mut actions,
        760.0,
    );
    assert_eq!(
        actions
            .iter()
            .filter(|action| matches!(action, Action::Refresh))
            .count(),
        1,
        "the search field must not cover the refresh button"
    );
}

#[test]
fn bell_opens_notifications_without_navigating_and_closes_on_second_click() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State::default();
    state.alerts.push(Video::from_id("test-video".into()));
    let bell = egui::pos2(1168.0, 28.0);
    let mut actions = Vec::new();
    let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
    pointer_click(
        &ctx,
        &mut state,
        bell,
        egui::PointerButton::Primary,
        &mut actions,
    );
    assert!(state.notifications_popup_open, "bell should open the popup");
    pointer_click(
        &ctx,
        &mut state,
        bell,
        egui::PointerButton::Primary,
        &mut actions,
    );
    assert!(
        !state.notifications_popup_open,
        "second click should close it"
    );
    assert_eq!(state.view, View::Home, "opening the bell must not navigate");
    assert_eq!(
        actions
            .iter()
            .filter(|action| matches!(action, Action::VisitNotifications))
            .count(),
        1,
        "only opening marks alerts visited"
    );
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::Navigate(_)))
    );
}

#[test]
fn notifications_popup_closes_on_outside_click() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        notifications_popup_open: true,
        ..State::default()
    };
    let mut actions = Vec::new();
    let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
    let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
    pointer_click(
        &ctx,
        &mut state,
        egui::pos2(300.0, 500.0),
        egui::PointerButton::Primary,
        &mut actions,
    );
    assert!(!state.notifications_popup_open);
}

#[test]
fn notification_context_menu_remains_usable() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut video = Video::from_id("test-video".into());
    video.title = "A notification video".into();
    let mut state = State {
        notifications_popup_open: true,
        alerts_visit: vec![video],
        ..State::default()
    };
    let mut actions = Vec::new();
    let _ = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
    let output = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
    let row = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "A notification video" => {
                Some(text.pos + vec2(3.0, 3.0))
            }
            _ => None,
        })
        .expect("notification row is visible");
    pointer_click(
        &ctx,
        &mut state,
        row,
        egui::PointerButton::Secondary,
        &mut actions,
    );
    let output = top_bar_frame(&ctx, &mut state, Vec::new(), &mut actions);
    assert!(
        state.notifications_popup_open,
        "context menu must not close the notification list"
    );
    let play_next = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "Play next" => {
                Some(text.pos + vec2(3.0, 3.0))
            }
            _ => None,
        })
        .expect("context menu remains visible on the next frame");
    pointer_click(
        &ctx,
        &mut state,
        play_next,
        egui::PointerButton::Primary,
        &mut actions,
    );
    assert!(
        actions
            .iter()
            .any(|action| matches!(action, Action::Enqueue { next: true, .. }))
    );
}

#[test]
fn slash_selects_unicode_query_and_tab_completes_without_submission() {
    let ctx = egui::Context::default();
    theme::install_fonts(&ctx);
    let mut state = State {
        query: "café 🦀".into(),
        ..Default::default()
    };
    let mut actions = Vec::new();
    let key = |key| {
        vec![egui::Event::Key {
            key,
            physical_key: None,
            repeat: false,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        }]
    };
    sidebar_label_x(&ctx, &mut state, 0, vec![], &mut actions);
    sidebar_label_x(&ctx, &mut state, 1, key(Key::Slash), &mut actions);
    sidebar_label_x(
        &ctx,
        &mut state,
        2,
        vec![egui::Event::Text("rust".into())],
        &mut actions,
    );
    assert_eq!(state.query, "rust");
    state.suggestions = vec!["rust egui".into()];
    state.suggestion_cursor = Some(0);
    sidebar_label_x(&ctx, &mut state, 3, key(Key::Tab), &mut actions);
    sidebar_label_x(
        &ctx,
        &mut state,
        4,
        vec![egui::Event::Text("!".into())],
        &mut actions,
    );
    assert_eq!(state.query, "rust egui!");
    assert!(!actions.iter().any(|a| matches!(a, Action::Search(_))));
}

#[test]
fn editing_search_clears_stale_suggestions_before_the_next_response() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        query: "old".into(),
        suggestions: vec!["old suggestion".into()],
        suggestion_cursor: Some(0),
        ..Default::default()
    };
    let mut actions = Vec::new();
    sidebar_label_x(&ctx, &mut state, 0, Vec::new(), &mut actions);
    ctx.memory_mut(|memory| memory.request_focus(command_line_id()));
    sidebar_label_x(
        &ctx,
        &mut state,
        1,
        vec![egui::Event::Text("x".into())],
        &mut actions,
    );
    assert_ne!(state.query, "old");
    assert!(state.suggestions.is_empty());
    assert!(state.suggestion_cursor.is_none());
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, Action::Search(_)))
    );
}

#[test]
fn notice_toast_lifts_above_watch_scroll_miniplayer_and_returns_when_hidden() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0));
    let state = State {
        view: View::Watch,
        watching: Some(youtfast_core::model::Video::from_id("abcdefghijk".into())),
        notice: Some("Link copied".into()),
        ..Default::default()
    };
    let status = Status {
        idle: false,
        ..Status::default()
    };
    let mut actions = Vec::new();
    for _ in 0..2 {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                player::mini(ui.ctx(), &state, Some(&status), None, &mut actions);
                notice_toast(ui.ctx(), &state, &mut actions);
            },
        )
        .textures_delta
        .clear();
    }
    let mini = ctx
        .memory(|m| m.area_rect(egui::Id::unique("mini-player")))
        .expect("miniplayer area");
    let lifted = ctx
        .memory(|m| m.area_rect(egui::Id::unique("notice")))
        .expect("notice area");
    assert!(
        lifted.bottom() <= mini.top(),
        "notice {lifted:?} overlapped miniplayer {mini:?}"
    );
    // Without miniplayer drawn on this frame, the notice sits back at the bottom-right.
    for _ in 0..2 {
        ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| notice_toast(ui.ctx(), &state, &mut actions),
        )
        .textures_delta
        .clear();
    }
    let resting = ctx
        .memory(|m| m.area_rect(egui::Id::unique("notice")))
        .expect("resting notice area");
    assert!(resting.bottom() > mini.top());
}

#[test]
fn update_notice_toast_shows_restart_now_and_hides_update_now_for_flatpak() {
    use youtfast_desktop::updater::{InstallMethod, ReleaseInfo, UpdateKind, UpdateState};

    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 800.0));
    let mut actions = Vec::new();

    let run_toast = |state: &State, actions: &mut Vec<Action>| {
        let mut out = egui::FullOutput::default();
        for frame in 0..3 {
            out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    time: Some(frame as f64 / 10.0),
                    ..Default::default()
                },
                |_ui| notice_toast(&ctx, state, actions),
            );
            out.textures_delta.clear();
        }
        out.shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };

    // Sandboxed Flatpak hides "Update now" and leaves "About" in the toast.
    let flatpak_state = State {
        view: View::Home,
        notice: Some("A new version of YouTFast is available.".into()),
        update: UpdateState::Available(ReleaseInfo {
            version: "0.9.0".into(),
            kind: UpdateKind::Minor,
            method: InstallMethod::Flatpak,
            install_supported: false,
            changelog: String::new(),
            html_url: "https://github.com/bcosta19/youtfast/releases/tag/v0.9.0".into(),
            asset_name: Some("youtfast-v0.9.0-x86_64.flatpak".into()),
            asset_url: Some("https://github.com/bcosta19/youtfast/releases/download/v0.9.0/youtfast-v0.9.0-x86_64.flatpak".into()),
            checksums_url: Some("https://github.com/bcosta19/youtfast/releases/download/v0.9.0/checksums.txt".into()),
        }),
        ..Default::default()
    };
    let texts = run_toast(&flatpak_state, &mut actions);
    assert!(!texts.contains(&"Update now".to_owned()));
    assert!(texts.contains(&"About".to_owned()));

    // Installed/staged update offers a direct "Restart now" button in the toast.
    let installed_state = State {
        view: View::Home,
        notice: Some("Update ready. Restart YouTFast to finish installing.".into()),
        update: UpdateState::Installed {
            version: "0.9.0".into(),
            kind: UpdateKind::Minor,
            changelog: String::new(),
            auto: false,
            pending_apply_on_exit: true,
        },
        ..Default::default()
    };
    let texts = run_toast(&installed_state, &mut actions);
    assert!(texts.contains(&"Restart now".to_owned()));
}
