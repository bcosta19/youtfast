//! Command palette (`Ctrl+K` / `Cmd+K`): a fuzzy-filtered modal over views,
//! player and page actions, Settings groups, recent searches, and recent
//! watch history entries. All data is local and in-memory; opening or
//! filtering never makes network requests.

use egui::text::LayoutJob;
use egui::{CornerRadius, CursorIcon, Key, Rect, Sense, Stroke, Ui, pos2, vec2};

use super::{SidebarButton, sidebar_buttons, widgets};
use youtfast_app::{AccountState, Action, PlayerMenu, RECENT_SEARCHES_LIMIT, State};
use youtfast_appearance::icons::Icon;
use youtfast_appearance::theme;
use youtfast_core::model::{SettingsGroup, View};
use youtfast_i18n::gettext as tr;
use youtfast_mpv::Status;

/// Maximum number of recent history entries included in the command palette.
pub const RECENT_HISTORY_LIMIT: usize = 25;

// Rank the entire library, but bound drawing and cloning even after large imports.
const DISPLAY_LIMIT: usize = 200;
const ROW_HEIGHT: f32 = 38.0;

/// Widget ID for the command palette's search text field.
pub fn input_id() -> egui::Id {
    egui::Id::new("command-palette-input")
}

fn clear_queue_id() -> egui::Id {
    egui::Id::new("palette-clear-queue")
}

fn moved_id() -> egui::Id {
    egui::Id::new("command-palette-cursor-moved")
}

fn was_open_id() -> egui::Id {
    egui::Id::new("command-palette-was-open")
}

fn focus_pending_id() -> egui::Id {
    egui::Id::new("command-palette-focus-pending")
}

fn previous_focus_id() -> egui::Id {
    egui::Id::new("command-palette-previous-focus")
}

fn mark_cursor_moved(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(moved_id(), true));
}

fn take_cursor_moved(ctx: &egui::Context) -> bool {
    ctx.data_mut(|data| {
        let moved = data.get_temp::<bool>(moved_id()).unwrap_or(false);
        data.insert_temp(moved_id(), false);
        moved
    })
}

/// Opens the command palette, closing other overlays and focusing the search input.
pub fn open(ctx: &egui::Context, state: &mut State) {
    state.palette_open = true;
    state.palette_query.clear();
    state.palette_cursor = 0;
    state.keys_open = false;
    state.notifications_popup_open = false;
    state.downloads_popup_open = false;
    state.player_menu = PlayerMenu::Closed;
    egui::Popup::close_all(ctx);
    let previous_focus = ctx.memory(|memory| memory.focused());
    ctx.data_mut(|data| {
        data.remove::<bool>(clear_queue_id());
        data.insert_temp(was_open_id(), true);
        data.insert_temp(focus_pending_id(), true);
        data.insert_temp(previous_focus_id(), previous_focus);
    });
    mark_cursor_moved(ctx);
    ctx.memory_mut(|memory| memory.request_focus(input_id()));
}

fn close(ctx: &egui::Context, state: &mut State) -> Option<egui::Id> {
    state.palette_open = false;
    state.palette_query.clear();
    state.palette_cursor = 0;
    let previous_focus = ctx.data_mut(|data| {
        data.insert_temp(was_open_id(), false);
        data.insert_temp(focus_pending_id(), false);
        data.remove_temp::<Option<egui::Id>>(previous_focus_id())
            .flatten()
    });
    ctx.memory_mut(|memory| {
        if memory.has_focus(input_id()) {
            memory.surrender_focus(input_id());
        }
    });
    previous_focus
}

fn cancel(ctx: &egui::Context, state: &mut State) {
    if let Some(id) = close(ctx, state) {
        ctx.data_mut(|data| data.insert_temp(previous_focus_id(), Some(id)));
    }
}

pub(super) fn restore_focus(ctx: &egui::Context, state: &State) {
    if state.palette_open {
        return;
    }
    // egui still blocks the background layer while drawing the dismissal frame.
    // Restore focus only after those widgets have been registered.
    if let Some(id) = ctx
        .data_mut(|data| {
            // Account changes may dismiss the palette without calling close().
            // Drop private rows and pending actions on either dismissal path.
            data.remove::<PaletteCacheHandle>(cache_id());
            data.remove::<bool>(clear_queue_id());
            data.remove_temp::<Option<egui::Id>>(previous_focus_id())
        })
        .flatten()
        && ctx
            .read_response(id)
            .is_some_and(|response| response.enabled())
    {
        ctx.memory_mut(|memory| memory.request_focus(id));
    }
}

/// Toggles the command palette open or closed.
pub fn toggle(ctx: &egui::Context, state: &mut State) {
    if state.palette_open {
        cancel(ctx, state);
    } else {
        open(ctx, state);
    }
}

/// One candidate entry in the command palette.
#[derive(Clone, Debug, PartialEq)]
pub struct PaletteItem {
    pub category: String,
    pub label: String,
    pub detail: Option<String>,
    pub keywords: Option<String>,
    pub shortcut: Option<String>,
    pub icon: Icon,
    pub actions: Vec<Action>,
    pub search_query: Option<String>,
}

impl PaletteItem {
    fn command(category: &str, label: &str, icon: Icon, action: Action) -> Self {
        Self {
            category: category.into(),
            label: label.into(),
            icon,
            actions: vec![action],
            detail: None,
            keywords: None,
            shortcut: None,
            search_query: None,
        }
    }
}

