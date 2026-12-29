//! Recommendations made on this computer, for Home's For you when the
//! account has none to give (signed out, or its history paused): the
//! videos YouTube lists as related to what was watched lately, ranked.
//!
//! A video watched recently and to its end counts more as a seed; a
//! related video counts more the higher YouTube placed it, the more seeds
//! list it, and when its channel is one the user follows or watches
//! often. What was already watched is left out, and no channel takes more
//! than its share of the top.

use std::collections::{HashMap, HashSet};

use youtfast_core::model::{Channel, Video};
use youtfast_storage::library::{Library, Watched};
use youtfast_storage::settings::{
    RecommendationChannels, RecommendationDuration, RecommendationPriority, RecommendationTopic,
    Recommendations, recommendation_terms,
};

/// How many watched videos seed the list: each costs a details request.
pub const SEEDS: usize = 12;
/// At most this many of one channel in each round of the ranking before the
/// others get their turn.
const PER_CHANNEL: usize = 2;
/// Number of eligible watches considered for channel affinity.
const AFFINITY_WATCHES: usize = 200;
/// How long the list is.
const KEPT: usize = 80;

/// A video watched lately and how much it says about the user's taste.
#[derive(Clone, Debug, PartialEq)]
pub struct Seed {
    pub id: String,
    pub weight: f64,
}

/// What the ranking knows about the user besides the seeds.
#[derive(Clone, Debug, Default)]
pub struct Taste {
    /// Ids not to recommend: the whole history.
    pub watched: HashSet<String>,
    /// How much each channel is liked (subscribed, watched often), 0 to 1.
    pub channels: HashMap<String, f64>,
    /// Hidden video ids not to recommend.
    pub hidden_videos: HashSet<String>,
    /// Blocked channel ids not to recommend.
    pub blocked_channels: HashSet<String>,
}

/// The seeds: the latest distinct videos of the history, not Shorts or
/// live streams (their related lists are about the moment), weighed by
/// how recent they are and how much of them was watched.
pub fn seeds(history: &[Watched]) -> Vec<Seed> {
    seeds_filtered(history, |_| false)
}

/// Like [`seeds`], skipping videos hidden or from channels blocked in `library`.
pub fn seeds_for_library(library: &Library) -> Vec<Seed> {
    seeds_filtered(library.history(), |video| library.is_hidden(video))
}

/// Whether the device history has any video that can seed recommendations.
pub fn has_eligible_history(library: &Library) -> bool {
    eligible_watches(library.history(), |video| library.is_hidden(video))
        .next()
        .is_some()
}

fn eligible_watches(
    history: &[Watched],
    is_hidden: impl Fn(&Video) -> bool,
) -> impl Iterator<Item = &Watched> {
    history.iter().filter(move |watched| {
        !watched.video.short && !watched.video.live && !is_hidden(&watched.video)
    })
}

fn seeds_filtered(history: &[Watched], is_hidden: impl Fn(&Video) -> bool) -> Vec<Seed> {
    let mut seen = HashSet::new();
    eligible_watches(history, is_hidden)
        .filter(|watched| seen.insert(watched.video.id.clone()))
        .take(SEEDS)
        .enumerate()
        .map(|(rank, watched)| {
            let recency = 1.0 / (1.0 + rank as f64 * 0.25);
            // Finished counts whole and a part left is how far it got; with
            // neither, how much was watched is unknown.
            let watched_part = match watched.video.duration {
                _ if watched.finished => 1.0,
                Some(duration) if duration > 0.0 && watched.position > 0.0 => {
                    (watched.position / duration).clamp(0.2, 1.0)
                }
                _ => 0.8,
            };
            Seed {
                id: watched.video.id.clone(),
                weight: recency * watched_part,
            }
        })
        .collect()
}

/// The channels the user cares for: subscribed ones fully, the others by
/// how often the history has them.
pub fn taste(history: &[Watched], subscriptions: &[Channel]) -> Taste {
    taste_filtered(history, subscriptions, |_| false, |_| false)
}

fn taste_filtered(
    history: &[Watched],
    subscriptions: &[Channel],
    excluded_watch: impl Fn(&Video) -> bool,
    blocked_channel: impl Fn(&str) -> bool,
) -> Taste {
    let mut counts: HashMap<String, f64> = HashMap::new();
    let recent = history
        .iter()
        .filter(|watched| !excluded_watch(&watched.video))
        .take(AFFINITY_WATCHES);
    for watched in recent {
        if let Some(channel) = &watched.video.channel_id {
            *counts.entry(channel.clone()).or_default() += 1.0;
        }
    }
    let most = counts.values().copied().fold(1.0, f64::max);
    for count in counts.values_mut() {
        *count /= most;
    }
    for channel in subscriptions {
        if !blocked_channel(&channel.id) {
            counts.insert(channel.id.clone(), 1.0);
        }
    }
    Taste {
        watched: history
            .iter()
            .map(|watched| watched.video.id.clone())
            .collect(),
        channels: counts,
        hidden_videos: HashSet::new(),
        blocked_channels: HashSet::new(),
    }
}

