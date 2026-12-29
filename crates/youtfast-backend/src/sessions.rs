//! Authentication and restoration of credentials for a single backend epoch.

use crate::{Context, Event, SignInMethod, protocol::Picked};
use youtfast_core::model::AccountSource;
use youtfast_storage::{account, library::Account};
use youtfast_youtube::innertube;

/// Waits for the cookies.txt dialog. Nothing changes until a file is chosen,
/// so a cancelled dialog leaves the session as it was. Only the path goes to
/// the interface.
pub(super) async fn pick_cookies(context: &Context, pick: u64, picked: Picked) {
    if let Some(file) = picked.await {
        context.send(Event::CookiesPicked {
            pick,
            path: file.path().to_path_buf(),
        });
    }
}

pub(super) async fn add(context: &Context, account: Account, method: SignInMethod) {
    let sessions = Live(context.rp.clone());
    context.send(Event::SigningIn);
    let result = match method {
        SignInMethod::File(path) => {
            // An unreadable file reads as empty, which `cookie_header` refuses.
            let bytes =
                tokio::task::spawn_blocking(move || std::fs::read(path).unwrap_or_default())
                    .await
                    .unwrap_or_default();
            match account::cookie_header(&String::from_utf8_lossy(&bytes)) {
                Ok(cookie) => start_session(&sessions, cookie, account.id).await,
                Err(error) => Err(error),
            }
        }
        SignInMethod::Browser => {
            let AccountSource::Browser(spec) = &account.source else {
                return;
            };
            session_from_browser(&sessions, spec, account.id).await
        }
    };
    finish_sign_in(context, &sessions, account, result);
}

pub(super) async fn switch(context: &Context, account: Account) {
    // Leave the current session first so the store only ever
    // holds one live one.
    innertube::sign_out(&context.rp).await;
    restore(context, &Live(context.rp.clone()), &account).await;
}

pub(super) async fn remove(context: &Context, id: u32) {
    remove_account(context, id, account::delete_session).await;
}

async fn remove_account(
    context: &Context,
    id: u32,
    delete_session: impl AsyncFnOnce(u32) -> Result<(), String>,
) {
    match delete_session(id).await {
        Ok(()) => context.send(Event::AccountRemoved(id)),
        Err(message) => context.send(Event::AccountRemovalFailed(id, message)),
    }
}

/// What signing in reaches outside the backend: YouTube's session, the
/// credential store and the browsers. [`Live`] is the real one; tests give
/// their own, so that none of them touches a keyring, a browser or YouTube.
trait Sessions: Clone + Send + Sync + 'static {
    fn sign_in(&self, cookie: String) -> impl Future<Output = Result<(), innertube::Error>> + Send;
    fn sign_out(&self) -> impl Future<Output = ()> + Send;
    fn load(&self, id: u32) -> impl Future<Output = Result<Option<String>, String>> + Send;
    fn migrate_legacy(&self) -> impl Future<Output = Result<Option<String>, String>> + Send;
    fn save(&self, id: u32, cookie: String) -> impl Future<Output = Result<(), String>> + Send;
    fn browser_cookies(&self, spec: &str) -> impl Future<Output = Result<String, String>> + Send;
    fn ytdl_browser(&self, spec: &str) -> impl Future<Output = Result<String, String>> + Send;
}

/// The sessions of the InnerTube client `0`, kept in the system keyring.
#[derive(Clone)]
struct Live(innertube::Client);

impl Sessions for Live {
    async fn sign_in(&self, cookie: String) -> Result<(), innertube::Error> {
        innertube::sign_in(&self.0, cookie).await
    }

    async fn sign_out(&self) {
        innertube::sign_out(&self.0).await;
    }

    async fn load(&self, id: u32) -> Result<Option<String>, String> {
        account::load_session(id).await
    }

    async fn migrate_legacy(&self) -> Result<Option<String>, String> {
        account::migrate_legacy_session().await
    }

    async fn save(&self, id: u32, cookie: String) -> Result<(), String> {
        account::save_session(id, cookie).await
    }

    async fn browser_cookies(&self, spec: &str) -> Result<String, String> {
        account::cookies_from_browser(spec).await
    }

    async fn ytdl_browser(&self, spec: &str) -> Result<String, String> {
        account::ytdl_browser(spec).await
    }
}

/// Checks the session with YouTube, then keeps it in the credential store.
async fn start_session(sessions: &impl Sessions, cookie: String, id: u32) -> Result<(), String> {
    start_session_classified(sessions, cookie, id)
        .await
        .map_err(RestoreFailure::message)
}

