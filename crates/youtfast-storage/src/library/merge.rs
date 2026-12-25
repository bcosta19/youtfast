//! Last-Write-Wins merges of each synced collection, used by `Library::merge_sync`.

use std::collections::{HashMap, HashSet};

use super::{DevicePlaylist, HIDDEN_VIDEOS_LIMIT, HISTORY_LIMIT, PLAYLISTS_LIMIT, Watched};
use crate::sync::SyncMetadata;
use youtfast_core::model::{Channel, Video};

fn max_opt(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.max(y)),
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn lww_alive(added: Option<i64>, removed: Option<i64>) -> bool {
    match (added, removed) {
        (Some(a), Some(r)) => a > r,
        (Some(_), None) => true,
        (None, _) => false,
    }
}

fn merge_video_fields(preferred: &mut Video, fallback: &Video) {
    preferred.complete_from(fallback);
    if preferred.channel_avatar.is_none() {
        preferred
            .channel_avatar
            .clone_from(&fallback.channel_avatar);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn merge_channel_set(
    local_list: &[Channel],
    local_added: &HashMap<String, i64>,
    local_removed: &HashMap<String, i64>,
    inc_list: &[Channel],
    inc_added: &HashMap<String, i64>,
    inc_removed: &HashMap<String, i64>,
    sort_by_name: bool,
    limit: usize,
) -> (Vec<Channel>, HashMap<String, i64>, HashMap<String, i64>) {
    let local_map: HashMap<&str, (usize, &Channel)> = local_list
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), (i, c)))
        .collect();
    let inc_map: HashMap<&str, (usize, &Channel)> = inc_list
        .iter()
        .enumerate()
        .map(|(i, c)| (c.id.as_str(), (i, c)))
        .collect();
    let mut ids: HashSet<&str> = HashSet::new();
    ids.extend(local_map.keys().copied());
    ids.extend(inc_map.keys().copied());
    ids.extend(local_removed.keys().map(String::as_str));
    ids.extend(inc_removed.keys().map(String::as_str));

    struct Entry {
        channel: Channel,
        add_ts: i64,
        local_idx: usize,
        inc_idx: usize,
    }

    let mut entries = Vec::new();
    let mut new_added = HashMap::new();
    let mut new_removed = HashMap::new();

    for id in ids {
        if id.trim().is_empty() {
            continue;
        }
        let local_item = local_map.get(id).copied();
        let inc_item = inc_map.get(id).copied();
        let local_add = local_item.map(|_| local_added.get(id).copied().unwrap_or(0));
        let inc_add = inc_item.map(|_| inc_added.get(id).copied().unwrap_or(0));
        let best_add = max_opt(local_add, inc_add);
        let best_rem = max_opt(local_removed.get(id).copied(), inc_removed.get(id).copied());
        if lww_alive(best_add, best_rem) {
            let add_ts = best_add.unwrap_or(0);
            let (channel, local_idx, inc_idx) = match (local_item, inc_item) {
                (Some((li, lch)), Some((ii, ich))) => {
                    let mut chosen = if inc_add > local_add && !ich.name.trim().is_empty() {
                        ich.clone()
                    } else {
                        lch.clone()
                    };
                    if chosen.name.trim().is_empty() && !ich.name.trim().is_empty() {
                        chosen.name.clone_from(&ich.name);
                    }
                    if chosen.avatar.is_none() {
                        chosen.avatar.clone_from(&lch.avatar);
                    }
                    (chosen, li, ii)
                }
                (Some((li, lch)), None) => (lch.clone(), li, usize::MAX),
                (None, Some((ii, ich))) => (ich.clone(), usize::MAX, ii),
                (None, None) => unreachable!(),
            };
            entries.push(Entry {
                channel,
                add_ts,
                local_idx,
                inc_idx,
            });
        } else if let Some(rem) = best_rem {
            new_removed.insert(id.to_owned(), rem);
        }
    }

    if sort_by_name {
        entries.sort_by(|a, b| {
            a.channel
                .name
                .to_lowercase()
                .cmp(&b.channel.name.to_lowercase())
                .then_with(|| a.channel.id.cmp(&b.channel.id))
        });
        entries.truncate(limit);
    } else {
        entries.sort_by(|a, b| {
            a.add_ts
                .cmp(&b.add_ts)
                .then_with(|| a.local_idx.cmp(&b.local_idx))
                .then_with(|| a.inc_idx.cmp(&b.inc_idx))
                .then_with(|| a.channel.id.cmp(&b.channel.id))
        });
        if entries.len() > limit {
            entries.drain(..entries.len() - limit);
        }
    }

    let mut channels = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.add_ts > 0 {
            new_added.insert(entry.channel.id.clone(), entry.add_ts);
        }
        channels.push(entry.channel);
    }
    crate::sync::bound_tombstones(&mut new_removed, crate::sync::TOMBSTONES_LIMIT);
    (channels, new_added, new_removed)
}

