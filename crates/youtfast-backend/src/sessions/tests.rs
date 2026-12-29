use super::*;
use crate::{Command, test_support};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use youtfast_storage::library::Library;

#[test]
fn restore_distinguishes_rejected_sessions_from_network_failures() {
    use innertube::Error;
    assert_eq!(
        sign_in_failure(Error::HttpStatus(401, "unauthorized".into()), "expired"),
        RestoreFailure::Expired("expired".into())
    );
    assert!(matches!(
        sign_in_failure(Error::Http("offline".into()), "expired"),
        RestoreFailure::Unavailable(_)
    ));
    assert!(matches!(
        sign_in_failure(Error::HttpStatus(403, "rate limited".into()), "expired"),
        RestoreFailure::Unavailable(_)
    ));
}

/// Sessions that touch no keyring, browser or YouTube. YouTube accepts
/// every cookie but `stale` (rejected) and `offline` (unreachable).
#[derive(Clone)]
struct FakeSessions {
    kept: Result<Option<String>, String>,
    browser: Result<String, String>,
    save: Result<(), String>,
    calls: Arc<std::sync::Mutex<Vec<String>>>,
}

impl FakeSessions {
    fn keeping(kept: Result<Option<&str>, &str>) -> Self {
        Self {
            kept: kept
                .map(|cookie| cookie.map(str::to_owned))
                .map_err(str::to_owned),
            browser: Err(NO_BROWSER.into()),
            save: Ok(()),
            calls: Arc::default(),
        }
    }

