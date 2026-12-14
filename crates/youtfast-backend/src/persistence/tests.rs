use super::*;
use crate::{Command, test_support, tests::scoped_backend};
use std::sync::mpsc;

#[test]
fn sync_library_snapshot_updates_memory_without_dirtying_disk_writer() {
    let (backend, _, _) = scoped_backend(0);
    let mut rx = backend.library_saves.subscribe();
    backend.send(Command::SyncLibrarySnapshot(Box::default()));
    {
        let guard = rx.borrow_and_update();
        assert_eq!(guard.save_seq, 0);
        assert!(guard.value.is_some());
    }
    backend.send(Command::SaveLibrary(Box::default()));
    let guard = rx.borrow_and_update();
    assert_eq!(guard.save_seq, 1);
}

#[test]
fn a_reserved_id_is_on_disk_before_sign_in_and_rejected_if_the_library_cannot_be_saved() {
    let (backend, _, mut incoming) = scoped_backend(0);
    let fixture = test_support::Fixture::new("account-reservation");
    let dirs = fixture.dirs();
    let mut library = Library::default();
    assert_eq!(library.reserve_account_id(), Some(1));
    std::fs::create_dir_all(dirs.library()).unwrap();
    assert!(backend.save_account_reservation(&library, &dirs).is_err());
    assert!(backend.library_saves.borrow().value.is_none());
    assert!(incoming.try_recv().is_err());
    std::fs::remove_dir(dirs.library()).unwrap();
    assert_eq!(library.reserve_account_id(), Some(2));
    backend.save_account_reservation(&library, &dirs).unwrap();
    assert_eq!(
        Library::load(&dirs.library()).unwrap().reserve_account_id(),
        Some(3)
    );

    backend.save_final(&library, &Settings::default(), &dirs);
    assert_eq!(library.reserve_account_id(), Some(3));
    assert!(backend.save_account_reservation(&library, &dirs).is_err());
    assert_eq!(
        Library::load(&dirs.library()).unwrap().reserve_account_id(),
        Some(3)
    );
}

#[test]
fn the_final_save_waits_for_an_old_write_and_rejects_later_old_snapshots() {
    let gate = Arc::new(SaveGate::default());
    let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/../.."))
        .join("target")
        .join(format!(
            "final-save-{}-{}.json",
            std::process::id(),
            youtfast_core::util::now()
        ));
    let (started, ready) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    let old_gate = gate.clone();
    let old_path = path.clone();
    let old = std::thread::spawn(move || {
        old_gate.write(false, || {
            started.send(()).unwrap();
            wait.recv().unwrap();
            youtfast_storage::paths::write_atomic(&old_path, b"old")
        })
    });
    ready
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    let final_gate = gate.clone();
    let final_path = path.clone();
    let final_write = std::thread::spawn(move || {
        final_gate.write(true, || {
            youtfast_storage::paths::write_atomic(&final_path, b"final")
        })
    });
    release.send(()).unwrap();
    old.join().unwrap().unwrap();
    final_write.join().unwrap().unwrap();
    gate.write(false, || {
        youtfast_storage::paths::write_atomic(&path, b"queued-old")
    })
    .unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"final");
    std::fs::remove_file(path).unwrap();
}
