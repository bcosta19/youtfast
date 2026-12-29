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

#[test]
fn account_errors_written_here_reach_the_interface_unchanged() {
    use youtfast_core::privacy::safe_error;

    for message in [
        cookie_header("<html>not cookies</html>").unwrap_err(),
        cookie_header("").unwrap_err(),
        "Could not run Python for yt-dlp.".to_owned(),
    ] {
        assert_eq!(safe_error(&message), message);
    }
}