/// Builds the full unfiltered list of command palette items in logical order:
/// views, page/player actions, Settings groups, recent searches, and recent history.
pub fn candidate_items(state: &State, status: Option<&Status>) -> Vec<PaletteItem> {
    let locale = state.settings.language;
    let mut items = Vec::with_capacity(48);

    // 1. Views (the sidebar's buttons)
    let view_category = tr(locale, "View").into_owned();
    let mut has_downloads_view = false;
    for (index, button) in sidebar_buttons(state).enumerate() {
        let shortcut = (index < 9).then(|| (index + 1).to_string());
        if button == SidebarButton::Downloads {
            has_downloads_view = true;
        }
        let (icon, view, label, detail, keywords) = match button {
            SidebarButton::Home => (
                Icon::Home,
                View::Home,
                tr(locale, "Home").into_owned(),
                None,
                None,
            ),
            SidebarButton::Subscriptions => (
                Icon::Subscriptions,
                View::Subscriptions,
                tr(locale, "Subscriptions").into_owned(),
                None,
                None,
            ),
            SidebarButton::History => (
                Icon::History,
                View::History,
                tr(locale, "History").into_owned(),
                None,
                None,
            ),
            SidebarButton::WatchLater => (
                Icon::Clock,
                View::WatchLater,
                tr(locale, "Watch later").into_owned(),
                None,
                None,
            ),
            SidebarButton::Downloads => (
                Icon::Download,
                View::Downloads,
                tr(locale, "Downloads").into_owned(),
                None,
                None,
            ),
            SidebarButton::Liked => (
                Icon::ThumbsUp,
                View::Liked,
                tr(locale, "Liked videos").into_owned(),
                None,
                None,
            ),
            SidebarButton::Playlists => (
                Icon::Playlists,
                View::Playlists,
                tr(locale, "Playlists").into_owned(),
                None,
                None,
            ),
            SidebarButton::Notifications => (
                Icon::Bell,
                View::Notifications,
                tr(locale, "Notifications").into_owned(),
                None,
                None,
            ),
            SidebarButton::Account => {
                let detail = state.active_account().map_or_else(
                    || match &state.account {
                        AccountState::SigningIn => Some(tr(locale, "Signing in").into_owned()),
                        _ => Some(tr(locale, "Sign in").into_owned()),
                    },
                    |account| Some(account.name.clone()),
                );
                (
                    Icon::User,
                    View::Account,
                    tr(locale, "Account").into_owned(),
                    detail,
                    Some(tr(locale, "Sign in").into_owned()),
                )
            }
            SidebarButton::Settings => (
                Icon::Settings,
                View::Settings,
                tr(locale, "Settings").into_owned(),
                None,
                None,
            ),
            SidebarButton::Unknown => continue,
        };
        items.push(PaletteItem {
            category: view_category.clone(),
            label,
            detail,
            keywords,
            shortcut,
            icon,
            actions: vec![Action::Navigate(view)],
            search_query: None,
        });
    }
    if !has_downloads_view
        && (state.settings.downloads.enabled || !state.downloads.items.is_empty())
    {
        items.push(PaletteItem {
            category: view_category.clone(),
            label: tr(locale, "Downloads").into_owned(),
            detail: None,
            keywords: None,
            shortcut: None,
            icon: Icon::Download,
            actions: vec![Action::VisitDownloads],
            search_query: None,
        });
    }

    // 2. Page and player actions
    let action_category = tr(locale, "Action").into_owned();
    items.push(PaletteItem {
        category: action_category.clone(),
        label: tr(locale, "Refresh page").into_owned(),
        detail: None,
        keywords: None,
        shortcut: Some(tr(locale, "Ctrl/Cmd+R").into_owned()),
        icon: Icon::Refresh,
        actions: vec![Action::Refresh],
        search_query: None,
    });
    items.push(PaletteItem {
        category: action_category.clone(),
        label: tr(locale, "Toggle sidebar").into_owned(),
        detail: None,
        keywords: Some(tr(locale, "Sidebar").into_owned()),
        shortcut: Some("b".into()),
        icon: Icon::PanelLeft,
        actions: vec![Action::ToggleSidebar],
        search_query: None,
    });
    let mut help = PaletteItem::command(
        &action_category,
        &tr(locale, "Keyboard shortcuts"),
        Icon::Info,
        Action::ShowShortcuts,
    );
    help.shortcut = Some("? / F1".into());
    items.push(help);
    items.push(PaletteItem::command(
        &action_category,
        &tr(locale, "Cast to TV"),
        Icon::Cast,
        Action::Cast(youtfast_cast::Action::Open),
    ));
    if !state.queue.is_empty() {
        items.push(PaletteItem::command(
            &action_category,
            &tr(locale, "Clear queue"),
            Icon::Trash,
            Action::ClearQueue,
        ));
    }
    if state.supports_selection_view() {
        items.push(PaletteItem::command(
            &action_category,
            &tr(locale, "Select"),
            Icon::Check,
            Action::ToggleSelectionMode,
        ));
    }
    if state.can_go_back {
        items.push(PaletteItem {
            category: action_category.clone(),
            label: tr(locale, "Back").into_owned(),
            detail: None,
            keywords: None,
            shortcut: Some(if cfg!(target_os = "macos") {
                "Cmd+[".into()
            } else {
                tr(locale, "Alt+←").into_owned()
            }),
            icon: Icon::Back,
            actions: vec![Action::Back],
            search_query: None,
        });
    }
    if state.can_go_forward {
        items.push(PaletteItem {
            category: action_category.clone(),
            label: tr(locale, "Forward").into_owned(),
            detail: None,
            keywords: None,
            shortcut: Some(if cfg!(target_os = "macos") {
                "Cmd+]".into()
            } else {
                tr(locale, "Alt+→").into_owned()
            }),
            icon: Icon::Forward,
            actions: vec![Action::Forward],
            search_query: None,
        });
    }
    if state.watching.is_some() || state.video_tabs.videos().next().is_some() {
        items.push(PaletteItem {
            category: action_category.clone(),
            label: tr(locale, "New video tab").into_owned(),
            detail: None,
            keywords: Some(tr(locale, "New tab").into_owned()),
            shortcut: Some("Ctrl/Cmd+T".into()),
            icon: Icon::Plus,
            actions: vec![Action::NewVideoTab],
            search_query: None,
        });
    }
    if state.settings.device_sync.enabled {
        items.push(PaletteItem {
            category: action_category,
            label: tr(locale, "Sync devices now").into_owned(),
            detail: None,
            keywords: Some(tr(locale, "Device sync").into_owned()),
            shortcut: None,
            icon: Icon::Refresh,
            actions: vec![Action::SyncDevicesNow],
            search_query: None,
        });
    }

    if let Some(video) = &state.watching {
        let player_category = tr(locale, "Player").into_owned();
        let mut pip = PaletteItem::command(
            &player_category,
            &tr(locale, "Picture-in-picture"),
            Icon::MiniPlayer,
            Action::TogglePip,
        );
        pip.shortcut = Some("p".into());
        pip.keywords = Some("PiP".into());
        items.push(pip);
        items.push(PaletteItem::command(
            &player_category,
            &tr(locale, "Copy video URL"),
            Icon::Copy,
            Action::CopyLink(video.url()),
        ));
        if status.is_some() {
            items.push(PaletteItem::command(
                &player_category,
                &tr(locale, "Copy video URL at current time"),
                Icon::Clock,
                Action::CopyLinkAtCurrentTime,
            ));
        }
        items.push(PaletteItem::command(
            &player_category,
            &tr(locale, "Open in browser"),
            Icon::ExternalLink,
            Action::OpenUrl(video.url()),
        ));
        let paused = status.is_none_or(|s| s.paused);
        items.push(PaletteItem {
            category: player_category.clone(),
            label: tr(locale, if paused { "Play" } else { "Pause" }).into_owned(),
            detail: None,
            keywords: Some(format!(
                "{} {}",
                tr(locale, if paused { "Pause" } else { "Play" }),
                tr(locale, "Play or pause")
            )),
            shortcut: Some(tr(locale, "Space / k").into_owned()),
            icon: if paused { Icon::Play } else { Icon::Pause },
            actions: vec![Action::TogglePause],
            search_query: None,
        });
        let muted = status.is_some_and(|s| s.muted);
        items.push(PaletteItem {
            category: player_category.clone(),
            label: tr(locale, if muted { "Unmute" } else { "Mute" }).into_owned(),
            detail: None,
            keywords: Some(tr(locale, if muted { "Mute" } else { "Unmute" }).into_owned()),
            shortcut: Some("m".into()),
            icon: if muted {
                Icon::VolumeMuted
            } else {
                Icon::Volume
            },
            actions: vec![Action::ToggleMute],
            search_query: None,
        });
        items.push(PaletteItem {
            category: player_category.clone(),
            label: tr(locale, "Theater mode").into_owned(),
            detail: None,
            keywords: None,
            shortcut: Some("t".into()),
            icon: Icon::Theater,
            actions: vec![Action::ToggleTheater],
            search_query: None,
        });
        if state.view == View::Watch {
            items.push(PaletteItem {
                category: player_category.clone(),
                label: tr(
                    locale,
                    if state.fullscreen {
                        "Exit full screen"
                    } else {
                        "Full screen"
                    },
                )
                .into_owned(),
                detail: None,
                keywords: Some(tr(locale, "Full screen").into_owned()),
                shortcut: Some("f".into()),
                icon: if state.fullscreen {
                    Icon::ExitFullscreen
                } else {
                    Icon::Fullscreen
                },
                actions: vec![Action::ToggleFullscreen],
                search_query: None,
            });
        }
        items.push(PaletteItem {
            category: player_category.clone(),
            label: tr(locale, "Mini player").into_owned(),
            detail: None,
            keywords: Some(tr(locale, "Miniplayer").into_owned()),
            shortcut: Some("i".into()),
            icon: Icon::MiniPlayer,
            actions: vec![Action::ToggleMiniPlayer],
            search_query: None,
        });
        items.push(PaletteItem {
            category: player_category.clone(),
            label: tr(locale, "Captions").into_owned(),
            detail: None,
            keywords: None,
            shortcut: Some("c".into()),
            icon: Icon::Captions,
            actions: vec![Action::ToggleCaptions],
            search_query: None,
        });
        if state.settings.downloads.enabled
            && let Some(video) = &state.watching
            && !video.live
        {
            items.push(PaletteItem {
                category: player_category.clone(),
                label: tr(locale, "Download this video").into_owned(),
                detail: None,
                keywords: Some(tr(locale, "Downloads").into_owned()),
                shortcut: None,
                icon: Icon::Download,
                actions: vec![Action::Download {
                    video: video.clone(),
                    quality: None,
                }],
                search_query: None,
            });
        }
        items.push(PaletteItem {
            category: player_category.clone(),
            label: tr(locale, "Audio only").into_owned(),
            detail: None,
            keywords: Some(tr(locale, "Audio-only mode").into_owned()),
            shortcut: Some("Shift+A".into()),
            icon: Icon::AudioOnly,
            actions: vec![Action::ToggleAudioOnly],
            search_query: None,
        });
        items.push(PaletteItem {
            category: player_category.clone(),
            label: tr(locale, "Transcript").into_owned(),
            detail: None,
            keywords: Some(
                tr(
                    locale,
                    if state.transcript_open {
                        "Hide transcript"
                    } else {
                        "Show transcript"
                    },
                )
                .into_owned(),
            ),
            shortcut: None,
            icon: Icon::Captions,
            actions: vec![Action::ToggleTranscript],
            search_query: None,
        });
        items.push(PaletteItem {
            category: player_category.clone(),
            label: tr(locale, "Loop").into_owned(),
            detail: None,
            keywords: Some(tr(locale, "Loop video").into_owned()),
            shortcut: None,
            icon: Icon::Refresh,
            actions: vec![Action::ToggleLoop],
            search_query: None,
        });
        items.push(PaletteItem {
            category: player_category.clone(),
            label: tr(locale, "Next video").into_owned(),
            detail: None,
            keywords: None,
            shortcut: Some("Shift+N".into()),
            icon: Icon::SkipForward,
            actions: vec![Action::PlayNext],
            search_query: None,
        });
        items.push(PaletteItem {
            category: player_category,
            label: tr(locale, "Previous video").into_owned(),
            detail: None,
            keywords: None,
            shortcut: Some("Shift+P".into()),
            icon: Icon::Back,
            actions: vec![Action::PlayPrevious],
            search_query: None,
        });
    }

    // 3. Settings groups
    let settings_category = tr(locale, "Settings").into_owned();
    for group in SettingsGroup::ALL {
        items.push(PaletteItem {
            category: settings_category.clone(),
            label: tr(locale, group.label()).into_owned(),
            detail: None,
            keywords: None,
            shortcut: None,
            icon: Icon::Settings,
            actions: vec![
                Action::Navigate(View::Settings),
                Action::SetSettingsGroup(group),
            ],
            search_query: None,
        });
    }

    // 4. Recent searches
    let search_category = tr(locale, "Recent searches").into_owned();
    for query in state.recent_searches.iter().take(RECENT_SEARCHES_LIMIT) {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            continue;
        }
        items.push(PaletteItem {
            category: search_category.clone(),
            label: trimmed.to_owned(),
            detail: None,
            keywords: None,
            shortcut: None,
            icon: Icon::Search,
            actions: vec![Action::Search(trimmed.to_owned())],
            search_query: Some(trimmed.to_owned()),
        });
    }

    // 5. Recent history entries
    let history_category = tr(locale, "History").into_owned();
    for watched in state.library.history().iter().take(RECENT_HISTORY_LIMIT) {
        let label = if watched.video.title.trim().is_empty() {
            watched.video.id.clone()
        } else {
            watched.video.title.clone()
        };
        let detail = watched
            .video
            .channel
            .as_ref()
            .map(|c| c.trim())
            .filter(|c| !c.is_empty())
            .map(str::to_owned);
        items.push(PaletteItem {
            category: history_category.clone(),
            label,
            detail,
            keywords: None,
            shortcut: None,
            icon: Icon::History,
            actions: vec![Action::Open(watched.video.clone())],
            search_query: None,
        });
    }

    let tabs = tr(locale, "Video tabs");
    for (index, video) in state.video_tabs.videos().enumerate() {
        let mut item = PaletteItem::command(
            &tabs,
            &video.title,
            Icon::Play,
            Action::SelectVideoTab(video.id.clone()),
        );
        if item.label.is_empty() {
            item.label.clone_from(&video.id);
        }
        item.shortcut = (index < 9).then(|| format!("Ctrl/Cmd+{}", index + 1));
        items.push(item);
    }
    let playlists = tr(locale, "Playlists");
    items.extend(state.library.playlists().map(|playlist| {
        PaletteItem::command(
            &playlists,
            &playlist.name,
            Icon::Playlists,
            Action::OpenPlaylist {
                id: playlist.id.clone(),
                name: playlist.name.clone(),
            },
        )
    }));

    let switch = tr(locale, "Switch account");
    for (id, name) in switch_targets(state) {
        let mut item = PaletteItem::command(&switch, &name, Icon::User, Action::SwitchAccount(id));
        item.detail = Some(switch.to_string());
        items.push(item);
    }

    let channels = tr(locale, "Subscriptions");
    let mut seen = std::collections::HashSet::new();
    for channel in subscribed_channels(state) {
        if seen.insert(&channel.id) {
            items.push(PaletteItem::command(
                &channels,
                &channel.name,
                Icon::Subscriptions,
                Action::OpenChannel(channel.clone()),
            ));
        }
    }
    items
}

