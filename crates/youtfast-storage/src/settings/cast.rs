//! Code-paired TV persistence (`Settings::linked_tvs`).
//!
//! Only the screen identifier and display name of a TV paired with YouTube's
//! 12-digit TV code are saved locally. Lounge session tokens remain in memory
//! and are fetched fresh when connecting.

use std::collections::VecDeque;
use std::fmt;

use serde::de::{self, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

/// Maximum number of code-paired TVs stored in `settings.json`.
pub const MAX_LINKED_TVS: usize = 32;
const MAX_SCREEN_LEN: usize = 1024;
const MAX_NAME_LEN: usize = 80;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedTv {
    pub screen: String,
    pub name: String,
}

fn clean_screen(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SCREEN_LEN || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn clean_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_NAME_LEN)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "YouTube on TV".to_owned()
    } else {
        trimmed.to_owned()
    }
}

pub(super) fn normalize_linked_tv(screen: &str, name: &str) -> Option<LinkedTv> {
    Some(LinkedTv {
        screen: clean_screen(screen)?,
        name: clean_name(name),
    })
}

fn push_bounded(entries: &mut VecDeque<LinkedTv>, entry: LinkedTv) {
    entries.retain(|existing| existing.screen != entry.screen);
    if entries.len() == MAX_LINKED_TVS {
        entries.pop_front();
    }
    entries.push_back(entry);
}

pub fn sanitize_linked_tvs(entries: Vec<LinkedTv>) -> Vec<LinkedTv> {
    let mut sanitized = VecDeque::with_capacity(entries.len().min(MAX_LINKED_TVS));
    for entry in entries {
        if let Some(normalized) = normalize_linked_tv(&entry.screen, &entry.name) {
            push_bounded(&mut sanitized, normalized);
        }
    }
    sanitized.into()
}

pub(super) fn read_linked_tvs<'de, D>(deserializer: D) -> Result<Vec<LinkedTv>, D::Error>
where
    D: Deserializer<'de>,
{
    struct LinkedTvSeq;

    impl<'de> Visitor<'de> for LinkedTvSeq {
        type Value = Vec<LinkedTv>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("a sequence of code-paired TVs")
        }

        fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_str<E: de::Error>(self, _: &str) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(Vec::new())
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut out = VecDeque::with_capacity(MAX_LINKED_TVS);
            while let Some(raw) = seq.next_element::<serde_json::Value>()? {
                let Ok(entry) = serde_json::from_value::<LinkedTv>(raw) else {
                    continue;
                };
                if let Some(normalized) = normalize_linked_tv(&entry.screen, &entry.name) {
                    push_bounded(&mut out, normalized);
                }
            }
            Ok(out.into())
        }
    }

    deserializer.deserialize_any(LinkedTvSeq)
}
