//! The signed-in YouTube account: its session cookies, where they come
//! from, and where they are kept.
//!
//! YouTube has no sign-in for third-party clients that reaches history,
//! the home feed or Watch later (its Data API dropped them), so the session
//! is the one a browser holds: the `.youtube.com` cookies, from a
//! cookies.txt file or read from the browser through yt-dlp. Those cookies
//! are the account's session, so they only ever live in the platform
//! credential store, never in a file and never in the log. The InnerTube
//! client (`youtfast_youtube::innertube`) keeps them in memory only.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::process::Command;

const SERVICE: &str = "youtfast";
/// One entry per account: `youtube-session-<id>`. `youtube-session` was
/// the single account's key before there were names.
const COOKIE_KEY: &str = "youtube-session";
/// How long a credential store may take before it counts as unavailable.
const STORE_TIMEOUT: Duration = Duration::from_secs(20);

/// The `Cookie` header value for YouTube from a Netscape cookies.txt:
/// `.youtube.com` cookies for every path under `/`, as yt-dlp reads them.
/// Lines for other sites are skipped.
pub fn cookie_header(cookies_txt: &str) -> Result<String, String> {
    let mut pairs = Vec::new();
    for line in cookies_txt.lines() {
        let line = line.trim();
        let line = match line.strip_prefix("#HttpOnly_") {
            Some(line) => line,
            None if line.is_empty() || line.starts_with('#') => continue,
            None => line,
        };
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() != 7 {
            return Err("This is not a cookies.txt file (Netscape format).".to_owned());
        }
        let [domain, subdomains, path, _secure, _expires, name, value] = [
            fields[0], fields[1], fields[2], fields[3], fields[4], fields[5], fields[6],
        ];
        if domain == ".youtube.com" && subdomains.eq_ignore_ascii_case("TRUE") && path == "/" {
            pairs.push(format!("{name}={value}"));
        }
    }
    let header = pairs.join("; ");
    if !is_signed_in(&header) {
        return Err(
            "These cookies have no signed-in YouTube session. Sign in to \
                    youtube.com before exporting them."
                .to_owned(),
        );
    }
    Ok(header)
}

/// Whether a cookie header carries a Google session: YouTube signs
/// requests with SAPISID (or its __Secure- twin).
fn is_signed_in(header: &str) -> bool {
    header
        .split("; ")
        .any(|pair| pair.starts_with("SAPISID=") || pair.starts_with("__Secure-3PAPISID="))
}

/// Reads this browser's YouTube cookies with yt-dlp's cookie extraction,
/// which knows each browser's database and encryption. Only `.youtube.com`
/// cookies come back, through a pipe; nothing is written to disk.
///
/// Chromium-based browsers on Linux encrypt cookies with a key kept in the
/// desktop keyring. yt-dlp guesses which keyring from the desktop, and
/// guesses wrong on Hyprland and other window managers, so each is tried.
const EXTRACT_COOKIES: &str = r#"
import shutil, sys
try:
    from yt_dlp.cookies import YDLLogger, extract_cookies_from_browser
except ImportError:
    # yt-dlp installed as a single-file zipapp can be imported from itself.
    path = shutil.which("yt-dlp")
    if path:
        sys.path.insert(0, path)
    from yt_dlp.cookies import YDLLogger, extract_cookies_from_browser

class Logger(YDLLogger):
    # Without a YoutubeDL behind it, yt-dlp's logger drops every message,
    # including the one saying why a keyring could not be read.
    def warning(self, message, only_once=False):
        print(message, file=sys.stderr)

    def error(self, message, *, is_error=True):
        print(message, file=sys.stderr)

browser = sys.argv[1]
profile = sys.argv[2] if len(sys.argv) > 2 and sys.argv[2] else None
# "keyring" prints only which keyring opened the browser, not the cookies.
only_keyring = len(sys.argv) > 3 and sys.argv[3] == "keyring"
keyrings = [None]
if browser not in ("firefox", "safari"):
    keyrings += ["GNOMEKEYRING", "KWALLET6", "KWALLET5", "BASICTEXT"]
for keyring in keyrings:
    try:
        jar = extract_cookies_from_browser(browser, profile, logger=Logger(), keyring=keyring)
    except Exception as error:
        print(f"{keyring}: {error}", file=sys.stderr)
        continue
    cookies = [c for c in jar if c.domain == ".youtube.com"]
    if any(c.name in ("SAPISID", "__Secure-3PAPISID") and c.value for c in cookies):
        if only_keyring:
            print(keyring or "")
            sys.exit(0)
        for c in cookies:
            print("\t".join([c.domain, "TRUE", c.path, "TRUE" if c.secure else "FALSE",
                             str(c.expires or 0), c.name, c.value or ""]))
        sys.exit(0)
sys.exit(3)
"#;

/// `browser` is yt-dlp's name, optionally `browser:profile`.
pub fn split_browser(spec: &str) -> (String, Option<String>) {
    match spec.split_once(':') {
        Some((browser, profile)) => (browser.to_owned(), Some(profile.to_owned())),
        None => (spec.to_owned(), None),
    }
}

pub async fn cookies_from_browser(spec: &str) -> Result<String, String> {
    let cookies = extract(spec, "cookies").await?;
    cookie_header(&cookies)
}

