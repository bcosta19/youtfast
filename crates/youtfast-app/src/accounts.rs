//! Accounts: adding, switching, renaming and removing them, and signing
//! in and out.

use super::*;

/// `name`, or `name 2`, `name 3`… when the library already has it.
fn unique_name(library: &Library, name: &str) -> String {
    let name = name.trim();
    let name = if name.is_empty() {
        "YouTube account"
    } else {
        name
    };
    if !library.account_name_taken(name) {
        return name.to_owned();
    }
    (2..)
        .map(|number| format!("{name} {number}"))
        .find(|candidate| !library.account_name_taken(candidate))
        .expect("some number is free")
}

impl State {
    /// Leaves any open cookies.txt dialog behind: its file is ignored.
    fn forget_cookies_pick(&mut self) {
        self.cookies_pick.number = self.cookies_pick.number.wrapping_add(1);
    }

    /// The number of a dialog opened now, for the name typed in the form.
    fn open_cookies_pick(&mut self) -> u64 {
        self.forget_cookies_pick();
        self.cookies_pick.name = self.account_name.trim().to_owned();
        self.cookies_pick.number
    }

    /// The free name for the account of `pick`'s file, when it is the dialog
    /// still waited for. It then no longer is.
    fn take_cookies_pick(&mut self, pick: u64) -> Option<String> {
        if self.cookies_pick.number != pick {
            return None;
        }
        self.forget_cookies_pick();
        Some(unique_name(&self.library, &self.cookies_pick.name))
    }

    /// Lists a stored account. Another one may have taken its name since.
    pub(super) fn account_added(&mut self, mut account: Account) {
        account.name = unique_name(&self.library, &account.name);
        self.library.accounts.push(account);
    }

    fn request_account_removal(&mut self, id: u32) -> Option<bool> {
        self.removing = None;
        if self.library.account(id).is_none() || !self.removing_accounts.insert(id) {
            return None;
        }
        if self
            .renaming
            .as_ref()
            .is_some_and(|(renaming, _)| *renaming == id)
        {
            self.renaming = None;
        }
        Some(self.library.active_account == Some(id) || self.switching_account == Some(id))
    }

    pub(super) fn account_removed(&mut self, id: u32) -> bool {
        if !self.removing_accounts.remove(&id) {
            return false;
        }
        self.library.accounts.retain(|account| account.id != id);
        true
    }

    pub(super) fn account_removal_failed(&mut self, id: u32, message: String) {
        if self.removing_accounts.remove(&id) {
            self.notice = Some(message);
        }
    }

    fn account_to_switch(&self, id: u32) -> Option<Account> {
        if self.removing_accounts.contains(&id)
            || (self.library.active_account == Some(id)
                && self.account == AccountState::SignedIn(id))
        {
            return None;
        }
        self.library.account(id).cloned()
    }

    fn forget_account_data(&mut self, ctx: &egui::Context) {
        egui::Popup::close_all(ctx);
        ctx.request_repaint();
        self.reset_cursor();
        self.selection.clear();
        self.account_subscriptions = Listing::Idle;
        self.subscriptions_more = None;
        self.subscriptions_more_state = Fetch::Idle;
        self.account_history = Listing::Idle;
        self.account_history_generation += 1;
        self.history_needs_refresh = false;
        self.history_requested_at = None;
        self.history_refresh_at = None;
        self.history_refresh_in_flight = false;
        self.history_filter = youtfast_logic::history::HistoryFilter::All;
        self.history_more = None;
        self.history_more_state = Fetch::Idle;
        self.account_watch_later = Listing::Idle;
        self.watch_later_more = None;
        self.watch_later_more_state = Fetch::Idle;
        self.liked = Listing::Idle;
        self.liked_query.clear();
        self.liked_more = None;
        self.liked_more_state = Fetch::Idle;
        self.playlists = Listing::Idle;
        self.playlists_query.clear();
        self.playlists_more = None;
        self.playlists_more_state = Fetch::Idle;
        self.feed = Listing::Idle;
        self.feed_more = None;
        self.feed_more_state = Fetch::Idle;
        self.feed_loaded_at = None;
        self.feed_shown = 40;
        self.shorts = Listing::Idle;
        self.for_you = Listing::Idle;
        self.for_you_more = None;
        self.for_you_more_state = Fetch::Idle;
        self.for_you_source = None;
        self.for_you_partial = false;
        self.page_playlists = Listing::Idle;
        self.channel_header = None;
        self.channel_about = Fetch::Idle;
        let local_playlist_open = matches!(
            &self.page,
            Some(Page::Playlist { id, .. }) if DevicePlaylist::is_local_id(id)
        );
        if !local_playlist_open {
            self.page_videos = Listing::Idle;
            self.page_more = None;
            self.page_more_state = Fetch::Idle;
            if matches!(self.page, Some(Page::Playlist { .. })) {
                self.page = None;
                if self.view == View::Playlist {
                    self.view = View::Home;
                }
            }
        }
        self.details = Fetch::Idle;
        self.comments = Fetch::Idle;
        self.comments_next = None;
        self.comments_more = Fetch::Idle;
        self.comments_visitor_data = None;
        self.comment_pages.clear();
        self.comment_image_refreshes.clear();
        self.replies.clear();
        self.comments_open.clear();
        self.rating = Fetch::Idle;
        self.rating_base = Rating::None;
        self.rating_pending.clear();
        self.save_pending.clear();
        self.save_targets = Fetch::Idle;
        self.up_next.clear();
        self.queue.clear();
        self.autoplay = None;
        self.alerts.clear();
        self.alerts_visit.clear();
        self.notifications_popup_open = false;
        self.downloads_popup_open = false;
        self.palette_open = false;
        self.palette_query.clear();
        self.palette_cursor = 0;
        self.alerts_checking = false;
        self.last_checked = None;
        self.channel_info.clear();
        self.channel_info_generation = self.channel_info_generation.wrapping_add(1);
        self.subscriptions_query.clear();
        self.subscriptions_sort = youtfast_core::model::SubscriptionSort::default();
    }
}