fn switch_targets(state: &State) -> impl Iterator<Item = (u32, String)> + '_ {
    state
        .library
        .accounts
        .iter()
        .filter(|account| {
            state.account != AccountState::SigningIn
                && state.account != AccountState::SignedIn(account.id)
                && !state.removing_accounts.contains(&account.id)
        })
        .map(|account| (account.id, account.name.clone()))
}

fn subscribed_channels(state: &State) -> impl Iterator<Item = &youtfast_core::model::Channel> {
    state.library.subscriptions().iter().chain(
        state
            .account_subscriptions
            .items()
            .iter()
            .filter(|_| state.signed_in()),
    )
}

fn is_word_boundary(prev: char) -> bool {
    prev.is_whitespace() || matches!(prev, '-' | '_' | '/' | ':' | '·' | '→' | '(' | ')' | '.')
}

fn is_word_boundary_byte(prev: u8) -> bool {
    prev.is_ascii_whitespace() || matches!(prev, b'-' | b'_' | b'/' | b':' | b'(' | b')' | b'.')
}

fn fuzzy_score_bytes(n: &[u8], h: &[u8]) -> Option<i32> {
    if n.len() > h.len() {
        return None;
    }
    if h.starts_with(n) {
        let extra = (h.len() - n.len()).min(500) as i32;
        return Some(8_000 - extra);
    }
    let n_len = n.len();
    let mut first_substring_pos = None;
    for (start, window) in h.windows(n_len).enumerate() {
        if window == n {
            if start == 0 || is_word_boundary_byte(h[start - 1]) {
                return Some(6_000 - (start.min(500) as i32));
            }
            if first_substring_pos.is_none() {
                first_substring_pos = Some(start);
            }
        }
    }
    if let Some(pos) = first_substring_pos {
        return Some(4_000 - (pos.min(500) as i32));
    }
    let mut n_idx = 0usize;
    let mut first_match = 0usize;
    let mut prev_match = None;
    let mut bonus = 0i32;
    for (h_idx, &b) in h.iter().enumerate() {
        if b == n[n_idx] {
            if n_idx == 0 {
                first_match = h_idx;
            }
            if h_idx == 0 {
                bonus += 50;
            } else if is_word_boundary_byte(h[h_idx - 1]) {
                bonus += 35;
            }
            if prev_match == Some(h_idx.saturating_sub(1)) {
                bonus += 40;
            }
            prev_match = Some(h_idx);
            n_idx += 1;
            if n_idx == n_len {
                break;
            }
        }
    }
    if n_idx < n_len {
        return None;
    }
    let last_match = prev_match.unwrap_or(first_match);
    let span = (last_match - first_match + 1).saturating_sub(n_len) as i32;
    let raw = 1_500 + bonus - span * 4 - (first_match.min(300) as i32);
    Some(raw.clamp(100, 3_000))
}