async fn start_session_classified(
    sessions: &impl Sessions,
    cookie: String,
    id: u32,
) -> Result<(), RestoreFailure> {
    sign_in(
        sessions,
        cookie.clone(),
        "YouTube did not accept this session. Sign in again on youtube.com and retry.",
    )
    .await?;
    let result = sessions.save(id, cookie).await;
    if result.is_err() {
        sessions.sign_out().await;
    }
    result.map_err(RestoreFailure::Unavailable)
}

/// Reads a browser's session and starts it as account `id`.
async fn session_from_browser(sessions: &impl Sessions, spec: &str, id: u32) -> Result<(), String> {
    let cookie = sessions.browser_cookies(spec).await?;
    start_session(sessions, cookie, id).await
}

/// Starts using a session; `rejected` is what to say when YouTube does
/// not accept it.
#[derive(Debug, PartialEq, Eq)]
enum RestoreFailure {
    Expired(String),
    Unavailable(String),
}

impl RestoreFailure {
    fn message(self) -> String {
        match self {
            Self::Expired(message) | Self::Unavailable(message) => message,
        }
    }
}

fn sign_in_failure(error: innertube::Error, rejected: &str) -> RestoreFailure {
    if innertube::is_signed_out(&error) {
        RestoreFailure::Expired(rejected.to_owned())
    } else {
        RestoreFailure::Unavailable(innertube::text(error))
    }
}

async fn sign_in(
    sessions: &impl Sessions,
    cookie: String,
    rejected: &str,
) -> Result<(), RestoreFailure> {
    let result = sessions.sign_in(cookie).await;
    if result.is_err() {
        sessions.sign_out().await;
    }
    result.map_err(|error| sign_in_failure(error, rejected))
}

fn finish_sign_in(
    context: &Context,
    sessions: &impl Sessions,
    account: Account,
    result: Result<(), String>,
) {
    match result {
        Ok(()) => {
            log::info!("signed in");
            context.send(Event::AccountAdded(account.clone()));
            signed_in(context, sessions, &account);
        }
        Err(error) => {
            log::warn!("sign-in failed: {error}");
            context.send(Event::SignInFailed(error));
        }
    }
}

/// Signs in with the kept session. A session from a browser that YouTube
/// has since rotated is read from the browser again, once.
async fn restore(context: &Context, sessions: &impl Sessions, account: &Account) {
    // The account older files kept as the single `account` has its
    // session under the unnumbered key; move it on the way in.
    let stored = if account.id == 1 {
        sessions.migrate_legacy().await
    } else {
        sessions.load(account.id).await
    };
    let kept = match stored {
        Ok(Some(cookie)) => sign_in(sessions, cookie, "Your YouTube session has expired.").await,
        Ok(None) => Err(RestoreFailure::Expired(
            "No session is kept on this computer any more.".to_owned(),
        )),
        Err(error) => Err(RestoreFailure::Unavailable(error)),
    };
    let error = match kept {
        Ok(()) => {
            signed_in(context, sessions, account);
            return;
        }
        Err(error) => error,
    };
    if matches!(error, RestoreFailure::Expired(_))
        && let AccountSource::Browser(browser) = &account.source
    {
        log::info!("renewing the session");
        let renewed = match sessions.browser_cookies(browser).await {
            Ok(cookie) => start_session_classified(sessions, cookie, account.id).await,
            Err(error) => Err(RestoreFailure::Unavailable(error)),
        };
        match renewed {
            Ok(()) => {
                signed_in(context, sessions, account);
                return;
            }
            Err(RestoreFailure::Unavailable(error)) => {
                context.send(Event::SessionUnavailable {
                    id: account.id,
                    error,
                });
                return;
            }
            Err(RestoreFailure::Expired(error)) => {
                context.send(Event::SessionExpired(error));
                return;
            }
        }
    }
    match error {
        RestoreFailure::Expired(error) => context.send(Event::SessionExpired(error)),
        RestoreFailure::Unavailable(error) => context.send(Event::SessionUnavailable {
            id: account.id,
            error,
        }),
    }
}

/// Says who signed in; for a browser's account, then finds how yt-dlp
/// opens that browser, for playback.
fn signed_in(context: &Context, sessions: &impl Sessions, account: &Account) {
    context.send(Event::SignedIn(account.id));
    let AccountSource::Browser(spec) = &account.source else {
        return;
    };
    let (context, sessions, spec, id) =
        (context.clone(), sessions.clone(), spec.clone(), account.id);
    tokio::spawn(async move {
        match sessions.ytdl_browser(&spec).await {
            Ok(browser) => context.send(Event::PlaybackCookies {
                account: id,
                browser,
            }),
            Err(error) => log::warn!("videos will play signed out: {error}"),
        }
    });
}

#[cfg(test)]
mod tests;