/// Like [`taste`], populated with `library`'s hidden videos and blocked channels.
pub fn taste_for_library(library: &Library) -> Taste {
    let mut t = taste_filtered(
        library.history(),
        library.subscriptions(),
        |video| library.is_hidden(video),
        |id| library.is_channel_blocked(id),
    );
    t.hidden_videos = library.hidden_videos().iter().cloned().collect();
    t.blocked_channels = library
        .blocked_channels()
        .iter()
        .map(|channel| channel.id.clone())
        .collect();
    t
}

/// The ranked list from each seed's weight and its related videos, in
/// YouTube's order.
pub fn rank(related: &[(f64, Vec<Video>)], taste: &Taste) -> Vec<Video> {
    rank_with(related, taste, &Recommendations::default(), 0)
}

pub fn rank_with(
    related: &[(f64, Vec<Video>)],
    taste: &Taste,
    preferences: &Recommendations,
    now: i64,
) -> Vec<Video> {
    rank_combined(related, &[] as &[Vec<Video>], taste, preferences, now)
}

/// Ranks history-based related videos together with explicit topic search
/// buckets, interleaving active topics with history so one watched niche does
/// not crowd out chosen topics.
pub fn rank_combined<H: AsRef<[Video]>, T: AsRef<[Video]>>(
    history: &[(f64, H)],
    topics: &[T],
    taste: &Taste,
    preferences: &Recommendations,
    now: i64,
) -> Vec<Video> {
    let muted: Vec<_> = recommendation_terms(&preferences.muted)
        .map(str::to_lowercase)
        .collect();
    let interests: Vec<_> = recommendation_terms(&preferences.interests)
        .map(str::to_lowercase)
        .collect();

    let history_ranked = rank_history(history, taste, preferences, &muted, &interests, now);
    let (topic_ranked, active_topics) =
        rank_topics(topics, taste, preferences, &muted, &interests, now);

    if topic_ranked.is_empty() {
        return history_ranked;
    }
    if history_ranked.is_empty() {
        return finish_lane(topic_ranked, preferences.channels);
    }

    let topics_per_history = if active_topics >= 2 { 2 } else { 1 };
    let merged = interleave_lanes(
        topic_ranked,
        history_ranked,
        topics_per_history,
        preferences.channels,
    );
    if preferences.channels == RecommendationChannels::Discover {
        merged
    } else {
        spread(merged)
    }
}

fn rank_history<H: AsRef<[Video]>>(
    related: &[(f64, H)],
    taste: &Taste,
    preferences: &Recommendations,
    muted: &[String],
    interests: &[String],
    now: i64,
) -> Vec<Video> {
    // Track best single-seed score separately from extra-seed agreement so one
    // repeatedly watched channel cannot overpower every filter preference.
    let need_topic_text = !preferences.topics.is_empty() || !interests.is_empty();
    let mut scores: HashMap<String, (f64, f64, Video, Option<String>)> = HashMap::new();
    for (weight, videos) in related {
        for (place, video) in videos.as_ref().iter().enumerate() {
            let Some(title_lower) =
                is_candidate(video, taste, preferences.duration, muted, need_topic_text)
            else {
                continue;
            };
            let score = weight / (1.0 + place as f64 * 0.15);
            scores
                .entry(video.id.clone())
                .and_modify(|(best, extra, _, _)| {
                    if score > *best {
                        *extra += *best;
                        *best = score;
                    } else {
                        *extra += score;
                    }
                })
                .or_insert((score, 0.0, video.clone(), title_lower));
        }
    }
    let ranked: Vec<(f64, Video)> = scores
        .into_values()
        .map(|(best, extra, video, title_lower)| {
            let base = best + 0.35 * extra;
            let mult = channel_multiplier(&video, taste, preferences.channels)
                * topic_multiplier(
                    &video,
                    title_lower.as_deref(),
                    &preferences.topics,
                    interests,
                )
                * priority_multiplier(&video, preferences.priority, now);
            (base * mult, video)
        })
        .collect();
    finish_scored_lane(ranked, preferences.channels)
}

