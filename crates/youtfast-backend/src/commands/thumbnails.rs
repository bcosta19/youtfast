use crate::{Context, DeArrowConsent, Event, ThumbnailRequest, downloads};

/// Waiting for a semaphore or a blocking worker does not authorize a request:
/// consent is checked again once `turn` is granted.
async fn dearrow_request<T: Send + 'static>(
    turn: Result<tokio::sync::SemaphorePermit<'_>, tokio::sync::AcquireError>,
    consent: &DeArrowConsent,
    request: impl FnOnce() -> T + Send + 'static,
) -> Option<Result<T, tokio::task::JoinError>> {
    let _turn = turn.ok()?;
    if !consent.is_current() {
        return None;
    }
    let consent = consent.clone();
    tokio::task::spawn_blocking(move || consent.is_current().then(request))
        .await
        .transpose()
}

pub(super) fn dearrow(context: Context, video_id: String, consent: DeArrowConsent) {
    tokio::spawn(async move {
        let lookup = video_id.clone();
        let turn = context.dearrow_sem.acquire().await;
        let Some(result) = dearrow_request(turn, &consent, move || {
            youtfast_youtube::dearrow::branding(&lookup)
        })
        .await
        else {
            return;
        };
        let branding = match result {
            Ok(Ok(branding)) => Some(branding),
            Ok(Err(error)) => {
                log::warn!("{error}");
                None
            }
            Err(error) => {
                log::warn!("the DeArrow lookup stopped: {error}");
                None
            }
        };
        if !consent.is_current() {
            return;
        }
        context.send(Event::DeArrow {
            video_id,
            consent,
            branding,
        });
    });
}

pub(super) fn dearrow_thumbnails(
    context: &Context,
    urls: Vec<ThumbnailRequest>,
    consent: DeArrowConsent,
) {
    for (url, _, mut interest) in urls {
        let task = url.clone();
        let context = context.clone();
        let consent = consent.clone();
        tokio::spawn(async move {
            // As with ordinary thumbnails, an image scrolled away
            // leaves the queue; a transfer under way completes.
            let turn = tokio::select! {
                biased;
                _ = interest.changed() => {
                    context.send(Event::ThumbnailCancelled(url));
                    return;
                }
                turn = context.thumb_sem.acquire() => turn,
            };
            let Some(result) = dearrow_request(turn, &consent, move || {
                youtfast_youtube::thumbs::fetch_in_memory(&task)
            })
            .await
            else {
                return;
            };
            if !consent.is_current() {
                return;
            }
            let result = result.unwrap_or(Err(youtfast_youtube::thumbs::Failure::Network));
            if let Err(reason) = &result {
                log::warn!("{}", reason.code());
            }
            context.send(Event::DeArrowThumbnail {
                url,
                consent,
                result,
            });
        });
    }
}

pub(super) fn cache(context: &Context, urls: Vec<ThumbnailRequest>) {
    let dir = context.dirs.cache.join("thumbnails");
    for (url, refresh, mut interest) in urls {
        if youtfast_youtube::thumbs::is_memory_only(&url) {
            continue;
        }
        if !context.thumb_pending.lock().unwrap().insert(url.clone()) {
            continue;
        }
        let path = youtfast_youtube::thumbs::path(&dir, &url);
        let context = context.clone();
        tokio::spawn(async move {
            let cancelled = || {
                context.thumb_pending.lock().unwrap().remove(&url);
                context.send(Event::ThumbnailCancelled(url.clone()));
            };
            // A kept file answers at once: only downloads wait for
            // a turn, so a page's cached thumbnails never queue
            // behind its new ones.
            let download_thumbs = context.dirs.download_thumbnails();
            let lookup = if refresh {
                youtfast_youtube::thumbs::CacheLookup::Miss
            } else {
                let path = path.clone();
                let url_for_saved = url.clone();
                let saved_dir = download_thumbs.clone();
                let _turn = tokio::select! {
                    biased;
                    _ = interest.changed() => return cancelled(),
                    turn = context.thumb_disk_sem.acquire() => turn,
                };
                tokio::task::spawn_blocking(move || {
                    match youtfast_youtube::thumbs::lookup_cached(&path) {
                        hit @ youtfast_youtube::thumbs::CacheLookup::Hit(_) => hit,
                        other => {
                            match downloads::lookup_saved_thumbnail(&saved_dir, &url_for_saved) {
                                hit @ youtfast_youtube::thumbs::CacheLookup::Hit(_) => hit,
                                _ => other,
                            }
                        }
                    }
                })
                .await
                .unwrap_or(youtfast_youtube::thumbs::CacheLookup::Miss)
            };
            let result = match lookup {
                youtfast_youtube::thumbs::CacheLookup::Hit(bytes) => Ok(bytes),
                lookup @ (youtfast_youtube::thumbs::CacheLookup::Miss
                | youtfast_youtube::thumbs::CacheLookup::Corrupt) => {
                    let _permit = tokio::select! {
                        biased;
                        _ = interest.changed() => return cancelled(),
                        turn = context.thumb_sem.acquire() => turn,
                    };
                    let task = url.clone();
                    let gate = context.rp.gate().clone();
                    let thumb_youtube = context.thumb_youtube.clone();
                    let needs_repair =
                        refresh || matches!(lookup, youtfast_youtube::thumbs::CacheLookup::Corrupt);
                    let fetched = tokio::task::spawn_blocking(move || {
                        thumb_youtube.fetch(&gate, &task, || {
                            if needs_repair {
                                youtfast_youtube::thumbs::load_or_fetch(&task, &path, refresh)
                            } else {
                                youtfast_youtube::thumbs::fetch(&task, &path)
                            }
                        })
                    })
                    .await
                    .unwrap_or(Err(youtfast_youtube::thumbs::Failure::Network));
                    if fetched.is_err() {
                        let url_for_saved = url.clone();
                        let saved = tokio::task::spawn_blocking(move || {
                            downloads::lookup_saved_thumbnail(&download_thumbs, &url_for_saved)
                        })
                        .await
                        .unwrap_or(youtfast_youtube::thumbs::CacheLookup::Miss);
                        match saved {
                            youtfast_youtube::thumbs::CacheLookup::Hit(bytes) => Ok(bytes),
                            _ => fetched,
                        }
                    } else {
                        fetched
                    }
                }
            };
            if let Err(reason) = &result {
                log::warn!("{}", reason.code());
            }
            context.thumb_pending.lock().unwrap().remove(&url);
            context.send(Event::Thumbnail { url, result });
        });
    }
}

#[cfg(test)]
mod tests;
