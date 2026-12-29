//! The interface's handle to a tokio runtime on its own thread.
//!
//! As in Spotifast and ZapFast, the two sides talk only through [`Command`]
//! (interface to runtime) and [`Event`] (runtime to interface), and every
//! event wakes the window. Normal saves run in the background. Account ID
//! reservations and final saves complete before the interface continues.

use context::Context;
use persistence::{PendingWrite, SaveGate};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc,
};
use tokio::sync::{mpsc as async_mpsc, watch};
use youtfast_storage::{downloads::Downloads, library::Library, settings::Settings};
use youtfast_youtube::backoff::{RequestGate, RequestIntent, RequestPermit};

mod commands;
mod context;
mod dispatch;
mod downloads;
mod loading;
mod persistence;
mod protocol;
mod recommendation_cache;
mod recommendation_requests;
mod recommendations;
mod runtime;
mod sessions;
mod sync;
#[cfg(test)]
pub(crate) mod test_support;

pub use protocol::{
    Command, CommentsKey, DeArrowConsent, DownloadControl, DownloadEvent, DownloadJob, Event,
    ForYouRequest, Payload, RecommendationCacheMode, Request, SignInMethod, Slot,
    ThumbnailInterest, ThumbnailRequest, TopicSearchConsent,
};
pub use youtfast_youtube::backoff::Status as YouTubeRequestStatus;

/// Controlled notice for a failed download cleanup.
pub const DOWNLOAD_DELETE_ERROR: &str = "Could not delete the downloaded file.";

pub struct Backend {
    commands: async_mpsc::UnboundedSender<(u64, Command)>,
    events: mpsc::Receiver<(u64, Event)>,
    epoch: std::cell::Cell<u64>,
    youtube_gate: RequestGate,
    waker: egui::Context,
    /// Set by the runtime's memory monitor, read by the interface each frame.
    low_memory: Arc<AtomicBool>,
    library_saves: Arc<watch::Sender<PendingWrite<Library>>>,
    settings_saves: Arc<watch::Sender<PendingWrite<Settings>>>,
    downloads_saves: Arc<watch::Sender<PendingWrite<Downloads>>>,
    library_gate: Arc<SaveGate>,
    settings_gate: Arc<SaveGate>,
    downloads_gate: Arc<SaveGate>,
}

/// An owned frame batch. Handling one event can change the session before
/// the interface asks for the next one.
pub struct PendingEvents(std::vec::IntoIter<(u64, Event)>);

impl PendingEvents {
    pub fn next_for(&mut self, backend: &Backend) -> Option<Event> {
        self.0.find_map(|(epoch, event)| {
            event
                .current(epoch, backend.session_epoch())
                .then_some(event)
        })
    }
}

impl Backend {
    /// The latest memory-pressure sample.
    pub fn memory_pressure(&self) -> bool {
        self.low_memory.load(Ordering::Relaxed)
    }

    pub fn session_epoch(&self) -> u64 {
        self.epoch.get()
    }

    /// mpv starts on the interface thread; admission must be synchronous
    /// with the other transports, without waiting for the runtime.
    pub fn begin_playback(&self, allow_probe: bool) -> Result<RequestPermit, &'static str> {
        let intent = if allow_probe {
            RequestIntent::UserInitiated
        } else {
            RequestIntent::Background
        };
        self.youtube_gate
            .begin(intent)
            .map_err(|_| youtfast_core::privacy::YOUTUBE_RATE_LIMITED)
    }

    pub fn youtube_gate(&self) -> &RequestGate {
        &self.youtube_gate
    }

    pub fn context(&self) -> &egui::Context {
        &self.waker
    }

    pub fn send(&self, command: Command) {
        let command = match command {
            Command::SaveLibrary(library) => {
                self.library_saves.send_modify(|slot| {
                    slot.save_seq = slot.save_seq.wrapping_add(1);
                    slot.value = Some(*library);
                });
                return;
            }
            Command::SyncLibrarySnapshot(library) => {
                self.library_saves.send_modify(|slot| {
                    slot.value = Some(*library);
                });
                return;
            }
            Command::SaveSettings(settings) => {
                self.settings_saves.send_modify(|slot| {
                    slot.save_seq = slot.save_seq.wrapping_add(1);
                    slot.value = Some(*settings);
                });
                return;
            }
            Command::SaveDownloads(downloads) => {
                self.downloads_saves.send_modify(|slot| {
                    slot.save_seq = slot.save_seq.wrapping_add(1);
                    slot.value = Some(*downloads);
                });
                return;
            }
            command => command,
        };
        if command.changes_session() {
            self.epoch.set(self.epoch.get() + 1);
        }
        if self.commands.send((self.epoch.get(), command)).is_err() {
            log::error!("the backend has stopped");
        }
    }

    /// Process authentication failures across the whole batch before
    /// delivering anything, including events that preceded a failure.
    pub fn poll(&self) -> PendingEvents {
        let events: Vec<_> = self
            .events
            .try_iter()
            .filter_map(|(epoch, event)| {
                if !event.current(epoch, self.epoch.get()) {
                    return None;
                }
                let epoch = if matches!(&event, Event::SessionUnavailable { .. }) {
                    // The attempted session is already signed out. Invalidate
                    // the whole pending batch without issuing a user sign-out,
                    // which would also forget the selected account.
                    self.send(Command::ResetSession);
                    self.epoch.get()
                } else if matches!(&event, Event::SignInFailed(_) | Event::SessionExpired(_)) {
                    self.send(Command::SignOut);
                    self.epoch.get()
                } else {
                    epoch
                };
                Some((epoch, event))
            })
            .collect();
        PendingEvents(events.into_iter())
    }
}

#[cfg(test)]
mod tests;