impl App {
    pub(super) fn begin_account_change(&mut self) {
        self.begin_account_transition(watch::PlaybackCookiesChange::AccountChanged);
    }

    fn begin_account_transition(&mut self, cookies_change: watch::PlaybackCookiesChange) {
        self.playback_report.cancel();
        self.playing_generation += 1;
        self.back.clear();
        self.forward.clear();
        self.state.extras = Fetch::Idle;
        self.state.transcript_open = false;
        self.state.results_channels = Listing::Idle;
        self.state.results_playlists = Listing::Idle;
        self.state.playing_playlist = None;
        self.state.playing_more = None;
        self.state.playing_more_state = Fetch::Idle;
        self.state.playing_waiting = None;
        self.active_streams = None;
        self.direct_fallback = None;
        self.evict_all_warm_slots();
        self.state.video_tabs.forget_closed();
        for snapshot in self.state.video_tabs.contexts_mut() {
            snapshot.clear_account_data();
        }
        self.set_playback_cookies(None, cookies_change);
        self.state.forget_account_data(self.backend.context());
        self.revoke_topic_search();
        self.for_you_refresh = loading::ForYouRefresh::default();
        self.generations.clear();
        self.generation += 1;
        self.details_generation = self.generation;
        self.details_cache = util::Recent::new(DETAILS_KEPT);
        self.ratings = util::Recent::new(RATINGS_KEPT);
        self.more_comments_token = None;
        self.shelf_asked = false;
        self.state.account = AccountState::SigningIn;
        self.state.switching_account = None;
    }

    pub(super) fn sign_out(&mut self) {
        self.state.forget_cookies_pick();
        self.begin_account_change();
        self.backend.send(Command::SignOut);
    }

    /// The account the add form describes, named as typed or, left
    /// blank, after `suggested` (made unique with a number). Its id is
    /// reserved on disk before opening a sign-in flow.
    fn new_account(&mut self, source: AccountSource, suggested: &str) -> Option<Account> {
        let typed = self.state.account_name.trim();
        let name = if typed.is_empty() {
            unique_name(&self.state.library, suggested)
        } else if self.state.library.account_name_taken(typed) {
            return None;
        } else {
            typed.to_owned()
        };
        self.reserve_account(name, source)
    }

    fn reserve_account(&mut self, name: String, source: AccountSource) -> Option<Account> {
        let Some(id) = self.state.library.reserve_account_id() else {
            self.state.notice = Some("No more account IDs are available.".to_owned());
            return None;
        };
        self.library_revision.set(self.library_revision.get() + 1);
        if self
            .backend
            .save_account_reservation(&self.state.library, &self.dirs)
            .is_err()
        {
            self.state.notice = Some("Could not reserve an account ID.".to_owned());
            return None;
        }
        Some(Account { id, name, source })
    }

