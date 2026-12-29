//! New-upload alerts: the timer asks the same sources as the home feed,
//! the app turns "what is newer than the last look" into a list, and
//! desktop notifications say what arrived since the last notification.
//!
//! YouTube's own notifications have no API; this checks subscriptions on
//! a timer instead.

use std::cmp::Reverse;
use std::collections::HashSet;
use youtfast_core::model::Video;
use youtfast_i18n::{Locale, format as trf, gettext as tr};
use youtfast_storage::library::{ALERT_IDS_LIMIT, Library};

/// At most this many unseen uploads are kept.
const ALERT_LIMIT: usize = 100;

/// How far behind the last notification an upload first found now is still
/// told: sources answer late and their ages are rounded. Older ones (a channel
/// just followed, another account's feed) are listed without a notification.
const LATE: i64 = 86_400;

/// What a check found. Ids are newest first.
pub struct Found {
    /// Unseen uploads, newest first, deduped.
    pub new: Vec<Video>,
    /// The ones a desktop notification should name.
    pub to_notify: Vec<Video>,
    /// The seen/notified stamps to store.
    pub seen_at: i64,
    pub notified_at: Option<i64>,
    /// Ids to remember as seen: what the stamp already covered when the
    /// library had no ids yet.
    pub seen_ids: Vec<String>,
    /// Ids to remember as told about, whether or not they were named.
    pub notified_ids: Vec<String>,
}

/// Splits `videos` into the unseen and the not-yet-notified, and moves
/// the stamps. The first run only sets `seen_at`: a brand-new user is
/// not buried under weeks of uploads.
///
/// The ids `library` remembers decide what was seen and told: a
/// `published_at` estimated from a relative age moves on every load, so it
/// can pass a stamp by itself.
pub fn compute(mut videos: Vec<Video>, library: &Library, now: i64) -> Option<Found> {
    let known = |ids: &'_ [String]| ids.iter().cloned().collect::<HashSet<String>>();
    let seen = known(library.alerts_seen_ids());
    let notified = known(library.alerts_notified_ids());
    // A first run, or a library from before ids were kept.
    let no_ids = seen.is_empty() && notified.is_empty();
    let first_run = library.alerts_seen_at.is_none();
    let seen_at = library.alerts_seen_at.unwrap_or(now);
    // Newest first, deduped by id (the feed and the shelf may repeat).
    videos.sort_by_key(|video| Reverse(video.published_at));
    let mut listed = HashSet::new();
    videos.retain(|video| video.published_at.is_some() && listed.insert(video.id.clone()));
    let (mut new, old): (Vec<Video>, Vec<Video>) = videos.into_iter().partition(|video| {
        !first_run && video.published_at > Some(seen_at) && !seen.contains(&video.id)
    });
    let seen_ids = if no_ids {
        old.into_iter()
            .take(ALERT_IDS_LIMIT)
            .map(|video| video.id)
            .collect()
    } else {
        Vec::new()
    };
    let notified_ids = new.iter().map(|video| video.id.clone()).collect();
    new.truncate(ALERT_LIMIT);
    let floor = library.alerts_notified_at.unwrap_or(seen_at);
    let reach = if no_ids {
        floor
    } else {
        floor.saturating_sub(LATE)
    };
    let to_notify: Vec<Video> = new
        .iter()
        .filter(|video| video.published_at > Some(reach) && !notified.contains(&video.id))
        .cloned()
        .collect();
    // Only what is told now moves the floor: an estimate drifting upwards
    // must not hide a later upload.
    let newest_told = to_notify.first().and_then(|video| video.published_at);
    Some(Found {
        new,
        to_notify,
        seen_at,
        notified_at: Some(newest_told.map_or(floor, |at| at.max(floor))),
        seen_ids,
        notified_ids,
    })
}

