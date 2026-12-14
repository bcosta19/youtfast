//! Rich text spans (`runs`, `attributedString` / `commandRuns`, or synthetic).

use serde_json::Value;

use super::super::edit::Lookup as _;
use super::parse_length;
use youtfast_core::model::Span;

/// Converts a YouTube text object (`runs`, `simpleText`, or `content` + `commandRuns`)
/// into `Span`s, resolving links on `watching_id` with a start time as `Span::Seek`.
pub fn spans_from_value(value: Option<&Value>, watching_id: &str) -> Vec<Span> {
    let Some(value) = value else {
        return Vec::new();
    };
    if let Some(runs) = value.get("runs").and_then(Value::as_array) {
        return runs
            .iter()
            .filter_map(|run| {
                let text = run.get("text")?.as_str()?.to_owned();
                let endpoint = run.get("navigationEndpoint");
                Some(span_from_endpoint(text, endpoint, watching_id))
            })
            .collect();
    }
    if let Some(content) = value.get("content").and_then(Value::as_str) {
        return spans_from_attributed(content, value.get("commandRuns"), watching_id);
    }
    if let Some(simple) = value.get("simpleText").and_then(Value::as_str) {
        return vec![Span::Text(simple.to_owned())];
    }
    Vec::new()
}

fn spans_from_attributed(
    content: &str,
    command_runs: Option<&Value>,
    watching_id: &str,
) -> Vec<Span> {
    let Some(runs) = command_runs
        .and_then(Value::as_array)
        .filter(|r| !r.is_empty())
    else {
        return if content.is_empty() {
            Vec::new()
        } else {
            vec![Span::Text(content.to_owned())]
        };
    };
    if content.is_ascii() {
        let mut out = Vec::with_capacity(runs.len() * 2 + 1);
        let mut cursor = 0usize;
        let len_u8 = content.len();
        for run in runs {
            let Some(start_raw) = run.get("startIndex").and_then(Value::as_u64) else {
                continue;
            };
            let Some(len_raw) = run.get("length").and_then(Value::as_u64) else {
                continue;
            };
            let end = (start_raw as usize)
                .saturating_add(len_raw as usize)
                .min(len_u8);
            let start = (start_raw as usize).min(len_u8);
            if start > cursor {
                out.push(Span::Text(content[cursor..start].to_owned()));
            }
            if end > start {
                let endpoint = run
                    .at("/onTap/innertubeCommand")
                    .or_else(|| run.get("onTap"));
                out.push(span_from_endpoint(
                    content[start..end].to_owned(),
                    endpoint,
                    watching_id,
                ));
            }
            cursor = cursor.max(end);
        }
        if cursor < len_u8 {
            out.push(Span::Text(content[cursor..].to_owned()));
        }
        return out;
    }
    let utf16: Vec<u16> = content.encode_utf16().collect();
    let mut out = Vec::with_capacity(runs.len() * 2 + 1);
    let mut cursor = 0usize;
    for run in runs {
        let Some(start) = run.get("startIndex").and_then(Value::as_u64) else {
            continue;
        };
        let Some(len) = run.get("length").and_then(Value::as_u64) else {
            continue;
        };
        // Both offsets refer to the original run, before either is snapped.
        let end = char_start(&utf16, (start as usize).saturating_add(len as usize));
        let start = char_start(&utf16, start as usize);
        if start > cursor
            && let Ok(prefix) = String::from_utf16(&utf16[cursor..start])
            && !prefix.is_empty()
        {
            out.push(Span::Text(prefix));
        }
        if end > start
            && let Ok(slice) = String::from_utf16(&utf16[start..end])
        {
            let endpoint = run
                .at("/onTap/innertubeCommand")
                .or_else(|| run.get("onTap"));
            out.push(span_from_endpoint(slice, endpoint, watching_id));
        }
        cursor = cursor.max(end);
    }
    if cursor < utf16.len()
        && let Ok(rest) = String::from_utf16(&utf16[cursor..])
        && !rest.is_empty()
    {
        out.push(Span::Text(rest));
    }
    out
}

/// `index`, a UTF-16 offset into `utf16`, moved back to the start of the
/// character it falls in and kept inside the text. A run that starts or
/// ends between the two halves of an emoji would otherwise make
/// `String::from_utf16` fail, and its text, or the text before it,
/// disappear from the comment.
fn char_start(utf16: &[u16], index: usize) -> usize {
    let index = index.min(utf16.len());
    match utf16.get(index) {
        Some(0xDC00..=0xDFFF) if index > 0 => index - 1,
        _ => index,
    }
}

pub fn span_from_endpoint(text: String, endpoint: Option<&Value>, watching_id: &str) -> Span {
    let Some(endpoint) = endpoint else {
        return Span::Text(text);
    };
    if let Some(watch) = endpoint.get("watchEndpoint")
        && let Some(id) = watch.get("videoId").and_then(Value::as_str)
    {
        let start = watch
            .get("startTimeSeconds")
            .and_then(Value::as_u64)
            .map(|s| s as u32);
        let looks_like_timestamp = parse_length(&text).is_some();
        if id == watching_id && (start.is_some_and(|s| s > 0) || looks_like_timestamp) {
            return Span::Seek {
                text,
                seconds: start.unwrap_or(0),
            };
        }
        return Span::Video {
            text,
            id: id.to_owned(),
        };
    }
    if let Some(browse) = endpoint.get("browseEndpoint")
        && let Some(id) = browse.get("browseId").and_then(Value::as_str)
    {
        if id.starts_with("UC") {
            return Span::Channel {
                text,
                id: id.to_owned(),
            };
        }
        if let Some(pl) = id.strip_prefix("VL") {
            return Span::Link {
                text,
                url: format!("https://www.youtube.com/playlist?list={pl}"),
            };
        }
    }
    if let Some(url_ep) = endpoint.get("urlEndpoint")
        && let Some(raw_url) = url_ep.get("url").and_then(Value::as_str)
    {
        return Span::Link {
            text,
            url: unwrap_redirect(raw_url),
        };
    }
    Span::Text(text)
}

fn unwrap_redirect(raw: &str) -> String {
    if let Ok(parsed) = url::Url::parse(raw)
        && parsed.path() == "/redirect"
        && let Some((_, target)) = parsed.query_pairs().find(|(k, _)| k == "q")
    {
        return target.into_owned();
    }
    if raw.starts_with('/') {
        format!("https://www.youtube.com{raw}")
    } else {
        raw.to_owned()
    }
}
