//! Fuzzy matching and ranking of command palette items against the query.

use super::PaletteItem;

fn is_word_boundary(prev: char) -> bool {
    prev.is_whitespace() || matches!(prev, '-' | '_' | '/' | ':' | '·' | '→' | '(' | ')' | '.')
}

fn is_word_boundary_byte(prev: u8) -> bool {
    prev.is_ascii_whitespace() || matches!(prev, b'-' | b'_' | b'/' | b':' | b'(' | b')' | b'.')
}

fn fuzzy_score_bytes(n: &[u8], h: &[u8]) -> Option<i32> {
    if n.len() > h.len() {
        return None;
    }
    if h.starts_with(n) {
        let extra = (h.len() - n.len()).min(500) as i32;
        return Some(8_000 - extra);
    }
    let n_len = n.len();
    let mut first_substring_pos = None;
    for (start, window) in h.windows(n_len).enumerate() {
        if window == n {
            if start == 0 || is_word_boundary_byte(h[start - 1]) {
                return Some(6_000 - (start.min(500) as i32));
            }
            if first_substring_pos.is_none() {
                first_substring_pos = Some(start);
            }
        }
    }
    if let Some(pos) = first_substring_pos {
        return Some(4_000 - (pos.min(500) as i32));
    }
    let mut n_idx = 0usize;
    let mut first_match = 0usize;
    let mut prev_match = None;
    let mut bonus = 0i32;
    for (h_idx, &b) in h.iter().enumerate() {
        if b == n[n_idx] {
            if n_idx == 0 {
                first_match = h_idx;
            }
            if h_idx == 0 {
                bonus += 50;
            } else if is_word_boundary_byte(h[h_idx - 1]) {
                bonus += 35;
            }
            if prev_match == Some(h_idx.saturating_sub(1)) {
                bonus += 40;
            }
            prev_match = Some(h_idx);
            n_idx += 1;
            if n_idx == n_len {
                break;
            }
        }
    }
    if n_idx < n_len {
        return None;
    }
    let last_match = prev_match.unwrap_or(first_match);
    let span = (last_match - first_match + 1).saturating_sub(n_len) as i32;
    let raw = 1_500 + bonus - span * 4 - (first_match.min(300) as i32);
    Some(raw.clamp(100, 3_000))
}

/// Dependency-free, case-insensitive fuzzy scorer over lowered strings.
///
/// Ranking tiers:
/// - Exact full match: `10_000`
/// - Exact prefix match: `7_500..=8_000`
/// - Word-boundary contiguous prefix match: `5_500..=6_000`
/// - Contiguous substring match: `3_500..=4_000`
/// - Subsequence fuzzy match: `100..=3_000`
pub fn fuzzy_score_lowered(needle: &str, haystack: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    if haystack == needle {
        return Some(10_000);
    }
    if needle.is_ascii() && haystack.is_ascii() {
        return fuzzy_score_bytes(needle.as_bytes(), haystack.as_bytes());
    }
    let n_chars: Vec<char> = needle.chars().collect();
    let h_chars: Vec<char> = haystack.chars().collect();
    if n_chars.len() > h_chars.len() {
        return None;
    }

    if haystack.starts_with(needle) {
        let extra = (h_chars.len() - n_chars.len()).min(500) as i32;
        return Some(8_000 - extra);
    }

    // Check contiguous character slice match (word-boundary first, then any substring).
    let n_len = n_chars.len();
    let mut first_substring_pos = None;
    for start in 0..=(h_chars.len() - n_len) {
        if h_chars[start..start + n_len] == n_chars[..] {
            if start == 0 || is_word_boundary(h_chars[start - 1]) {
                return Some(6_000 - (start.min(500) as i32));
            }
            if first_substring_pos.is_none() {
                first_substring_pos = Some(start);
            }
        }
    }
    if let Some(pos) = first_substring_pos {
        return Some(4_000 - (pos.min(500) as i32));
    }

    // Subsequence fuzzy match.
    let mut n_idx = 0;
    let mut first_match = 0;
    let mut prev_match = None;
    let mut bonus = 0i32;

    for (h_idx, &ch) in h_chars.iter().enumerate() {
        if ch == n_chars[n_idx] {
            if n_idx == 0 {
                first_match = h_idx;
            }
            if h_idx == 0 {
                bonus += 50;
            } else if is_word_boundary(h_chars[h_idx - 1]) {
                bonus += 35;
            }
            if prev_match == Some(h_idx.saturating_sub(1)) {
                bonus += 40;
            }
            prev_match = Some(h_idx);
            n_idx += 1;
            if n_idx == n_len {
                break;
            }
        }
    }

    if n_idx < n_len {
        return None;
    }

    let last_match = prev_match.unwrap_or(first_match);
    let span = (last_match - first_match + 1).saturating_sub(n_len) as i32;
    let raw = 1_500 + bonus - span * 4 - (first_match.min(300) as i32);
    Some(raw.clamp(100, 3_000))
}

