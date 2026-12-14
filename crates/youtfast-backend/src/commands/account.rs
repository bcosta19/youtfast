use crate::{Context, Event};
use youtfast_core::model::Rating;
use youtfast_youtube::innertube;

pub(super) async fn mark_watched(context: &Context, id: String, session: u64) {
    if session != context.epoch {
        return;
    }
    let _turn = context.account_writes.lock().await;
    match tokio::time::timeout(
        std::time::Duration::from_secs(20),
        innertube::mark_watched(&context.rp, &id),
    )
    .await
    {
        Ok(Ok(())) => context.send(Event::HistoryMarked),
        _ => log::warn!("history: playback report failed"),
    }
}

pub(super) async fn load_rating(context: &Context, id: String) {
    let result = innertube::rating(&context.rp, &id).await;
    if let Err(error) = &result {
        log::warn!("loading the rating of {id} failed: {error}");
    }
    context.send(Event::Rating { id, result });
}

pub(super) async fn rate(context: &Context, id: String, rating: Rating, previous: Rating) {
    // One change at a time, in the order clicked.
    let _turn = context.account_writes.lock().await;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        innertube::rate(&context.rp, &id, rating),
    )
    .await
    .unwrap_or_else(|_| Err("YouTube did not answer in time.".to_owned()));
    match result {
        Ok(()) => context.send(Event::RateSucceeded { id, rating }),
        Err(error) => {
            log::warn!("rating {id} failed: {error}");
            context.send(Event::RateFailed {
                id,
                previous,
                error,
            });
        }
    }
}

pub(super) async fn save_targets(context: &Context, id: String) {
    let result = innertube::save_targets(&context.rp, &id).await;
    if let Err(error) = &result {
        log::warn!("loading the save menu of {id} failed: {error}");
    }
    context.send(Event::SaveTargets { id, result });
}

pub(super) async fn set_saved(context: &Context, id: String, playlist: String, saved: bool) {
    let _turn = context.account_writes.lock().await;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(20),
        innertube::set_saved(&context.rp, &id, &playlist, saved),
    )
    .await
    .unwrap_or_else(|_| Err("YouTube did not answer in time.".to_owned()));
    match result {
        Ok(()) => context.send(Event::SaveSucceeded {
            id,
            playlist,
            saved,
        }),
        Err(error) => {
            log::warn!("saving {id} to {playlist} failed: {error}");
            context.send(Event::SaveFailed {
                id,
                playlist,
                saved,
                error,
            });
        }
    }
}