/// yt-dlp's `--cookies-from-browser` value for this browser, naming the
/// keyring that opened it: the yt-dlp mpv runs would guess as wrongly as
/// it does here. Nothing secret is in it.
pub async fn ytdl_browser(spec: &str) -> Result<String, String> {
    let keyring = extract(spec, "keyring").await?;
    let (browser, profile) = split_browser(spec);
    Ok(ytdl_browser_spec(
        &browser,
        keyring.trim(),
        profile.as_deref(),
    ))
}

/// `browser[+keyring][:profile]`, as yt-dlp takes it.
fn ytdl_browser_spec(browser: &str, keyring: &str, profile: Option<&str>) -> String {
    let mut spec = browser.to_owned();
    if !keyring.is_empty() {
        spec.push('+');
        spec.push_str(&keyring.to_lowercase());
    }
    if let Some(profile) = profile {
        spec.push(':');
        spec.push_str(profile);
    }
    spec
}

/// Runs [`EXTRACT_COOKIES`] on a browser; `what` is `cookies` or
/// `keyring`, and the script's output comes back as text.
async fn extract(spec: &str, what: &str) -> Result<String, String> {
    let (browser, profile) = split_browser(spec);
    let mut command = Command::new("python3");
    // The release build is a GUI app on Windows; without this flag every
    // import would flash a console window.
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let output = command
        .arg("-c")
        .arg(EXTRACT_COOKIES)
        .arg(&browser)
        .arg(profile.unwrap_or_default())
        .arg(what)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await
        .map_err(|error| format!("could not run Python for yt-dlp: {error}"))?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        // stderr is yt-dlp's and Python's text, not ours: it is matched
        // for the known failures below but never logged, since what it
        // carries besides them is not ours to vouch for.
        log::warn!("reading browser cookies failed");
        let browser = youtfast_core::model::browser_label(&browser);
        return Err(if stderr.contains("No module named 'yt_dlp'") {
            "yt-dlp is not installed for Python, so the browser cannot be read.".to_owned()
        } else if stderr.contains("secretstorage not available") {
            format!(
                "{browser} keeps its cookies encrypted with the desktop keyring, which \
                 needs Python's secretstorage module (python-secretstorage on Arch)."
            )
        } else if stderr.contains("could not find") && stderr.contains("cookies database") {
            format!("{browser} has no cookies here. Is it installed and used?")
        } else {
            format!(
                "{browser} has no signed-in YouTube session. Sign in on youtube.com there first."
            )
        });
    }
    String::from_utf8(output.stdout).map_err(|_| "the browser's cookies were not text".to_owned())
}

/// The browsers whose data is on this computer, by yt-dlp's names.
pub fn installed_browsers() -> Vec<&'static str> {
    let Some(dirs) = BrowserDirs::current() else {
        return Vec::new();
    };
    installed_browsers_in(&dirs)
}

fn installed_browsers_in(dirs: &BrowserDirs) -> Vec<&'static str> {
    youtfast_core::model::BROWSERS
        .into_iter()
        .filter(|browser| dirs.roots(browser).iter().any(|root| root.exists()))
        .collect()
}

#[derive(Clone, Copy)]
enum BrowserPlatform {
    Linux,
    Macos,
    Windows,
}

struct BrowserDirs {
    platform: BrowserPlatform,
    home: PathBuf,
    config: PathBuf,
    roaming: PathBuf,
}

impl BrowserDirs {
    fn current() -> Option<Self> {
        let platform = if cfg!(windows) {
            BrowserPlatform::Windows
        } else if cfg!(target_os = "macos") {
            BrowserPlatform::Macos
        } else {
            BrowserPlatform::Linux
        };
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map(PathBuf::from)?;
        let config = match platform {
            BrowserPlatform::Windows => std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join("AppData/Local")),
            BrowserPlatform::Macos => home.join("Library/Application Support"),
            BrowserPlatform::Linux => std::env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".config")),
        };
        let roaming = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join("AppData/Roaming"));
        Some(Self {
            platform,
            home,
            config,
            roaming,
        })
    }

    fn roots(&self, browser: &str) -> Vec<PathBuf> {
        let config = &self.config;
        let path = match (self.platform, browser) {
            (BrowserPlatform::Linux, "firefox") => {
                return vec![
                    self.home.join(".mozilla/firefox"),
                    config.join("mozilla/firefox"),
                ];
            }
            (BrowserPlatform::Linux, "chromium") => "chromium",
            (BrowserPlatform::Linux, "chrome") => "google-chrome",
            (BrowserPlatform::Linux, "brave") => "BraveSoftware/Brave-Browser",
            (BrowserPlatform::Linux, "vivaldi") => "vivaldi",
            (BrowserPlatform::Linux, "edge") => "microsoft-edge",
            (BrowserPlatform::Linux, "opera") => "opera",
            (BrowserPlatform::Macos, "firefox") => "Firefox",
            (BrowserPlatform::Macos, "chromium") => "Chromium",
            (BrowserPlatform::Macos, "chrome") => "Google/Chrome",
            (BrowserPlatform::Macos, "brave") => "BraveSoftware/Brave-Browser",
            (BrowserPlatform::Macos, "vivaldi") => "Vivaldi",
            (BrowserPlatform::Macos, "edge") => "Microsoft Edge",
            (BrowserPlatform::Macos, "opera") => "com.operasoftware.Opera",
            (BrowserPlatform::Windows, "firefox") => {
                return vec![self.roaming.join("Mozilla/Firefox")];
            }
            (BrowserPlatform::Windows, "opera") => {
                return vec![self.roaming.join("Opera Software/Opera Stable")];
            }
            (BrowserPlatform::Windows, "chromium") => "Chromium/User Data",
            (BrowserPlatform::Windows, "chrome") => "Google/Chrome/User Data",
            (BrowserPlatform::Windows, "brave") => "BraveSoftware/Brave-Browser/User Data",
            (BrowserPlatform::Windows, "vivaldi") => "Vivaldi/User Data",
            (BrowserPlatform::Windows, "edge") => "Microsoft/Edge/User Data",
            _ => return Vec::new(),
        };
        vec![config.join(path)]
    }
}