    /// Asks for the cookies.txt the form's account signs in with. Nothing
    /// changes, and no id is reserved, until a file is chosen.
    pub(super) fn add_account_file(&mut self) {
        let typed = self.state.account_name.trim();
        if !typed.is_empty() && self.state.library.account_name_taken(typed) {
            return;
        }
        let picked = rfd::AsyncFileDialog::new()
            .set_title(youtfast_i18n::gettext(
                self.state.settings.language,
                "Choose the cookies.txt exported from YouTube",
            ))
            .add_filter("cookies.txt", &["txt"])
            .pick_file();
        let pick = self.state.open_cookies_pick();
        self.backend.send(Command::PickCookies {
            pick,
            picked: Box::pin(picked),
        });
    }

    /// Adds the form's account from the cookies.txt just picked, unless
    /// another dialog or account action came after that one opened.
    pub(super) fn add_account_cookies(&mut self, pick: u64, path: std::path::PathBuf) {
        let Some(name) = self.state.take_cookies_pick(pick) else {
            return;
        };
        if let Some(account) = self.reserve_account(name, AccountSource::File) {
            self.start_sign_in(account, SignInMethod::File(path));
        }
    }

    fn start_sign_in(&mut self, account: Account, method: SignInMethod) {
        self.state.forget_cookies_pick();
        self.begin_account_change();
        self.backend.send(Command::AddAccount { account, method });
    }

    /// Adds the form's account from the chosen browser and profile.
    pub(super) fn add_account_browser(&mut self) {
        let mut spec = self.state.browser.clone();
        let profile = self.state.account_profile.trim();
        if !profile.is_empty() {
            spec = format!("{spec}:{profile}");
        }
        let suggested = youtfast_core::model::browser_label(&self.state.browser);
        let Some(account) = self.new_account(AccountSource::Browser(spec), &suggested) else {
            return;
        };
        self.start_sign_in(account, SignInMethod::Browser);
    }

    /// Adds an account from a detected browser profile: one click, the
    /// name from the profile unless one was typed.
    pub(super) fn add_account_profile(&mut self, index: usize) {
        let Some(profile) = self.state.browser_profiles.get(index).cloned() else {
            return;
        };
        let source = AccountSource::Browser(profile.spec());
        let Some(account) = self.new_account(source, &profile.suggested_name()) else {
            return;
        };
        self.state.account_name.clear();
        self.start_sign_in(account, SignInMethod::Browser);
    }

    /// Signs in as another kept account.
    pub(super) fn switch_account(&mut self, id: u32) {
        if let Some(account) = self.state.account_to_switch(id) {
            self.state.forget_cookies_pick();
            self.begin_account_change();
            self.state.switching_account = Some(id);
            self.backend.send(Command::Switch(account));
        }
    }

    /// Renames an account, unless the new name is blank, and closes the
    /// rename field.
    pub(super) fn rename_account(&mut self, id: u32, name: &str) {
        let name = name.trim();
        if !name.is_empty()
            && let Some(account) = self.state.library.account_mut(id)
        {
            account.name = name.to_owned();
            self.save_library();
        }
        self.state.renaming = None;
    }

    /// Forgets an account and its session, signing out first when it is
    /// the active one.
    pub(super) fn remove_account(&mut self, id: u32) {
        let Some(sign_out) = self.state.request_account_removal(id) else {
            return;
        };
        if sign_out {
            self.sign_out();
            // A later switch can supersede SignedOut before the app sees it.
            self.state.library.active_account = None;
            self.save_library();
        }
        self.backend.send(Command::RemoveAccount(id));
    }

    /// Makes a signed-in account the source of the account pages and
    /// reloads them.
    pub(super) fn on_signed_in(&mut self, id: u32) {
        // The browser for playback follows once it is known. Startup
        // restoration confirms the account that was already active; every
        // other sign-in or switch invalidates any in-flight video's retry.
        let cookies_change = if self.state.account == AccountState::SigningIn
            && self.state.library.active_account == Some(id)
        {
            watch::PlaybackCookiesChange::SessionUpdate
        } else {
            watch::PlaybackCookiesChange::AccountChanged
        };
        self.begin_account_transition(cookies_change);
        self.state.account = AccountState::SignedIn(id);
        self.state.library.active_account = Some(id);
        self.save_library();
        self.state.source = Source::Account;
        self.state.history_filter = youtfast_logic::history::HistoryFilter::All;
        self.state.history_needs_refresh = false;
        // The account's subscriptions keep their channels out of the
        // RSS half of the feed, so they come first. Their own page asks for
        // them, also before the feed, when it loads below.
        if self.state.view != View::Subscriptions {
            self.request(Slot::Subscriptions, Request::Subscriptions);
        }
        self.state.feed = Listing::Idle;
        self.state.shorts = Listing::Idle;
        self.load(self.state.view, true);
        self.forget_account_marks();
        if let Some(video) = self.state.watching.clone() {
            self.refresh_details(video, false);
        }
    }

