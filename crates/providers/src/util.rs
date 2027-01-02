use crate::ProviderScanOutput;
use chrono::{DateTime, Local, TimeZone, Timelike, Utc};
use ruzstd::frame::ReadFrameHeaderError;
use ruzstd::frame_decoder::{BlockDecodingStrategy, FrameDecoder, FrameDecoderError};
use serde_json::Value;
use statusboard_domain::{
    AgentConnectionState, TimelineEvent, TokenBuckets, ToolCount, MAX_TASK_DURATION_SECONDS,
};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read};
use std::time::Instant;

/// Shared bounded 4-thread pool reused across scans so periodic ticks don't spawn/tear down OS threads.
pub fn scan_thread_pool() -> Option<&'static rayon::ThreadPool> {
    static POOL: std::sync::OnceLock<Option<rayon::ThreadPool>> = std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(4)
            .thread_name(|i| format!("sb-scan-{i}"))
            .build()
            .ok()
    })
    .as_ref()
}

/// Share the bounded scan pool and preserve input order even when jobs finish
/// out of order. Each Rayon task inherits the caller's cancellation token.
pub(crate) fn parallel_map<T: Sync, R: Send>(jobs: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    use rayon::prelude::*;
    let token = crate::cancel::current();
    let run = |job: &T| {
        crate::cancel::run(token.as_ref(), || {
            (!crate::cancel::cancelled()).then(|| work(job))
        })
    };
    if jobs.len() > 1 {
        if let Some(pool) = scan_thread_pool() {
            return pool.install(|| jobs.par_iter().filter_map(run).collect());
        }
    }
    jobs.iter().filter_map(run).collect()
}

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

/// Streaming Zstandard reader that transparently decodes concatenated multi-frame `.zst`/`.zstd`
/// files (such as append-only session logs) as well as RFC 8878 skippable frames, while reusing
/// a single `FrameDecoder` scratch buffer across frames.
pub struct MultiFrameZstdReader<R: Read> {
    source: BufReader<R>,
    decoder: FrameDecoder,
    in_frame: bool,
    eof: bool,
}

impl<R: Read> MultiFrameZstdReader<R> {
    pub fn new(reader: R) -> Self {
        Self {
            source: BufReader::with_capacity(64 * 1024, reader),
            decoder: FrameDecoder::new(),
            in_frame: false,
            eof: false,
        }
    }
}

impl<R: Read> Read for MultiFrameZstdReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.eof || buf.is_empty() {
            return Ok(0);
        }

        loop {
            if crate::cancel::cancelled() {
                return Ok(0);
            }
            if self.in_frame {
                if self.decoder.can_collect() > 0 {
                    return self.decoder.read(buf);
                }
                if !self.decoder.is_finished() {
                    let target = buf.len().max(64 * 1024);
                    self.decoder
                        .decode_blocks(&mut self.source, BlockDecodingStrategy::UptoBytes(target))
                        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                    continue;
                }
                self.in_frame = false;
            }

            // Peek whether another concatenated frame follows in the underlying stream.
            if self.source.fill_buf()?.is_empty() {
                self.eof = true;
                return Ok(0);
            }

            match self.decoder.reset(&mut self.source) {
                Ok(()) => {
                    self.in_frame = true;
                }
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    // RFC 8878 skippable frame: discard payload bytes and continue to next frame.
                    let mut limited = (&mut self.source).take(u64::from(length));
                    let skipped = io::copy(&mut limited, &mut io::sink())?;
                    if skipped < u64::from(length) {
                        self.eof = true;
                        return Ok(0);
                    }
                }
                Err(FrameDecoderError::ReadFrameHeaderError(
                    ReadFrameHeaderError::MagicNumberReadError(err),
                )) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    self.eof = true;
                    return Ok(0);
                }
                Err(err) => {
                    return Err(io::Error::new(io::ErrorKind::InvalidData, err));
                }
            }
        }
    }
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
    while !crate::cancel::cancelled() {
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

pub(crate) fn model_name(raw: Option<&str>) -> &str {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("default"))
        .unwrap_or("unknown")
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
) -> Vec<statusboard_domain::SessionActivity> {
    let mut activity = Vec::<statusboard_domain::SessionActivity>::new();
    for (idx, dt) in task_dts.iter().enumerate() {
        let day = utc_day_string(dt);
        if activity.last().is_none_or(|d| d.day != day) {
            activity.push(statusboard_domain::SessionActivity {
                day,
                ..Default::default()
            });
        }
        let row = activity.last_mut().unwrap();
        row.tasks += 1;
        hourly_tasks[local_hour(dt)] += 1;
        if let Some(next_dt) = task_dts.get(idx + 1) {
            row.seconds += (*next_dt - *dt)
                .num_seconds()
                .clamp(0, MAX_TASK_DURATION_SECONDS as i64) as u64;
        }
    }
    for row in &activity {
        *daily_tasks.entry(row.day.clone()).or_default() += row.tasks;
        if row.seconds > 0 {
            *daily_active_secs.entry(row.day.clone()).or_default() += row.seconds;
        }
    }
    activity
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
            return format!(
                "{}{}",
                drive.to_ascii_uppercase(),
                chars.as_str().replace('/', "\\")
            );
        }
    }
    decoded
}