/// Scores a query against a [`PaletteItem`].
#[cfg(test)]
pub fn score_item(query: &str, item: &PaletteItem) -> Option<i32> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Some(0);
    }

    let lowered = LoweredPaletteItem::from_item(item);
    score_lowered(&q, &lowered)
}

pub(super) struct LoweredPaletteItem {
    label: String,
    detail: String,
    keywords: String,
    combined: String,
}

impl LoweredPaletteItem {
    pub(super) fn from_item(item: &PaletteItem) -> Self {
        let label = item.label.to_lowercase();
        let category = item.category.to_lowercase();
        let detail = item.detail.as_deref().unwrap_or_default().to_lowercase();
        let keywords = item.keywords.as_deref().unwrap_or_default().to_lowercase();
        let mut combined =
            String::with_capacity(category.len() + label.len() + detail.len() + keywords.len() + 3);
        combined.push_str(&category);
        combined.push(' ');
        combined.push_str(&label);
        if !detail.is_empty() {
            combined.push(' ');
            combined.push_str(&detail);
        }
        if !keywords.is_empty() {
            combined.push(' ');
            combined.push_str(&keywords);
        }
        Self {
            label,
            detail,
            keywords,
            combined,
        }
    }
}

pub(super) fn score_lowered(q: &str, item: &LoweredPaletteItem) -> Option<i32> {
    // Primary label match gets a priority boost so direct label matches rank above category-only matches.
    let mut best = fuzzy_score_lowered(q, &item.label).map(|s| s + 300);

    if !item.detail.is_empty()
        && let Some(s) = fuzzy_score_lowered(q, &item.detail).map(|s| s + 100)
    {
        best = Some(best.map_or(s, |b| b.max(s)));
    }

    if !item.keywords.is_empty()
        && let Some(s) = fuzzy_score_lowered(q, &item.keywords).map(|s| s + 150)
    {
        best = Some(best.map_or(s, |b| b.max(s)));
    }

    if let Some(s) = fuzzy_score_lowered(q, &item.combined) {
        best = Some(best.map_or(s, |b| b.max(s)));
    }

    // Multi-word queries: if every token matches the combined item text, score the token sum/average.
    let mut token_iter = q.split_whitespace();
    if let Some(first) = token_iter.next()
        && let Some(second) = token_iter.next()
    {
        let mut sum = 0i32;
        let mut count = 0i32;
        let mut all_match = true;
        for token in [first, second].into_iter().chain(token_iter) {
            let token_best = fuzzy_score_lowered(token, &item.label)
                .map(|s| s + 200)
                .into_iter()
                .chain(fuzzy_score_lowered(token, &item.detail).map(|s| s + 100))
                .chain(fuzzy_score_lowered(token, &item.combined))
                .max();
            if let Some(s) = token_best {
                sum += s;
                count += 1;
            } else {
                all_match = false;
                break;
            }
        }
        if all_match {
            let avg = sum / count;
            best = Some(best.map_or(avg, |b| b.max(avg)));
        }
    }

    best
}
