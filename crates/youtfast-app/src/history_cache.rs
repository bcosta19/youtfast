//! History's rows, kept until what they come from changes.

use super::{Source, State, util};

/// What [`State::history_cache`] was built from; any change rebuilds it.
#[derive(Debug)]
struct HistoryKey {
    library: u64,
    device_len: usize,
    account: u64,
    account_len: usize,
    source: Option<Source>,
    merged: bool,
    query: String,
    requested_at: Option<i64>,
    /// `merge` reads the clock when no request time is known; its sections
    /// only move at midnight (UTC).
    day: i64,
}

impl HistoryKey {
    fn of(state: &State) -> Self {
        Self {
            library: state.library.history_stamp(),
            device_len: state.library.history().len(),
            account: state.account_history_generation,
            account_len: state.account_history.items().len(),
            source: state.history_source(),
            merged: state.merged_history(),
            query: state.history_query.clone(),
            requested_at: state.history_requested_at,
            day: Self::day(state),
        }
    }

    fn day(state: &State) -> i64 {
        match state.history_requested_at {
            Some(_) => 0,
            None => util::now().div_euclid(86_400),
        }
    }

    /// Whether `state` would give the same key, without building one.
    fn is_current(&self, state: &State) -> bool {
        self.library == state.library.history_stamp()
            && self.device_len == state.library.history().len()
            && self.account == state.account_history_generation
            && self.account_len == state.account_history.items().len()
            && self.source == state.history_source()
            && self.merged == state.merged_history()
            && self.query == state.history_query
            && self.requested_at == state.history_requested_at
            && self.day == Self::day(state)
    }
}

/// History's rows as indices, with the day sections they fall into.
#[derive(Debug)]
pub struct HistoryCache {
    key: HistoryKey,
    pub entries: Vec<youtfast_logic::history::Entry>,
    pub runs: Vec<youtfast_logic::history::Run>,
}

impl State {
    fn build_history_rows(&self) -> Vec<youtfast_logic::history::Row<'_>> {
        use youtfast_logic::history;
        let mut rows = match self.history_source() {
            None => history::merge(
                self.account_history.items(),
                self.library.history(),
                self.history_requested_at.unwrap_or_else(util::now),
            ),
            Some(Source::Device) => self
                .library
                .history_matching(&self.history_query)
                .map(|watched| history::Row {
                    video: &watched.video,
                    when: None,
                    device: Some(watched),
                })
                .collect(),
            Some(Source::Account) if self.merged_history() => {
                history::account_rows(self.account_history.items(), self.library.history())
            }
            Some(Source::Account) => self
                .account_history
                .items()
                .iter()
                .map(|row| history::Row {
                    video: &row.video,
                    when: row.when.clone(),
                    device: None,
                })
                .collect(),
        };
        let query = self.history_query.trim().to_lowercase();
        if !query.is_empty() {
            rows.retain(|row| row.matches_lowered(&query));
        }
        rows
    }

    /// History's rows as the page shows them, rebuilt only when what they
    /// come from changes (the device history, the account's, the filter, the
    /// search or the day) rather than on every frame.
    pub fn history_cache(&self) -> std::cell::Ref<'_, HistoryCache> {
        let current = self
            .history_cache
            .borrow()
            .as_ref()
            .is_some_and(|cache| cache.key.is_current(self));
        if !current {
            let rows = self.build_history_rows();
            let entries = youtfast_logic::history::entries(
                &rows,
                self.account_history.items(),
                self.library.history(),
            );
            let runs = youtfast_logic::history::runs(&entries);
            *self.history_cache.borrow_mut() = Some(HistoryCache {
                key: HistoryKey::of(self),
                entries,
                runs,
            });
        }
        std::cell::Ref::map(self.history_cache.borrow(), |cache| {
            cache.as_ref().expect("filled above")
        })
    }

    /// The cached entry as a row over the lists it indexes.
    pub fn history_row(
        &self,
        entry: &youtfast_logic::history::Entry,
    ) -> youtfast_logic::history::Row<'_> {
        use youtfast_logic::history::Origin;
        let device = entry
            .device
            .and_then(|index| self.library.history().get(index));
        let video = match entry.video {
            Origin::Device(index) => &self.library.history()[index].video,
            Origin::Account(index) => &self.account_history.items()[index].video,
        };
        youtfast_logic::history::Row {
            video,
            when: entry.when.clone(),
            device,
        }
    }

    /// All of History's rows; prefer [`State::history_cache`] where a frame
    /// draws only some of them.
    pub fn history_rows(&self) -> Vec<youtfast_logic::history::Row<'_>> {
        self.history_cache()
            .entries
            .iter()
            .map(|entry| self.history_row(entry))
            .collect()
    }
}
