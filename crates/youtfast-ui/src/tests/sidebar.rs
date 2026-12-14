use super::*;

#[test]
fn the_default_sidebar_keeps_its_original_buttons_and_order() {
    let mut state = State::default();
    assert_eq!(
        views(&state),
        [
            View::Home,
            View::Subscriptions,
            View::History,
            View::WatchLater,
            View::Playlists,
            View::Notifications,
            View::Account,
            View::Settings,
        ]
    );
    state.account = youtfast_app::AccountState::SignedIn(1);
    assert_eq!(views(&state).len(), 9);
    assert_eq!(views(&state)[4..6], [View::Liked, View::Playlists]);
}

#[test]
fn the_sidebar_hides_and_reorders_buttons_and_keeps_signed_in_ones_gated() {
    let mut state = State::default();
    let mut entries = default_sidebar();
    entries.swap(0, 2);
    entries[1].visible = false;
    entries[4].visible = true;
    state.settings.sidebar = sanitize_sidebar(entries);
    assert_eq!(
        views(&state),
        [
            View::History,
            View::Home,
            View::WatchLater,
            View::Playlists,
            View::Notifications,
            View::Account,
            View::Settings,
        ]
    );
    // Shown in the setting, but still only for a signed-in account.
    state.account = youtfast_app::AccountState::SignedIn(1);
    assert!(views(&state).contains(&View::Liked));
    assert!(!views(&state).contains(&View::Subscriptions));
}

#[test]
fn account_and_settings_stay_in_a_sidebar_saved_with_them_hidden() {
    let mut state = State::default();
    state.settings.sidebar = sanitize_sidebar(
        default_sidebar()
            .into_iter()
            .map(|e| SidebarEntry {
                visible: false,
                ..e
            })
            .collect(),
    );
    assert_eq!(views(&state), [View::Account, View::Settings]);
}

#[test]
fn the_badges_follow_their_buttons_when_moved() {
    let mut state = State::default();
    let mut entries = default_sidebar();
    entries.reverse();
    state.settings.sidebar = entries;
    let items = sidebar_items(&state);
    assert_eq!(items[0].1, View::Settings);
    assert_eq!(items[0].3, None);
    let notifications = items.iter().find(|i| i.1 == View::Notifications).unwrap();
    assert_eq!(notifications.3, Some(0));
}

#[test]
fn the_watch_page_rail_yields_to_the_toggle() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        view: View::Watch,
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        settings: youtfast_storage::settings::Settings {
            sidebar_collapsed: true,
            ..Default::default()
        },
        ..State::default()
    };
    let mut actions = Vec::new();

    // Untouched, the watch page folds the sidebar to its rail.
    let mut label = None;
    for frame in 0..3 {
        label = sidebar_label_x(&ctx, &mut state, frame, Vec::new(), &mut actions);
    }
    assert_eq!(label, None, "the watch page starts on the rail");

    // The toggle's first press there opens it (#25).
    assert!(sidebar_label_x(&ctx, &mut state, 3, toggle_press(), &mut actions).is_none());
    let action = actions.pop().expect("the `b` key emits the toggle action");
    assert!(
        state.settings.sidebar_collapsed,
        "the flag waits for the action to apply"
    );
    assert!(youtfast_app::apply_sidebar_action(
        &mut state, action, 1512.0
    ));
    assert!(!state.settings.sidebar_collapsed);
    assert!(state.sidebar_toggled);
    let mut label = None;
    for frame in 4..7 {
        label = sidebar_label_x(&ctx, &mut state, frame, Vec::new(), &mut actions);
    }
    assert!(label.is_some(), "the sidebar opens on the watch page");

    let restart_ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&restart_ctx);
    let mut restarted = State {
        view: View::Watch,
        settings: state.settings.clone(),
        ..State::default()
    };
    let mut restart_actions = Vec::new();
    assert_eq!(
        sidebar_label_x(
            &restart_ctx,
            &mut restarted,
            0,
            Vec::new(),
            &mut restart_actions
        ),
        None,
        "the automatic Watch rail returns on a new run"
    );

    state.view = View::Home;
    assert!(
        sidebar_label_x_at_width(&ctx, &mut state, 7, 800.0, Vec::new(), &mut actions).is_some(),
        "the open choice overrides Home's narrow-window rail"
    );
    state.view = View::Watch;
    assert!(
        sidebar_label_x(&ctx, &mut state, 8, Vec::new(), &mut actions).is_some(),
        "the open choice persists when returning to watch"
    );

    // The next press folds it back; it applies after the frame, so the
    // visuals are read on the frames that follow. The choice then rules
    // every page.
    sidebar_label_x(&ctx, &mut state, 9, toggle_press(), &mut actions);
    let action = actions
        .pop()
        .expect("the second `b` emits the toggle action");
    assert!(youtfast_app::apply_sidebar_action(
        &mut state, action, 1512.0
    ));
    assert!(state.settings.sidebar_collapsed);
    let mut label = Some(0.0);
    for frame in 10..12 {
        label = sidebar_label_x(&ctx, &mut state, frame, Vec::new(), &mut actions);
    }
    assert_eq!(label, None, "the next press folds it back");
    state.view = View::Home;
    assert_eq!(
        sidebar_label_x(&ctx, &mut state, 12, Vec::new(), &mut actions),
        None,
        "the saved fold rules home too"
    );
}

#[test]
fn the_first_toggle_on_wide_home_folds_and_the_next_opens() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State::default();
    let mut actions = Vec::new();

    assert!(
        sidebar_label_x(&ctx, &mut state, 0, Vec::new(), &mut actions).is_some(),
        "wide Home starts open"
    );
    sidebar_label_x(&ctx, &mut state, 1, toggle_press(), &mut actions);
    let action = actions.pop().expect("the `b` key emits the toggle action");
    assert!(youtfast_app::apply_sidebar_action(
        &mut state, action, 1512.0
    ));
    assert_eq!(
        sidebar_label_x(&ctx, &mut state, 2, Vec::new(), &mut actions),
        None,
        "the first press folds wide Home"
    );

    sidebar_label_x(&ctx, &mut state, 3, toggle_press(), &mut actions);
    let action = actions
        .pop()
        .expect("the second `b` emits the toggle action");
    assert!(youtfast_app::apply_sidebar_action(
        &mut state, action, 1512.0
    ));
    assert!(
        sidebar_label_x(&ctx, &mut state, 4, Vec::new(), &mut actions).is_some(),
        "the second press opens it again"
    );
}

#[test]
fn first_sidebar_toggle_opens_the_automatic_rail_in_a_narrow_window() {
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State::default();
    let mut actions = Vec::new();

    assert_eq!(
        sidebar_label_x_at_width(&ctx, &mut state, 0, 800.0, Vec::new(), &mut actions),
        None,
        "a narrow window starts on the rail"
    );
    assert!(youtfast_app::apply_sidebar_action(
        &mut state,
        Action::ToggleSidebar,
        800.0
    ));
    assert!(
        sidebar_label_x_at_width(&ctx, &mut state, 1, 800.0, Vec::new(), &mut actions).is_some(),
        "the first toggle opens the rail even while narrow"
    );
}