/// Dependency-free, case-insensitive fuzzy scorer over lowered strings.
///
/// Ranking tiers:
/// - Exact full match: `10_000`
/// - Exact prefix match: `7_500..=8_000`
/// - Word-boundary contiguous prefix match: `5_500..=6_000`
/// - Contiguous substring match: `3_500..=4_000`
/// - Subsequence fuzzy match: `100..=3_000`
pub fn fuzzy_score_lowered(needle: &str, haystack: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack == needle {
        return Some(10_000);
    }
    if needle.is_ascii() && haystack.is_ascii() {
        return fuzzy_score_bytes(needle.as_bytes(), haystack.as_bytes());
    }
    let n_chars: Vec<char> = needle.chars().collect();
    let h_chars: Vec<char> = haystack.chars().collect();
    if n_chars.len() > h_chars.len() {
        return None;
    }

    if haystack.starts_with(needle) {
        let extra = (h_chars.len() - n_chars.len()).min(500) as i32;
        return Some(8_000 - extra);
    }

    // Check contiguous character slice match (word-boundary first, then any substring).
    let n_len = n_chars.len();
    let mut first_substring_pos = None;
    for start in 0..=(h_chars.len() - n_len) {
        if h_chars[start..start + n_len] == n_chars[..] {
            if start == 0 || is_word_boundary(h_chars[start - 1]) {
                return Some(6_000 - (start.min(500) as i32));
            }
            if first_substring_pos.is_none() {
                first_substring_pos = Some(start);
            }
        }
    }
    if let Some(pos) = first_substring_pos {
        return Some(4_000 - (pos.min(500) as i32));
    }

    // Subsequence fuzzy match.
    let mut n_idx = 0;
    let mut first_match = 0;
    let mut prev_match = None;
    let mut bonus = 0i32;

    for (h_idx, &ch) in h_chars.iter().enumerate() {
        if ch == n_chars[n_idx] {
            if n_idx == 0 {
                first_match = h_idx;
            }
            if h_idx == 0 {
                bonus += 50;
            } else if is_word_boundary(h_chars[h_idx - 1]) {
                bonus += 35;
            }
            if prev_match == Some(h_idx.saturating_sub(1)) {
                bonus += 40;
            }
            prev_match = Some(h_idx);
            n_idx += 1;
            if n_idx == n_len {
                break;
            }
        }
    }

    if n_idx < n_len {
        return None;
    }

    let last_match = prev_match.unwrap_or(first_match);
    let span = (last_match - first_match + 1).saturating_sub(n_len) as i32;
    let raw = 1_500 + bonus - span * 4 - (first_match.min(300) as i32);
    Some(raw.clamp(100, 3_000))
}

/// Scores a query against a [`PaletteItem`].
#[cfg(test)]
pub fn score_item(query: &str, item: &PaletteItem) -> Option<i32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }

    let lowered = LoweredPaletteItem::from_item(item);
    score_lowered(&q, &lowered)
}

struct LoweredPaletteItem {
    label: String,
    detail: String,
    keywords: String,
    combined: String,
}

impl LoweredPaletteItem {
    fn from_item(item: &PaletteItem) -> Self {
        let label = item.label.to_lowercase();
        let category = item.category.to_lowercase();
        let detail = item.detail.as_deref().unwrap_or_default().to_lowercase();
        let keywords = item.keywords.as_deref().unwrap_or_default().to_lowercase();
        let mut combined =
            String::with_capacity(category.len() + label.len() + detail.len() + keywords.len() + 3);
        combined.push_str(&category);
        combined.push(' ');
        combined.push_str(&label);
        if !detail.is_empty() {
            combined.push(' ');
            combined.push_str(&detail);
        }
        if !keywords.is_empty() {
            combined.push(' ');
            combined.push_str(&keywords);
        }
        Self {
            label,
            detail,
            keywords,
            combined,
        }
    }
}

fn score_lowered(q: &str, item: &LoweredPaletteItem) -> Option<i32> {
    // Primary label match gets a priority boost so direct label matches rank above category-only matches.
    let mut best = fuzzy_score_lowered(q, &item.label).map(|s| s + 300);

    if !item.detail.is_empty()
        && let Some(s) = fuzzy_score_lowered(q, &item.detail).map(|s| s + 100)
    {
        best = Some(best.map_or(s, |b| b.max(s)));
    }

    if !item.keywords.is_empty()
        && let Some(s) = fuzzy_score_lowered(q, &item.keywords).map(|s| s + 150)
    {
        best = Some(best.map_or(s, |b| b.max(s)));
    }

    if let Some(s) = fuzzy_score_lowered(q, &item.combined) {
        best = Some(best.map_or(s, |b| b.max(s)));
    }

    // Multi-word queries: if every token matches the combined item text, score the token sum/average.
    let mut token_iter = q.split_whitespace();
    if let Some(first) = token_iter.next()
        && let Some(second) = token_iter.next()
    {
        let mut sum = 0i32;
        let mut count = 0i32;
        let mut all_match = true;
        for token in [first, second].into_iter().chain(token_iter) {
            let token_best = fuzzy_score_lowered(token, &item.label)
                .map(|s| s + 200)
                .into_iter()
                .chain(fuzzy_score_lowered(token, &item.detail).map(|s| s + 100))
                .chain(fuzzy_score_lowered(token, &item.combined))
                .max();
            if let Some(s) = token_best {
                sum += s;
                count += 1;
            } else {
                all_match = false;
                break;
            }
        }
        if all_match {
            let avg = sum / count;
            best = Some(best.map_or(avg, |b| b.max(avg)));
        }
    }

    best
}

#[derive(Clone, PartialEq, Eq)]
struct CandidateKey {
    language: youtfast_i18n::Locale,
    sidebar: Vec<youtfast_storage::settings::SidebarEntry>,
    active_account: Option<(u32, String)>,
    signing_in: bool,
    can_go_back: bool,
    can_go_forward: bool,
    has_watching_or_tabs: bool,
    watching_id: Option<String>,
    downloads_enabled: bool,
    has_downloads: bool,
    device_sync_enabled: bool,
    paused: bool,
    muted: bool,
    in_watch: bool,
    has_player: bool,
    selection_supported: bool,
    has_queue: bool,
    fullscreen: bool,
    transcript_open: bool,
    recent_searches: Vec<String>,
    tabs: Vec<(String, String)>,
    accounts: Vec<(u32, String)>,
    playlists_stamp: u64,
    subscriptions: u64,
    history_stamp: u64,
    history_len: usize,
    history_first_id: Option<String>,
}

impl CandidateKey {
    fn of(state: &State, status: Option<&Status>) -> Self {
        let paused = status.is_none_or(|s| s.paused);
        let muted = status.is_some_and(|s| s.muted);
        let watching = state.watching.is_some();
        Self {
            language: state.settings.language,
            sidebar: state.settings.sidebar.clone(),
            active_account: state
                .active_account()
                .map(|account| (account.id, account.name.clone())),
            signing_in: matches!(&state.account, AccountState::SigningIn),
            can_go_back: state.can_go_back,
            can_go_forward: state.can_go_forward,
            has_watching_or_tabs: watching || state.video_tabs.videos().next().is_some(),
            watching_id: state.watching.as_ref().map(|video| video.id.clone()),
            downloads_enabled: state.settings.downloads.enabled,
            has_downloads: !state.downloads.items.is_empty(),
            device_sync_enabled: state.settings.device_sync.enabled,
            paused: watching && paused,
            muted: watching && muted,
            has_player: status.is_some(),
            selection_supported: state.supports_selection_view(),
            has_queue: !state.queue.is_empty(),
            in_watch: watching && state.view == View::Watch,
            fullscreen: watching && state.view == View::Watch && state.fullscreen,
            transcript_open: watching && state.transcript_open,
            recent_searches: state
                .recent_searches
                .iter()
                .take(RECENT_SEARCHES_LIMIT)
                .cloned()
                .collect(),
            tabs: state
                .video_tabs
                .videos()
                .map(|v| (v.id.clone(), v.title.clone()))
                .collect(),
            accounts: switch_targets(state).collect(),
            playlists_stamp: state.library.playlists_stamp(),
            subscriptions: {
                use std::hash::{Hash, Hasher};
                let mut hash = std::hash::DefaultHasher::new();
                state.library.subscriptions_stamp().hash(&mut hash);
                if state.signed_in() {
                    for channel in state.account_subscriptions.items() {
                        (&channel.id, &channel.name, &channel.avatar).hash(&mut hash);
                    }
                }
                hash.finish()
            },
            history_stamp: state.library.history_stamp(),
            history_len: state.library.history().len(),
            history_first_id: state
                .library
                .history()
                .first()
                .map(|watched| watched.video.id.clone()),
        }
    }
}

#[derive(Default)]
struct PaletteCache {
    candidate_key: Option<CandidateKey>,
    candidates: Vec<(PaletteItem, LoweredPaletteItem)>,
    matched_query: Option<String>,
    matched: std::sync::Arc<[PaletteItem]>,
}

#[derive(Clone, Default)]
struct PaletteCacheHandle(std::sync::Arc<std::sync::Mutex<PaletteCache>>);

fn cache_id() -> egui::Id {
    egui::Id::new("command-palette-cache")
}

