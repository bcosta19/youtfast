//! Bounded LRU pool of warm inactive player slots with idle TTL expiration.
//!
//! Pure domain logic with no player, OpenGL, or clock I/O so eviction rules
//! stay deterministic and unit-testable. Callers keep the single active slot
//! separately and hold up to `capacity` (`K - 1`) inactive slots here.

/// State of a slot stored in [`WarmPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind<'a> {
    /// Holds a paused, ready-to-resume video tab.
    Warm(&'a str),
    /// Holds a stopped, reclaimed player handle ready for reuse.
    Idle,
}

/// Outcome of demoting the outgoing active tab and acquiring a slot for a
/// warm-miss target tab.
#[derive(Debug, PartialEq, Eq)]
pub enum AcquireResult<T> {
    /// Reused a previously stopped idle slot without spawning a new player.
    ReuseIdle(T),
    /// The pool still had room below capacity; caller should lazily create a
    /// new slot (or fall back to reusing the current one if creation fails).
    AllocateNew,
    /// Pool was full of warm tabs; evicted the least recently used warm tab
    /// and returned its slot for reuse.
    EvictedWarm { video_id: String, slot: T },
}

#[derive(Debug)]
enum EntryState {
    Warm { video_id: String, warmed_at: u64 },
    Idle,
}

#[derive(Debug)]
struct Entry<T> {
    slot: T,
    state: EntryState,
}

/// Fixed-capacity LRU pool of inactive player slots (`capacity = K - 1`).
#[derive(Debug)]
pub struct WarmPool<T> {
    capacity: usize,
    entries: Vec<Entry<T>>,
}

