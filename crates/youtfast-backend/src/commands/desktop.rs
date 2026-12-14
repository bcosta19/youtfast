use crate::{Context, Event};
use youtfast_core::model::Video;
use youtfast_desktop::updater::{ReleaseInfo, UpdateKind};
use youtfast_i18n::Locale;

pub(super) async fn set_alerts_every(context: &Context, minutes: u32) {
    // Replace the timer: an abort is safe for a task that only
    // sleeps and sends.
    let mut guard = context.alerts_timer.lock().await;
    if let Some(timer) = guard.take() {
        timer.abort();
    }
    if minutes > 0 {
        let context = context.clone();
        *guard = Some(tokio::spawn(async move {
            // The first check comes soon after start, not only
            // after a full interval.
            tokio::time::sleep(std::time::Duration::from_secs(60)).await;
            context.send(Event::CheckAlerts);
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(u64::from(minutes) * 60)).await;
                context.send(Event::CheckAlerts);
            }
        }));
    }
}

pub(super) fn notify(videos: Vec<Video>, language: Locale) {
    // notify-rust's zbus backend blocks on D-Bus; off the runtime.
    tokio::task::spawn_blocking(move || {
        let (summary, body) = youtfast_logic::alerts::notify_text(&videos, language);
        if let Err(error) = notify_rust::Notification::new()
            .appname("YouTFast")
            .summary(&summary)
            .body(&body)
            .icon("youtfast")
            .show()
        {
            log::warn!("the desktop notification failed: {error}");
        }
    });
}

pub(super) async fn check_for_updates(context: &Context, manual: bool) {
    let result = tokio::task::spawn_blocking(youtfast_desktop::updater::check_latest)
        .await
        .unwrap_or_else(|_| Err("Could not check for updates. Retry later.".to_owned()));
    if result.is_err() {
        log::warn!("update check failed");
    }
    context.send(Event::UpdateChecked {
        result: result.map(|release| release.map(Box::new)),
        manual,
    });
}

pub(super) async fn set_update_schedule(context: &Context, enabled: bool) {
    let mut guard = context.update_timer.lock().await;
    if let Some(timer) = guard.take() {
        timer.abort();
    }
    if enabled {
        let context = context.clone();
        *guard = Some(tokio::spawn(async move {
            const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(12 * 60 * 60);
            loop {
                tokio::time::sleep(CHECK_EVERY).await;
                context.send(Event::CheckUpdates);
            }
        }));
    }
}

pub(super) async fn install_update(context: &Context, release: Box<ReleaseInfo>, auto: bool) {
    let cache_dir = context.dirs.cache.clone();
    let to_install = (*release).clone();
    let result = tokio::task::spawn_blocking(move || {
        youtfast_desktop::updater::install_release(&to_install, &cache_dir)
    })
    .await
    .unwrap_or_else(|_| Err("Could not install the update on this system.".to_owned()));
    if result.is_err() {
        log::warn!("update installation failed");
    } else {
        log::info!("updated youtfast");
    }
    context.send(Event::UpdateInstalled {
        release,
        auto,
        result,
    });
}

pub(super) fn notify_update(
    version: String,
    kind: UpdateKind,
    auto_installed: bool,
    language: Locale,
) {
    tokio::task::spawn_blocking(move || {
        let (summary, body) =
            youtfast_desktop::updater::notify_update_text(&version, kind, auto_installed, language);
        if let Err(error) = notify_rust::Notification::new()
            .appname("YouTFast")
            .summary(&summary)
            .body(&body)
            .icon("youtfast")
            .show()
        {
            log::warn!("the desktop notification failed: {error}");
        }
    });
}
