//! Command palette (`Ctrl+K` / `Cmd+K`): a fuzzy-filtered modal over views,
//! player and page actions, Settings groups, recent searches, and recent
//! watch history entries. All data is local and in-memory; opening or
//! filtering never makes network requests.

mod commands;
mod draw;
mod focus;
mod navigation;
mod search;
#[cfg(test)]
mod tests;

use youtfast_app::{AccountState, Action, RECENT_SEARCHES_LIMIT, State};
use youtfast_appearance::icons::Icon;
use youtfast_core::model::View;
use youtfast_mpv::Status;

use commands::{candidate_items, switch_targets};
pub(super) use draw::show;
pub(super) use focus::restore_focus;
pub use focus::toggle;
pub(super) use navigation::take_keys;
#[cfg(test)]
use search::score_item;
use search::{LoweredPaletteItem, score_lowered};

/// Maximum number of recent history entries included in the command palette.
pub const RECENT_HISTORY_LIMIT: usize = 25;

// Rank the entire library, but bound drawing and cloning even after large imports.
const DISPLAY_LIMIT: usize = 200;

/// Widget ID for the command palette's search text field.
pub fn input_id() -> egui::Id {
    egui::Id::unique("command-palette-input")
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
    egui::Id::unique("command-palette-cache")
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