pub(super) fn merge_watch_later_set(
    local_list: &[Video],
    local_added: &HashMap<String, i64>,
    local_removed: &HashMap<String, i64>,
    inc_list: &[Video],
    inc_added: &HashMap<String, i64>,
    inc_removed: &HashMap<String, i64>,
) -> (Vec<Video>, HashMap<String, i64>, HashMap<String, i64>) {
    let local_map: HashMap<&str, (usize, &Video)> = local_list
        .iter()
        .enumerate()
        .map(|(i, v)| (v.id.as_str(), (i, v)))
        .collect();
    let inc_map: HashMap<&str, (usize, &Video)> = inc_list
        .iter()
        .enumerate()
        .map(|(i, v)| (v.id.as_str(), (i, v)))
        .collect();
    let mut ids: HashSet<&str> = HashSet::new();
    ids.extend(local_map.keys().copied());
    ids.extend(inc_map.keys().copied());
    ids.extend(local_removed.keys().map(String::as_str));
    ids.extend(inc_removed.keys().map(String::as_str));

    struct Entry {
        video: Video,
        add_ts: i64,
        local_idx: usize,
        inc_idx: usize,
    }

    let mut entries = Vec::new();
    let mut new_added = HashMap::new();
    let mut new_removed = HashMap::new();

    for id in ids {
        if id.trim().is_empty() {
            continue;
        }
        let local_item = local_map.get(id).copied();
        let inc_item = inc_map.get(id).copied();
        let local_add = local_item.map(|_| local_added.get(id).copied().unwrap_or(0));
        let inc_add = inc_item.map(|_| inc_added.get(id).copied().unwrap_or(0));
        let best_add = max_opt(local_add, inc_add);
        let best_rem = max_opt(local_removed.get(id).copied(), inc_removed.get(id).copied());
        if lww_alive(best_add, best_rem) {
            let add_ts = best_add.unwrap_or(0);
            let (video, local_idx, inc_idx) = match (local_item, inc_item) {
                (Some((li, lv)), Some((ii, iv))) => {
                    let mut merged = if inc_add > local_add {
                        let mut v = iv.clone();
                        merge_video_fields(&mut v, lv);
                        v
                    } else {
                        let mut v = lv.clone();
                        merge_video_fields(&mut v, iv);
                        v
                    };
                    if merged.channel_avatar.is_none() {
                        merged.channel_avatar.clone_from(&lv.channel_avatar);
                    }
                    (merged, li, ii)
                }
                (Some((li, lv)), None) => (lv.clone(), li, usize::MAX),
                (None, Some((ii, iv))) => (iv.clone(), usize::MAX, ii),
                (None, None) => unreachable!(),
            };
            entries.push(Entry {
                video,
                add_ts,
                local_idx,
                inc_idx,
            });
        } else if let Some(rem) = best_rem {
            new_removed.insert(id.to_owned(), rem);
        }
    }

    entries.sort_by(|a, b| {
        b.add_ts
            .cmp(&a.add_ts)
            .then_with(|| a.local_idx.cmp(&b.local_idx))
            .then_with(|| a.inc_idx.cmp(&b.inc_idx))
            .then_with(|| a.video.id.cmp(&b.video.id))
    });
    entries.truncate(crate::backup::WATCH_LATER_LIMIT);

    let mut videos = Vec::with_capacity(entries.len());
    for entry in entries {
        if entry.add_ts > 0 {
            new_added.insert(entry.video.id.clone(), entry.add_ts);
        }
        videos.push(entry.video);
    }
    crate::sync::bound_tombstones(&mut new_removed, crate::sync::TOMBSTONES_LIMIT);
    (videos, new_added, new_removed)
}