fn rank_topics<T: AsRef<[Video]>>(
    topics: &[T],
    taste: &Taste,
    preferences: &Recommendations,
    muted: &[String],
    interests: &[String],
    now: i64,
) -> (Vec<Video>, usize) {
    let need_topic_text = !preferences.topics.is_empty() || !interests.is_empty();
    let mut lanes: Vec<std::collections::VecDeque<Video>> = topics
        .iter()
        .map(|videos| {
            let mut seen = HashSet::new();
            let ranked: Vec<(f64, Video)> = videos
                .as_ref()
                .iter()
                .enumerate()
                .filter_map(|(place, video)| {
                    let title_lower =
                        is_candidate(video, taste, preferences.duration, muted, need_topic_text)?;
                    if !seen.insert(video.id.clone()) {
                        return None;
                    }
                    let base = 1.0 / (1.0 + place as f64 * 0.15);
                    let mult = channel_multiplier(video, taste, preferences.channels)
                        * topic_multiplier(
                            video,
                            title_lower.as_deref(),
                            &preferences.topics,
                            interests,
                        )
                        * priority_multiplier(video, preferences.priority, now);
                    Some((base * mult, video.clone()))
                })
                .collect();
            finish_scored_lane(ranked, preferences.channels).into()
        })
        .collect();
    let active_topics = lanes.iter().filter(|lane| !lane.is_empty()).count();

    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    loop {
        let mut progressed = false;
        for lane in &mut lanes {
            while let Some(video) = lane.pop_front() {
                if seen_ids.insert(video.id.clone()) {
                    out.push(video);
                    progressed = true;
                    break;
                }
            }
        }
        if !progressed {
            break;
        }
    }
    (out, active_topics)
}

fn finish_scored_lane(
    mut ranked: Vec<(f64, Video)>,
    channels: RecommendationChannels,
) -> Vec<Video> {
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    finish_lane(
        ranked.into_iter().map(|(_, video)| video).collect(),
        channels,
    )
}

fn finish_lane(mut ranked: Vec<Video>, channels: RecommendationChannels) -> Vec<Video> {
    if channels == RecommendationChannels::Discover {
        let mut seen_channels = HashSet::new();
        ranked.retain(|video| {
            video
                .channel_id
                .as_ref()
                .is_none_or(|id| seen_channels.insert(id.clone()))
        });
        return ranked.into_iter().take(KEPT).collect();
    }
    spread(ranked)
}

fn interleave_lanes(
    topics: Vec<Video>,
    history: Vec<Video>,
    topics_per_history: usize,
    channels: RecommendationChannels,
) -> Vec<Video> {
    let limit = if channels == RecommendationChannels::Discover {
        KEPT
    } else {
        topics.len() + history.len()
    };
    let mut topic_iter = topics.into_iter();
    let mut history_iter = history.into_iter();
    let mut seen_ids = HashSet::new();
    let mut seen_channels = HashSet::new();
    let mut out = Vec::with_capacity(limit.min(KEPT));

    let mut next_video = |iter: &mut std::vec::IntoIter<Video>| -> Option<Video> {
        for video in iter.by_ref() {
            if !seen_ids.insert(video.id.clone()) {
                continue;
            }
            if channels == RecommendationChannels::Discover
                && let Some(channel_id) = &video.channel_id
                && !seen_channels.insert(channel_id.clone())
            {
                continue;
            }
            return Some(video);
        }
        None
    };

    while out.len() < limit {
        let mut progressed = false;
        for _ in 0..topics_per_history {
            if out.len() >= limit {
                break;
            }
            if let Some(video) = next_video(&mut topic_iter) {
                out.push(video);
                progressed = true;
            }
        }
        if out.len() < limit
            && let Some(video) = next_video(&mut history_iter)
        {
            out.push(video);
            progressed = true;
        }
        if !progressed {
            break;
        }
    }
    out
}

fn matches_terms_lower(text_lower: &str, terms: &[String]) -> bool {
    !terms.is_empty() && terms.iter().any(|term| text_lower.contains(term))
}

fn matches_preset_keywords_lower(text_lower: &str, topics: &[RecommendationTopic]) -> bool {
    !topics.is_empty()
        && topics.iter().any(|topic| {
            topic
                .keywords()
                .iter()
                .any(|keyword| matches_keyword_boundary(text_lower, keyword))
        })
}

