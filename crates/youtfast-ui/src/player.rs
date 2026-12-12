//! The player as YouTube draws it: the video, and over its bottom edge the
//! controls — the seek bar with the chapters and SponsorBlock's segments,
//! then play, next, volume and the time (or the live badge) at the left,
//! captions, the settings menu, theater and full screen at the right. They
//! show while the pointer moves over the video and stay while it is
//! paused. Notes ("+10 s"), the skip button and the countdown to the next
//! video go over the picture too; [`mini`] is the corner player other
//! pages show.

mod controls;
mod menu;
mod mini;
mod overlays;
mod pip;
mod surface;

pub(crate) use menu::menu_keys;
pub use mini::mini;
pub(crate) use mini::active_rect as mini_rect;
pub(crate) use overlays::overlay_keys;
pub use pip::pip;

use std::time::{Duration, Instant};

use egui::{Align, CornerRadius, CursorIcon, Layout, Rect, Sense, Ui, UiBuilder, pos2, vec2};

use youtfast_app::Action;
use youtfast_app::{PlayerMenu, State};
use youtfast_appearance::icons::Icon;
use youtfast_i18n::{Locale, gettext as tr};
use youtfast_mpv::{Status, VideoSurface};

/// How long the controls stay after the pointer stops moving.
const CONTROLS_FOR: Duration = Duration::from_millis(2500);
/// The controls' strip: the seek bar over a row of buttons.
pub(super) const STRIP: f32 = 64.0;
const CONTROL_PADDING: f32 = 12.0;
const HOLD_AFTER: f64 = 0.4;

#[derive(Clone)]
struct SpeedHold {
    keyboard: bool,
    video: String,
    started: f64,
    original: f64,
    active: bool,
}

#[derive(Clone)]
struct PendingClick {
    video: String,
    deadline: f64,
}

fn hold_id() -> egui::Id {
    egui::Id::new("player-speed-hold")
}

fn click_id() -> egui::Id {
    egui::Id::new("player-pending-click")
}

pub(super) fn focused_control(ctx: &egui::Context, id: egui::Id) -> bool {
    let focused = ctx.memory(|memory| memory.focused());
    focused.is_some_and(|focused| {
        ctx.data(|data| data.get_temp::<Vec<egui::Id>>(id))
            .is_some_and(|controls| controls.contains(&focused))
    })
}

pub(super) fn keyboard_video_focus(response: &egui::Response) -> bool {
    let ctx = &response.ctx;
    let id = egui::Id::new("player-keyboard-navigation");
    let (tab, pointer) = ctx.input(|input| {
        (
            input.key_pressed(egui::Key::Tab),
            input.pointer.any_pressed(),
        )
    });
    if tab || pointer {
        ctx.data_mut(|data| data.insert_temp(id, tab && !pointer));
    }
    // Tab can move focus away while the video response is registered. Keep
    // the controls alive for that pass so egui can give focus to the next one.
    (response.has_focus() || response.lost_focus())
        && ctx.data(|data| data.get_temp::<bool>(id).unwrap_or(false))
}

pub(super) fn remember_control_focus(response: &egui::Response) {
    response.ctx.data_mut(|data| {
        let controls =
            data.get_temp_mut_or_default::<Vec<egui::Id>>(egui::Id::new("player-control-focus"));
        if !controls.contains(&response.id) {
            controls.push(response.id);
        }
    });
}

fn controls_have_focus(ctx: &egui::Context) -> bool {
    focused_control(ctx, egui::Id::new("player-control-focus"))
}

pub(super) fn control_button(ui: &mut Ui, icon: Icon, size: f32, hint: &str) -> egui::Response {
    let response = crate::widgets::icon_button(ui, icon, size, hint);
    remember_control_focus(&response);
    response
}

/// A tap pauses on release. Keep immediate activation for paused or unseekable video.
pub(crate) fn space_pressed(
    ctx: &egui::Context,
    state: &State,
    status: Option<&Status>,
    actions: &mut Vec<Action>,
) {
    if let (Some(video), Some(status)) = (&state.watching, status)
        && state.view == youtfast_core::model::View::Watch
        && !status.paused
        && !status.idle
        && status.duration > 0.0
        && state.player_error.is_none()
        && !state.pip_open
        && state.autoplay.is_none()
        && !youtfast_app::player::at_live_edge(state.watching_live(), status)
    {
        let started = ctx.input(|i| i.time);
        ctx.data_mut(|data| {
            if data.get_temp::<SpeedHold>(hold_id()).is_none() {
                data.insert_temp(
                    hold_id(),
                    SpeedHold {
                        keyboard: true,
                        video: video.id.clone(),
                        started,
                        original: status.speed,
                        active: false,
                    },
                );
            }
        });
        ctx.request_repaint_after(Duration::from_secs_f64(HOLD_AFTER));
    } else {
        actions.push(Action::TogglePause);
    }
}