pub(super) struct MergedHistory {
    pub(super) history: Vec<Watched>,
    pub(super) position_at: HashMap<String, i64>,
    pub(super) removed: HashMap<String, i64>,
    pub(super) cleared_at: Option<i64>,
}

pub(super) fn merge_history_set(
    local_history: &[Watched],
    local_sync: &SyncMetadata,
    inc_history: &[Watched],
    inc_sync: &SyncMetadata,
) -> MergedHistory {
    let self_cleared = local_sync.history_cleared_at;
    let inc_cleared = inc_sync.history_cleared_at;
    let merged_cleared = max_opt(self_cleared, inc_cleared);

    let local_map: HashMap<&str, &Watched> = local_history
        .iter()
        .map(|w| (w.video.id.as_str(), w))
        .collect();
    let inc_map: HashMap<&str, &Watched> = inc_history
        .iter()
        .map(|w| (w.video.id.as_str(), w))
        .collect();

    let mut ids: HashSet<&str> = HashSet::new();
    ids.extend(local_map.keys().copied());
    ids.extend(inc_map.keys().copied());
    ids.extend(local_sync.removed_history.keys().map(String::as_str));
    ids.extend(inc_sync.removed_history.keys().map(String::as_str));

    let mut entries: Vec<(Watched, Option<i64>)> = Vec::new();
    let mut new_removed = HashMap::new();

    for id in ids {
        if id.trim().is_empty() {
            continue;
        }
        let rem_at = max_opt(
            local_sync.removed_history.get(id).copied(),
            inc_sync.removed_history.get(id).copied(),
        );
        let local_kept = local_map
            .get(id)
            .copied()
            .filter(|w| inc_cleared.is_none_or(|c| w.at > c) && rem_at.is_none_or(|r| w.at > r));
        let inc_kept = inc_map
            .get(id)
            .copied()
            .filter(|w| self_cleared.is_none_or(|c| w.at > c) && rem_at.is_none_or(|r| w.at > r));

        match (local_kept, inc_kept) {
            (Some(lw), Some(iw)) => {
                let at = lw.at.max(iw.at);
                let mut video = if iw.at > lw.at {
                    let mut v = iw.video.clone();
                    merge_video_fields(&mut v, &lw.video);
                    v
                } else {
                    let mut v = lw.video.clone();
                    merge_video_fields(&mut v, &iw.video);
                    v
                };
                if video.channel_avatar.is_none() {
                    video.channel_avatar.clone_from(&lw.video.channel_avatar);
                }
                let l_pos_explicit = local_sync.position_at.get(id).copied();
                let i_pos_explicit = inc_sync.position_at.get(id).copied();
                let l_pos_at = l_pos_explicit.unwrap_or(lw.at);
                let i_pos_at = i_pos_explicit.unwrap_or(iw.at);
                let (position, finished, pos_ts) = if i_pos_at > l_pos_at {
                    (iw.position, iw.finished, i_pos_explicit.or(Some(i_pos_at)))
                } else if l_pos_at > i_pos_at {
                    (lw.position, lw.finished, l_pos_explicit.or(Some(l_pos_at)))
                } else if lw.finished || iw.finished {
                    (0.0, true, max_opt(l_pos_explicit, i_pos_explicit))
                } else {
                    (
                        lw.position.max(iw.position),
                        false,
                        max_opt(l_pos_explicit, i_pos_explicit),
                    )
                };
                entries.push((
                    Watched {
                        video,
                        at,
                        position,
                        finished,
                    },
                    pos_ts,
                ));
            }
            (Some(lw), None) => {
                entries.push((lw.clone(), local_sync.position_at.get(id).copied()));
            }
            (None, Some(iw)) => {
                entries.push((iw.clone(), inc_sync.position_at.get(id).copied()));
            }
            (None, None) => {
                if let Some(rem) = rem_at
                    && merged_cleared.is_none_or(|c| rem > c)
                {
                    new_removed.insert(id.to_owned(), rem);
                }
            }
        }
    }

    entries.sort_by(|a, b| {
        b.0.at
            .cmp(&a.0.at)
            .then_with(|| a.0.video.id.cmp(&b.0.video.id))
    });
    entries.truncate(HISTORY_LIMIT);

    let mut history = Vec::with_capacity(entries.len());
    let mut new_pos_at = HashMap::new();
    for (watched, pos_ts) in entries {
        if let Some(ts) = pos_ts {
            new_pos_at.insert(watched.video.id.clone(), ts);
        }
        history.push(watched);
    }
    crate::sync::bound_tombstones(&mut new_removed, crate::sync::TOMBSTONES_LIMIT);
    MergedHistory {
        history,
        position_at: new_pos_at,
        removed: new_removed,
        cleared_at: merged_cleared,
    }
}