/// A browser profile the sign-in form offers: one click signs in with its
/// YouTube login, so nobody has to know the profile's folder name.
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserProfile {
    /// yt-dlp's name for the browser.
    pub browser: &'static str,
    /// The profile as yt-dlp takes it after `browser:` (a folder under the
    /// browser's own, or a whole path); `None` is the browser's default.
    pub profile: Option<String>,
    /// The name the browser shows for it ("Personal", "Person 1").
    pub name: String,
    /// The Google account the browser itself is signed in to, if any: a
    /// hint for picking, shown only in the form.
    pub email: Option<String>,
}

impl BrowserProfile {
    /// `browser[:profile]`, as an account's source keeps it.
    pub fn spec(&self) -> String {
        match &self.profile {
            Some(profile) => format!("{}:{profile}", self.browser),
            None => self.browser.to_owned(),
        }
    }

    /// The account name to suggest: the e-mail's user, else the profile's
    /// own name unless it is a browser's placeholder.
    pub fn suggested_name(&self) -> String {
        if let Some(email) = &self.email
            && let Some(user) = email.split('@').next()
            && !user.is_empty()
        {
            return user.to_owned();
        }
        let placeholder = self.name.is_empty()
            || self.name == "Default"
            || self.name.starts_with("Person ")
            || self.name.starts_with("Profile ")
            || self.name.starts_with("default");
        if placeholder {
            youtfast_core::model::browser_label(self.browser)
        } else {
            self.name.clone()
        }
    }
}

/// Returns the installed browser identifiers together with all discovered
/// profiles in a single pass over OS profile directories.
pub fn discover_browsers() -> (Vec<&'static str>, Vec<BrowserProfile>) {
    let Some(dirs) = BrowserDirs::current() else {
        return (Vec::new(), Vec::new());
    };
    let browsers = installed_browsers_in(&dirs);
    let profiles = browser_profiles_for(&dirs, &browsers);
    (browsers, profiles)
}

/// Every profile of every browser on this computer, as far as the
/// browsers' own profile lists tell (Chromium's `Local State`, Firefox's
/// `profiles.ini`). Only names are read, never cookies.
pub fn browser_profiles() -> Vec<BrowserProfile> {
    let Some(dirs) = BrowserDirs::current() else {
        return Vec::new();
    };
    browser_profiles_in(&dirs)
}

fn browser_profiles_in(dirs: &BrowserDirs) -> Vec<BrowserProfile> {
    let browsers = installed_browsers_in(dirs);
    browser_profiles_for(dirs, &browsers)
}

