use chrono::{DateTime, Local, TimeZone, Timelike, Utc};
use serde_json::Value;
use statusboard_domain::{
    TimelineEvent, TokenBuckets, ToolCount, MAX_TASK_DURATION_SECONDS,
};
use std::collections::BTreeMap;
use std::io::BufRead;

pub const INJECTED_PREFIXES: &[&str] = &[
    "<command-",
    "<local-command-",
    "[Request interrupted",
    "<task-notification",
];

pub fn has_injected_prefix(text: &str) -> bool {
    let trimmed = text.trim_start();
    INJECTED_PREFIXES.iter().any(|p| trimmed.starts_with(p))
}

/// Safely extract a `YYYY-MM-DD` UTC day key without risking UTF-8 char-boundary panics.
pub fn extract_utc_day(raw: &str) -> Option<String> {
    if let Some(dt) = parse_iso_utc(raw) {
        return Some(utc_day_string(&dt));
    }
    let trimmed = raw.trim();
    if trimmed.len() >= 10 && trimmed.is_char_boundary(10) {
        let prefix = &trimmed[..10];
        let b = prefix.as_bytes();
        if b[0..4].iter().all(u8::is_ascii_digit)
            && b[4] == b'-'
            && b[5..7].iter().all(u8::is_ascii_digit)
            && b[7] == b'-'
            && b[8..10].iter().all(u8::is_ascii_digit)
        {
            return Some(prefix.to_string());
        }
    }
    None
}

/// Resolve the root ancestor in a parent-link graph with a 16-hop cycle guard.
pub fn resolve_root_ancestor<'a, F>(id: &'a str, mut parent_of: F) -> String
where
    F: FnMut(&str) -> Option<&'a str>,
{
    let mut cur = id;
    for _ in 0..16 {
        match parent_of(cur) {
            Some(parent) if !parent.is_empty() && parent != cur => {
                cur = parent;
            }
            _ => break,
        }
    }
    cur.to_string()
}

/// Stream JSONL lines while reusing a single `String` line buffer to avoid per-line heap churn.
/// Returns `(parsed_objects, skipped_lines)` after invoking `on_entry` for every JSON object line.
pub fn for_each_jsonl_line<R, F>(mut reader: R, mut on_entry: F) -> (u64, u64)
where
    R: BufRead,
    F: FnMut(Value),
{
    let mut buf = String::with_capacity(4096);
    let mut parsed = 0u64;
    let mut skipped = 0u64;
    loop {
        buf.clear();
        match reader.read_line(&mut buf) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = buf.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(entry) if entry.is_object() => {
                        parsed += 1;
                        on_entry(entry);
                    }
                    _ => {
                        skipped += 1;
                    }
                }
            }
            Err(_) => {
                skipped += 1;
                break;
            }
        }
    }
    (parsed, skipped)
}

/// Parse ISO-8601 timestamp string into `DateTime<Utc>`.
pub fn parse_iso_utc(raw: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(raw)
        .map(|dt| dt.with_timezone(&Utc))
        .ok()
        .or_else(|| {
            // Handle timestamps lacking trailing Z or offset
            chrono::NaiveDateTime::parse_from_str(raw, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .map(|ndt| Utc.from_utc_datetime(&ndt))
        })
}

/// Convert epoch milliseconds or seconds (auto-detected) into `DateTime<Utc>`.
pub fn parse_epoch_utc(val: i64) -> Option<DateTime<Utc>> {
    if val <= 0 {
        return None;
    }
    if val > 10_000_000_000 {
        Utc.timestamp_millis_opt(val).single()
    } else {
        Utc.timestamp_opt(val, 0).single()
    }
}

pub fn utc_day_string(dt: &DateTime<Utc>) -> String {
    dt.format("%Y-%m-%d").to_string()
}

pub fn local_hour(dt: &DateTime<Utc>) -> usize {
    dt.with_timezone(&Local).hour() as usize
}

pub fn json_u64(v: Option<&Value>) -> u64 {
    match v {
        Some(Value::Number(n)) => n
            .as_u64()
            .or_else(|| n.as_i64().map(|i| i.max(0) as u64))
            .or_else(|| n.as_f64().map(|f| f.max(0.0) as u64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<u64>().unwrap_or(0),
        _ => 0,
    }
}

pub fn json_i64(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .or_else(|| n.as_u64().map(|u| u as i64))
            .or_else(|| n.as_f64().map(|f| f as i64))
            .unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

pub fn top_tools_from_map(counts: &BTreeMap<String, u64>, limit: usize) -> Vec<ToolCount> {
    let mut pairs: Vec<ToolCount> = counts
        .iter()
        .filter(|(_, &c)| c > 0)
        .map(|(name, &count)| ToolCount {
            name: name.clone(),
            count,
        })
        .collect();
    pairs.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    pairs.truncate(limit);
    pairs
}

pub fn trim_timeline(events: Vec<TimelineEvent>, max_events: usize) -> Vec<TimelineEvent> {
    if events.len() <= max_events {
        return events;
    }
    let half = max_events / 2;
    let mut out = Vec::with_capacity(max_events);
    out.extend_from_slice(&events[..half]);
    out.extend_from_slice(&events[events.len() - half..]);
    out
}

pub fn dominant_category(counts: &BTreeMap<String, u64>) -> String {
    counts
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map(|(k, _)| k.clone())
        .unwrap_or_else(|| "other".to_string())
}

pub fn dominant_model(usage: &BTreeMap<String, TokenBuckets>) -> String {
    usage
        .iter()
        .max_by_key(|(_, b)| b.total())
        .map(|(m, _)| m.clone())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Accumulate daily task counts, local hourly tasks, and daily bounded active seconds from a session's task timestamps.
pub fn accumulate_task_metrics(
    task_dts: &[DateTime<Utc>],
    daily_tasks: &mut BTreeMap<String, u64>,
    daily_active_secs: &mut BTreeMap<String, u64>,
    hourly_tasks: &mut [u64; 24],
) {
    for (idx, dt) in task_dts.iter().enumerate() {
        let day = utc_day_string(dt);
        *daily_tasks.entry(day.clone()).or_insert(0) += 1;
        let hour = local_hour(dt);
        if hour < 24 {
            hourly_tasks[hour] += 1;
        }
        if let Some(next_dt) = task_dts.get(idx + 1) {
            let delta = (*next_dt - *dt).num_seconds();
            if delta > 0 {
                let capped = (delta as u64).min(MAX_TASK_DURATION_SECONDS);
                *daily_active_secs.entry(day).or_insert(0) += capped;
            }
        }
    }
}

/// Simple RFC-3986 percent-decoder for `file:///d%3A/...` workspace URIs.
pub fn decode_file_uri(uri: &str) -> String {
    let stripped = uri
        .strip_prefix("file:///")
        .or_else(|| uri.strip_prefix("file://"))
        .unwrap_or(uri);
    let bytes = stripped.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&out).into_owned();
    // Convert leading `d:/...` on Windows to `D:\...`
    if decoded.len() >= 2 && decoded.as_bytes()[1] == b':' {
        let mut chars = decoded.chars();
        if let Some(drive) = chars.next() {
            return format!("{}{}", drive.to_ascii_uppercase(), chars.as_str().replace('/', "\\"));
        }
    }
    decoded
}