fn matching_items_cached(
    ctx: &egui::Context,
    state: &State,
    status: Option<&Status>,
) -> std::sync::Arc<[PaletteItem]> {
    let key = CandidateKey::of(state, status);
    let query = state.palette_query.trim();
    let cache_arc = ctx.data_mut(|data| {
        std::sync::Arc::clone(
            &data
                .get_temp_mut_or_default::<PaletteCacheHandle>(cache_id())
                .0,
        )
    });
    let mut cache = cache_arc.lock().unwrap();
    if cache.candidate_key.as_ref() != Some(&key) {
        let raw = candidate_items(state, status);
        cache.candidates = raw
            .into_iter()
            .map(|item| {
                let lowered = LoweredPaletteItem::from_item(&item);
                (item, lowered)
            })
            .collect();
        cache.candidate_key = Some(key);
        cache.matched_query = None;
    }
    if cache.matched_query.as_deref() == Some(query) {
        return std::sync::Arc::clone(&cache.matched);
    }
    let matched: std::sync::Arc<[PaletteItem]> = if query.is_empty() {
        cache
            .candidates
            .iter()
            .take(DISPLAY_LIMIT)
            .map(|(item, _)| item.clone())
            .collect::<Vec<_>>()
            .into()
    } else {
        let q_lower = query.to_lowercase();
        let mut scored: Vec<(i32, usize)> = cache
            .candidates
            .iter()
            .enumerate()
            .filter_map(|(index, (_, lowered))| {
                score_lowered(&q_lower, lowered).map(|score| (score, index))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(DISPLAY_LIMIT)
            .map(|(_, index)| cache.candidates[index].0.clone())
            .collect::<Vec<_>>()
            .into()
    };
    cache.matched_query = Some(query.to_owned());
    cache.matched = std::sync::Arc::clone(&matched);
    matched
}

/// Returns the candidate items matching `state.palette_query`, ranked by fuzzy score
/// descending and preserving logical category/recency order on ties.
#[cfg(test)]
pub fn matching_items(state: &State, status: Option<&Status>) -> Vec<PaletteItem> {
    let candidates = candidate_items(state, status);
    let query = state.palette_query.trim();
    if query.is_empty() {
        return candidates;
    }
    let mut scored: Vec<(i32, usize, PaletteItem)> = candidates
        .into_iter()
        .enumerate()
        .filter_map(|(index, item)| score_item(query, &item).map(|score| (score, index, item)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, item)| item).collect()
}

fn execute_item(
    ctx: &egui::Context,
    state: &mut State,
    item: PaletteItem,
    actions: &mut Vec<Action>,
) {
    if let Some(query) = item.search_query {
        state.query = query;
    }
    actions.extend(item.actions);
    close(ctx, state);
}

#[derive(Default)]
pub(super) struct Keys {
    down: usize,
    up: usize,
    enter: bool,
    search: bool,
}

fn take_enter(input: &mut egui::InputState) -> bool {
    let mut activate = false;
    input.events.retain(|event| {
        if let egui::Event::Key {
            key: Key::Enter,
            pressed: true,
            repeat,
            modifiers,
            ..
        } = event
        {
            activate |= !*repeat && modifiers.matches_logically(egui::Modifiers::NONE);
            false
        } else {
            true
        }
    });
    activate
}

/// Reserve palette command keys before any background widgets are drawn. Apply
/// them to the results only after the editor has processed the rest of the input.
pub(super) fn take_keys(ctx: &egui::Context, state: &mut State) -> Keys {
    if !state.palette_open {
        return Keys::default();
    }
    let (escaped, tab, keys) = ctx.input_mut(|input| {
        let escaped = input.consume_key(egui::Modifiers::NONE, Key::Escape);
        let mut down = input.count_and_consume_key(egui::Modifiers::NONE, Key::ArrowDown);
        let mut up = input.count_and_consume_key(egui::Modifiers::NONE, Key::ArrowUp);
        let mut tab = false;
        // Shortcut matching treats Shift as optional. Tab and Shift+Tab are
        // distinct commands here, so inspect the modifiers on the event.
        input.events.retain(|event| {
            let egui::Event::Key {
                key: Key::Tab,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                return true;
            };
            tab = true;
            match *modifiers {
                egui::Modifiers::NONE => down += 1,
                egui::Modifiers::SHIFT => up += 1,
                _ => {}
            }
            false
        });
        let search = input.consume_key(egui::Modifiers::COMMAND, Key::Enter);
        let enter = take_enter(input);
        (
            escaped,
            tab,
            Keys {
                down,
                up,
                enter,
                search,
            },
        )
    });
    if tab || keys.down != 0 || keys.up != 0 {
        // Egui schedules focus traversal from raw input before widgets run.
        // Consuming the events alone does not cancel that pending traversal.
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    if escaped {
        cancel(ctx, state);
    }
    keys
}

/// Renders the command palette modal overlay when `state.palette_open` is `true`.
pub(super) fn show(
    ctx: &egui::Context,
    state: &mut State,
    status: Option<&Status>,
    keys: Keys,
    actions: &mut Vec<Action>,
) {
    if !state.palette_open {
        ctx.data_mut(|data| {
            data.insert_temp(was_open_id(), false);
            data.insert_temp(focus_pending_id(), false);
        });
        return;
    }
    let focus_input = ctx.data_mut(|data| {
        let was_open = data.get_temp::<bool>(was_open_id()).unwrap_or(false);
        let pending = data.get_temp::<bool>(focus_pending_id()).unwrap_or(false);
        data.insert_temp(was_open_id(), true);
        data.insert_temp(focus_pending_id(), false);
        !was_open || pending
    });

    let locale = state.settings.language;
    let palette = state.palette;
    let spec = state.applied_interface_style.spec();
    let raised = widgets::on_card(&palette);
    let id = egui::Id::new("command-palette");
    let width = (ctx.content_rect().width() - 48.0).clamp(260.0, 560.0);
    let max_list_height = (ctx.content_rect().height() - 180.0).clamp(140.0, 380.0);

    let mut chosen: Option<PaletteItem> = None;
    let response = egui::Modal::new(id)
        .frame(
            egui::Frame::popup(&ctx.style_of(ctx.theme()))
                .fill(palette.overlay)
                .stroke(Stroke::new(1.0, palette.outline))
                .corner_radius(CornerRadius::same(spec.modal_radius))
                .inner_margin(egui::Margin::same(14)),
        )
        .show(ctx, |ui| {
            ui.set_width(width);
            if ctx.data(|d| d.get_temp::<bool>(clear_queue_id()).unwrap_or(false)) {
                ui.label(tr(locale, "Clear queue?"));
                ui.horizontal(|ui| {
                    if ui.button(tr(locale, "Clear")).clicked() || keys.enter {
                        actions.push(Action::ClearQueue);
                        close(ctx, state);
                    } else if ui.button(tr(locale, "Cancel")).clicked() {
                        cancel(ctx, state);
                    }
                });
                return;
            }
            let field = widgets::search_field(
                ui,
                &raised,
                &mut state.palette_query,
                tr(locale, "Type a command or search…").as_ref(),
                locale,
                widgets::SearchField::new(input_id(), width).keep_focus_on_enter(),
            );
            if focus_input {
                field.request_focus();
            }
            if field.changed() {
                state.palette_cursor = 0;
                mark_cursor_moved(ui.ctx());
            }
            let items = matching_items_cached(ui.ctx(), state, status);
            if items.is_empty() {
                state.palette_cursor = 0;
                ui.add_space(16.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        egui::RichText::new(tr(locale, "No matching commands").as_ref())
                            .font(theme::regular(14.0))
                            .color(palette.secondary),
                    );
                    let query = state.palette_query.trim();
                    if !query.is_empty()
                        && (ui
                            .button(format!("{} (Ctrl/Cmd+Enter)", tr(locale, "Search YouTube")))
                            .clicked()
                            || keys.search)
                    {
                        chosen = Some(PaletteItem {
                            category: String::new(),
                            label: query.to_owned(),
                            detail: None,
                            keywords: None,
                            shortcut: None,
                            icon: Icon::Search,
                            actions: vec![Action::Search(query.to_owned())],
                            search_query: Some(query.to_owned()),
                        });
                    }
                });
                ui.add_space(12.0);
                return;
            }
            state.palette_cursor = state.palette_cursor.min(items.len() - 1);
            if keys.down != 0 || keys.up != 0 {
                state.palette_cursor = (state.palette_cursor + keys.down)
                    .min(items.len() - 1)
                    .saturating_sub(keys.up);
                mark_cursor_moved(ui.ctx());
            }
            if keys.enter {
                chosen = items.get(state.palette_cursor).cloned();
                return;
            }
            let cursor_moved = take_cursor_moved(ui.ctx());
            ui.add_space(8.0);
            let grouped = spec.grouped_palette && state.palette_query.trim().is_empty();
            egui::ScrollArea::vertical()
                .id_salt("command-palette-list")
                .max_height(max_list_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let row_width = ui.available_width().max(120.0);
                    let mut last_category: Option<&str> = None;
                    for (index, item) in items.iter().enumerate() {
                        if grouped && last_category != Some(item.category.as_str()) {
                            if last_category.is_some() {
                                ui.add_space(6.0);
                            }
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                ui.label(
                                    egui::RichText::new(item.category.to_uppercase())
                                        .font(theme::semibold(11.0))
                                        .color(palette.dim),
                                );
                            });
                            last_category = Some(item.category.as_str());
                        }
                        let selected = index == state.palette_cursor;
                        let response =
                            draw_row(ui, &palette, &raised, item, selected, !grouped, row_width);
                        if selected && cursor_moved {
                            response.scroll_to_me(None);
                        }
                        if response.clicked() {
                            state.palette_cursor = index;
                            chosen = Some(item.clone());
                        }
                    }
                });
        });

    if let Some(item) = chosen {
        if item.actions == [Action::ClearQueue] {
            ctx.data_mut(|d| d.insert_temp(clear_queue_id(), true));
            ctx.request_repaint();
        } else {
            execute_item(ctx, state, item, actions);
        }
    } else if state.palette_open && response.should_close() {
        cancel(ctx, state);
    }
}