fn browser_profiles_for(dirs: &BrowserDirs, browsers: &[&'static str]) -> Vec<BrowserProfile> {
    let mut profiles = Vec::new();
    for &browser in browsers {
        if browser == "firefox" {
            for root in dirs.roots(browser) {
                let Ok(ini) = std::fs::read_to_string(root.join("profiles.ini")) else {
                    continue;
                };
                for (path, name, relative) in firefox_profiles(&ini) {
                    let profile = if relative {
                        root.join(&path).display().to_string()
                    } else {
                        path
                    };
                    profiles.push(BrowserProfile {
                        browser,
                        profile: Some(profile),
                        name,
                        email: None,
                    });
                }
            }
            continue;
        }
        let Some(dir) = dirs.roots(browser).into_iter().find(|dir| dir.exists()) else {
            continue;
        };
        let found = std::fs::read_to_string(dir.join("Local State"))
            .map(|json| chromium_profiles(&json))
            .unwrap_or_default();
        if found.is_empty() {
            profiles.push(BrowserProfile {
                browser,
                profile: None,
                name: String::new(),
                email: None,
            });
        }
        for (folder, name, email) in found {
            profiles.push(BrowserProfile {
                browser,
                // "Default" is what yt-dlp reads with no profile at all.
                profile: (folder != "Default").then_some(folder),
                name,
                email,
            });
        }
    }
    profiles
}

#[derive(serde::Deserialize)]
struct LocalState {
    profile: Option<LocalStateProfile>,
}

#[derive(serde::Deserialize)]
struct LocalStateProfile {
    /// Each profile's entry is read on its own (see `chromium_profiles`):
    /// one a browser wrote oddly must not hide the others.
    #[serde(default)]
    info_cache: BTreeMap<String, serde_json::Value>,
}

/// `(folder, name, e-mail)` of each profile in a Chromium `Local State`,
/// "Default" first, then by folder.
fn chromium_profiles(local_state: &str) -> Vec<(String, String, Option<String>)> {
    let Ok(parsed) = serde_json::from_str::<LocalState>(local_state) else {
        return Vec::new();
    };
    let Some(cache) = parsed.profile.map(|profile| profile.info_cache) else {
        return Vec::new();
    };
    let mut profiles: Vec<(String, String, Option<String>)> = Vec::with_capacity(cache.len());
    for (folder, info) in cache {
        // A field that is missing or not a string is skipped, not fatal.
        let text = |key: &str| info.get(key).and_then(serde_json::Value::as_str);
        let name = text("name")
            .or_else(|| text("gaia_name"))
            .unwrap_or(&folder)
            .to_owned();
        let email = text("user_name")
            .filter(|email| email.contains('@'))
            .map(str::to_owned);
        let row = (folder, name, email);
        if row.0 == "Default" {
            profiles.insert(0, row);
        } else {
            profiles.push(row);
        }
    }
    profiles
}

/// `(path, name, relative)` of each profile in a Firefox `profiles.ini`,
/// the default one first.
fn firefox_profiles(ini: &str) -> Vec<(String, String, bool)> {
    let mut profiles = Vec::new();
    let mut defaults = Vec::new();
    let mut section = String::new();
    let (mut path, mut name, mut relative) = (None, None, true);
    let mut flush = |section: &str,
                     path: &mut Option<String>,
                     name: &mut Option<String>,
                     relative: &mut bool| {
        if section.starts_with("Profile")
            && let Some(found) = path.take()
        {
            let label = name.take().unwrap_or_else(|| found.clone());
            profiles.push((found, label, *relative));
        }
        *name = None;
        *relative = true;
    };
    for line in ini.lines().map(str::trim) {
        if let Some(header) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            flush(&section, &mut path, &mut name, &mut relative);
            section = header.to_owned();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "Path" => path = Some(value.to_owned()),
            "Name" => name = Some(value.to_owned()),
            "IsRelative" => relative = value != "0",
            // The [Install…] sections name the profile each install uses.
            "Default" if section.starts_with("Install") => defaults.push(value.to_owned()),
            _ => {}
        }
    }
    flush(&section, &mut path, &mut name, &mut relative);
    profiles.sort_by_key(|(path, _, _)| !defaults.contains(path));
    profiles
}

fn credential_store() -> Result<Arc<keyring_core::api::CredentialStore>, keyring_core::Error> {
    #[cfg(target_os = "linux")]
    let store = zbus_secret_service_keyring_store::Store::new()?;
    #[cfg(target_os = "macos")]
    let store = apple_native_keyring_store::keychain::Store::new()?;
    #[cfg(windows)]
    let store = windows_native_keyring_store::Store::new()?;
    Ok(store)
}

/// What a credential store failure means to the user. The store's own
/// error text can carry platform data, so it is never shown or logged.
fn store_error(error: keyring_core::Error) -> String {
    match error {
        keyring_core::Error::NoStorageAccess(_) => {
            "The system keyring is locked. Unlock it to stay signed in.".to_owned()
        }
        _ => "The system keyring is unavailable, so the session cannot be kept.".to_owned(),
    }
}

fn entry(key: &str) -> Result<keyring_core::Entry, String> {
    credential_store()
        .and_then(|store| store.build(SERVICE, key, None))
        .map_err(store_error)
}

/// The account's keyring key.
fn session_key(id: u32) -> String {
    format!("{COOKIE_KEY}-{id}")
}

/// One credential-store call at a time: the timeout abandons the *wait*,
/// never the call, so a store that hangs serializes its failures instead
/// of stacking abandoned threads.
static STORE_CALLS: std::sync::LazyLock<std::sync::Arc<tokio::sync::Semaphore>> =
    std::sync::LazyLock::new(|| std::sync::Arc::new(tokio::sync::Semaphore::new(1)));

/// Runs a blocking credential-store call off the runtime's workers, and
/// gives up on a store that does not answer (a keyring waiting on a
/// password prompt nobody sees).
async fn with_store<T: Send + 'static>(
    call: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    with_store_timeout(STORE_CALLS.clone(), STORE_TIMEOUT, call).await
}

async fn with_store_timeout<T: Send + 'static>(
    store: std::sync::Arc<tokio::sync::Semaphore>,
    timeout: std::time::Duration,
    call: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let Ok(Ok(turn)) = tokio::time::timeout(timeout, store.acquire_owned()).await else {
        return Err("The system keyring did not respond.".to_owned());
    };
    match tokio::time::timeout(
        timeout,
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            call()
        }),
    )
    .await
    {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("The system keyring failed.".to_owned()),
        Err(_) => Err("The system keyring did not respond.".to_owned()),
    }
}

/// A timed-out or canceled write is rolled back before the store permit is
/// released. A later operation can therefore never be erased by that rollback.
async fn with_store_write<T: Send + 'static>(
    store: Arc<tokio::sync::Semaphore>,
    timeout: Duration,
    write: impl FnOnce() -> Result<T, String> + Send + 'static,
    rollback: impl FnOnce(T) -> Result<(), String> + Send + 'static,
) -> Result<(), String> {
    let Ok(Ok(turn)) = tokio::time::timeout(timeout, store.acquire_owned()).await else {
        return Err("The system keyring did not respond.".to_owned());
    };
    let (result_send, result_recv) = tokio::sync::oneshot::channel();
    let (commit_send, commit_recv) = std::sync::mpsc::channel();
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        match write() {
            Ok(previous) => {
                // Commit only when the waiting caller actually receives the
                // result. Dropping that caller also abandons the write.
                if (result_send.send(Ok(())).is_err() || commit_recv.recv().is_err())
                    && rollback(previous).is_err()
                {
                    log::warn!("could not restore a timed-out keyring write");
                }
            }
            Err(error) => {
                let _ = result_send.send(Err(error));
            }
        }
    });
    match tokio::time::timeout(timeout, result_recv).await {
        Ok(Ok(Ok(()))) => commit_send
            .send(())
            .map_err(|_| "The system keyring failed.".to_owned()),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(_)) => Err("The system keyring failed.".to_owned()),
        Err(_) => Err("The system keyring did not respond.".to_owned()),
    }
}