fn keyboard_available(ctx: &egui::Context, state: &State) -> bool {
    !ctx.text_edit_focused()
        && !state.keys_open
        && !state.cast.open
        && !state.palette_open
        && !state.notifications_popup_open
        && !state.pip_open
        && state.player_menu == PlayerMenu::Closed
        && !egui::Popup::is_any_open(ctx)
}

/// Called after drawing the interface, including frames where the full
/// player is no longer drawn. A release, lost window focus or navigation
/// always restores the speed that was active before the long press.
pub fn release_speed_hold(ctx: &egui::Context, state: &State, actions: &mut Vec<Action>) {
    let (focused, mouse, space, released) = ctx.input(|i| {
        (
            i.focused,
            i.pointer.primary_down(),
            i.key_down(egui::Key::Space),
            i.key_released(egui::Key::Space),
        )
    });
    let watching = state.watching.as_ref().map(|video| video.id.as_str());
    if ctx
        .data(|data| data.get_temp::<PendingClick>(click_id()))
        .is_some_and(|click| {
            watching != Some(click.video.as_str())
                || state.view != youtfast_core::model::View::Watch
        })
    {
        ctx.data_mut(|data| data.remove::<PendingClick>(click_id()));
    }
    let stop = ctx
        .data(|data| data.get_temp::<SpeedHold>(hold_id()))
        .filter(|hold| {
            !focused
                || !(if hold.keyboard {
                    space && keyboard_available(ctx, state)
                } else {
                    mouse
                })
                || watching != Some(hold.video.as_str())
                || state.view != youtfast_core::model::View::Watch
        });
    if let Some(hold) = stop {
        ctx.data_mut(|data| data.remove::<SpeedHold>(hold_id()));
        if hold.active {
            actions.push(Action::SetTemporarySpeed(hold.original));
        } else if hold.keyboard
            && focused
            && released
            && keyboard_available(ctx, state)
            && watching == Some(hold.video.as_str())
            && state.view == youtfast_core::model::View::Watch
        {
            actions.push(Action::TogglePause);
        }
    }
}

fn speed_hold(
    ui: &Ui,
    response: &egui::Response,
    state: &State,
    status: &Status,
    actions: &mut Vec<Action>,
) -> bool {
    let locale: Locale = state.settings.language;
    let id = hold_id();
    let now = ui.input(|input| input.time);
    let hold = ui.ctx().data(|data| data.get_temp::<SpeedHold>(id));
    let held = if hold.as_ref().is_some_and(|h| h.keyboard) {
        keyboard_available(ui.ctx(), state)
            && ui.input(|i| i.focused && i.key_down(egui::Key::Space))
    } else {
        ui.input(|input| input.pointer.primary_down())
    };
    let mut consumed = hold.as_ref().is_some_and(|hold| hold.active);
    if let Some(mut hold) = hold {
        if held && !hold.active && now - hold.started >= HOLD_AFTER {
            hold.active = true;
            actions.push(Action::SetTemporarySpeed(2.0));
            consumed = true;
            ui.ctx().data_mut(|data| data.insert_temp(id, hold));
        }
        if held {
            ui.ctx().request_repaint_after(Duration::from_millis(30));
        }
    } else if response.is_pointer_button_down_on()
        && held
        && !status.idle
        && !status.paused
        && state.player_error.is_none()
        && !youtfast_app::player::at_live_edge(state.watching_live(), status)
        && let Some(video) = &state.watching
    {
        ui.ctx().data_mut(|data| {
            data.insert_temp(
                id,
                SpeedHold {
                    keyboard: false,
                    video: video.id.clone(),
                    started: now,
                    original: status.speed,
                    active: false,
                },
            );
        });
        ui.ctx().request_repaint_after(Duration::from_millis(30));
    }
    if consumed && held {
        overlays::bubble(
            ui,
            pos2(response.rect.center().x, response.rect.top() + 58.0),
            &tr(locale, "Speed 2×"),
        );
    }
    consumed
}