fn draw_row(
    ui: &mut Ui,
    palette: &youtfast_appearance::theme::Palette,
    raised: &youtfast_appearance::theme::Palette,
    item: &PaletteItem,
    selected: bool,
    show_category: bool,
    width: f32,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(vec2(width, ROW_HEIGHT), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Button, true, selected, &item.label)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let spec = widgets::style_spec(ui);
    let radius = CornerRadius::same(spec.ctrl_radius);
    widgets::row_fill_radius(ui, palette, rect, &response, selected, radius);
    if selected {
        let bar = Rect::from_center_size(pos2(rect.left() + 4.0, rect.center().y), vec2(3.0, 18.0));
        ui.painter()
            .rect_filled(bar, CornerRadius::same(2), palette.accent);
    }

    let icon_color = if selected {
        palette.text
    } else {
        palette.secondary
    };
    let icon_rect =
        Rect::from_center_size(pos2(rect.left() + 20.0, rect.center().y), vec2(16.0, 16.0));
    item.icon.image(icon_color, 16.0).paint_at(ui, icon_rect);

    let mut right = rect.right() - 10.0;
    if let Some(shortcut) = &item.shortcut {
        let galley =
            ui.painter()
                .layout_no_wrap(shortcut.clone(), theme::medium(12.0), palette.secondary);
        let pill_w = (galley.size().x + 12.0).max(22.0);
        let pill_h = 22.0;
        let pill_rect = Rect::from_center_size(
            pos2(right - pill_w / 2.0, rect.center().y),
            vec2(pill_w, pill_h),
        );
        let key_radius = if spec.sharp_borders {
            CornerRadius::same(spec.ctrl_radius)
        } else if spec.hairline_dividers {
            CornerRadius::same(5)
        } else {
            CornerRadius::same(11)
        };
        ui.painter()
            .rect_filled(pill_rect, key_radius, raised.surface);
        if spec.sharp_borders || spec.hairline_dividers {
            let stroke_color = if spec.sharp_borders {
                palette.outline
            } else {
                widgets::hairline_color(palette)
            };
            ui.painter().rect_stroke(
                pill_rect,
                key_radius,
                Stroke::new(1.0, stroke_color),
                egui::StrokeKind::Inside,
            );
        }
        ui.painter().galley(
            pill_rect.center() - galley.size() / 2.0,
            galley,
            palette.secondary,
        );
        right = pill_rect.left() - 8.0;
    }

    if show_category {
        let cat_galley = ui.painter().layout_no_wrap(
            item.category.clone(),
            theme::medium(12.0),
            palette.secondary,
        );
        let cat_pos = pos2(
            right - cat_galley.size().x,
            rect.center().y - cat_galley.size().y / 2.0,
        );
        ui.painter().galley(cat_pos, cat_galley, palette.secondary);
        right = (cat_pos.x - 12.0).max(icon_rect.right() + 24.0);
    }

    let text_left = icon_rect.right() + 10.0;
    let max_text_width = (right - text_left).max(16.0);
    let label_font = if selected {
        theme::semibold(14.0)
    } else {
        theme::medium(14.0)
    };
    let mut label_job = LayoutJob::default();
    label_job.append(
        &item.label,
        0.0,
        egui::TextFormat::simple(label_font, palette.text),
    );
    label_job.wrap.max_width = max_text_width;
    label_job.wrap.max_rows = 1;
    label_job.wrap.overflow_character = Some('…');
    let label_galley = ui.painter().layout_job(label_job);
    let label_width = label_galley.size().x;
    ui.painter().galley(
        pos2(text_left, rect.center().y - label_galley.size().y / 2.0),
        label_galley,
        palette.text,
    );

    if let Some(detail) = &item.detail {
        let detail_left = text_left + label_width + 8.0;
        let detail_room = right - detail_left;
        if detail_room >= 28.0 {
            let mut detail_job = LayoutJob::default();
            detail_job.append(
                detail,
                0.0,
                egui::TextFormat::simple(theme::regular(13.0), palette.secondary),
            );
            detail_job.wrap.max_width = detail_room;
            detail_job.wrap.max_rows = 1;
            detail_job.wrap.overflow_character = Some('…');
            let detail_galley = ui.painter().layout_job(detail_job);
            ui.painter().galley(
                pos2(detail_left, rect.center().y - detail_galley.size().y / 2.0),
                detail_galley,
                palette.secondary,
            );
        }
    }

    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use youtfast_core::model::Video;
    use youtfast_i18n::Locale;

    fn run_frame(ctx: &egui::Context, state: &mut State, events: Vec<egui::Event>) -> Vec<Action> {
        let mut actions = Vec::new();
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                events,
                ..Default::default()
            },
            |ui| super::super::frame(ui, state, None, None, &mut actions),
        );
        output.textures_delta.clear();
        actions
    }

    fn key_press(key: Key, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }
    }

    #[test]
    fn cancelling_palette_restores_search_focus_and_typing() {
        for (dismiss, modifiers) in [
            (Key::Escape, egui::Modifiers::NONE),
            (Key::K, egui::Modifiers::COMMAND),
        ] {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            let mut state = State::default();
            let search = super::super::command_line_id();
            ctx.memory_mut(|memory| memory.request_focus(search));
            run_frame(&ctx, &mut state, vec![]);
            run_frame(
                &ctx,
                &mut state,
                vec![
                    key_press(Key::K, egui::Modifiers::COMMAND),
                    egui::Event::Key {
                        key: Key::K,
                        physical_key: None,
                        pressed: false,
                        repeat: false,
                        modifiers: egui::Modifiers::COMMAND,
                    },
                ],
            );
            assert!(state.palette_open);

            assert!(run_frame(&ctx, &mut state, vec![key_press(dismiss, modifiers)]).is_empty());
            assert!(!state.palette_open);
            assert!(ctx.memory(|memory| memory.has_focus(search)));
            run_frame(
                &ctx,
                &mut state,
                vec![egui::Event::Text("continued".into())],
            );
            assert_eq!(state.query, "continued");
        }
    }

    fn sample_state() -> State {
        let mut state = State {
            watching: Some(Video {
                title: "Rust Async Under the Hood".into(),
                channel: Some("Jon Gjengset".into()),
                ..Video::from_id("vid00000001".into())
            }),
            can_go_back: true,
            can_go_forward: true,
            ..State::default()
        };
        state.record_recent_search("egui layout");
        state.record_recent_search("libmpv shaders");
        state.library.record_watch(
            Video {
                title: "Why Branch Prediction Changed Everything".into(),
                channel: Some("Computerphile".into()),
                ..Video::from_id("hist0000001".into())
            },
            100,
        );
        state.library.record_watch(
            Video {
                title: "How Linux Memory Allocation Actually Works".into(),
                channel: Some("Fabio Akita".into()),
                ..Video::from_id("hist0000002".into())
            },
            200,
        );
        state
    }

    #[test]
    fn candidates_include_views_actions_settings_recent_searches_and_history() {
        let mut state = sample_state();
        let status = Status {
            paused: true,
            muted: false,
            ..Status::default()
        };
        let items = candidate_items(&state, Some(&status));

        // Signed-out views: Liked videos is gated on sign-in, while Playlists
        // stays available for device-only playlists.
        assert!(
            items
                .iter()
                .any(|i| i.actions == [Action::Navigate(View::Home)])
        );
        assert!(
            items
                .iter()
                .any(|i| i.actions == [Action::Navigate(View::Subscriptions)])
        );
        assert!(
            items
                .iter()
                .any(|i| i.actions == [Action::Navigate(View::Playlists)])
        );
        assert!(
            !items
                .iter()
                .any(|i| i.actions == [Action::Navigate(View::Liked)])
        );

        // Signed-in views include Liked videos and Playlists.
        state.account = AccountState::SignedIn(1);
        let signed_in_items = candidate_items(&state, Some(&status));
        assert!(
            signed_in_items
                .iter()
                .any(|i| i.actions == [Action::Navigate(View::Liked)])
        );
        assert!(
            signed_in_items
                .iter()
                .any(|i| i.actions == [Action::Navigate(View::Playlists)])
        );

        // Page and player actions.
        for expected in [
            Action::Refresh,
            Action::ToggleSidebar,
            Action::Back,
            Action::Forward,
            Action::NewVideoTab,
            Action::ShowShortcuts,
            Action::Cast(youtfast_cast::Action::Open),
            Action::TogglePip,
            Action::CopyLinkAtCurrentTime,
            Action::TogglePause,
            Action::ToggleMute,
            Action::ToggleTheater,
            Action::ToggleMiniPlayer,
            Action::ToggleCaptions,
            Action::ToggleAudioOnly,
            Action::ToggleTranscript,
            Action::ToggleLoop,
            Action::PlayNext,
            Action::PlayPrevious,
        ] {
            assert!(
                items.iter().any(|i| i.actions == [expected.clone()]),
                "missing action {expected:?}"
            );
        }

        // Settings groups.
        for group in SettingsGroup::ALL {
            assert!(
                items.iter().any(|i| {
                    i.actions
                        == [
                            Action::Navigate(View::Settings),
                            Action::SetSettingsGroup(group),
                        ]
                }),
                "missing settings group {group:?}"
            );
        }

        // Recent searches (most recent first).
        let searches: Vec<&str> = items
            .iter()
            .filter_map(|i| i.search_query.as_deref())
            .collect();
        assert_eq!(searches, ["libmpv shaders", "egui layout"]);

        // Recent history entries (most recent first).
        assert!(items.iter().any(|i| {
            i.label == "How Linux Memory Allocation Actually Works"
                && i.detail.as_deref() == Some("Fabio Akita")
                && matches!(i.actions.as_slice(), [Action::Open(v)] if v.id == "hist0000002")
        }));
    }

    #[test]
    fn fullscreen_command_is_only_available_on_watch() {
        let mut state = sample_state();
        for (view, fullscreen, expected) in [
            (View::Home, false, None),
            (View::Watch, false, Some("Full screen")),
            (View::Watch, true, Some("Exit full screen")),
        ] {
            state.view = view;
            state.fullscreen = fullscreen;
            let items = candidate_items(&state, None);
            assert_eq!(
                items
                    .iter()
                    .find(|item| item.actions == [Action::ToggleFullscreen])
                    .map(|item| item.label.as_str()),
                expected
            );
        }
    }

    #[test]
    fn dismissing_the_palette_drops_private_channels_and_pending_clear() {
        use youtfast_core::model::{Channel, Listing};
        let ctx = egui::Context::default();
        let mut state = State {
            account: AccountState::SignedIn(1),
            account_subscriptions: Listing::Ready(vec![Channel {
                id: "UCtest".into(),
                name: "Private".into(),
                avatar: None,
            }]),
            ..Default::default()
        };
        open(&ctx, &mut state);
        let has_channel = |state: &State| {
            matching_items_cached(&ctx, state, None)
                .iter()
                .any(|item| item.label == "Private")
        };
        assert!(has_channel(&state));
        ctx.data_mut(|d| d.insert_temp(clear_queue_id(), true));
        state.palette_open = false;
        state.account = AccountState::SignedOut;
        restore_focus(&ctx, &state);
        assert!(
            ctx.data(|d| d.get_temp::<PaletteCacheHandle>(cache_id()).is_none()
                && d.get_temp::<bool>(clear_queue_id()).is_none())
        );
        assert!(!has_channel(&state));
    }

    #[test]
    fn cached_commands_follow_library_and_tab_changes() {
        let ctx = egui::Context::default();
        let mut state = State::default();
        let _ = matching_items_cached(&ctx, &state, None);
        state.video_tabs.add(Video::from_id("abc".into()));
        let channel = youtfast_core::model::Channel {
            id: "UCtest".into(),
            name: "Channel".into(),
            avatar: None,
        };
        state.library.toggle_subscription(channel.clone());
        let id = state.library.create_playlist("Mix").unwrap();
        let items = matching_items_cached(&ctx, &state, None);
        for action in [
            Action::SelectVideoTab("abc".into()),
            Action::OpenChannel(channel),
            Action::OpenPlaylist {
                id,
                name: "Mix".into(),
            },
        ] {
            assert!(items.iter().any(|item| item.actions == [action.clone()]));
        }
    }

    #[test]
    fn fuzzy_matcher_ranks_prefix_above_word_boundary_above_subsequence() {
        let prefix = fuzzy_score_lowered("thea", "theater mode").unwrap();
        let word_boundary = fuzzy_score_lowered("mode", "theater mode").unwrap();
        let substring = fuzzy_score_lowered("eate", "theater mode").unwrap();
        let subsequence = fuzzy_score_lowered("thmd", "theater mode").unwrap();

        assert!(prefix > word_boundary, "{prefix} vs {word_boundary}");
        assert!(word_boundary > substring, "{word_boundary} vs {substring}");
        assert!(substring > subsequence, "{substring} vs {subsequence}");
        assert!(fuzzy_score_lowered("xyz", "theater mode").is_none());
    }

    #[test]
    fn matching_items_finds_history_by_channel_and_settings_by_group() {
        let mut state = sample_state();
        state.palette_query = "computerphile".into();
        let matched = matching_items(&state, None);
        assert!(!matched.is_empty());
        assert_eq!(matched[0].label, "Why Branch Prediction Changed Everything");

        state.palette_query = "theater".into();
        let matched = matching_items(&state, None);
        assert_eq!(matched[0].actions, [Action::ToggleTheater]);

        state.palette_query = "settings playback".into();
        let matched = matching_items(&state, None);
        assert_eq!(
            matched[0].actions,
            [
                Action::Navigate(View::Settings),
                Action::SetSettingsGroup(SettingsGroup::Playback),
            ]
        );
    }

    #[test]
    fn keyboard_arrows_enter_and_escape_navigate_and_execute_in_modal() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = sample_state();
        open(&ctx, &mut state);
        assert!(state.palette_open);
        assert_eq!(state.palette_cursor, 0);

        // Use the real frame so command keys are reserved before the editor runs.
        let run_frame = |state: &mut State, events| run_frame(&ctx, state, events);

        // Initial render focuses the input.
        assert!(run_frame(&mut state, Vec::new()).is_empty());
        assert!(ctx.memory(|m| m.has_focus(input_id())));

        // ArrowDown moves the cursor to row 1 (Subscriptions), ArrowUp back to row 0 (Home).
        assert!(
            run_frame(
                &mut state,
                vec![egui::Event::Key {
                    key: Key::ArrowDown,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                }],
            )
            .is_empty()
        );
        assert_eq!(state.palette_cursor, 1);

        // Filter to "libmpv shaders" and press Enter.
        state.palette_query = "libmpv shaders".into();
        state.palette_cursor = 0;
        let actions = run_frame(
            &mut state,
            vec![egui::Event::Key {
                key: Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!state.palette_open);
        assert_eq!(state.query, "libmpv shaders");
        assert_eq!(actions, [Action::Search("libmpv shaders".into())]);

        // Reopen and press Escape to close without actions.
        open(&ctx, &mut state);
        let actions = run_frame(
            &mut state,
            vec![egui::Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert!(!state.palette_open);
        assert!(actions.is_empty());
    }

    #[test]
    fn paste_and_enter_runs_the_command_for_the_pasted_query() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = sample_state();
        open(&ctx, &mut state);
        run_frame(&ctx, &mut state, vec![]);
        let actions = run_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::Paste("History".into()),
                key_press(Key::Enter, egui::Modifiers::NONE),
            ],
        );
        assert_eq!(actions, [Action::Navigate(View::History)]);
        assert!(!state.palette_open);
    }

    #[test]
    fn opening_with_text_and_enter_does_not_submit_the_background_search() {
        for (modifiers, expected_actions) in [
            (egui::Modifiers::NONE, vec![Action::Navigate(View::History)]),
            (egui::Modifiers::CTRL, vec![]),
        ] {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            let mut state = State {
                query: "previous search".into(),
                ..State::default()
            };
            let search = super::super::command_line_id();
            ctx.memory_mut(|memory| memory.request_focus(search));
            run_frame(&ctx, &mut state, vec![]);
            let actions = run_frame(
                &ctx,
                &mut state,
                vec![
                    key_press(Key::K, egui::Modifiers::COMMAND),
                    egui::Event::Text("History".into()),
                    key_press(Key::Enter, modifiers),
                ],
            );
            assert_eq!(actions, expected_actions);
            assert_eq!(state.palette_open, expected_actions.is_empty());
            assert!(!ctx.memory(|memory| memory.has_focus(search)));
            assert_eq!(state.query, "previous search");
        }
    }

    #[test]
    fn clearing_the_queue_needs_a_fresh_confirmation() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = sample_state();
        state.queue.push(Video::from_id("queued".into()));
        open(&ctx, &mut state);
        run_frame(&ctx, &mut state, vec![]);
        let enter = key_press(Key::Enter, egui::Modifiers::NONE);
        assert!(
            run_frame(
                &ctx,
                &mut state,
                vec![egui::Event::Text("Clear queue".into()), enter.clone()]
            )
            .is_empty()
        );
        let mut held = enter.clone();
        if let egui::Event::Key { repeat, .. } = &mut held {
            *repeat = true;
        }
        assert!(run_frame(&ctx, &mut state, vec![held]).is_empty());
        let release = egui::Event::Key {
            key: Key::Enter,
            pressed: false,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
            physical_key: None,
        };
        assert_eq!(
            run_frame(&ctx, &mut state, vec![release, enter]),
            [Action::ClearQueue]
        );
    }

    #[test]
    fn enter_with_no_matching_command_leaves_the_editor_focused() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = sample_state();
        open(&ctx, &mut state);
        run_frame(&ctx, &mut state, vec![]);
        let actions = run_frame(
            &ctx,
            &mut state,
            vec![
                egui::Event::Text("zzzz".into()),
                key_press(Key::Enter, egui::Modifiers::NONE),
            ],
        );
        assert!(actions.is_empty());
        assert!(state.palette_open);
        assert!(ctx.memory(|memory| memory.has_focus(input_id())));
        run_frame(&ctx, &mut state, vec![egui::Event::Text("z".into())]);
        assert_eq!(state.palette_query, "zzzzz");
        let actions = run_frame(
            &ctx,
            &mut state,
            vec![key_press(Key::Enter, egui::Modifiers::COMMAND)],
        );
        assert_eq!(actions, [Action::Search("zzzzz".into())]);
        assert!(!state.palette_open);
    }

    #[test]
    fn tab_and_shift_tab_move_the_highlight_without_stealing_editor_focus() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = sample_state();
        open(&ctx, &mut state);
        run_frame(&ctx, &mut state, vec![egui::Event::Text("e".into())]);
        assert!(matching_items(&state, None).len() > 2);

        for (modifiers, expected_cursor) in [
            (egui::Modifiers::NONE, 1),
            (egui::Modifiers::SHIFT, 0),
            (egui::Modifiers::CTRL | egui::Modifiers::SHIFT, 0),
        ] {
            let actions = run_frame(&ctx, &mut state, vec![key_press(Key::Tab, modifiers)]);
            assert!(actions.is_empty());
            assert_eq!(state.palette_cursor, expected_cursor);
            assert!(ctx.memory(|memory| memory.has_focus(input_id())));
        }

        run_frame(&ctx, &mut state, vec![egui::Event::Text("x".into())]);
        assert_eq!(state.palette_query, "ex");
    }

    #[test]
    fn command_palette_renders_localized_labels_and_empty_state_in_every_locale() {
        for &locale in Locale::ALL {
            let ctx = egui::Context::default();
            theme::install_fonts(&ctx);
            let mut state = sample_state();
            state.settings.language = locale;
            open(&ctx, &mut state);
            state.palette_query = "nonexistent_command_query_xyz".into();

            let mut texts = Vec::new();
            for _ in 0..2 {
                texts.clear();
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0))),
                        ..Default::default()
                    },
                    |ui| show(ui.ctx(), &mut state, None, Keys::default(), &mut Vec::new()),
                );
                for shape in &output.shapes {
                    if let egui::Shape::Text(text) = &shape.shape {
                        texts.push(text.galley.text().to_owned());
                    }
                }
                output.textures_delta.clear();
            }
            let expected_empty = tr(locale, "No matching commands");
            assert!(
                texts.iter().any(|t| t == expected_empty.as_ref()),
                "missing localized empty state {expected_empty:?} for {locale:?}; got {texts:?}"
            );
        }
    }

    #[test]
    fn recent_searches_deduplicate_case_insensitively_and_stay_bounded() {
        let mut state = State::default();
        for i in 0..(RECENT_SEARCHES_LIMIT + 5) {
            state.record_recent_search(&format!("query {i}"));
        }
        assert_eq!(state.recent_searches.len(), RECENT_SEARCHES_LIMIT);
        assert_eq!(
            state.recent_searches[0],
            format!("query {}", RECENT_SEARCHES_LIMIT + 4)
        );
        state.record_recent_search("  QUERY 10  ");
        assert_eq!(state.recent_searches.len(), RECENT_SEARCHES_LIMIT);
        assert_eq!(state.recent_searches[0], "QUERY 10");
        assert_eq!(
            state
                .recent_searches
                .iter()
                .filter(|q| q.eq_ignore_ascii_case("query 10"))
                .count(),
            1
        );
    }

    #[test]
    fn mouse_click_on_palette_row_executes_command_and_closes_modal() {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let mut state = sample_state();
        open(&ctx, &mut state);
        state.palette_query = "thea".into();

        let screen = Rect::from_min_size(pos2(0.0, 0.0), vec2(1280.0, 800.0));
        let mut row_pos = None;
        for _ in 0..2 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| show(ui.ctx(), &mut state, None, Keys::default(), &mut Vec::new()),
            );
            row_pos = output.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Theater mode" => {
                    Some(text.pos + text.galley.size() / 2.0)
                }
                _ => None,
            });
            output.textures_delta.clear();
        }
        let pos = row_pos.expect("Theater mode row rendered");
        let mut actions = Vec::new();
        for pressed in [true, false] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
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
                |ui| show(ui.ctx(), &mut state, None, Keys::default(), &mut actions),
            );
            output.textures_delta.clear();
        }
        assert!(!state.palette_open);
        assert_eq!(actions, [Action::ToggleTheater]);
    }

    #[test]
    fn sync_devices_now_appears_only_when_device_sync_is_enabled() {
        let off = State::default();
        assert!(
            !candidate_items(&off, None)
                .into_iter()
                .any(|item| item.actions == [Action::SyncDevicesNow])
        );

        let mut on = State::default();
        on.settings.device_sync.enabled = true;
        let sync_item = candidate_items(&on, None)
            .into_iter()
            .find(|item| item.actions == [Action::SyncDevicesNow])
            .expect("Sync devices now palette item missing when enabled");
        assert_eq!(sync_item.label, "Sync devices now");
    }
}