pub async fn save_session(id: u32, cookie: String) -> Result<(), String> {
    with_store_write(
        STORE_CALLS.clone(),
        STORE_TIMEOUT,
        move || {
            // Windows' Credential Manager caps a secret at 2560 bytes, which a
            // YouTube session can exceed; the store's own error would not say
            // why, and it is not shown anyway.
            #[cfg(windows)]
            if cookie.len() > 2560 {
                return Err(
                    "This session is too large for the Windows Credential Manager \
                 (2560 bytes), so it cannot be kept there."
                        .to_owned(),
                );
            }
            write_secret(&entry(&session_key(id))?, cookie.as_bytes())
        },
        move |previous| restore_secret(&entry(&session_key(id))?, previous.as_deref()),
    )
    .await
}

/// Writes `secret` into `entry` and returns what it held before, so the
/// caller can roll the write back. A failed write restores that value.
fn write_secret(entry: &keyring_core::Entry, secret: &[u8]) -> Result<Option<Vec<u8>>, String> {
    let previous = match entry.get_secret() {
        Ok(secret) => Some(secret),
        Err(keyring_core::Error::NoEntry) => None,
        Err(error) => return Err(store_error(error)),
    };
    if let Err(error) = entry.set_secret(secret) {
        if restore_secret(entry, previous.as_deref()).is_err() {
            log::warn!("could not restore a failed keyring write");
        }
        return Err(store_error(error));
    }
    Ok(previous)
}

fn restore_secret(entry: &keyring_core::Entry, previous: Option<&[u8]>) -> Result<(), String> {
    match previous {
        Some(secret) => entry.set_secret(secret).map_err(store_error),
        None => match entry.delete_credential() {
            Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
            Err(error) => Err(store_error(error)),
        },
    }
}

pub async fn load_session(id: u32) -> Result<Option<String>, String> {
    read_secret(session_key(id)).await
}

pub async fn delete_session(id: u32) -> Result<(), String> {
    delete_secret(session_key(id)).await
}

/// The session kept under `key`, if any.
async fn read_secret(key: String) -> Result<Option<String>, String> {
    with_store(move || match entry(&key)?.get_secret() {
        Ok(secret) => String::from_utf8(secret)
            .map(Some)
            .map_err(|_| "The stored session is damaged.".to_owned()),
        Err(keyring_core::Error::NoEntry) => Ok(None),
        Err(error) => Err(store_error(error)),
    })
    .await
}

/// Deletes the entry under `key`; one already gone counts as deleted.
async fn delete_secret(key: String) -> Result<(), String> {
    with_store(move || {
        let store = credential_store().map_err(store_error)?;
        delete_from_store(store.as_ref(), &key)
    })
    .await
}

fn delete_from_store(store: &keyring_core::api::CredentialStore, key: &str) -> Result<(), String> {
    match store
        .build(SERVICE, key, None)
        .and_then(|entry| entry.delete_credential())
    {
        Ok(()) | Err(keyring_core::Error::NoEntry) => Ok(()),
        Err(error) => Err(store_error(error)),
    }
}