impl<T> WarmPool<T> {
    /// Creates an empty pool holding at most `capacity` inactive slots.
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            entries: Vec::with_capacity(capacity),
        }
    }

    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Number of currently warm (occupied) tabs in the pool.
    #[must_use]
    pub fn warm_len(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| matches!(entry.state, EntryState::Warm { .. }))
            .count()
    }

    /// Total number of slots (warm + idle) currently owned by the pool.
    #[must_use]
    pub fn total_len(&self) -> usize {
        self.entries.len()
    }

    /// Whether `video_id` is currently warm in the pool.
    #[must_use]
    pub fn contains_warm(&self, video_id: &str) -> bool {
        self.entries.iter().any(
            |entry| matches!(&entry.state, EntryState::Warm { video_id: id, .. } if id == video_id),
        )
    }

    /// Atomically swaps the warm slot holding `target_id` out for the outgoing
    /// active slot `(outgoing_id, outgoing_slot)`. Returns `Err(outgoing_slot)`
    /// if `target_id` is not warm.
    pub fn swap_warm(
        &mut self,
        target_id: &str,
        outgoing_id: String,
        outgoing_slot: T,
        now: u64,
    ) -> Result<T, T> {
        let Some(entry) = self.entries.iter_mut().find(
            |entry| matches!(&entry.state, EntryState::Warm { video_id, .. } if video_id == target_id),
        ) else {
            return Err(outgoing_slot);
        };
        entry.state = EntryState::Warm {
            video_id: outgoing_id,
            warmed_at: now,
        };
        Ok(std::mem::replace(&mut entry.slot, outgoing_slot))
    }

    /// Takes the warm slot holding `target_id` without demoting an outgoing
    /// tab (for example when the outgoing tab was closed or not loaded).
    pub fn take_warm(&mut self, target_id: &str) -> Option<T> {
        let index = self.entries.iter().position(
            |entry| matches!(&entry.state, EntryState::Warm { video_id, .. } if video_id == target_id),
        )?;
        Some(self.entries.remove(index).slot)
    }

    /// Places a stopped, idle slot back into the pool if below capacity;
    /// returns `Err(slot)` if already full.
    pub fn park_idle(&mut self, slot: T) -> Result<(), T> {
        if self.entries.len() < self.capacity {
            self.entries.push(Entry {
                slot,
                state: EntryState::Idle,
            });
            Ok(())
        } else {
            Err(slot)
        }
    }

    /// Demotes `(outgoing_id, outgoing_slot)` into the pool and decides which
    /// slot the caller should use for a warm-miss target tab:
    /// 1. Reuse an existing `Idle` slot if one exists.
    /// 2. Allocate a new slot lazily if below capacity.
    /// 3. Evict the least recently used warm tab if full.
    ///
    /// Returns `Err(outgoing_slot)` only when `capacity == 0`.
    pub fn demote_and_acquire(
        &mut self,
        outgoing_id: String,
        outgoing_slot: T,
        now: u64,
    ) -> Result<AcquireResult<T>, T> {
        if self.capacity == 0 {
            return Err(outgoing_slot);
        }
        if let Some(entry) = self
            .entries
            .iter_mut()
            .find(|entry| matches!(entry.state, EntryState::Idle))
        {
            entry.state = EntryState::Warm {
                video_id: outgoing_id,
                warmed_at: now,
            };
            let idle = std::mem::replace(&mut entry.slot, outgoing_slot);
            return Ok(AcquireResult::ReuseIdle(idle));
        }
        if self.entries.len() < self.capacity {
            self.entries.push(Entry {
                slot: outgoing_slot,
                state: EntryState::Warm {
                    video_id: outgoing_id,
                    warmed_at: now,
                },
            });
            return Ok(AcquireResult::AllocateNew);
        }
        let lru_idx = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(idx, entry)| match entry.state {
                EntryState::Warm { warmed_at, .. } => Some((idx, warmed_at)),
                EntryState::Idle => None,
            })
            .min_by_key(|&(_, warmed_at)| warmed_at)
            .map(|(idx, _)| idx)
            .expect("full pool without idle entries has at least one warm entry");
        let entry = &mut self.entries[lru_idx];
        let old_state = std::mem::replace(
            &mut entry.state,
            EntryState::Warm {
                video_id: outgoing_id,
                warmed_at: now,
            },
        );
        let evicted_slot = std::mem::replace(&mut entry.slot, outgoing_slot);
        let EntryState::Warm { video_id, .. } = old_state else {
            unreachable!("lru_idx selected a warm entry");
        };
        Ok(AcquireResult::EvictedWarm {
            video_id,
            slot: evicted_slot,
        })
    }

    /// Transitions any warm slot untouched for at least `ttl` seconds to `Idle`,
    /// invoking `on_expire(video_id, &mut slot)` so the caller can flush state
    /// and stop playback.
    pub fn expire_idle(&mut self, now: u64, ttl: u64, mut on_expire: impl FnMut(&str, &mut T)) {
        for entry in &mut self.entries {
            if let EntryState::Warm {
                video_id,
                warmed_at,
            } = &entry.state
                && now.saturating_sub(*warmed_at) >= ttl
            {
                on_expire(video_id, &mut entry.slot);
                entry.state = EntryState::Idle;
            }
        }
    }

    /// Earliest timestamp (`warmed_at + ttl`) at which a warm slot will expire.
    #[must_use]
    pub fn next_expiry(&self, ttl: u64) -> Option<u64> {
        self.entries
            .iter()
            .filter_map(|entry| match entry.state {
                EntryState::Warm { warmed_at, .. } => Some(warmed_at.saturating_add(ttl)),
                EntryState::Idle => None,
            })
            .min()
    }

    /// Evicts the warm slot holding `video_id` to `Idle` (e.g. when its tab
    /// closes), returning whether a matching warm slot was found.
    pub fn evict(&mut self, video_id: &str, on_evict: impl FnOnce(&mut T)) -> bool {
        let Some(entry) = self.entries.iter_mut().find(
            |entry| matches!(&entry.state, EntryState::Warm { video_id: id, .. } if id == video_id),
        ) else {
            return false;
        };
        on_evict(&mut entry.slot);
        entry.state = EntryState::Idle;
        true
    }

    /// Evicts every warm slot to `Idle` (e.g. on account or quality change).
    pub fn evict_all(&mut self, mut on_evict: impl FnMut(&str, &mut T)) {
        for entry in &mut self.entries {
            if let EntryState::Warm { video_id, .. } = &entry.state {
                on_evict(video_id, &mut entry.slot);
                entry.state = EntryState::Idle;
            }
        }
    }

    /// Mutable view of every slot in the pool along with whether it is warm or idle.
    pub fn slots_mut(&mut self) -> impl Iterator<Item = (SlotKind<'_>, &mut T)> {
        self.entries.iter_mut().map(|entry| {
            let kind = match &entry.state {
                EntryState::Warm { video_id, .. } => SlotKind::Warm(video_id.as_str()),
                EntryState::Idle => SlotKind::Idle,
            };
            (kind, &mut entry.slot)
        })
    }

    /// Consumes the pool and yields every owned slot for orderly teardown.
    pub fn into_slots(self) -> impl Iterator<Item = T> {
        self.entries.into_iter().map(|entry| entry.slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lazy_allocation_swap_hit_and_lru_eviction() {
        // K = 3 total => capacity = 2 warm slots + 1 active.
        let mut pool = WarmPool::new(2);

        // Active=A(slot0), switch to cold B -> demote A, allocate slot1.
        assert_eq!(
            pool.demote_and_acquire("a".into(), "slot0", 10),
            Ok(AcquireResult::AllocateNew)
        );
        assert_eq!(pool.warm_len(), 1);
        assert!(pool.contains_warm("a"));

        // Active=B(slot1), switch to cold C -> demote B, allocate slot2.
        assert_eq!(
            pool.demote_and_acquire("b".into(), "slot1", 20),
            Ok(AcquireResult::AllocateNew)
        );
        assert_eq!(pool.warm_len(), 2);

        // Active=C(slot2), switch back to warm A -> swap hit! C becomes warm at t=30.
        assert_eq!(pool.swap_warm("a", "c".into(), "slot2", 30), Ok("slot0"));
        assert!(!pool.contains_warm("a"));
        assert!(pool.contains_warm("b"));
        assert!(pool.contains_warm("c"));

        // Active=A(slot0), switch to cold D -> pool full (B@20, C@30), evicts LRU B!
        assert_eq!(
            pool.demote_and_acquire("a".into(), "slot0", 40),
            Ok(AcquireResult::EvictedWarm {
                video_id: "b".into(),
                slot: "slot1",
            })
        );
        assert!(!pool.contains_warm("b"));
        assert!(pool.contains_warm("a"));
        assert!(pool.contains_warm("c"));
    }

    #[test]
    fn idle_ttl_and_single_evict_turn_slots_idle_and_reuse_them_first() {
        let mut pool = WarmPool::new(2);
        assert_eq!(
            pool.demote_and_acquire("a".into(), 100, 10),
            Ok(AcquireResult::AllocateNew)
        );
        assert_eq!(
            pool.demote_and_acquire("b".into(), 200, 200),
            Ok(AcquireResult::AllocateNew)
        );
        assert_eq!(pool.next_expiry(300), Some(310));

        // At t=310 (ttl=300), "a" expires while "b" stays warm.
        let mut expired = Vec::new();
        pool.expire_idle(310, 300, |id, slot| expired.push((id.to_owned(), *slot)));
        assert_eq!(expired, vec![("a".into(), 100)]);
        assert_eq!(pool.warm_len(), 1);
        assert_eq!(pool.total_len(), 2);
        assert_eq!(pool.next_expiry(300), Some(500));

        // Next warm miss reuses the idle slot (100) without evicting warm "b"!
        assert_eq!(
            pool.demote_and_acquire("c".into(), 300, 320),
            Ok(AcquireResult::ReuseIdle(100))
        );
        assert!(pool.contains_warm("b"));
        assert!(pool.contains_warm("c"));

        // Closing warm tab "b" evicts only "b" to Idle.
        let mut stopped = Vec::new();
        assert!(pool.evict("b", |slot| stopped.push(*slot)));
        assert_eq!(stopped, vec![200]);
        assert!(!pool.contains_warm("b"));
        assert_eq!(pool.warm_len(), 1);
        assert_eq!(pool.total_len(), 2);
    }

    #[test]
    fn evict_all_and_zero_capacity_behave_cleanly() {
        let mut pool = WarmPool::new(2);
        let _ = pool.demote_and_acquire("a".into(), 1, 10);
        let _ = pool.demote_and_acquire("b".into(), 2, 20);
        let mut cleared = Vec::new();
        pool.evict_all(|id, slot| cleared.push((id.to_owned(), *slot)));
        assert_eq!(cleared, vec![("a".into(), 1), ("b".into(), 2)]);
        assert_eq!(pool.warm_len(), 0);
        assert_eq!(pool.into_slots().collect::<Vec<_>>(), vec![1, 2]);

        let mut zero = WarmPool::new(0);
        assert_eq!(zero.demote_and_acquire("a".into(), 9, 10), Err(9));
        assert_eq!(zero.park_idle(9), Err(9));
    }
}
