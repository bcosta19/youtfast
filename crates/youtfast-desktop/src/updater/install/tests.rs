use super::*;
use crate::updater::{RELEASES_URL, UpdateKind, test_root};
use std::io::{Read, Write};
use std::net::TcpListener;

#[cfg(unix)]
#[test]
fn linux_update_verifies_adjacent_candidate_before_replacing_target() {
    let root = test_root("adjacent-verification");
    let _ = std::fs::remove_dir_all(&root);
    let cache = root.join("cache");
    let install = root.join("install");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::create_dir_all(&install).unwrap();
    let source = cache.join("candidate");
    let target = install.join("youtfast");
    std::fs::write(&source, b"#!/bin/sh\nprintf 'youtfast 1.2.3\\n'\n").unwrap();
    std::fs::write(&target, b"old install").unwrap();

    let prepared = prepare_verified_adjacent_file(&source, &target, "1.2.3").unwrap();
    assert_eq!(prepared.parent(), target.parent());
    replace_prepared_file(&prepared, &target).unwrap();
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"#!/bin/sh\nprintf 'youtfast 1.2.3\\n'\n"
    );

    std::fs::write(&source, b"#!/bin/sh\nexit 1\n").unwrap();
    assert!(prepare_verified_adjacent_file(&source, &target, "1.2.3").is_err());
    assert_eq!(
        std::fs::read_dir(&install).unwrap().count(),
        1,
        "failed validation should remove the adjacent temporary candidate"
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        b"#!/bin/sh\nprintf 'youtfast 1.2.3\\n'\n"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn etxtbsy_retry_recovers_transient_busy_without_retrying_other_errors() {
    let mut calls = 0;
    let ok = run_with_etxtbsy_retry(|| {
        calls += 1;
        if calls < 3 {
            Err(std::io::Error::from(std::io::ErrorKind::ExecutableFileBusy))
        } else {
            Ok("verified")
        }
    })
    .unwrap();
    assert_eq!(ok, "verified");
    assert_eq!(calls, 3);

    let mut perm_calls = 0;
    let err = run_with_etxtbsy_retry::<()>(|| {
        perm_calls += 1;
        Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
    })
    .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert_eq!(perm_calls, 1);
}

#[cfg(unix)]
#[test]
fn install_archive_verifies_new_binary_and_replaces_atomically() {
    let root = test_root("install");
    let _ = std::fs::remove_dir_all(&root);
    let pkg_dir = root.join("youtfast-v0.2.1-x86_64-unknown-linux-gnu");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    let candidate = b"#!/bin/sh\ncase \"$0\" in */.youtfast-update-*.tmp) echo youtfast 0.2.1;; *) exit 1;; esac\n";
    std::fs::write(pkg_dir.join("youtfast"), candidate).unwrap();

    let archive_path = root.join("youtfast-v0.2.1-x86_64-unknown-linux-gnu.tar.gz");
    let status = std::process::Command::new("tar")
        .args([
            "-czf",
            &archive_path.to_string_lossy(),
            "-C",
            &root.to_string_lossy(),
            "youtfast-v0.2.1-x86_64-unknown-linux-gnu",
        ])
        .status()
        .unwrap();
    assert!(status.success());

    let target_exe = root.join("installed-youtfast");
    std::fs::write(&target_exe, b"#!/bin/sh\necho youtfast 0.2.0\n").unwrap();
    let archive_bytes = std::fs::read(&archive_path).unwrap();

    install_archive(
        &archive_bytes,
        "youtfast-v0.2.1-x86_64-unknown-linux-gnu.tar.gz",
        "0.2.1",
        &target_exe,
        &root,
    )
    .unwrap();

    assert_eq!(std::fs::read(&target_exe).unwrap(), candidate);
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn install_archive_keeps_existing_binary_when_new_binary_fails_smoke_test() {
    let root = test_root("incompatible");
    let _ = std::fs::remove_dir_all(&root);
    let pkg_dir = root.join("youtfast-v0.2.1-x86_64-unknown-linux-gnu");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::write(pkg_dir.join("youtfast"), b"#!/bin/sh\nexit 127\n").unwrap();

    let archive_path = root.join("youtfast-v0.2.1-x86_64-unknown-linux-gnu.tar.gz");
    let status = std::process::Command::new("tar")
        .args([
            "-czf",
            &archive_path.to_string_lossy(),
            "-C",
            &root.to_string_lossy(),
            "youtfast-v0.2.1-x86_64-unknown-linux-gnu",
        ])
        .status()
        .unwrap();
    assert!(status.success());

    let target_exe = root.join("installed-youtfast");
    std::fs::write(&target_exe, b"#!/bin/sh\necho youtfast 0.2.0\n").unwrap();
    let archive_bytes = std::fs::read(&archive_path).unwrap();

    let err = install_archive(
        &archive_bytes,
        "youtfast-v0.2.1-x86_64-unknown-linux-gnu.tar.gz",
        "0.2.1",
        &target_exe,
        &root,
    )
    .unwrap_err();
    assert_eq!(err, ERROR_INCOMPATIBLE);
    assert_eq!(
        std::fs::read_to_string(&target_exe).unwrap(),
        "#!/bin/sh\necho youtfast 0.2.0\n"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[cfg(unix)]
#[test]
fn install_release_to_rejects_flatpak_and_bad_checksum_without_touching_existing() {
    let root = test_root("end-to-end");
    let _ = std::fs::remove_dir_all(&root);
    let cache = root.join("cache");
    std::fs::create_dir_all(&cache).unwrap();
    let target_exe = root.join("bin/youtfast");
    std::fs::create_dir_all(target_exe.parent().unwrap()).unwrap();
    std::fs::write(&target_exe, b"#!/bin/sh\necho youtfast 0.2.0\n").unwrap();

    let flatpak_release = ReleaseInfo {
            version: "0.2.1".into(),
            kind: UpdateKind::Patch,
            method: InstallMethod::Flatpak,
            install_supported: false,
            changelog: String::new(),
            html_url: RELEASES_URL.into(),
            asset_name: Some("youtfast-v0.2.1-x86_64.flatpak".into()),
            asset_url: Some("https://github.com/bcosta19/youtfast/releases/download/v0.2.1/youtfast-v0.2.1-x86_64.flatpak".into()),
            checksums_url: Some("https://github.com/bcosta19/youtfast/releases/download/v0.2.1/checksums.txt".into()),
        };
    assert_eq!(
        install_release_to(&flatpak_release, &target_exe, &cache).unwrap_err(),
        ERROR_UNSUPPORTED
    );

    let pkg_dir = root.join("youtfast-v0.2.1-x86_64-unknown-linux-gnu");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::write(
        pkg_dir.join("youtfast"),
        b"#!/bin/sh\necho youtfast 0.2.1\n",
    )
    .unwrap();
    let archive_path = root.join("youtfast-v0.2.1-x86_64-unknown-linux-gnu.tar.gz");
    let status = std::process::Command::new("tar")
        .args([
            "-czf",
            &archive_path.to_string_lossy(),
            "-C",
            &root.to_string_lossy(),
            "youtfast-v0.2.1-x86_64-unknown-linux-gnu",
        ])
        .status()
        .unwrap();
    assert!(status.success());
    let archive_bytes = std::fs::read(&archive_path).unwrap();
    let wrong_sha = "0".repeat(64);
    let checksums = format!("{wrong_sha}  youtfast-v0.2.1-x86_64-unknown-linux-gnu.tar.gz\n");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = [0u8; 1024];
            let n = stream.read(&mut req).unwrap();
            let req_text = String::from_utf8_lossy(&req[..n]);
            let body = if req_text.contains("checksums.txt") {
                checksums.as_bytes()
            } else {
                archive_bytes.as_slice()
            };
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body);
        }
    });

    let release = ReleaseInfo {
        version: "0.2.1".into(),
        kind: UpdateKind::Patch,
        method: InstallMethod::LinuxNative,
        install_supported: true,
        changelog: String::new(),
        html_url: RELEASES_URL.into(),
        asset_name: Some("youtfast-v0.2.1-x86_64-unknown-linux-gnu.tar.gz".into()),
        asset_url: Some(format!(
            "http://127.0.0.1:{port}/youtfast-v0.2.1-x86_64-unknown-linux-gnu.tar.gz"
        )),
        checksums_url: Some(format!("http://127.0.0.1:{port}/checksums.txt")),
    };
    let err = install_release_to(&release, &target_exe, &cache).unwrap_err();
    server.join().unwrap();
    assert_eq!(err, ERROR_INTEGRITY);
    assert_eq!(
        std::fs::read_to_string(&target_exe).unwrap(),
        "#!/bin/sh\necho youtfast 0.2.0\n"
    );

    // cleanup_stale_staging removes older pending versions and preserves newer ones.
    let old_pending = cache.join("pending-update/v0.2.0");
    let new_pending = cache.join("pending-update/v0.3.0");
    std::fs::create_dir_all(&old_pending).unwrap();
    std::fs::create_dir_all(&new_pending).unwrap();
    cleanup_stale_staging(&cache, "0.2.1");
    assert!(!old_pending.exists());
    assert!(new_pending.exists());

    let _ = std::fs::remove_dir_all(&root);
}