    fn log(&self, call: String) {
        self.calls.lock().unwrap().push(call);
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl Sessions for FakeSessions {
    async fn sign_in(&self, cookie: String) -> Result<(), innertube::Error> {
        self.log(format!("sign in {cookie}"));
        match cookie.as_str() {
            "stale" => Err(innertube::Error::HttpStatus(401, "unauthorized".into())),
            "offline" => Err(innertube::Error::Http("offline".into())),
            _ => Ok(()),
        }
    }

    async fn sign_out(&self) {
        self.log("sign out".into());
    }

    async fn load(&self, id: u32) -> Result<Option<String>, String> {
        self.log(format!("load {id}"));
        self.kept.clone()
    }

    async fn migrate_legacy(&self) -> Result<Option<String>, String> {
        self.log("migrate".into());
        self.kept.clone()
    }

    async fn save(&self, id: u32, cookie: String) -> Result<(), String> {
        self.log(format!("save {id} {cookie}"));
        self.save.clone()
    }

    async fn browser_cookies(&self, spec: &str) -> Result<String, String> {
        self.log(format!("browser {spec}"));
        self.browser.clone()
    }

    async fn ytdl_browser(&self, spec: &str) -> Result<String, String> {
        self.log(format!("ytdl {spec}"));
        Ok(format!("{spec}+synthetic-keyring"))
    }
}

/// Fixed texts that reach the interface unchanged (`safe_error`).
const NO_BROWSER: &str = "yt-dlp is not installed for Python, so the browser cannot be read.";
const LOCKED: &str = "The system keyring is locked. Unlock it to stay signed in.";
/// What every rejected or missing session reads as in the interface.
const SIGN_IN_AGAIN: &str = "YouTube needs a valid session. Sign in again.";

fn file_account(id: u32) -> Account {
    Account {
        id,
        name: "Synthetic".into(),
        source: AccountSource::File,
    }
}

fn browser_account(id: u32) -> Account {
    Account {
        source: AccountSource::Browser("chromium".into()),
        ..file_account(id)
    }
}

fn sent(events: &mpsc::Receiver<(u64, Event)>) -> Vec<Event> {
    events.try_iter().map(|(_, event)| event).collect()
}

#[tokio::test]
async fn restore_signs_in_with_the_kept_session_of_that_account() {
    let (context, events, _fixture) = test_support::test_context(Library::default());
    let sessions = FakeSessions::keeping(Ok(Some("kept")));
    restore(&context, &sessions, &file_account(7)).await;
    assert!(matches!(sent(&events)[..], [Event::SignedIn(7)]));
    assert_eq!(sessions.calls(), ["load 7", "sign in kept"]);
}

#[tokio::test]
async fn the_first_account_is_restored_through_the_legacy_key_migration() {
    let (context, events, _fixture) = test_support::test_context(Library::default());
    let sessions = FakeSessions::keeping(Ok(Some("kept")));
    restore(&context, &sessions, &file_account(1)).await;
    assert!(matches!(sent(&events)[..], [Event::SignedIn(1)]));
    assert_eq!(sessions.calls(), ["migrate", "sign in kept"]);
}

#[tokio::test]
async fn a_missing_or_rejected_session_of_a_file_account_expires_without_renewal() {
    for (kept, calls) in [
        (None, &["load 7"][..]),
        (Some("stale"), &["load 7", "sign in stale", "sign out"][..]),
    ] {
        let (context, events, _fixture) = test_support::test_context(Library::default());
        let sessions = FakeSessions::keeping(Ok(kept));
        restore(&context, &sessions, &file_account(7)).await;
        assert!(
            matches!(&sent(&events)[..], [Event::SessionExpired(text)] if text == SIGN_IN_AGAIN),
            "{kept:?}"
        );
        assert_eq!(sessions.calls(), calls);
    }
}

#[tokio::test]
async fn a_keyring_or_network_failure_is_unavailable_and_never_reads_the_browser() {
    for (kept, calls) in [
        (Err(LOCKED), &["load 7"][..]),
        (
            Ok(Some("offline")),
            &["load 7", "sign in offline", "sign out"][..],
        ),
    ] {
        let (context, events, _fixture) = test_support::test_context(Library::default());
        let sessions = FakeSessions::keeping(kept);
        restore(&context, &sessions, &browser_account(7)).await;
        assert!(
            matches!(
                &sent(&events)[..],
                [Event::SessionUnavailable { id: 7, .. }]
            ),
            "{kept:?}"
        );
        assert_eq!(sessions.calls(), calls);
    }
}

#[tokio::test]
async fn an_expired_browser_session_is_read_again_once_kept_and_used_for_playback() {
    let (context, events, _fixture) = test_support::test_context(Library::default());
    let mut sessions = FakeSessions::keeping(Ok(Some("stale")));
    sessions.browser = Ok("fresh".into());
    restore(&context, &sessions, &browser_account(7)).await;
    // The playback lookup runs on its own task.
    let mut got = Vec::new();
    for _ in 0..500 {
        got.extend(sent(&events));
        if got.len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(matches!(
        &got[..],
        [
            Event::SignedIn(7),
            Event::PlaybackCookies { account: 7, browser },
        ] if browser == "chromium+synthetic-keyring"
    ));
    assert_eq!(
        sessions.calls(),
        [
            "load 7",
            "sign in stale",
            "sign out",
            "browser chromium",
            "sign in fresh",
            "save 7 fresh",
            "ytdl chromium",
        ]
    );
}

#[tokio::test]
async fn a_renewed_session_youtube_rejects_expires_and_is_not_kept() {
    let (context, events, _fixture) = test_support::test_context(Library::default());
    let mut sessions = FakeSessions::keeping(Ok(Some("stale")));
    sessions.browser = Ok("stale".into());
    restore(&context, &sessions, &browser_account(7)).await;
    assert!(matches!(
        &sent(&events)[..],
        [Event::SessionExpired(text)] if text == SIGN_IN_AGAIN
    ));
    assert!(!sessions.calls().iter().any(|call| call.starts_with("save")));
}

#[tokio::test]
async fn a_renewed_session_the_keyring_cannot_keep_is_signed_out_and_unavailable() {
    let (context, events, _fixture) = test_support::test_context(Library::default());
    let mut sessions = FakeSessions::keeping(Ok(Some("stale")));
    sessions.browser = Ok("fresh".into());
    sessions.save = Err(LOCKED.into());
    restore(&context, &sessions, &browser_account(7)).await;
    assert!(matches!(
        &sent(&events)[..],
        [Event::SessionUnavailable { id: 7, error }] if error == LOCKED
    ));
    assert_eq!(
        sessions.calls().last().map(String::as_str),
        Some("sign out")
    );
}

#[tokio::test]
async fn a_browser_that_cannot_be_read_leaves_the_session_unavailable() {
    let (context, events, _fixture) = test_support::test_context(Library::default());
    let sessions = FakeSessions::keeping(Ok(None));
    restore(&context, &sessions, &browser_account(7)).await;
    assert!(matches!(
        &sent(&events)[..],
        [Event::SessionUnavailable { id: 7, error }] if error == NO_BROWSER
    ));
    assert_eq!(sessions.calls(), ["load 7", "browser chromium"]);
}

#[tokio::test]
async fn a_new_session_is_kept_only_after_youtube_accepts_it() {
    let sessions = FakeSessions::keeping(Ok(None));
    assert_eq!(
        start_session(&sessions, "stale".into(), 7).await,
        Err("YouTube did not accept this session. Sign in again on youtube.com and retry.".into())
    );
    assert_eq!(sessions.calls(), ["sign in stale", "sign out"]);

    let mut sessions = FakeSessions::keeping(Ok(None));
    sessions.save = Err(LOCKED.into());
    assert_eq!(
        start_session(&sessions, "fresh".into(), 7).await,
        Err(LOCKED.into())
    );
    assert_eq!(
        sessions.calls(),
        ["sign in fresh", "save 7 fresh", "sign out"]
    );

    let mut sessions = FakeSessions::keeping(Ok(None));
    sessions.browser = Ok("fresh".into());
    assert_eq!(session_from_browser(&sessions, "chromium", 7).await, Ok(()));
    assert_eq!(
        sessions.calls(),
        ["browser chromium", "sign in fresh", "save 7 fresh"]
    );
}

#[tokio::test]
async fn a_finished_sign_in_adds_the_account_only_when_it_succeeded() {
    let (context, events, _fixture) = test_support::test_context(Library::default());
    let sessions = FakeSessions::keeping(Ok(None));
    finish_sign_in(&context, &sessions, file_account(7), Ok(()));
    assert!(matches!(
        &sent(&events)[..],
        [Event::AccountAdded(account), Event::SignedIn(7)] if account.id == 7
    ));
    finish_sign_in(&context, &sessions, file_account(8), Err(NO_BROWSER.into()));
    assert!(matches!(
        &sent(&events)[..],
        [Event::SignInFailed(text)] if text == NO_BROWSER
    ));
    // A file account needs no browser for playback.
    assert!(sessions.calls().is_empty());
}

#[tokio::test]
async fn a_cancelled_cookie_dialog_leaves_the_session_alone() {
    let (context, events, _fixture) = test_support::test_context(Library::default());
    pick_cookies(&context, 7, Box::pin(async { None })).await;
    assert!(sent(&events).is_empty());
    // Waiting for the dialog neither changes the session nor holds the loop.
    let pick = Command::PickCookies {
        pick: 7,
        picked: Box::pin(async { None }),
    };
    assert!(!pick.changes_session() && !pick.ordered());

    let file = rfd::FileHandle::from(std::path::PathBuf::from("cookies.txt"));
    pick_cookies(&context, 7, Box::pin(async { Some(file) })).await;
    let picked = sent(&events);
    assert!(matches!(
        &picked[..],
        [Event::CookiesPicked { pick: 7, path }]
            if path == std::path::Path::new("cookies.txt")
    ));
    assert!(picked[0].current(0, 1));
}

#[tokio::test]
async fn a_stored_account_is_listed_even_after_the_session_changed() {
    let (context, events, _fixture) = test_support::test_context(Library::default());
    let sessions = FakeSessions::keeping(Ok(None));
    finish_sign_in(&context, &sessions, file_account(7), Ok(()));
    // Its keyring entry exists by now: only `SignedIn` belongs to the session.
    let current: Vec<_> = sent(&events)
        .into_iter()
        .filter(|event| event.current(0, 1))
        .collect();
    assert!(matches!(&current[..], [Event::AccountAdded(account)] if account.id == 7));
}

#[tokio::test]
async fn removal_results_cross_session_epochs_and_keep_their_account_id() {
    let (mut context, events, _fixture) = test_support::test_context(Library::default());
    context.epoch = 2;
    let message = "The system keyring is locked. Unlock it to stay signed in.";
    remove_account(&context, 4, async |id| {
        assert_eq!(id, 4);
        Err(message.into())
    })
    .await;
    remove_account(&context, 4, async |id| {
        assert_eq!(id, 4);
        Ok(())
    })
    .await;

    let (epoch, failed) = events.try_recv().unwrap();
    assert!(failed.current(epoch, 3));
    assert!(matches!(failed, Event::AccountRemovalFailed(4, text) if text == message));
    let (epoch, removed) = events.try_recv().unwrap();
    assert!(removed.current(epoch, 3));
    assert!(matches!(removed, Event::AccountRemoved(4)));
    assert!(!Event::SignedIn(4).current(epoch, 3));
    assert!(Command::RemoveAccount(4).ordered());
}
