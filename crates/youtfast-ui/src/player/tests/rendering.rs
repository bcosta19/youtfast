use super::*;
use youtfast_core::model::{Chapter, Details, Fetch, Segment, SegmentAction, Video};
use youtfast_mpv::Subtitle;

/// Every state the player draws over the video lays out without a NaN
/// or a negative rect (egui's debug assertions panic on either), in a
/// roomy window and a cramped one.
#[test]
fn the_player_draws_in_every_state() {
    let status = Status {
        position: 30.0,
        duration: 600.0,
        cached_until: 60.0,
        paused: true,
        seekable: true,
        volume: 80.0,
        speed: 1.5,
        video_width: 1920,
        video_height: 1080,
        subtitles: vec![Subtitle {
            id: 1,
            lang: "en".to_owned(),
            title: "English".to_owned(),
            selected: true,
        }],
        ..Status::default()
    };
    let mut video = Video::from_id("aaaaaaaaaaa".to_owned());
    video.title = "A video".to_owned();
    let next = Video::from_id("bbbbbbbbbbb".to_owned());
    let menus = [
        PlayerMenu::Closed,
        PlayerMenu::Main,
        PlayerMenu::Speed,
        PlayerMenu::Quality,
        PlayerMenu::Captions,
        PlayerMenu::CaptionStyle,
    ];
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    for size in [vec2(1600.0, 900.0), vec2(320.0, 180.0)] {
        for live in [false, true] {
            for audio_only in [false, true] {
                for (menu, autoplay) in menus
                    .iter()
                    .flat_map(|menu| [(*menu, false), (*menu, true)])
                {
                    let mut watching = video.clone();
                    watching.live = live;
                    let mut state = State {
                        watching: Some(watching),
                        up_next: vec![video.clone(), next.clone()],
                        player_menu: menu,
                        audio_only,
                        autoplay: autoplay.then(|| (next.clone(), Instant::now())),
                        osd: Some(("+10 s".to_owned(), Instant::now())),
                        segments: vec![Segment {
                            category: "intro".to_owned(),
                            start: 20.0,
                            end: 40.0,
                            action: SegmentAction::Skip,
                        }],
                        details: Fetch::Ready(Details {
                            chapters: vec![
                                Chapter {
                                    name: "Intro".to_owned(),
                                    seconds: 0,
                                },
                                Chapter {
                                    name: "Middle".to_owned(),
                                    seconds: 300,
                                },
                            ],
                            ..Default::default()
                        }),
                        ..State::default()
                    };
                    let input = egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), size)),
                        ..Default::default()
                    };
                    for mode in [Mode::Page, Mode::Fullscreen, Mode::Short] {
                        let mut output = ctx.run_ui(input.clone(), |ui| {
                            let mut actions = Vec::new();
                            let rect = ui.max_rect();
                            player(
                                ui,
                                rect,
                                &mut state,
                                Some(&status),
                                None,
                                mode,
                                &mut actions,
                            );
                            mini(ui.ctx(), &state, Some(&status), None, &mut actions);
                        });
                        output.textures_delta.clear();
                    }
                }
            }
        }
    }
}

/// A Short on the watch page, and the page with its queue.
#[test]
fn the_watch_page_draws_a_short_and_the_queue() {
    let mut short = Video::from_id("sssssssssss".to_owned());
    short.short = true;
    let mut state = State {
        view: youtfast_core::model::View::Watch,
        watching: Some(short),
        queue: vec![Video::from_id("qqqqqqqqqqq".to_owned())],
        ..State::default()
    };
    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    for width in [900.0, 1600.0] {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 1000.0))),
            ..Default::default()
        };
        let status = Status {
            paused: true,
            ..Status::default()
        };
        for _ in 0..2 {
            let mut output = ctx.run_ui(input.clone(), |ui| {
                let mut actions = Vec::new();
                crate::show(ui, &mut state, Some(&status), None, &mut actions);
            });
            output.textures_delta.clear();
        }
    }
}