pub(super) struct MergedPlaylists {
    pub(super) playlists: Vec<DevicePlaylist>,
    pub(super) updated_at: HashMap<String, i64>,
    pub(super) deleted: HashMap<String, i64>,
}

pub(super) fn merge_playlist_set<'a>(
    local_playlists: impl Iterator<Item = &'a DevicePlaylist>,
    local_sync: &SyncMetadata,
    inc_playlists: &[DevicePlaylist],
    inc_sync: &SyncMetadata,
) -> MergedPlaylists {
    let local_vec: Vec<&DevicePlaylist> = local_playlists.collect();
    let local_map: HashMap<&str, (usize, &DevicePlaylist)> = local_vec
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id.as_str(), (i, *p)))
        .collect();
    let inc_map: HashMap<&str, (usize, &DevicePlaylist)> = inc_playlists
        .iter()
        .enumerate()
        .map(|(i, p)| (p.id.as_str(), (i, p)))
        .collect();

    let mut ids: HashSet<&str> = HashSet::new();
    ids.extend(local_map.keys().copied());
    ids.extend(inc_map.keys().copied());
    ids.extend(local_sync.deleted_playlists.keys().map(String::as_str));
    ids.extend(inc_sync.deleted_playlists.keys().map(String::as_str));

    struct Entry {
        playlist: DevicePlaylist,
        ts: i64,
        local_idx: usize,
        inc_idx: usize,
    }

    let mut entries = Vec::new();
    let mut new_deleted = HashMap::new();

    for id in ids {
        if !DevicePlaylist::is_sync_id(id) {
            continue;
        }
        let local_item = local_map.get(id).copied();
        let inc_item = inc_map.get(id).copied();
        let local_at = local_item.map(|_| local_sync.playlists_at.get(id).copied().unwrap_or(0));
        let inc_at = inc_item.map(|_| inc_sync.playlists_at.get(id).copied().unwrap_or(0));
        let best_at = max_opt(local_at, inc_at);
        let del_at = max_opt(
            local_sync.deleted_playlists.get(id).copied(),
            inc_sync.deleted_playlists.get(id).copied(),
        );
        if lww_alive(best_at, del_at) {
            let ts = best_at.unwrap_or(0);
            let (playlist, local_idx, inc_idx) = match (local_item, inc_item) {
                (Some((li, lp)), Some((ii, ip))) => {
                    let take_inc = inc_at > local_at
                        || (inc_at == local_at && ip.videos.len() > lp.videos.len());
                    let mut chosen = if take_inc { ip.clone() } else { lp.clone() };
                    if take_inc {
                        let local_avatars: HashMap<&str, &str> = lp
                            .videos
                            .iter()
                            .filter_map(|v| {
                                v.channel_avatar.as_deref().map(|av| (v.id.as_str(), av))
                            })
                            .collect();
                        for video in &mut chosen.videos {
                            if video.channel_avatar.is_none()
                                && let Some(&av) = local_avatars.get(video.id.as_str())
                            {
                                video.channel_avatar = Some(av.to_owned());
                            }
                        }
                    }
                    (chosen, li, ii)
                }
                (Some((li, lp)), None) => (lp.clone(), li, usize::MAX),
                (None, Some((ii, ip))) => (ip.clone(), usize::MAX, ii),
                (None, None) => unreachable!(),
            };
            entries.push(Entry {
                playlist,
                ts,
                local_idx,
                inc_idx,
            });
        } else if let Some(del) = del_at {
            new_deleted.insert(id.to_owned(), del);
        }
    }

    entries.sort_by(|a, b| {
        a.local_idx
            .cmp(&b.local_idx)
            .then_with(|| a.ts.cmp(&b.ts))
            .then_with(|| a.inc_idx.cmp(&b.inc_idx))
            .then_with(|| a.playlist.id.cmp(&b.playlist.id))
    });
    entries.truncate(PLAYLISTS_LIMIT);

    let mut playlists = Vec::with_capacity(entries.len());
    let mut new_at = HashMap::new();
    for entry in entries {
        if entry.ts > 0 {
            new_at.insert(entry.playlist.id.clone(), entry.ts);
        }
        playlists.push(entry.playlist);
    }
    crate::sync::bound_tombstones(&mut new_deleted, crate::sync::TOMBSTONES_LIMIT);
    MergedPlaylists {
        playlists,
        updated_at: new_at,
        deleted: new_deleted,
    }
}