/// The desktop notification's summary and body.
pub fn notify_text(videos: &[Video], locale: Locale) -> (String, String) {
    let fallback = tr(locale, "A channel");
    match videos {
        [] => (String::new(), String::new()),
        [video] => {
            let channel = video.channel.as_deref().unwrap_or(&fallback);
            (
                trf(locale, "{channel} uploaded", &[("channel", channel)]),
                video.title.clone(),
            )
        }
        _ => {
            let shown: Vec<String> = videos
                .iter()
                .take(3)
                .map(|video| {
                    format!(
                        "{}: {}",
                        video.channel.as_deref().unwrap_or(&fallback),
                        video.title
                    )
                })
                .collect();
            let mut body = shown.join("\n");
            let rest = videos.len() - shown.len();
            if rest > 0 {
                let rest_str = rest.to_string();
                body.push('\n');
                body.push_str(&trf(
                    locale,
                    "and {count} more",
                    &[("count", rest_str.as_str())],
                ));
            }
            let total_str = videos.len().to_string();
            (
                trf(
                    locale,
                    "{count} new videos",
                    &[("count", total_str.as_str())],
                ),
                body,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: &str, seconds: i64) -> Video {
        Video {
            published_at: Some(seconds),
            ..Video::from_id(id.to_owned())
        }
    }

    fn stamped(seen_at: Option<i64>, notified_at: Option<i64>) -> Library {
        let mut library = Library::default();
        library.alerts_seen_at = seen_at;
        library.alerts_notified_at = notified_at;
        library
    }

    #[test]
    fn the_first_run_only_starts_the_clock() {
        let found = compute(vec![at("a", 100)], &stamped(None, None), 500).unwrap();
        assert!(found.new.is_empty());
        assert!(found.to_notify.is_empty());
        assert_eq!(found.seen_at, 500);
        assert_eq!(found.seen_ids, ["a"]);
    }

    #[test]
    fn a_remembered_id_stays_quiet_when_its_estimate_moves_later() {
        let mut library = stamped(Some(100), Some(200));
        library.remember_alerts_notified(["told"]);
        library.remember_alerts_seen(["visited"]);
        let page = vec![at("told", 900), at("visited", 800), at("fresh", 300)];
        let found = compute(page, &library, 1000).unwrap();
        let ids = |videos: &[Video]| videos.iter().map(|v| v.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&found.new), ["told", "fresh"]);
        assert_eq!(ids(&found.to_notify), ["fresh"]);
        // The drifted estimate does not raise the floor past later uploads.
        assert_eq!(found.notified_at, Some(300));
    }

    #[test]
    fn a_late_upload_behind_the_last_notification_is_told_once() {
        let mut library = stamped(Some(100), Some(300_000));
        library.remember_alerts_seen(["old"]);
        library.remember_alerts_notified(["told"]);
        // Within a day of the last notification, and long before it.
        let page = vec![at("late", 299_990), at("months", 150)];
        let found = compute(page, &library, 300_100).unwrap();
        assert_eq!(found.new.len(), 2);
        assert_eq!(found.to_notify.len(), 1);
        assert_eq!(found.to_notify[0].id, "late");
        assert_eq!(
            found.notified_at,
            Some(300_000),
            "the floor never moves back"
        );
        library.remember_alerts_notified(found.notified_ids.iter().map(String::as_str));
        // Both estimates drift past the floor: neither is told again.
        let page = vec![at("late", 300_050), at("months", 300_040)];
        let found = compute(page, &library, 300_200).unwrap();
        assert!(found.to_notify.is_empty());
    }

    #[test]
    fn a_library_without_ids_takes_what_its_stamps_covered_as_known() {
        let mut library = stamped(Some(100), Some(300));
        let page = vec![at("fresh", 400), at("told", 290), at("seen", 90)];
        let found = compute(page, &library, 1000).unwrap();
        assert_eq!(found.to_notify.len(), 1);
        assert_eq!(found.to_notify[0].id, "fresh");
        assert_eq!(found.seen_ids, ["seen"]);
        library.remember_alerts_seen(found.seen_ids.iter().map(String::as_str));
        library.remember_alerts_notified(found.notified_ids.iter().map(String::as_str));
        let page = vec![at("fresh", 900), at("told", 800), at("seen", 700)];
        let found = compute(page, &library, 1000).unwrap();
        assert!(found.to_notify.is_empty());
        assert_eq!(found.new.len(), 2, "the seen one stays seen");
    }

    #[test]
    fn uploads_past_the_list_are_not_told_when_it_shrinks() {
        let page = |range: std::ops::Range<i64>| {
            range
                .map(|index| at(&format!("v{index:03}"), 1000 + index))
                .collect::<Vec<_>>()
        };
        let mut library = stamped(Some(0), None);
        library.remember_alerts_seen(["old"]);
        let found = compute(page(0..150), &library, 2000).unwrap();
        assert_eq!(found.to_notify.len(), ALERT_LIMIT);
        library.remember_alerts_notified(found.notified_ids.iter().map(String::as_str));
        let found = compute(page(0..60), &library, 2000).unwrap();
        assert!(found.to_notify.is_empty());
    }

    /// Runs a check and stores what it found, as the app does.
    fn check(library: &mut Library, page: Vec<Video>, now: i64) -> usize {
        let found = compute(page, library, now).unwrap();
        library.alerts_seen_at = Some(found.seen_at);
        library.alerts_notified_at = found.notified_at;
        library.remember_alerts_seen(found.seen_ids.iter().map(String::as_str));
        library.remember_alerts_notified(found.notified_ids.iter().map(String::as_str));
        found.to_notify.len()
    }

    #[test]
    fn a_page_longer_than_the_memory_is_told_once() {
        let page = || {
            (0..600)
                .map(|index| at(&format!("v{index:03}"), 1000 + index))
                .collect::<Vec<_>>()
        };
        let mut library = stamped(Some(100), Some(200));
        library.remember_alerts_seen(["old"]);
        assert_eq!(check(&mut library, page(), 2000), ALERT_LIMIT);
        let kept = library.alerts_notified_ids().to_vec();
        for now in 2001..2010 {
            assert_eq!(check(&mut library, page(), now), 0);
        }
        assert_eq!(library.alerts_notified_ids(), kept, "nothing to save again");
        // One more upload is told alone, and the page stays known.
        let mut longer = page();
        longer.push(at("fresh", 1700));
        assert_eq!(check(&mut library, longer, 2010), 1);
        assert_eq!(check(&mut library, page(), 2011), 0);
    }

    #[test]
    fn a_library_that_started_empty_still_tells_late_uploads() {
        let mut library = Library::default();
        assert_eq!(check(&mut library, Vec::new(), 100), 0);
        assert_eq!(check(&mut library, vec![at("a", 400)], 500), 1);
        let page = vec![at("a", 400), at("b", 390)];
        assert_eq!(check(&mut library, page, 510), 1);
    }

    #[test]
    fn new_and_notified_split_at_the_stamps() {
        let page = vec![at("a", 500), at("b", 300), at("c", 100)];
        let found = compute(page, &stamped(Some(200), Some(300)), 900).unwrap();
        // `new` is everything after the last look: a and b.
        assert_eq!(
            found
                .new
                .iter()
                .map(|video| video.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        // `to_notify` only what's newer than the last notification.
        assert_eq!(
            found
                .to_notify
                .iter()
                .map(|video| video.id.as_str())
                .collect::<Vec<_>>(),
            ["a"]
        );
        // And the stamp advances to the newest seen.
        assert_eq!(found.notified_at, Some(500));
    }

    #[test]
    fn repeats_and_overflow_are_trimmed() {
        let mut page: Vec<Video> = (0..150)
            .map(|index| at(&format!("v{index:03}"), index))
            .collect();
        page.push(at("v000", 0));
        let found = compute(page, &stamped(Some(0), None), 1000).unwrap();
        assert_eq!(found.new.len(), ALERT_LIMIT);
        // Newest first.
        assert_eq!(found.new[0].id, "v149");
    }

    #[test]
    fn notify_text_is_compact() {
        let mut one = at("a", 1);
        one.channel = Some("Chan".to_owned());
        one.title = "Title".to_owned();
        assert_eq!(
            notify_text(&[one], Locale::English),
            ("Chan uploaded".to_owned(), "Title".to_owned())
        );
        let five: Vec<Video> = (0..5)
            .map(|index| {
                let mut video = at(&format!("v{index}"), index);
                video.channel = Some(format!("Ch{index}"));
                video.title = format!("T{index}");
                video
            })
            .collect();
        let (summary, body) = notify_text(&five, Locale::English);
        assert_eq!(summary, "5 new videos");
        assert!(body.contains("and 2 more"));
        let (summary, body) = notify_text(&five, Locale::PortugueseBrazil);
        assert_eq!(summary, "5 novos vídeos");
        assert!(body.contains("e mais 2"));
        // The language choice only changes the notification's own wording.
        assert!(body.contains("Ch0: T0"));
    }
}