/// The single account of older versions was `youtube-session`: move it
/// under account 1's key. Reads back the moved session before removing
/// the old entry, so a failure leaves it in place.
pub async fn migrate_legacy_session() -> Result<Option<String>, String> {
    if let Some(session) = load_session(1).await? {
        return Ok(Some(session));
    }
    let Some(cookie) = read_secret(COOKIE_KEY.to_owned()).await? else {
        return Ok(None);
    };
    save_session(1, cookie).await?;
    let back = load_session(1).await?;
    if back.is_some() {
        delete_secret(COOKIE_KEY.to_owned()).await?;
    }
    Ok(back)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deleting_a_session_leaves_other_mock_entries_and_accepts_a_missing_entry() {
        use keyring_core::api::CredentialStoreApi;

        let store = keyring_core::mock::Store::new().unwrap();
        let target = store.build(SERVICE, &session_key(4), None).unwrap();
        let other = store.build(SERVICE, &session_key(5), None).unwrap();
        target.set_secret(b"synthetic target").unwrap();
        other.set_secret(b"synthetic other").unwrap();

        assert_eq!(delete_from_store(store.as_ref(), &session_key(4)), Ok(()));
        assert!(matches!(
            target.get_secret(),
            Err(keyring_core::Error::NoEntry)
        ));
        assert_eq!(other.get_secret().unwrap(), b"synthetic other");
        assert_eq!(delete_from_store(store.as_ref(), &session_key(4)), Ok(()));
    }

    #[test]
    fn deletion_reports_a_fixed_message_when_the_mock_keyring_is_locked() {
        use keyring_core::api::CredentialStoreApi;

        let store = keyring_core::mock::Store::new().unwrap();
        let key = session_key(4);
        let entry = store.build(SERVICE, &key, None).unwrap();
        entry.set_secret(b"synthetic target").unwrap();
        let credential = entry
            .as_any()
            .downcast_ref::<keyring_core::mock::Cred>()
            .unwrap();
        credential.set_error(keyring_core::Error::NoStorageAccess(Box::new(
            std::io::Error::other("private platform detail"),
        )));
        assert_eq!(
            delete_from_store(store.as_ref(), &key),
            Err("The system keyring is locked. Unlock it to stay signed in.".into())
        );
        assert_eq!(entry.get_secret().unwrap(), b"synthetic target");
        assert_eq!(delete_from_store(store.as_ref(), &key), Ok(()));
    }

    fn mock_entry(id: u32) -> (Arc<keyring_core::mock::Store>, keyring_core::Entry) {
        use keyring_core::api::CredentialStoreApi;

        let store = keyring_core::mock::Store::new().unwrap();
        let entry = store.build(SERVICE, &session_key(id), None).unwrap();
        (store, entry)
    }

    fn lock(entry: &keyring_core::Entry) {
        entry
            .as_any()
            .downcast_ref::<keyring_core::mock::Cred>()
            .unwrap()
            .set_error(keyring_core::Error::NoStorageAccess(Box::new(
                std::io::Error::other("private platform detail"),
            )));
    }

    #[test]
    fn writing_a_first_session_returns_nothing_to_roll_back_to() {
        let (_store, entry) = mock_entry(7);
        assert_eq!(write_secret(&entry, b"synthetic new"), Ok(None));
        assert_eq!(entry.get_secret().unwrap(), b"synthetic new");
    }

    #[test]
    fn replacing_a_session_returns_the_previous_one_and_rolling_back_restores_it() {
        let (_store, entry) = mock_entry(7);
        entry.set_secret(b"synthetic old").unwrap();
        let previous = write_secret(&entry, b"synthetic new").unwrap();
        assert_eq!(previous.as_deref(), Some(&b"synthetic old"[..]));
        assert_eq!(entry.get_secret().unwrap(), b"synthetic new");

        assert_eq!(restore_secret(&entry, previous.as_deref()), Ok(()));
        assert_eq!(entry.get_secret().unwrap(), b"synthetic old");
    }

    #[test]
    fn rolling_back_a_first_session_deletes_it_and_a_missing_one_is_fine() {
        let (_store, entry) = mock_entry(7);
        write_secret(&entry, b"synthetic new").unwrap();
        assert_eq!(restore_secret(&entry, None), Ok(()));
        assert!(matches!(
            entry.get_secret(),
            Err(keyring_core::Error::NoEntry)
        ));
        assert_eq!(restore_secret(&entry, None), Ok(()), "already gone");
    }

    #[test]
    fn a_locked_keyring_is_not_overwritten_and_reports_only_the_fixed_message() {
        let (_store, entry) = mock_entry(7);
        entry.set_secret(b"synthetic old").unwrap();
        lock(&entry);
        let error = write_secret(&entry, b"synthetic new").unwrap_err();
        assert_eq!(
            error,
            "The system keyring is locked. Unlock it to stay signed in."
        );
        assert!(!error.contains("private platform detail"));
        assert_eq!(entry.get_secret().unwrap(), b"synthetic old");
    }

    #[test]
    fn a_failed_rollback_reports_the_fixed_message() {
        let (_store, entry) = mock_entry(7);
        entry.set_secret(b"synthetic new").unwrap();
        lock(&entry);
        assert_eq!(
            restore_secret(&entry, Some(b"synthetic old")),
            Err("The system keyring is locked. Unlock it to stay signed in.".into())
        );
        assert_eq!(entry.get_secret().unwrap(), b"synthetic new");
    }

    #[tokio::test]
    async fn timed_out_write_restores_previous_value_before_next_store_call() {
        let store = Arc::new(tokio::sync::Semaphore::new(1));
        let value = Arc::new(std::sync::Mutex::new(Some("old")));
        let (release, wait) = std::sync::mpsc::channel();
        let written = value.clone();
        let rolled_back = value.clone();
        let result = with_store_write(
            store.clone(),
            Duration::from_millis(50),
            move || {
                let previous = written.lock().unwrap().replace("new");
                wait.recv().unwrap();
                Ok(previous)
            },
            move |previous| {
                *rolled_back.lock().unwrap() = previous;
                Ok(())
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!(store.available_permits(), 0);
        release.send(()).unwrap();
        let permit = tokio::time::timeout(Duration::from_secs(2), store.acquire())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*value.lock().unwrap(), Some("old"));
        drop(permit);
    }

    #[tokio::test]
    async fn canceled_write_is_rolled_back_and_completed_write_is_kept() {
        let store = Arc::new(tokio::sync::Semaphore::new(1));
        let value = Arc::new(std::sync::Mutex::new(None));
        let (started, started_rx) = tokio::sync::oneshot::channel();
        let (release, wait) = std::sync::mpsc::channel();
        let written = value.clone();
        let rollback = value.clone();
        let pending = tokio::spawn(with_store_write(
            store.clone(),
            Duration::from_secs(2),
            move || {
                let old = written.lock().unwrap().replace("first");
                let _ = started.send(());
                wait.recv().unwrap();
                Ok(old)
            },
            move |old| {
                *rollback.lock().unwrap() = old;
                Ok(())
            },
        ));
        started_rx.await.unwrap();
        pending.abort();
        let _ = pending.await;
        release.send(()).unwrap();
        let permit = tokio::time::timeout(Duration::from_secs(2), store.acquire())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(*value.lock().unwrap(), None);
        drop(permit);
        let written = value.clone();
        let rollback = value.clone();
        with_store_write(
            store,
            Duration::from_secs(2),
            move || Ok(written.lock().unwrap().replace("second")),
            move |old| {
                *rollback.lock().unwrap() = old;
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(*value.lock().unwrap(), Some("second"));
    }

    #[test]
    fn browser_roots_and_profiles_follow_each_platform() {
        let base = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
            .join("target")
            .join(format!("browser-platforms-{}", std::process::id()));
        for (platform, name, chrome, firefox) in [
            (
                BrowserPlatform::Linux,
                "linux",
                "google-chrome",
                ".mozilla/firefox",
            ),
            (BrowserPlatform::Macos, "mac", "Google/Chrome", "Firefox"),
            (
                BrowserPlatform::Windows,
                "windows",
                "Google/Chrome/User Data",
                "Mozilla/Firefox",
            ),
        ] {
            let home = base.join(name).join("home");
            let config = base.join(name).join("config");
            let roaming = base.join(name).join("roaming");
            let dirs = BrowserDirs {
                platform,
                home: home.clone(),
                config: config.clone(),
                roaming: roaming.clone(),
            };
            let chrome_root = config.join(chrome);
            let firefox_root = match platform {
                BrowserPlatform::Linux => home.join(firefox),
                BrowserPlatform::Macos => config.join(firefox),
                BrowserPlatform::Windows => roaming.join(firefox),
            };
            std::fs::create_dir_all(&chrome_root).unwrap();
            std::fs::create_dir_all(&firefox_root).unwrap();
            std::fs::write(
                chrome_root.join("Local State"),
                r#"{"profile":{"info_cache":{"Profile 1":{"name":"Test"}}}}"#,
            )
            .unwrap();
            std::fs::write(
                firefox_root.join("profiles.ini"),
                "[Profile0]\nName=Test\nIsRelative=1\nPath=Profiles/test\n",
            )
            .unwrap();
            assert_eq!(installed_browsers_in(&dirs), vec!["chrome", "firefox"]);
            let profiles = browser_profiles_in(&dirs);
            assert!(
                profiles
                    .iter()
                    .any(|p| p.browser == "chrome" && p.profile.as_deref() == Some("Profile 1"))
            );
            assert!(profiles.iter().any(|p| {
                p.browser == "firefox"
                    && p.profile.as_deref()
                        == Some(
                            firefox_root
                                .join("Profiles/test")
                                .to_string_lossy()
                                .as_ref(),
                        )
            }));
        }
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn typed_local_state_skips_unrelated_sections_and_orders_default_first() {
        let raw = r#"{
            "extensions": {"settings": {"big": {"manifest": {"permissions": ["tabs"]}}}},
            "user_experience_metrics": {"stability": [1, 2, 3, 4]},
            "profile": {
                "info_cache": {
                    "Profile 2": {"gaia_name": "Fallback Name", "user_name": "no-at-sign"},
                    "Default": {"name": "Main", "user_name": "main@example.com"},
                    "Profile 1": {"name": "Work"}
                }
            }
        }"#;
        assert_eq!(
            chromium_profiles(raw),
            vec![
                (
                    "Default".to_owned(),
                    "Main".to_owned(),
                    Some("main@example.com".to_owned()),
                ),
                ("Profile 1".to_owned(), "Work".to_owned(), None),
                ("Profile 2".to_owned(), "Fallback Name".to_owned(), None),
            ]
        );
    }

    #[test]
    fn one_malformed_chromium_profile_does_not_hide_the_others() {
        let raw = r#"{
            "profile": {
                "info_cache": {
                    "Default": {"name": "Main"},
                    "Profile 1": {"name": 17, "gaia_name": ["x"], "user_name": {}},
                    "Profile 2": "not an object",
                    "Profile 3": {"name": null, "gaia_name": "Fallback"}
                }
            }
        }"#;
        assert_eq!(
            chromium_profiles(raw),
            vec![
                ("Default".to_owned(), "Main".to_owned(), None),
                ("Profile 1".to_owned(), "Profile 1".to_owned(), None),
                ("Profile 2".to_owned(), "Profile 2".to_owned(), None),
                ("Profile 3".to_owned(), "Fallback".to_owned(), None),
            ]
        );
        // Without a profile list there is nothing to offer.
        assert!(chromium_profiles(r#"{"profile": {"info_cache": []}}"#).is_empty());
        assert!(chromium_profiles(r#"{"profile": null}"#).is_empty());
        assert!(chromium_profiles("not json").is_empty());
    }

    #[tokio::test]
    async fn timed_out_calls_keep_the_store_permit_until_the_blocking_call_finishes() {
        let store = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let (release, wait) = std::sync::mpsc::channel();
        let timeout = std::time::Duration::from_millis(50);
        let first = with_store_timeout(store.clone(), timeout, move || {
            let _ = wait.recv_timeout(std::time::Duration::from_secs(2));
            Ok(())
        })
        .await;
        let available = store.available_permits();
        let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let second_ran = ran.clone();
        let second = with_store_timeout(store.clone(), timeout, move || {
            second_ran.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        })
        .await;
        release.send(()).unwrap();
        let permit = tokio::time::timeout(std::time::Duration::from_secs(2), store.acquire_owned())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(available, 0);
        assert!(first.is_err() && second.is_err());
        assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
        drop(permit);
    }

    #[test]
    fn chromium_profiles_come_with_their_names_and_accounts() {
        let local_state = r#"{"profile": {"info_cache": {
            "Profile 1": {"name": "Work", "user_name": "me@work.example"},
            "Default": {"name": "Person 1", "user_name": ""}
        }}}"#;
        assert_eq!(
            chromium_profiles(local_state),
            vec![
                ("Default".to_owned(), "Person 1".to_owned(), None),
                (
                    "Profile 1".to_owned(),
                    "Work".to_owned(),
                    Some("me@work.example".to_owned())
                ),
            ]
        );
        assert!(chromium_profiles("{}").is_empty());
    }

    #[test]
    fn firefox_profiles_put_the_default_first() {
        let ini = "[Profile1]\nName=default\nIsRelative=1\nPath=aaaa.default\n\n\
                   [Profile0]\nName=Personal\nIsRelative=1\nPath=bbbb.default-release\n\n\
                   [Profile2]\nName=Elsewhere\nIsRelative=0\nPath=/data/ff\n\n\
                   [Install4F96D1932A9F858E]\nDefault=bbbb.default-release\nLocked=1\n";
        assert_eq!(
            firefox_profiles(ini),
            vec![
                (
                    "bbbb.default-release".to_owned(),
                    "Personal".to_owned(),
                    true
                ),
                ("aaaa.default".to_owned(), "default".to_owned(), true),
                ("/data/ff".to_owned(), "Elsewhere".to_owned(), false),
            ]
        );
    }

    #[test]
    fn a_profile_suggests_a_name_for_its_account() {
        let profile = |name: &str, email: Option<&str>| BrowserProfile {
            browser: "chrome",
            profile: None,
            name: name.to_owned(),
            email: email.map(str::to_owned),
        };
        assert_eq!(
            profile("Person 1", Some("ana@gmail.com")).suggested_name(),
            "ana"
        );
        assert_eq!(profile("Work", None).suggested_name(), "Work");
        assert_eq!(profile("Person 1", None).suggested_name(), "Google Chrome");
        assert_eq!(
            BrowserProfile {
                profile: Some("Profile 2".to_owned()),
                ..profile("x", None)
            }
            .spec(),
            "chrome:Profile 2"
        );
    }

    #[test]
    fn yt_dlp_is_told_the_keyring_and_profile() {
        assert_eq!(ytdl_browser_spec("firefox", "", None), "firefox");
        assert_eq!(
            ytdl_browser_spec("chromium", "GNOMEKEYRING", None),
            "chromium+gnomekeyring"
        );
        assert_eq!(
            ytdl_browser_spec("chromium", "KWALLET6", Some("Profile 1")),
            "chromium+kwallet6:Profile 1"
        );
    }

    #[test]
    fn a_browser_spec_splits_at_the_profile() {
        assert_eq!(split_browser("chromium"), ("chromium".to_owned(), None));
        assert_eq!(
            split_browser("chromium:Profile 1"),
            ("chromium".to_owned(), Some("Profile 1".to_owned()))
        );
    }

    #[test]
    fn the_label_names_the_browser_and_profile() {
        assert_eq!(youtfast_core::model::browser_label("chromium"), "Chromium");
        assert_eq!(
            youtfast_core::model::browser_label("chromium:Profile 1"),
            "Chromium (Profile 1)"
        );
        assert_eq!(youtfast_core::model::browser_label("firefox"), "Firefox");
    }

    const COOKIES: &str = "# Netscape HTTP Cookie File\n\
        # This is a generated file! Do not edit.\n\
        \n\
        .youtube.com\tTRUE\t/\tTRUE\t1790000000\tPREF\tf6=40000000\n\
        #HttpOnly_.youtube.com\tTRUE\t/\tTRUE\t1790000000\tSID\tsid-value\n\
        .youtube.com\tTRUE\t/\tTRUE\t1790000000\tSAPISID\tsapisid/value\n\
        .youtube.com\tTRUE\t/feed\tTRUE\t1790000000\tPATHED\tskipped\n\
        www.youtube.com\tFALSE\t/\tTRUE\t1790000000\tHOSTONLY\tskipped\n\
        .google.com\tTRUE\t/\tTRUE\t1790000000\tNID\tother-site\n";

    #[test]
    fn header_from_cookies_txt() {
        assert_eq!(
            cookie_header(COOKIES).unwrap(),
            "PREF=f6=40000000; SID=sid-value; SAPISID=sapisid/value"
        );
    }

    #[test]
    fn signed_out_cookies_are_refused() {
        let signed_out = ".youtube.com\tTRUE\t/\tTRUE\t1790000000\tPREF\tf6=40000000\n";
        assert!(
            cookie_header(signed_out)
                .unwrap_err()
                .contains("no signed-in")
        );
        assert!(cookie_header("<html>not cookies</html>").is_err());
    }
}