    /// Drops the account's lists and leaves its pages.
    pub(super) fn on_signed_out(&mut self) {
        self.finish_signed_out(None);
    }

    pub(super) fn on_session_unavailable(&mut self, id: u32, error: String) {
        self.finish_signed_out(Some(id));
        self.state.account = AccountState::Failed(error);
    }

    fn finish_signed_out(&mut self, retry_account: Option<u32>) {
        let account = if matches!(self.state.account, AccountState::Failed(_)) {
            self.state.account.clone()
        } else {
            AccountState::SignedOut
        };
        self.begin_account_change();
        self.state.account = account;
        // The account stays listed: its session is kept to switch
        // back.
        self.state.library.active_account = retry_account;
        self.save_library();
        if self.state.view == View::Liked {
            self.state.view = View::Home;
        }
        self.load(self.state.view, true);
        self.forget_account_marks();
        if let Some(video) = self.state.watching.clone() {
            self.refresh_details(video, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_account(id: u32) -> Account {
        Account {
            id,
            name: format!("Account {id}"),
            source: AccountSource::File,
        }
    }

    #[test]
    fn only_the_latest_cookies_dialog_signs_in_and_only_once() {
        let mut state = State::default();
        let first = state.open_cookies_pick();
        let second = state.open_cookies_pick();
        assert_eq!(state.take_cookies_pick(first), None, "a newer one is open");
        assert_eq!(
            state.take_cookies_pick(second).as_deref(),
            Some("YouTube account")
        );
        assert_eq!(state.take_cookies_pick(second), None, "already used");
        // Switching, signing out or another sign-in moves past an open dialog.
        let open = state.open_cookies_pick();
        state.forget_cookies_pick();
        assert_eq!(state.take_cookies_pick(open), None);
        // The name is the one typed when it opened, made free if taken since.
        state.account_name = " Account 1 ".to_owned();
        let named = state.open_cookies_pick();
        state.account_name = "Something else".to_owned();
        state.library.accounts = vec![test_account(1)];
        assert_eq!(
            state.take_cookies_pick(named).as_deref(),
            Some("Account 1 2")
        );
    }

    #[test]
    fn a_stored_account_is_listed_under_a_free_name() {
        let mut state = State::default();
        state.account_added(test_account(1));
        let mut late = test_account(2);
        late.name = "Account 1".to_owned();
        state.account_added(late);
        assert_eq!(state.library.accounts[1].name, "Account 1 2");
    }

    #[test]
    fn only_removal_of_the_active_account_requests_sign_out() {
        let mut state = State::default();
        state.library.accounts = vec![test_account(1), test_account(2)];
        state.library.active_account = Some(1);
        state.removing = Some(2);
        assert_eq!(state.request_account_removal(2), Some(false));
        assert!(state.removing.is_none());
        assert_eq!(state.library.active_account, Some(1));
        assert!(state.account_to_switch(2).is_none());
        assert_eq!(state.request_account_removal(2), None);
        assert_eq!(state.request_account_removal(1), Some(true));
        assert!(state.library.account(1).is_some());
        assert!(state.library.account(2).is_some());
    }

    #[test]
    fn account_removal_results_only_affect_the_pending_row_after_switching() {
        let mut state = State::default();
        state.library.accounts = vec![test_account(1), test_account(2)];
        state.library.active_account = Some(1);
        assert_eq!(state.request_account_removal(1), Some(true));
        state.library.active_account = None;
        state.account = AccountState::SignedOut;
        let message = "The system keyring is locked. Unlock it to stay signed in.".to_owned();
        state.account_removal_failed(1, message.clone());
        assert_eq!(state.notice, Some(message.clone()));
        assert_eq!(state.account, AccountState::SignedOut);
        assert!(state.library.account(1).is_some());
        assert_eq!(state.request_account_removal(1), Some(false));

        assert_eq!(state.account_to_switch(2), Some(test_account(2)));
        state.library.active_account = Some(2);
        state.account = AccountState::SignedIn(2);
        state.account_removal_failed(1, message);
        assert_eq!(state.library.active_account, Some(2));
        assert_eq!(state.account, AccountState::SignedIn(2));
        assert_eq!(state.request_account_removal(1), Some(false));
        assert!(!state.account_removed(2));
        assert!(state.account_removed(1));
        assert!(state.library.account(1).is_none());
        assert_eq!(state.library.account(2), Some(&test_account(2)));
        assert_eq!(state.library.active_account, Some(2));
    }

    #[test]
    fn a_restarted_removal_keeps_the_account_and_allows_another_attempt() {
        let mut state = State::default();
        state.library.accounts.push(test_account(1));
        assert_eq!(state.request_account_removal(1), Some(false));
        let fixture = crate::test_support::Fixture::new();
        let path = fixture.path("library.json");
        state.library.save(&path).unwrap();
        let mut restarted = State {
            library: Library::load(&path).unwrap(),
            ..Default::default()
        };
        assert!(restarted.removing_accounts.is_empty());
        assert_eq!(restarted.request_account_removal(1), Some(false));
        assert!(restarted.account_removed(1));
    }

    #[test]
    fn account_changes_forget_private_lists_without_touching_the_device() {
        let private = Video::from_id("private0001".into());
        let mut state = State {
            account_history: Listing::Ready(vec![HistoryRow {
                video: private.clone(),
                when: None,
                left: None,
            }]),
            account_watch_later: Listing::Ready(vec![private.clone()]),
            liked: Listing::Ready(vec![private.clone()]),
            for_you: Listing::Ready(vec![private.clone()]),
            for_you_source: Some(Source::Account),
            page: Some(Page::Playlist {
                id: "private-playlist".into(),
                name: "Private".into(),
            }),
            page_videos: Listing::Ready(vec![private.clone()]),
            queue: vec![private.clone()],
            up_next: vec![private.clone()],
            alerts: vec![private.clone()],
            alerts_visit: vec![private.clone()],
            notifications_popup_open: true,
            save_targets: Fetch::Ready(vec![SaveTarget {
                id: "private-playlist".into(),
                name: "Private".into(),
                saved: true,
            }]),
            channel_header: Some(youtfast_core::model::ChannelHeader {
                name: "private-channel".into(),
                ..Default::default()
            }),
            cursor: 99,
            cursor_active: true,
            view: View::Playlist,
            ..State::default()
        };
        state
            .library
            .record_watch(Video::from_id("device00001".into()), 1);
        let ctx = egui::Context::default();
        let menu = egui::Id::unique("private-playlist-menu");
        egui::Popup::open_id(&ctx, menu);
        assert!(egui::Popup::is_id_open(&ctx, menu));
        state.forget_account_data(&ctx);
        assert!(!egui::Popup::is_id_open(&ctx, menu));
        assert!(state.channel_header.is_none());
        assert_eq!(state.cursor, 0);
        assert!(!state.cursor_active);
        assert!(matches!(state.account_history, Listing::Idle));
        assert!(matches!(state.account_watch_later, Listing::Idle));
        assert!(matches!(state.liked, Listing::Idle));
        assert!(matches!(state.for_you, Listing::Idle));
        assert_eq!(state.for_you_source, None);
        assert!(state.page.is_none());
        assert!(matches!(state.page_videos, Listing::Idle));
        assert!(matches!(state.save_targets, Fetch::Idle));
        assert!(!state.notifications_popup_open && state.alerts_visit.is_empty());
        assert!(state.queue.is_empty() && state.up_next.is_empty() && state.alerts.is_empty());
        assert_eq!(state.view, View::Home);
        assert_eq!(state.library.history()[0].video.id, "device00001");
    }

    #[test]
    fn account_changes_keep_an_open_device_playlist() {
        let mut state = State {
            view: View::Playlist,
            page: Some(Page::Playlist {
                id: "local-1".into(),
                name: "Local".into(),
            }),
            page_videos: Listing::Ready(vec![Video::from_id("device00001".into())]),
            ..State::default()
        };
        let ctx = egui::Context::default();
        state.forget_account_data(&ctx);
        assert_eq!(state.view, View::Playlist);
        assert_eq!(
            state.page,
            Some(Page::Playlist {
                id: "local-1".into(),
                name: "Local".into(),
            })
        );
        assert_eq!(state.page_videos.items().len(), 1);
    }

    #[test]
    fn a_blank_name_becomes_a_free_one() {
        let mut library = Library::default();
        assert_eq!(unique_name(&library, "ana"), "ana");
        assert_eq!(unique_name(&library, "  "), "YouTube account");
        for name in ["ana", "ana 2"] {
            library.accounts.push(Account {
                id: library.accounts.len() as u32 + 1,
                name: name.to_owned(),
                source: AccountSource::File,
            });
        }
        assert_eq!(unique_name(&library, "ana"), "ana 3");
    }
}