#[test]
fn an_error_retry_stays_out_of_the_page_flow_and_still_retries() {
    fn draw(
        ctx: &egui::Context,
        state: &mut State,
        status: &Status,
        events: Vec<egui::Event>,
        actions: &mut Vec<Action>,
    ) -> f32 {
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 800.0));
        let video = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 450.0));
        let mut below = 0.0;
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                ui.allocate_exact_size(video.size(), Sense::hover());
                player(ui, video, state, Some(status), None, Mode::Page, actions);
                below = ui.label("below the video").rect.top();
            },
        );
        output.textures_delta.clear();
        below
    }

    let ctx = egui::Context::default();
    youtfast_appearance::theme::install_fonts(&ctx);
    let mut state = State {
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        player_error: Some("The video could not be loaded".into()),
        ..State::default()
    };
    let status = Status::default();
    let mut actions = Vec::new();
    let below = draw(&ctx, &mut state, &status, Vec::new(), &mut actions);
    assert!(
        below >= 450.0,
        "the retry button must not move the page content into the player: {below:?} < 450"
    );

    let retry = pos2(400.0, 225.0 + 52.0);
    state.youtube_requests = youtfast_app::YouTubeRequestStatus::PausedUntil(
        std::time::Instant::now() + Duration::from_secs(120),
    );
    for enabled in [false, true] {
        actions.clear();
        if enabled {
            state.youtube_requests =
                youtfast_app::YouTubeRequestStatus::PausedUntil(std::time::Instant::now());
        }
        draw(&ctx, &mut state, &status, Vec::new(), &mut actions);
        for pressed in [true, false] {
            draw(
                &ctx,
                &mut state,
                &status,
                vec![
                    egui::Event::PointerMoved(retry),
                    egui::Event::PointerButton {
                        pos: retry,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
                &mut actions,
            );
        }
        assert_eq!(
            actions
                .iter()
                .any(|action| matches!(action, Action::RetryPlayback)),
            enabled,
            "Retry should become clickable at the cooldown deadline: {actions:?}",
        );
    }
}

#[test]
fn seek_bar_and_skip_button_respect_sponsorblock_category_behaviors() {
    use youtfast_core::model::{SponsorBehavior, SponsorCategory};

    fn render(state: &mut State, position: f64) -> (Vec<String>, bool, bool) {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let status = Status {
            duration: 100.0,
            position,
            ..Default::default()
        };
        let video = Rect::from_min_size(pos2(0.0, 0.0), vec2(800.0, 450.0));
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(video),
                ..Default::default()
            },
            |ui| {
                controls::seek_bar(
                    ui,
                    Rect::from_min_max(pos2(16.0, 400.0), pos2(784.0, 412.0)),
                    state,
                    &status,
                    &mut actions,
                );
                overlays::skip_button(
                    ui,
                    video,
                    Rect::from_min_max(pos2(0.0, 386.0), pos2(800.0, 450.0)),
                    state,
                    &status,
                    true,
                    &mut actions,
                );
            },
        );
        let texts: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        let has_sponsor_green = output.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Rect(rect) => rect.fill == egui::Color32::from_rgb(0x00, 0xd4, 0x00),
            _ => false,
        });
        let has_intro_cyan = output.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Rect(rect) => rect.fill == egui::Color32::from_rgb(0x00, 0xff, 0xff),
            _ => false,
        });
        output.textures_delta.clear();
        (texts, has_sponsor_green, has_intro_cyan)
    }

    let mut state = State {
        watching: Some(Video::from_id("aaaaaaaaaaa".into())),
        segments: vec![
            Segment {
                category: "sponsor".into(),
                start: 10.0,
                end: 20.0,
                action: SegmentAction::Skip,
            },
            Segment {
                category: "intro".into(),
                start: 30.0,
                end: 40.0,
                action: SegmentAction::Mute,
            },
        ],
        ..State::default()
    };

    // Ignore hides segment from seek bar and never shows skip button.
    state
        .settings
        .sponsorblock_categories
        .set(SponsorCategory::Sponsor, SponsorBehavior::Ignore);
    // SeekBarOnly draws on seek bar without showing skip button.
    state
        .settings
        .sponsorblock_categories
        .set(SponsorCategory::Intro, SponsorBehavior::SeekBarOnly);

    let (texts, green, cyan) = render(&mut state, 15.0);
    assert!(!green);
    assert!(cyan);
    assert!(!texts.iter().any(|t| t.starts_with("Skip ")));

    let (texts, _, _) = render(&mut state, 35.0);
    assert!(!texts.iter().any(|t| t.starts_with("Skip ")));

    // ManualSkip shows skip button even when action is Mute.
    state
        .settings
        .sponsorblock_categories
        .set(SponsorCategory::Intro, SponsorBehavior::ManualSkip);
    let (texts, _, cyan) = render(&mut state, 35.0);
    assert!(cyan);
    assert!(texts.iter().any(|t| t == "Skip intro"));
}
