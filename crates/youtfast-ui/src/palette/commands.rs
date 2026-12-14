//! The command palette's candidates: views, page and player actions, Settings
//! groups, recent searches, history, video tabs, playlists, accounts and
//! subscribed channels.

use youtfast_app::{AccountState, Action, RECENT_SEARCHES_LIMIT, State};
use youtfast_appearance::icons::Icon;
use youtfast_core::model::{SettingsGroup, View};
use youtfast_i18n::gettext as tr;
use youtfast_mpv::Status;

use super::{PaletteItem, RECENT_HISTORY_LIMIT};
use crate::{SidebarButton, sidebar_buttons};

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

pub(super) fn switch_targets(state: &State) -> impl Iterator<Item = (u32, String)> + '_ {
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
