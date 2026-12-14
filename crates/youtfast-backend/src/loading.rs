//! One watched load per slot; replacing the task also aborts its outstanding work.

use crate::{Context, Event, Payload, Request, Slot, recommendations};
use std::time::Duration;
use tokio::time::Instant;
use youtfast_core::model::PageItems;
use youtfast_youtube::innertube;

/// A load may not outlive this: a request that never answers shows the
/// listing as failed, with a fixed message, rather than a spinner forever.
pub(super) const LOAD_DEADLINE: Duration = Duration::from_secs(60);

/// The deadline of a load. The feed has none: it reads the RSS of every device
/// subscription, eight at a time, so a cold cache of a large Takeout outgrows
/// any fixed minute, and each channel already answers its own failure.
fn deadline_of(request: &Request) -> Option<Duration> {
    match request {
        Request::Feed { .. } => None,
        _ => Some(LOAD_DEADLINE),
    }
}

/// Fixed failure texts: they never echo the payload, which a panic message of
/// a dependency can carry.
const LOAD_NO_ANSWER: &str = "the listing's task stopped before an answer";
pub(super) const LOAD_OVERDUE: &str = "the listing's task outlived its minute";

/// Aborts the load it watches when dropped. Dropping the watcher (the slot's
/// request was superseded and its task aborted) is what stops the load.
struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Runs `future` in its own task and answers its result, a panic (an
/// `unwrap` on a missing line in a response, say) or an overdue load with a
/// failure whose text carries no payload. Every ending sends the
/// `Event::Loaded`: the interface is never left loading forever.
///
/// Only builds that unwind (development builds and tests) ever see the
/// panic arm: the release build sets `panic = "abort"`, so there a panic
/// ends the process before the task can report it. What a release build
/// gets from this is the deadline.
///
/// The outcome of the inner task is only inspected after a completion: the
/// watcher aborts what still runs when it itself is dropped (also on the
/// deadline), so a superseded slot's load stops with its watcher's abort.
pub(super) async fn watched<R: Send + 'static>(
    future: impl Future<Output = Result<R, String>> + Send + 'static,
    deadline: Option<Instant>,
) -> Result<R, String> {
    let load_task = tokio::spawn(future);
    // A named `let` keeps it alive to the end of the scope, when the abort of
    // an unfinished load (also one stopped by the deadline) is asked for.
    let _watcher = AbortOnDrop(load_task.abort_handle());
    let outcome = match deadline {
        Some(deadline) => tokio::time::timeout_at(deadline, load_task).await,
        None => Ok(load_task.await),
    };
    match outcome {
        // The load's own failure keeps its controlled text.
        Ok(Ok(Ok(answer))) => Ok(answer),
        Ok(Ok(Err(error))) => Err(error),
        Ok(Err(_)) => {
            log::error!("a load task panicked; its payload stays hidden");
            Err(LOAD_NO_ANSWER.to_owned())
        }
        Err(_) => {
            log::warn!("a load task outlived its deadline");
            Err(LOAD_OVERDUE.to_owned())
        }
    }
}

pub(super) fn start(
    context: &Context,
    slot: Slot,
    generation: u64,
    request: Request,
    allow_probe: bool,
) {
    let worker = context.clone();
    let mut loader = context.clone();
    if allow_probe {
        loader.rp = loader.rp.for_user_request();
    }
    log::debug!("loading {slot:?} started");
    let deadline = deadline_of(&request).map(|duration| Instant::now() + duration);
    let task = tokio::spawn(async move {
        // Watched: a load that never answers still answers the
        // interface, and so does a panic where builds unwind
        // (`watched`).
        let partial_worker = worker.clone();
        let result = watched(
            async move {
                load(
                    &loader,
                    request,
                    deadline,
                    &partial_worker,
                    slot,
                    generation,
                )
                .await
            },
            deadline,
        )
        .await;
        if let Err(error) = &result {
            log::warn!("loading {slot:?} failed: {error}");
        }
        worker.send(Event::Loaded {
            slot,
            generation,
            result,
        });
    });
    // The slot's older request still on its way is now useless.
    if let Some(previous) = context.loads.lock().unwrap().insert(slot, task) {
        previous.abort();
    }
}