/// Merge per-day per-model token buckets into a target map.
pub fn merge_daily_tokens(
    target: &mut BTreeMap<String, BTreeMap<String, TokenBuckets>>,
    source: &BTreeMap<String, BTreeMap<String, TokenBuckets>>,
) {
    for (day, models) in source {
        let day_entry = target.entry(day.clone()).or_default();
        for (model, buckets) in models {
            day_entry
                .entry(model.clone())
                .or_default()
                .add_assign(buckets);
        }
    }
}

/// Accumulate prompt category slug counts into a target map.
pub fn merge_prompt_categories(target: &mut BTreeMap<String, u64>, source: &BTreeMap<String, u64>) {
    for (slug, count) in source {
        *target.entry(slug.clone()).or_insert(0) += *count;
    }
}

/// Compare two ISO-8601 timestamps descending by parsed UTC instant (falling back to lexicographic order).
/// Prevents mixed offsets (e.g. `Z` vs `+08:00`) from sorting out of chronological order.
pub fn cmp_iso_desc(a: &str, b: &str) -> Ordering {
    match (parse_iso_utc(a), parse_iso_utc(b)) {
        (Some(da), Some(db)) => db.cmp(&da).then_with(|| b.cmp(a)),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => b.cmp(a),
    }
}

/// Sort sessions chronologically descending and stamp provider state & elapsed duration.
pub fn finalize_provider_output(out: &mut ProviderScanOutput, started: Instant) {
    out.sessions
        .sort_by(|a, b| cmp_iso_desc(&a.last_active_at, &b.last_active_at));
    if out.profile.state != AgentConnectionState::Partial {
        out.profile.state = if out.sessions.is_empty() {
            AgentConnectionState::NotDetected
        } else {
            AgentConnectionState::Connected
        };
    }
    out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
}

#[cfg(test)]
pub(crate) fn encode_raw_zstd_frame_for_test(payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() < (1 << 21));
    let mut out = Vec::with_capacity(payload.len() + 12);
    out.extend_from_slice(&[0x28, 0xB5, 0x2F, 0xFD]);
    if payload.len() >= 256 {
        // Single_Segment_Flag=1 (0x20), FCS_Field_Size=01 (2-byte LE, 0x40)
        out.push(0x20 | 0x40);
        let fcs = (payload.len() as u16).wrapping_sub(256);
        out.extend_from_slice(&fcs.to_le_bytes());
    } else {
        // Single_Segment_Flag=1 (0x20), FCS_Field_Size=00 (1-byte)
        out.push(0x20);
        out.push(payload.len() as u8);
    }
    // Last_Block=1, Block_Type=0 (Raw), Block_Size=payload.len()
    let block_hdr: u32 = ((payload.len() as u32) << 3) | 1;
    out.extend_from_slice(&block_hdr.to_le_bytes()[..3]);
    out.extend_from_slice(payload);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn multi_frame_zstd_reader_decodes_concatenated_and_skippable_frames() {
        let mut blob = Vec::new();
        blob.extend_from_slice(&encode_raw_zstd_frame_for_test(b"{\"line\":1}\n"));
        // RFC 8878 skippable frame (magic 0x184D2A50, 4-byte payload)
        blob.extend_from_slice(&0x184D_2A50u32.to_le_bytes());
        blob.extend_from_slice(&4u32.to_le_bytes());
        blob.extend_from_slice(b"SKIP");
        blob.extend_from_slice(&encode_raw_zstd_frame_for_test(b"{\"line\":2}\n"));
        blob.extend_from_slice(&encode_raw_zstd_frame_for_test(b"{\"line\":3}\n"));

        let mut reader = MultiFrameZstdReader::new(Cursor::new(blob));
        let mut decoded = String::new();
        reader.read_to_string(&mut decoded).unwrap();
        assert_eq!(decoded, "{\"line\":1}\n{\"line\":2}\n{\"line\":3}\n");
    }
}

#[test]
fn offset_dates_sort_by_instant() {
    let earlier = "2026-03-02T01:00:00+08:00";
    let later = "2026-03-01T18:00:00Z";
    assert_eq!(extract_utc_day(earlier).as_deref(), Some("2026-03-01"));
    assert!(cmp_iso_desc(later, earlier).is_lt());
}
