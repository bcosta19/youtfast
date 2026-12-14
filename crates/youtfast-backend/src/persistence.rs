//! Serial writes, synchronous reservations and final saves share each file's gate.

use crate::{Backend, Context, Event};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::watch;
use youtfast_storage::{downloads::Downloads, library::Library, paths::Dirs, settings::Settings};

#[derive(Default)]
pub(super) struct SaveGate(std::sync::Mutex<bool>);

impl SaveGate {
    fn lock(&self) -> std::sync::MutexGuard<'_, bool> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn write(
        &self,
        final_save: bool,
        save: impl FnOnce() -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        let mut closed = self.lock();
        if *closed {
            return Ok(());
        }
        *closed = final_save;
        save()
    }
}

/// Snapshot published over a watch channel to a [`writer`] task. `save_seq`
/// increments only on mutations that require disk persistence, so
/// [`crate::Command::SyncLibrarySnapshot`] can update the live in-memory snapshot for
/// device sync without scheduling a redundant JSON write.
#[derive(Clone)]
pub(crate) struct PendingWrite<T> {
    pub(crate) save_seq: u64,
    pub(crate) value: Option<T>,
}

impl<T> Default for PendingWrite<T> {
    fn default() -> Self {
        Self {
            save_seq: 0,
            value: None,
        }
    }
}

impl Backend {
    pub fn save_final(&self, library: &Library, settings: &Settings, dirs: &Dirs) {
        if let Err(error) = self
            .library_gate
            .write(true, || library.save(&dirs.library()))
        {
            log::error!("could not save the library: {error}");
        }
        if let Err(error) = self
            .settings_gate
            .write(true, || settings.save(&dirs.settings()))
        {
            log::error!("could not save the settings: {error}");
        }
    }

    /// Persists the library's new account id before any credential can use it.
    ///
    /// # Errors
    ///
    /// Returns a write error if the reservation cannot be saved or the library is closed.
    pub fn save_account_reservation(&self, library: &Library, dirs: &Dirs) -> std::io::Result<()> {
        let closed = self.library_gate.lock();
        if *closed {
            return Err(std::io::Error::other("library is closed"));
        }
        library.save(&dirs.library())?;
        self.library_saves.send_modify(|slot| {
            slot.save_seq = slot.save_seq.wrapping_add(1);
            slot.value = Some(library.clone());
        });
        Ok(())
    }

    pub fn save_downloads_final(&self, downloads: &Downloads, dirs: &Dirs) {
        if let Err(error) = self
            .downloads_gate
            .write(true, || downloads.save(&dirs.downloads()))
        {
            log::error!("could not save the downloads: {error}");
        }
    }
}

/// Subscribe before returning the handle: a save sent during startup must wake its writer.
pub(super) struct Writers {
    library_snapshots: watch::Receiver<PendingWrite<Library>>,
    settings_snapshots: watch::Receiver<PendingWrite<Settings>>,
    downloads_snapshots: watch::Receiver<PendingWrite<Downloads>>,
    library_gate: Arc<SaveGate>,
    settings_gate: Arc<SaveGate>,
    downloads_gate: Arc<SaveGate>,
}

impl Writers {
    pub(super) fn subscribe(backend: &Backend) -> Self {
        Self {
            library_snapshots: backend.library_saves.subscribe(),
            settings_snapshots: backend.settings_saves.subscribe(),
            downloads_snapshots: backend.downloads_saves.subscribe(),
            library_gate: backend.library_gate.clone(),
            settings_gate: backend.settings_gate.clone(),
            downloads_gate: backend.downloads_gate.clone(),
        }
    }

    pub(super) fn spawn(self, context: &Context) {
        tokio::spawn(writer(
            context.clone(),
            "library",
            context.dirs.library(),
            self.library_snapshots,
            self.library_gate,
            Library::save,
        ));
        tokio::spawn(writer(
            context.clone(),
            "settings",
            context.dirs.settings(),
            self.settings_snapshots,
            self.settings_gate,
            Settings::save,
        ));
        tokio::spawn(writer(
            context.clone(),
            "downloads",
            context.dirs.downloads(),
            self.downloads_snapshots,
            self.downloads_gate,
            Downloads::save,
        ));
    }
}

/// How long a save waits for more saves to pile up behind it: a burst —
/// a video's open, its details and its finish can be seconds apart —
/// writes once, not once each. `on_exit` saves directly, so this delay
/// never puts the last state at risk.
const SAVE_DEBOUNCE: std::time::Duration = std::time::Duration::from_secs(1);

/// Writes the newest snapshot of one file, one write at a time: saves sent
/// during a write collapse into the next, and an older snapshot never
/// lands after a newer one. `what` names the file ("library"); a failed
/// write is logged and shown.
async fn writer<T: Clone + Send + Sync + 'static>(
    context: Context,
    what: &'static str,
    path: PathBuf,
    mut snapshots: watch::Receiver<PendingWrite<T>>,
    gate: Arc<SaveGate>,
    save: fn(&T, &Path) -> std::io::Result<()>,
) {
    let mut written_seq = 0u64;
    while snapshots.changed().await.is_ok() {
        if snapshots.borrow_and_update().save_seq == written_seq {
            continue;
        }
        tokio::time::sleep(SAVE_DEBOUNCE).await;
        let (seq, value) = {
            let guard = snapshots.borrow_and_update();
            (guard.save_seq, guard.value.clone())
        };
        if seq == written_seq {
            continue;
        }
        written_seq = seq;
        let Some(value) = value else {
            continue;
        };
        let path = path.clone();
        let gate = gate.clone();
        let latest = snapshots.clone();
        match tokio::task::spawn_blocking(move || {
            gate.write(false, || {
                // A synchronous account reservation may already have saved a newer snapshot.
                if latest.borrow().save_seq == seq {
                    save(&value, &path)?;
                }
                Ok(())
            })
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(error)) => {
                log::error!("could not save the {what}: {error}");
                context.send(Event::Notice(format!("Could not save the {what}: {error}")));
            }
            Err(error) => log::error!("saving the {what} failed: {error}"),
        }
    }
}

#[cfg(test)]
mod tests;