async fn load(
    context: &Context,
    request: Request,
    deadline: Option<Instant>,
    worker: &Context,
    slot: Slot,
    generation: u64,
) -> Result<Payload, String> {
    let rp = &context.rp;
    let text = innertube::text;
    Ok(match request {
        Request::Search { query, options } => {
            let (items, channel_meta, more) =
                innertube::search_filtered_with_meta(rp, &query, options).await?;
            Payload::Search {
                items,
                channel_meta,
                more,
            }
        }
        Request::MoreSearch { more, kind } => {
            let (items, channel_meta, more) = match kind {
                innertube::SearchKind::Videos => {
                    let (items, more) = innertube::more_videos(rp, &more).await?;
                    (PageItems::Videos(items), Vec::new(), more)
                }
                innertube::SearchKind::Channels => {
                    let (items, meta, more) = innertube::more_channels_with_meta(rp, &more).await?;
                    (PageItems::Channels(items), meta, more)
                }
                innertube::SearchKind::Playlists => {
                    let (items, more) = innertube::more_playlists(rp, &more).await?;
                    (PageItems::Playlists(items), Vec::new(), more)
                }
            };
            Payload::More {
                items,
                channel_meta,
                more,
            }
        }
        Request::Feed { channels, account } => {
            let (videos, more) = innertube::feed(rp, channels, account, &context.rss).await?;
            Payload::Feed { videos, more }
        }
        Request::ForYou(request) => {
            return recommendations::for_you(context, *request, deadline, worker, slot, generation)
                .await;
        }
        Request::MoreFeed(more)
        | Request::MoreVideos(more)
        | Request::More {
            more,
            playlists: false,
        } => {
            let (videos, next) = innertube::more_videos(rp, &more).await?;
            Payload::More {
                items: PageItems::Videos(videos),
                channel_meta: Vec::new(),
                more: next,
            }
        }
        Request::Shorts { channels } => {
            rp.check_paused().map_err(text)?;
            Payload::Videos(innertube::channel_shorts(rp, channels, 6).await)
        }
        Request::Alerts { channels, account } => {
            let (videos, _) = innertube::feed(rp, channels, account, &context.rss).await?;
            Payload::Feed { videos, more: None }
        }
        Request::Subscriptions => {
            let (items, channel_meta, more) =
                innertube::subscriptions_with_meta(rp).await.map_err(text)?;
            Payload::Channels {
                items,
                channel_meta,
                more,
            }
        }
        Request::MoreSubscriptions(more) => {
            let (items, channel_meta, next) = innertube::more_channels_with_meta(rp, &more).await?;
            Payload::More {
                items: PageItems::Channels(items),
                channel_meta,
                more: next,
            }
        }
        Request::History => {
            let (items, more) = innertube::history(rp).await.map_err(text)?;
            Payload::History { items, more }
        }
        Request::MoreHistory(more) => {
            let (items, next) = innertube::more_history(rp, &more).await?;
            Payload::More {
                items: PageItems::History(items),
                channel_meta: Vec::new(),
                more: next,
            }
        }
        Request::WatchLater => {
            let (items, more) = innertube::watch_later(rp).await.map_err(text)?;
            Payload::VideoList { items, more }
        }
        Request::Liked => {
            let (items, more) = innertube::liked(rp).await.map_err(text)?;
            Payload::VideoList { items, more }
        }
        Request::Playlists => {
            let (items, more) = innertube::playlists(rp).await.map_err(text)?;
            Payload::Playlists { items, more }
        }
        Request::Playlist(id) => {
            let (details, items, more) = innertube::playlist_details(rp, &id).await?;
            Payload::PlaylistPage {
                details: Box::new(details),
                items,
                more,
            }
        }
        Request::ChannelTab { id, tab, order } => match tab {
            youtfast_core::model::ChannelTab::Playlists => {
                let (header, items, more) = innertube::channel_playlists_page(rp, &id).await?;
                Payload::ChannelPage {
                    header: Box::new(header),
                    items: PageItems::Playlists(items),
                    more,
                }
            }
            _ => {
                let (header, items, more) = innertube::channel_tab(rp, &id, &tab, order).await?;
                Payload::ChannelPage {
                    header: Box::new(header),
                    items: PageItems::Videos(items),
                    more,
                }
            }
        },
        Request::ChannelAbout { id, needs_header } => {
            let (header, about) = innertube::channel_about(rp, &id, needs_header).await?;
            Payload::About {
                header: header.map(Box::new),
                about: Box::new(about),
            }
        }
        Request::More {
            more,
            playlists: true,
        }
        | Request::MorePlaylists(more) => {
            let (items, next) = innertube::more_playlists(rp, &more).await?;
            Payload::More {
                items: PageItems::Playlists(items),
                channel_meta: Vec::new(),
                more: next,
            }
        }
    })
}

#[cfg(test)]
mod tests;