pub(super) fn merge_hidden_set(
    local_hidden: &[String],
    local_at: &HashMap<String, i64>,
    self_cleared: Option<i64>,
    inc_hidden: &[String],
    inc_at: &HashMap<String, i64>,
    inc_cleared: Option<i64>,
) -> (Vec<String>, HashMap<String, i64>, Option<i64>) {
    let merged_cleared = max_opt(self_cleared, inc_cleared);
    let mut candidates: HashMap<String, (i64, usize, usize)> = HashMap::new();

    for (idx, id) in local_hidden.iter().enumerate() {
        let at = local_at.get(id).copied().unwrap_or(0);
        if inc_cleared.is_some_and(|c| at <= c) {
            continue;
        }
        candidates.insert(id.clone(), (at, idx, usize::MAX));
    }
    for (idx, id) in inc_hidden.iter().enumerate() {
        let at = inc_at.get(id).copied().unwrap_or(0);
        if self_cleared.is_some_and(|c| at <= c) {
            continue;
        }
        candidates
            .entry(id.clone())
            .and_modify(|(best_at, _, inc_idx)| {
                *best_at = (*best_at).max(at);
                *inc_idx = idx;
            })
            .or_insert((at, usize::MAX, idx));
    }

    let mut rows: Vec<(String, i64, usize, usize)> = candidates
        .into_iter()
        .map(|(id, (at, li, ii))| (id, at, li, ii))
        .collect();
    rows.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.0.cmp(&b.0))
    });
    if rows.len() > HIDDEN_VIDEOS_LIMIT {
        rows.drain(..rows.len() - HIDDEN_VIDEOS_LIMIT);
    }

    let mut out = Vec::with_capacity(rows.len());
    let mut new_at = HashMap::new();
    for (id, at, _, _) in rows {
        if at > 0 {
            new_at.insert(id.clone(), at);
        }
        out.push(id);
    }
    (out, new_at, merged_cleared)
}