fn matches_keyword_boundary(text_lower: &str, keyword: &str) -> bool {
    let require_end_boundary = keyword.chars().count() <= 3 || keyword.contains(' ');
    let mut offset = 0;
    while let Some(pos) = text_lower[offset..].find(keyword) {
        let start = offset + pos;
        let end = start + keyword.len();
        let before_ok = text_lower[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_ok = !require_end_boundary
            || text_lower[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        let step = text_lower[start..].chars().next().map_or(1, char::len_utf8);
        offset = start + step;
    }
    false
}

/// Whether this search page can contribute any candidates to the ranker.
pub fn has_eligible_candidates(
    videos: &[Video],
    taste: &Taste,
    preferences: &Recommendations,
) -> bool {
    let muted: Vec<_> = recommendation_terms(&preferences.muted)
        .map(str::to_lowercase)
        .collect();
    videos
        .iter()
        .any(|video| is_candidate(video, taste, preferences.duration, &muted, false).is_some())
}

/// Returns `Some(title_lower)` when `video` passes filters (and lowercases its
/// title at most once when either muted terms or topic preferences need it).
fn is_candidate(
    video: &Video,
    taste: &Taste,
    duration: RecommendationDuration,
    muted: &[String],
    need_topic_text: bool,
) -> Option<Option<String>> {
    if video.short
        || !matches_duration(video, duration)
        || taste.watched.contains(&video.id)
        || taste.hidden_videos.contains(&video.id)
        || video
            .channel_id
            .as_deref()
            .is_some_and(|id| taste.blocked_channels.contains(id))
    {
        return None;
    }
    if muted.is_empty() && !need_topic_text {
        return Some(None);
    }
    let title_lower = video.title.to_lowercase();
    if !muted.is_empty() && matches_terms_lower(&title_lower, muted) {
        return None;
    }
    Some(Some(title_lower))
}

fn channel_multiplier(video: &Video, taste: &Taste, channels: RecommendationChannels) -> f64 {
    let liked = video
        .channel_id
        .as_ref()
        .and_then(|channel| taste.channels.get(channel))
        .copied()
        .unwrap_or(0.0);
    match channels {
        RecommendationChannels::Balanced => 1.0 + 0.5 * liked,
        RecommendationChannels::Discover if video.channel_id.is_some() && liked == 0.0 => 2.0,
        RecommendationChannels::Discover if liked > 0.0 => 0.35,
        RecommendationChannels::Discover => 1.0,
        RecommendationChannels::Familiar if liked > 0.0 => 1.0 + 2.0 * liked,
        RecommendationChannels::Familiar => 0.65,
    }
}

fn matches_topic_text(text: &str, topics: &[RecommendationTopic], interests: &[String]) -> bool {
    if topics.is_empty() && interests.is_empty() {
        return false;
    }
    let lower = text.to_lowercase();
    matches_terms_lower(&lower, interests) || matches_preset_keywords_lower(&lower, topics)
}

fn topic_multiplier(
    video: &Video,
    title_lower: Option<&str>,
    topics: &[RecommendationTopic],
    interests: &[String],
) -> f64 {
    if topics.is_empty() && interests.is_empty() {
        return 1.0;
    }
    let owned_lower;
    let title_lower = match title_lower {
        Some(lower) => lower,
        None => {
            owned_lower = video.title.to_lowercase();
            &owned_lower
        }
    };
    let matched = matches_terms_lower(title_lower, interests)
        || matches_preset_keywords_lower(title_lower, topics)
        || video
            .channel
            .as_deref()
            .is_some_and(|channel| matches_topic_text(channel, topics, interests));
    if matched { 2.0 } else { 1.0 }
}

fn matches_duration(video: &Video, duration: RecommendationDuration) -> bool {
    let Some(seconds) = video
        .duration
        .filter(|&seconds| !video.live && seconds.is_finite() && seconds > 0.0)
    else {
        return duration == RecommendationDuration::Any;
    };
    match duration {
        RecommendationDuration::Any => true,
        RecommendationDuration::Short => seconds < 240.0,
        RecommendationDuration::Medium => (240.0..=1200.0).contains(&seconds),
        RecommendationDuration::Long => seconds > 1200.0,
    }
}

fn priority_multiplier(video: &Video, priority: RecommendationPriority, now: i64) -> f64 {
    match priority {
        RecommendationPriority::Balanced => 1.0,
        RecommendationPriority::Recent => {
            video
                .published_at
                .filter(|&date| date <= now)
                .map_or(0.7, |date| {
                    let age_days = now.saturating_sub(date) as f64 / 86_400.0;
                    0.5 + 2.5 / (1.0 + age_days / 14.0)
                })
        }
        RecommendationPriority::FewerViews => video.views.map_or(0.8, |views| {
            let log_views = (views as f64 + 10.0).log10();
            (3.1 - 0.36 * log_views).clamp(0.45, 2.8)
        }),
    }
}

/// The ranking with no channel taking more than [`PER_CHANNEL`] places of
/// each stretch: a channel's later videos wait for the next round.
fn spread(ranked: Vec<Video>) -> Vec<Video> {
    let mut rounds: Vec<Vec<Video>> = Vec::new();
    let mut taken: HashMap<String, usize> = HashMap::new();
    for video in ranked {
        // A video whose channel is unknown is its own: grouping them all
        // as one would push most of them down.
        let channel = video.channel_id.clone().unwrap_or_else(|| video.id.clone());
        let count = taken.entry(channel).or_default();
        let round = *count / PER_CHANNEL;
        *count += 1;
        if rounds.len() <= round {
            rounds.resize_with(round + 1, Vec::new);
        }
        rounds[round].push(video);
    }
    rounds.into_iter().flatten().take(KEPT).collect()
}

#[cfg(test)]
mod tests;