/// Where the player is drawn.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// On the watch page, theater mode included.
    Page,
    Fullscreen,
    Short,
}

/// The video in `rect`, with everything that goes over it.
pub fn player(
    ui: &mut Ui,
    rect: Rect,
    state: &mut State,
    status: Option<&Status>,
    surface: Option<&VideoSurface>,
    mode: Mode,
    actions: &mut Vec<Action>,
) {
    let locale: Locale = state.settings.language;
    if state.pip_open {
        ui.painter()
            .rect_filled(rect, CornerRadius::ZERO, egui::Color32::BLACK);
        let mut box_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(rect)
                .layout(Layout::centered_and_justified(egui::Direction::TopDown)),
        );
        box_ui.vertical_centered(|ui| {
            let space = (rect.height() / 2.0 - 36.0).max(12.0);
            ui.add_space(space);
            ui.label(
                egui::RichText::new(tr(locale, "Playing in picture-in-picture"))
                    .font(youtfast_appearance::theme::medium(15.0))
                    .color(egui::Color32::WHITE),
            );
            ui.add_space(12.0);
            let palette = crate::widgets::on_card(&state.palette);
            if crate::widgets::button(
                ui,
                &palette,
                tr(locale, "Return video to main window").as_ref(),
                crate::widgets::ButtonStyle::Primary,
            )
            .clicked()
            {
                actions.push(Action::ReturnFromPip);
            }
        });
        return;
    }
    let response = ui.interact(rect, ui.id().with("video"), Sense::click_and_drag());
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new("video-keyboard-focus"), response.id));
    surface::picture(ui, rect, state, status, surface);
    let Some(status) = status else {
        return;
    };
    let held_speed = speed_hold(ui, &response, state, status, actions);
    surface::video_context_menu(&response, state, status, actions);
    let now = Instant::now();
    let hovered = ui.rect_contains_pointer(rect);
    let moved =
        ui.input(|input| input.pointer.delta() != egui::Vec2::ZERO || input.pointer.any_pressed());
    if hovered && moved {
        state.controls_until = Some(now + CONTROLS_FOR);
    }
    let recent = state.controls_until.filter(|until| *until > now);
    let previous_menu = state.player_menu;
    let menu_open = previous_menu != PlayerMenu::Closed;
    if mode == Mode::Fullscreen
        && hovered
        && !menu_open
        && !state.palette_open
        && !state.keys_open
        && !state.cast.open
        && !egui::Popup::is_any_open(ui.ctx())
    {
        controls::wheel_volume(ui, status, actions);
    }
    let keyboard_focus = keyboard_video_focus(&response);
    let shown = menu_open
        || keyboard_focus
        || controls_have_focus(ui.ctx())
        || state.seek_preview.is_some()
        || status.paused
        || state.autoplay.is_some()
        || (hovered && recent.is_some());
    if let (Some(until), false) = (recent, status.paused) {
        ui.ctx().request_repaint_after(until - now);
    }
    if hovered && !shown {
        ui.ctx().set_cursor_icon(CursorIcon::None);
    }
    let click = ui
        .ctx()
        .data(|data| data.get_temp::<PendingClick>(click_id()));
    let time = ui.input(|input| input.time);
    if state.player_error.is_some() {
        ui.ctx()
            .data_mut(|data| data.remove::<PendingClick>(click_id()));
    } else if response.double_clicked() && !held_speed {
        ui.ctx()
            .data_mut(|data| data.remove::<PendingClick>(click_id()));
        actions.push(Action::ToggleFullscreen);
    } else if response.clicked() && !held_speed {
        if menu_open {
            state.player_menu = PlayerMenu::Closed;
        } else if response.clicked_by(egui::PointerButton::Primary) {
            if click
                .is_some_and(|click| state.watching.as_ref().is_some_and(|v| v.id == click.video))
            {
                actions.push(Action::TogglePause);
            }
            if let Some(video) = &state.watching {
                let delay = ui
                    .ctx()
                    .memory(|memory| memory.options.input_options.max_double_click_delay);
                ui.ctx().data_mut(|data| {
                    data.insert_temp(
                        click_id(),
                        PendingClick {
                            video: video.id.clone(),
                            deadline: time + delay,
                        },
                    )
                });
                ui.ctx()
                    .request_repaint_after(Duration::from_secs_f64(delay));
            }
        } else {
            actions.push(Action::TogglePause);
        }
    } else if let Some(click) = click {
        if state
            .watching
            .as_ref()
            .is_none_or(|video| video.id != click.video)
        {
            ui.ctx()
                .data_mut(|data| data.remove::<PendingClick>(click_id()));
        } else if time >= click.deadline {
            ui.ctx()
                .data_mut(|data| data.remove::<PendingClick>(click_id()));
            actions.push(Action::TogglePause);
        } else {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(click.deadline - time));
        }
    }

    let retry_button = Rect::from_center_size(rect.center() + vec2(0.0, 52.0), vec2(180.0, 36.0));
    // A child, not a scope: the overlay must not advance the page's layout
    // cursor, or the metadata is drawn inside the player. It exists whether or
    // not there is an error so the page's later auto ids stay the same.
    let mut retry = ui.new_child(UiBuilder::new().max_rect(retry_button));
    if state.player_error.is_some()
        && retry
            .add_enabled(
                crate::youtube_pause::retry_enabled(
                    state.youtube_requests,
                    std::time::Instant::now(),
                ),
                egui::Button::new(tr(locale, "Retry")).min_size(retry_button.size()),
            )
            .clicked()
    {
        actions.push(Action::RetryPlayback);
    }

    overlays::osd(ui, rect, state);
    if state.autoplay.is_some() {
        overlays::countdown(ui, rect, state, actions);
        return;
    }
    if !shown {
        overlays::skip_button(ui, rect, rect, state, status, false, actions);
        return;
    }
    let live = state.watching_live();
    ui.ctx().data_mut(|data| {
        data.insert_temp(
            egui::Id::new("player-control-focus"),
            Vec::<egui::Id>::new(),
        )
    });
    let spec = crate::widgets::style_spec(ui);
    let preferred_inset = if spec.floating_dock && mode != Mode::Short {
        spec.dock_inset
    } else {
        0.0
    };
    let full_width = (rect.width() - 2.0 * CONTROL_PADDING).max(0.0);
    let dock_width = full_width - 2.0 * preferred_inset;
    let buttons = controls::ButtonLayout::new(state, status, mode, live);
    let layout = buttons.preferred(dock_width, mode);
    let (dock_inset, layout) = if layout.fits(dock_width) {
        (preferred_inset, layout)
    } else {
        // Reclaim the dock inset before dropping any transport buttons.
        (0.0, buttons.preferred(full_width, mode).compact(full_width))
    };
    let strip = Rect::from_min_max(
        pos2(rect.left() + dock_inset, rect.bottom() - STRIP - dock_inset),
        pos2(rect.right() - dock_inset, rect.bottom() - dock_inset),
    );
    overlays::skip_button(ui, rect, strip, state, status, true, actions);
    if dock_inset > 0.0 {
        let dock_radius = CornerRadius::same(spec.dock_radius);
        let dock_alpha = if spec.floating_chrome { 172 } else { 205 };
        ui.painter().rect_filled(
            strip,
            dock_radius,
            egui::Color32::from_black_alpha(dock_alpha),
        );
        ui.painter().rect_stroke(
            strip,
            dock_radius,
            egui::Stroke::new(
                1.0,
                egui::Color32::from_white_alpha(if spec.floating_chrome { 42 } else { 28 }),
            ),
            egui::StrokeKind::Inside,
        );
    } else {
        surface::shade(ui, rect);
    }
    let inner = strip.shrink2(vec2(
        CONTROL_PADDING.min(strip.width() / 2.0),
        if dock_inset > 0.0 { 4.0 } else { 0.0 },
    ));
    let bar = Rect::from_min_max(inner.min, pos2(inner.right(), inner.top() + 16.0));
    if live {
        // A live stream has no timeline to seek in: the bar is full.
        let track = Rect::from_center_size(bar.center(), vec2(bar.width(), 3.0));
        ui.painter()
            .rect_filled(track, CornerRadius::same(1), state.palette.accent);
    } else {
        controls::seek_bar(ui, bar, state, status, actions);
    }
    let row = Rect::from_min_max(pos2(inner.left(), bar.bottom()), inner.max);
    let mut row_controls = ui.new_child(
        UiBuilder::new()
            .max_rect(row)
            .layout(Layout::left_to_right(Align::Center)),
    );
    surface::on_video_style(&mut row_controls);
    controls::buttons(
        &mut row_controls,
        layout,
        state,
        status,
        mode,
        live,
        actions,
    );
    if state.player_menu != PlayerMenu::Closed
        && menu::menu(ui, rect, state, status, live, actions)
        && state.player_menu == previous_menu
    {
        state.player_menu = PlayerMenu::Closed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use youtfast_core::model::{Chapter, Details, Fetch, Segment, SegmentAction, Video};
    use youtfast_mpv::Subtitle;

    #[test]
    fn floating_dock_keeps_transport_buttons_inside_the_player() {
        use youtfast_appearance::theme::{self, InterfaceStyle};

        let mut state = State {
            watching: Some(Video::from_id("aaaaaaaaaaa".into())),
            queue: vec![Video::from_id("bbbbbbbbbbb".into())],
            ..Default::default()
        };
        let status = Status {
            paused: true,
            subtitles: vec![Subtitle {
                id: 1,
                lang: "en".into(),
                title: "English".into(),
                selected: true,
            }],
            ..Default::default()
        };
        for (width, side_padding, count, preferred_style) in [
            (285.0, 12.0, 6, InterfaceStyle::Cupertino),
            (420.0, 12.0, 11, InterfaceStyle::Cupertino),
            (460.0, 22.0, 11, InterfaceStyle::Classic),
        ] {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            theme::apply_style(&ctx, &theme::Palette::dark(), InterfaceStyle::Cupertino);
            state.settings.interface_style = preferred_style;
            let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 240.0));
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(rect),
                    ..Default::default()
                },
                |ui| {
                    player(
                        ui,
                        rect,
                        &mut state,
                        Some(&status),
                        None,
                        Mode::Page,
                        &mut Vec::new(),
                    );
                },
            );
            output.textures_delta.clear();
            let ids = ctx
                .data(|data| data.get_temp::<Vec<egui::Id>>(egui::Id::new("player-control-focus")))
                .expect("paused player registered controls");
            let mut buttons: Vec<_> = ids
                .into_iter()
                .filter_map(|id| ctx.read_response(id))
                .map(|response| response.rect)
                .filter(|rect| rect.size() == vec2(32.0, 32.0))
                .collect();
            buttons.sort_by(|a, b| a.left().total_cmp(&b.left()));
            assert_eq!(buttons.len(), count, "player width {width}: {buttons:?}");
            assert_eq!(buttons[0].left(), side_padding, "player width {width}");
            assert_eq!(
                buttons[count - 1].right(),
                width - side_padding,
                "player width {width}: {buttons:?}"
            );
            assert!(
                buttons
                    .windows(2)
                    .all(|pair| pair[0].right() <= pair[1].left()),
                "overlapping buttons at player width {width}: {buttons:?}"
            );
        }
    }

    #[test]
    fn a_real_volume_slider_keeps_keyboard_focus_after_controls_timeout() {
        fn draw(
            ctx: &egui::Context,
            state: &mut State,
            status: &Status,
            events: Vec<egui::Event>,
        ) -> Vec<Action> {
            let mut actions = Vec::new();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 400.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    player(
                        ui,
                        ui.max_rect(),
                        state,
                        Some(status),
                        None,
                        Mode::Page,
                        &mut actions,
                    );
                },
            );
            output.textures_delta.clear();
            actions
        }
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            watching: Some(Video::from_id("aaaaaaaaaaa".into())),
            queue: vec![Video::from_id("bbbbbbbbbbb".into())],
            ..Default::default()
        };
        let mut status = Status {
            paused: true,
            speed: 1.0,
            volume: 65.0,
            ..Default::default()
        };
        draw(&ctx, &mut state, &status, Vec::new());
        let controls = ctx
            .data(|data| data.get_temp::<Vec<egui::Id>>(egui::Id::new("player-control-focus")))
            .unwrap();
        let slider = controls
            .into_iter()
            .find(|id| {
                ctx.read_response(*id).is_some_and(|response| {
                    response.sense.senses_drag() && (response.rect.width() - 80.0).abs() < 1.0
                })
            })
            .expect("a real volume Slider was drawn");
        ctx.memory_mut(|memory| memory.request_focus(slider));
        draw(&ctx, &mut state, &status, Vec::new());
        status.paused = false;
        state.controls_until = Some(Instant::now() - CONTROLS_FOR - Duration::from_secs(1));
        for _ in 0..2 {
            draw(&ctx, &mut state, &status, Vec::new());
            assert_eq!(ctx.memory(|memory| memory.focused()), Some(slider));
        }
        let actions = draw(
            &ctx,
            &mut state,
            &status,
            vec![egui::Event::Key {
                key: egui::Key::ArrowRight,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(
            actions
                .iter()
                .any(|action| matches!(action, Action::SetVolume(value) if *value > 65.0)),
            "focused Slider stopped receiving arrows: {actions:?}"
        );
        let outside = egui::Id::new("an-unrelated-field");
        ctx.memory_mut(|memory| memory.request_focus(outside));
        assert!(
            !controls_have_focus(&ctx),
            "focus from another area must not keep player controls visible"
        );
    }

    #[test]
    fn a_long_press_restores_the_original_speed_without_pausing_on_release() {
        check_hold(false);
        check_hold(true);
    }

    fn check_hold(keyboard: bool) {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            view: youtfast_core::model::View::Watch,
            watching: Some(Video::from_id("aaaaaaaaaaa".into())),
            ..State::default()
        };
        let status = Status {
            speed: 1.25,
            duration: 100.0,
            ..Status::default()
        };
        let pointer = pos2(240.0, 120.0);
        let button = |pressed| {
            if keyboard {
                egui::Event::Key {
                    key: egui::Key::Space,
                    physical_key: None,
                    repeat: false,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }
            } else {
                egui::Event::PointerButton {
                    pos: pointer,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }
            }
        };
        let mut actions = Vec::new();
        for (time, events) in [
            (0.0, vec![]),
            (0.1, vec![egui::Event::PointerMoved(pointer), button(true)]),
            (0.6, vec![]),
            (0.7, vec![button(false)]),
        ] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0))),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                if keyboard && ui.input(|i| i.key_pressed(egui::Key::Space)) {
                    space_pressed(ui.ctx(), &state, Some(&status), &mut actions);
                }
                player(
                    ui,
                    ui.max_rect(),
                    &mut state,
                    Some(&status),
                    None,
                    Mode::Page,
                    &mut actions,
                );
                release_speed_hold(ui.ctx(), &state, &mut actions);
            });
            output.textures_delta.clear();
        }
        assert_eq!(
            actions,
            [
                Action::SetTemporarySpeed(2.0),
                Action::SetTemporarySpeed(1.25)
            ]
        );
    }

    #[test]
    fn single_and_double_clicks_have_distinct_playback_effects() {
        for double in [false, true] {
            let ctx = egui::Context::default();
            youtfast_appearance::theme::install_fonts(&ctx);
            let mut state = State {
                view: youtfast_core::model::View::Watch,
                watching: Some(Video::from_id("aaaaaaaaaaa".into())),
                ..State::default()
            };
            let status = Status {
                speed: 1.0,
                ..Status::default()
            };
            let pointer = pos2(240.0, 120.0);
            let button = |pressed| egui::Event::PointerButton {
                pos: pointer,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let mut actions = Vec::new();
            let mut frames = vec![
                (0.0, vec![]),
                (0.1, vec![egui::Event::PointerMoved(pointer), button(true)]),
                (0.12, vec![button(false)]),
            ];
            if double {
                frames.extend([(0.2, vec![button(true)]), (0.22, vec![button(false)])]);
            }
            frames.push((0.6, vec![]));
            for (time, events) in frames {
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0))),
                        time: Some(time),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        player(
                            ui,
                            ui.max_rect(),
                            &mut state,
                            Some(&status),
                            None,
                            Mode::Page,
                            &mut actions,
                        );
                        release_speed_hold(ui.ctx(), &state, &mut actions);
                    },
                );
                output.textures_delta.clear();
            }
            assert_eq!(
                actions,
                if double {
                    vec![Action::ToggleFullscreen]
                } else {
                    vec![Action::TogglePause]
                }
            );
        }
    }

    #[test]
    fn clicking_speed_badge_while_another_menu_is_open_switches_to_speed_menu() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            view: youtfast_core::model::View::Watch,
            watching: Some(Video::from_id("aaaaaaaaaaa".into())),
            player_menu: PlayerMenu::Main,
            ..State::default()
        };
        let status = Status {
            speed: 1.5,
            duration: 120.0,
            ..Status::default()
        };
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(960.0, 540.0));
        let mut actions = Vec::new();
        let mut draw = |state: &mut State, events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    player(
                        ui,
                        ui.max_rect(),
                        state,
                        Some(&status),
                        None,
                        Mode::Page,
                        &mut actions,
                    );
                },
            );
            output.textures_delta.clear();
            output
        };
        let output = draw(&mut state, vec![]);
        let badge = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "1.5×" => {
                    Some(Rect::from_min_size(text.pos, text.galley.size()).center())
                }
                _ => None,
            })
            .expect("speed badge rendered");
        for pressed in [true, false] {
            draw(
                &mut state,
                vec![
                    egui::Event::PointerMoved(badge),
                    egui::Event::PointerButton {
                        pos: badge,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(state.player_menu, PlayerMenu::Speed);
        let outside = pos2(40.0, 40.0);
        for pressed in [true, false] {
            draw(
                &mut state,
                vec![
                    egui::Event::PointerMoved(outside),
                    egui::Event::PointerButton {
                        pos: outside,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        assert_eq!(state.player_menu, PlayerMenu::Closed);
    }

    #[test]
    fn keyboard_focus_reveals_playing_video_controls() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            view: youtfast_core::model::View::Watch,
            watching: Some(Video::from_id("aaaaaaaaaaa".into())),
            ..State::default()
        };
        let status = Status {
            paused: false,
            speed: 1.0,
            ..Status::default()
        };
        for event in [
            None,
            Some(egui::Event::Key {
                key: egui::Key::Tab,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }),
            None,
        ] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0))),
                    events: event.into_iter().collect(),
                    ..Default::default()
                },
                |ui| {
                    player(
                        ui,
                        ui.max_rect(),
                        &mut state,
                        Some(&status),
                        None,
                        Mode::Page,
                        &mut Vec::new(),
                    )
                },
            );
            output.textures_delta.clear();
        }
        let video = ctx
            .data(|data| data.get_temp::<egui::Id>(egui::Id::new("video-keyboard-focus")))
            .unwrap();
        assert_eq!(ctx.memory(|memory| memory.focused()), Some(video));
        assert!(
            ctx.data(|data| data.get_temp::<Vec<egui::Id>>(egui::Id::new("player-control-focus")))
                .is_some_and(|controls| !controls.is_empty())
        );
    }

    #[test]
    fn leaving_the_watch_page_releases_a_speed_hold_even_with_mouse_down() {
        let ctx = egui::Context::default();
        let mut state = State {
            view: youtfast_core::model::View::Home,
            watching: Some(Video::from_id("aaaaaaaaaaa".into())),
            ..State::default()
        };
        ctx.data_mut(|data| {
            data.insert_temp(
                hold_id(),
                SpeedHold {
                    keyboard: false,
                    video: "aaaaaaaaaaa".into(),
                    started: 0.0,
                    original: 0.75,
                    active: true,
                },
            )
        });
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                events: vec![egui::Event::PointerButton {
                    pos: pos2(100.0, 100.0),
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                }],
                ..Default::default()
            },
            |ui| release_speed_hold(ui.ctx(), &state, &mut actions),
        );
        output.textures_delta.clear();
        assert_eq!(actions, [Action::SetTemporarySpeed(0.75)]);
        state.view = youtfast_core::model::View::Watch;
        release_speed_hold(&ctx, &state, &mut actions);
        assert_eq!(actions.len(), 1);
    }

    #[test]
    fn inline_player_shows_return_to_app_placeholder_while_pip_is_open() {
        let ctx = egui::Context::default();
        youtfast_appearance::theme::install_fonts(&ctx);
        let mut state = State {
            view: youtfast_core::model::View::Watch,
            watching: Some(Video::from_id("aaaaaaaaaaa".into())),
            pip_open: true,
            ..State::default()
        };
        let mut actions = Vec::new();
        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(640.0, 360.0));
        let mut draw = |events: Vec<egui::Event>| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| {
                    player(
                        ui,
                        screen,
                        &mut state,
                        Some(&Status::default()),
                        None,
                        Mode::Page,
                        &mut actions,
                    );
                },
            );
            output.textures_delta.clear();
        };
        draw(vec![]);
        let button_pos = screen.center() + vec2(0.0, 12.0);
        draw(vec![
            egui::Event::PointerMoved(button_pos),
            egui::Event::PointerButton {
                pos: button_pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            },
            egui::Event::PointerButton {
                pos: button_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ]);
        assert_eq!(actions, vec![Action::ReturnFromPip]);
    }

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
}
