use crate::file_cache::{FileParseCache, FileStamp};
use crate::util::{
    accumulate_task_metrics, dominant_category, dominant_model, extract_utc_day,
    finalize_provider_output, has_injected_prefix, json_u64, merge_daily_tokens,
    merge_prompt_categories, parse_iso_utc, top_tools_from_map, trim_timeline,
    MultiFrameZstdReader,
};
use crate::{AgentProvider, ProviderScanOutput};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use statusboard_domain::{
    classify_prompt, compute_active_time_secs, project_label_from_cwd, AgentId, CapabilityFlags,
    ExactTokensSupport, SessionRecord, TimelineEvent, TokenBuckets, TokenCompleteness,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;
use walkdir::WalkDir;

const CODEX_PARSER_VERSION: u32 = 5;

fn codex_cache() -> &'static FileParseCache<RolloutScan> {
    static CACHE: OnceLock<FileParseCache<RolloutScan>> = OnceLock::new();
    CACHE.get_or_init(FileParseCache::new)
}

pub fn clear_cache() {
    codex_cache().clear();
}

pub struct CodexProvider;

impl AgentProvider for CodexProvider {
    fn id(&self) -> AgentId {
        AgentId::Codex
    }

    fn capabilities(&self) -> CapabilityFlags {
        CapabilityFlags {
            exact_tokens: ExactTokensSupport::Yes,
            cache_breakdown: true,
            reasoning_tokens: false,
            tool_calls: true,
            tasks_and_time: true,
            subagent_folding: false,
            realtime_watch: true,
        }
    }

    fn default_paths(&self) -> Vec<PathBuf> {
        dirs::home_dir()
            .map(|h| {
                let codex = h.join(".codex");
                vec![codex.join("sessions"), codex.join("archived_sessions")]
            })
            .unwrap_or_default()
    }

    fn scan(&self, custom_path: Option<&str>) -> ProviderScanOutput {
        let roots = self.watch_paths(custom_path);
        scan_codex_roots(&roots, self.capabilities())
    }
}

#[derive(Clone, Copy, Default)]
struct RawCodexUsage {
    input_tokens: u64,
    cached_input_tokens: u64,
    cache_write_input_tokens: u64,
    output_tokens: u64,
}

impl RawCodexUsage {
    fn from_value(v: &Value) -> Option<Self> {
        if !v.is_object() {
            return None;
        }
        Some(Self {
            input_tokens: json_u64(v.get("input_tokens")),
            cached_input_tokens: json_u64(v.get("cached_input_tokens")),
            cache_write_input_tokens: json_u64(v.get("cache_write_input_tokens")),
            output_tokens: json_u64(v.get("output_tokens")),
        })
    }

    fn to_buckets(self) -> TokenBuckets {
        // `cached_input_tokens` is a subset of Codex `input_tokens`; split cleanly.
        let plain_input = self
            .input_tokens
            .saturating_sub(self.cached_input_tokens)
            .saturating_sub(self.cache_write_input_tokens);
        TokenBuckets {
            input: plain_input,
            output: self.output_tokens,
            cache_write: self.cache_write_input_tokens,
            cache_read: self.cached_input_tokens,
            reasoning: 0,
        }
    }

    fn has_reset_against(&self, prev: &Self) -> bool {
        self.input_tokens < prev.input_tokens
            || self.cached_input_tokens < prev.cached_input_tokens
            || self.cache_write_input_tokens < prev.cache_write_input_tokens
            || self.output_tokens < prev.output_tokens
    }

    fn delta_from(&self, prev: &Self) -> Self {
        Self {
            input_tokens: self.input_tokens.saturating_sub(prev.input_tokens),
            cached_input_tokens: self
                .cached_input_tokens
                .saturating_sub(prev.cached_input_tokens),
            cache_write_input_tokens: self
                .cache_write_input_tokens
                .saturating_sub(prev.cache_write_input_tokens),
            output_tokens: self.output_tokens.saturating_sub(prev.output_tokens),
        }
    }
}

struct CanonicalRecord {
    model: String,
    timestamp: Option<String>,
    response_id: Option<String>,
    turn_id: Option<String>,
    root_turn_id: Option<String>,
    usage: RawCodexUsage,
}

struct LegacyRecord {
    model: String,
    timestamp: Option<String>,
    cumulative: Option<RawCodexUsage>,
    latest: Option<RawCodexUsage>,
}

fn extract_input_text(content: Option<&Value>) -> String {
    let Some(arr) = content.and_then(Value::as_array) else {
        return String::new();
    };
    arr.iter()
        .filter_map(|b| {
            if b.get("type").and_then(Value::as_str) == Some("input_text") {
                b.get("text").and_then(Value::as_str)
            } else {
                None
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct RolloutScan {
    parsed_records: u64,
    skipped_records: u64,
    usage_daily: BTreeMap<String, BTreeMap<String, TokenBuckets>>,
    task_dts: Vec<DateTime<Utc>>,
    prompt_cats: BTreeMap<String, u64>,
    session: Option<SessionRecord>,
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn extract_ascii_timestamp_from_head(head: &[u8]) -> Option<&str> {
    const NEEDLE: &[u8] = b"\"timestamp\":\"";
    let start = find_bytes(head, NEEDLE)? + NEEDLE.len();
    let rest = &head[start..];
    let end = rest.iter().position(|&b| b == b'"')?;
    std::str::from_utf8(&rest[..end]).ok()
}

/// Lossless fast-path predicate for heavy Codex JSONL lines (e.g. `custom_tool_call_output`,
/// `function_call_output`, `reasoning`, `item_completed`, `compacted`) that account for 85–95%
/// of rollout bytes and carry neither token usage, user tasks, nor tool call names.
fn can_fast_skip_codex_line(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    if bytes.len() < 16 || bytes[0] != b'{' || bytes[bytes.len() - 1] != b'}' {
        return false;
    }
    let head = &bytes[..bytes.len().min(220)];
    if find_bytes(head, b"\"type\":\"compacted\"").is_some()
        || find_bytes(head, b"\"type\":\"world_state\"").is_some()
        || find_bytes(head, b"\"type\":\"inter_agent_communication_metadata\"").is_some()
    {
        return true;
    }
    if find_bytes(
        head,
        b"\"type\":\"response_item\",\"payload\":{\"type\":\"custom_tool_call_output\"",
    )
    .is_some()
        || find_bytes(
            head,
            b"\"type\":\"response_item\",\"payload\":{\"type\":\"function_call_output\"",
        )
        .is_some()
        || find_bytes(
            head,
            b"\"type\":\"response_item\",\"payload\":{\"type\":\"reasoning\"",
        )
        .is_some()
        || find_bytes(
            head,
            b"\"type\":\"response_item\",\"payload\":{\"type\":\"agent_message\"",
        )
        .is_some()
    {
        return true;
    }
    const EVENT_PREFIX: &[u8] = b"\"type\":\"event_msg\",\"payload\":{\"type\":\"";
    if let Some(pos) = find_bytes(head, EVENT_PREFIX) {
        let after = &head[pos + EVENT_PREFIX.len()..];
        if !after.starts_with(b"token_count\"")
            && !after.starts_with(b"task_started\"")
            && !after.starts_with(b"task_complete\"")
            && !after.starts_with(b"turn_aborted\"")
        {
            return true;
        }
    }
    false
}

fn is_zstd_rollout(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .map(|name| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".jsonl.zst") || lower.ends_with(".jsonl.zstd")
        })
        .unwrap_or(false)
}

fn codex_rollout_stem(path: &Path) -> Option<(String, bool)> {
    let name = path.file_name()?.to_str()?;
    let lower = name.to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix(".jsonl") {
        Some((stem.to_string(), false))
    } else if let Some(stem) = lower.strip_suffix(".jsonl.zst") {
        Some((stem.to_string(), true))
    } else {
        lower
            .strip_suffix(".jsonl.zstd")
            .map(|stem| (stem.to_string(), true))
    }
}

fn fallback_session_id_from_path(path: &Path) -> String {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return "codex-session".to_string();
    };
    for suffix in [".jsonl.zst", ".jsonl.zstd", ".jsonl"] {
        if name.len() > suffix.len()
            && name[name.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
        {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    path.file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("codex-session")
        .to_string()
}

fn scan_one_rollout(path: &Path) -> RolloutScan {
    let Ok(file) = File::open(path) else {
        return RolloutScan::default();
    };
    if is_zstd_rollout(path) {
        let reader = BufReader::with_capacity(64 * 1024, MultiFrameZstdReader::new(file));
        scan_rollout_reader(path, reader)
    } else {
        let reader = BufReader::with_capacity(64 * 1024, file);
        scan_rollout_reader(path, reader)
    }
}

fn scan_rollout_reader<R: BufRead>(path: &Path, mut reader: R) -> RolloutScan {
    let mut cwd: Option<String> = None;
    let mut session_id: Option<String> = None;
    let mut first_dt: Option<DateTime<Utc>> = None;
    let mut last_dt: Option<DateTime<Utc>> = None;
    let mut first_ts: Option<String> = None;
    let mut last_ts: Option<String> = None;
    let mut active_model = "unknown".to_string();
    let mut model_by_turn: BTreeMap<String, String> = BTreeMap::new();
    let mut canonical_records: Vec<CanonicalRecord> = Vec::new();
    let mut legacy_records: Vec<LegacyRecord> = Vec::new();
    let mut has_canonical = false;

    let mut task_dts: Vec<DateTime<Utc>> = Vec::new();
    let mut tool_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut prompt_cats: BTreeMap<String, u64> = BTreeMap::new();
    let mut timeline: Vec<TimelineEvent> = Vec::new();
    // Keep task lifecycle markers separate from user turns and billable usage.
    let mut lifecycle = None;

    let mut parsed_records = 0u64;
    let mut skipped_records = 0u64;
    let mut line_buf = String::with_capacity(8192);

    while !crate::cancel::cancelled() {
        line_buf.clear();
        match reader.read_line(&mut line_buf) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => {
                skipped_records += 1;
                break;
            }
        }
        let trimmed = line_buf.trim();
        if trimmed.is_empty() {
            continue;
        }
        if can_fast_skip_codex_line(trimmed) {
            let bytes = trimmed.as_bytes();
            let head = &bytes[..bytes.len().min(220)];
            if let Some(ts) = extract_ascii_timestamp_from_head(head) {
                if let Some(dt) = parse_iso_utc(ts) {
                    if first_dt.is_none_or(|prev| dt < prev) {
                        first_dt = Some(dt);
                        first_ts = Some(ts.to_string());
                    }
                    if last_dt.is_none_or(|prev| dt > prev) {
                        last_dt = Some(dt);
                        last_ts = Some(ts.to_string());
                    }
                }
            }
            parsed_records += 1;
            continue;
        }
        let entry = match serde_json::from_str::<Value>(trimmed) {
            Ok(v) if v.is_object() => {
                parsed_records += 1;
                v
            }
            _ => {
                skipped_records += 1;
                continue;
            }
        };

        let ts_str = entry.get("timestamp").and_then(Value::as_str);
        if let Some((ts, dt)) = ts_str.and_then(|s| parse_iso_utc(s).map(|dt| (s, dt))) {
            if first_dt.is_none_or(|prev| dt < prev) {
                first_dt = Some(dt);
                first_ts = Some(ts.to_string());
            }
            if last_dt.is_none_or(|prev| dt > prev) {
                last_dt = Some(dt);
                last_ts = Some(ts.to_string());
            }
        }
        let Some(payload) = entry.get("payload").filter(|v| v.is_object()) else {
            continue;
        };

        match entry.get("type").and_then(Value::as_str) {
            Some("session_meta") => {
                if cwd.is_none() {
                    cwd = payload
                        .get("cwd")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                }
                if session_id.is_none() {
                    session_id = payload
                        .get("id")
                        .or_else(|| payload.get("session_id"))
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                }
                if let Some(m) = payload
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    active_model = crate::util::model_name(Some(m)).to_owned();
                }
            }
            Some("turn_context") => {
                if cwd.is_none() {
                    cwd = payload
                        .get("cwd")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map(String::from);
                }
                if let Some(m) = payload
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    active_model = crate::util::model_name(Some(m)).to_owned();
                    for key in ["turn_id", "root_turn_id"] {
                        if let Some(tid) = payload.get(key).and_then(Value::as_str) {
                            model_by_turn.insert(tid.to_string(), active_model.clone());
                        }
                    }
                }
            }
            Some("token_usage_record") => {
                has_canonical = true;
                if let Some(usage) = payload.get("usage").and_then(RawCodexUsage::from_value) {
                    canonical_records.push(CanonicalRecord {
                        model: active_model.clone(),
                        timestamp: ts_str.map(String::from),
                        response_id: payload
                            .get("response_id")
                            .and_then(Value::as_str)
                            .map(String::from),
                        turn_id: payload
                            .get("turn_id")
                            .and_then(Value::as_str)
                            .map(String::from),
                        root_turn_id: payload
                            .get("root_turn_id")
                            .and_then(Value::as_str)
                            .map(String::from),
                        usage,
                    });
                }
            }
            Some("event_msg") => {
                match payload.get("type").and_then(Value::as_str) {
                    Some("task_started") => lifecycle = Some("running"),
                    Some("task_complete") => lifecycle = Some("assistant_done"),
                    Some("turn_aborted") => lifecycle = Some("aborted"),
                    _ => {}
                }
                if payload.get("type").and_then(Value::as_str) == Some("token_count") {
                    if let Some(info) = payload.get("info").filter(|v| v.is_object()) {
                        legacy_records.push(LegacyRecord {
                            model: active_model.clone(),
                            timestamp: ts_str.map(String::from),
                            cumulative: info
                                .get("total_token_usage")
                                .and_then(RawCodexUsage::from_value),
                            latest: info
                                .get("last_token_usage")
                                .and_then(RawCodexUsage::from_value),
                        });
                    }
                }
            }
            Some("response_item") => {
                let item_type = payload.get("type").and_then(Value::as_str).unwrap_or("");
                if item_type == "message" {
                    match payload.get("role").and_then(Value::as_str) {
                        Some("user") => {
                            let text = extract_input_text(payload.get("content"));
                            if !has_injected_prefix(&text) {
                                lifecycle = None;
                                if let Some(dt) = ts_str.and_then(parse_iso_utc) {
                                    task_dts.push(dt);
                                }
                                if !text.trim().is_empty() {
                                    let slug = classify_prompt(&text);
                                    *prompt_cats.entry(slug.to_string()).or_insert(0) += 1;
                                }
                                if let Some(ts) = ts_str {
                                    timeline.push(TimelineEvent {
                                        t: ts.to_string(),
                                        kind: "user".to_string(),
                                        label: "user".to_string(),
                                    });
                                }
                            }
                        }
                        Some("assistant") => {
                            lifecycle = match payload.get("phase").and_then(Value::as_str) {
                                Some("commentary") => Some("running"),
                                Some("final_answer") => Some("assistant_done"),
                                _ => None,
                            };
                            if let Some(ts) = ts_str {
                                timeline.push(TimelineEvent {
                                    t: ts.to_string(),
                                    kind: "assistant".to_string(),
                                    label: "reply".to_string(),
                                });
                            }
                        }
                        _ => {}
                    }
                } else if matches!(
                    item_type,
                    "function_call" | "custom_tool_call" | "tool_search_call"
                ) {
                    lifecycle = None;
                    let name = payload
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(item_type);
                    *tool_counts.entry(name.to_string()).or_insert(0) += 1;
                    if let Some(ts) = ts_str {
                        timeline.push(TimelineEvent {
                            t: ts.to_string(),
                            kind: "tool".to_string(),
                            label: name.to_string(),
                        });
                    }
                }
            }
            _ => {}
        }
    }

    let mut usage = Vec::new();
    let mut total_buckets = TokenBuckets::default();
    let mut model_usage: BTreeMap<String, TokenBuckets> = BTreeMap::new();
    let mut usage_daily: BTreeMap<String, BTreeMap<String, TokenBuckets>> = BTreeMap::new();
    let mut latest_context_tokens: Option<u64> = None;

    let mut add_usage = |model: &str, ts: Option<&str>, raw: RawCodexUsage| {
        let buckets = raw.to_buckets();
        if buckets.is_zero() {
            return;
        }
        let prompt_ctx = buckets.prompt_total();
        if prompt_ctx > 0 {
            latest_context_tokens = Some(prompt_ctx);
        }
        statusboard_domain::RequestGroup::record(
            &mut usage,
            ts.and_then(extract_utc_day).unwrap_or_default(),
            model,
            buckets,
        );
        total_buckets.add_assign(&buckets);
        model_usage
            .entry(model.to_string())
            .or_default()
            .add_assign(&buckets);
        if let Some(day) = ts.and_then(extract_utc_day) {
            usage_daily
                .entry(day)
                .or_default()
                .entry(model.to_string())
                .or_default()
                .add_assign(&buckets);
        }
    };

    if has_canonical {
        let mut seen_responses: HashSet<String> = HashSet::new();
        for rec in canonical_records {
            if let Some(ref rid) = rec.response_id {
                if !seen_responses.insert(rid.clone()) {
                    continue;
                }
            }
            let model = rec
                .turn_id
                .as_deref()
                .and_then(|t| model_by_turn.get(t))
                .or_else(|| {
                    rec.root_turn_id
                        .as_deref()
                        .and_then(|t| model_by_turn.get(t))
                })
                .cloned()
                .unwrap_or(rec.model);
            add_usage(&model, rec.timestamp.as_deref(), rec.usage);
        }
    } else {
        let mut prev_total: Option<RawCodexUsage> = None;
        for rec in legacy_records {
            let delta = match (rec.cumulative, rec.latest) {
                (Some(cum), latest) => {
                    let computed = match prev_total {
                        None => cum,
                        Some(prev) if cum.has_reset_against(&prev) => latest.unwrap_or(cum),
                        Some(prev) => cum.delta_from(&prev),
                    };
                    prev_total = Some(cum);
                    Some(computed)
                }
                (None, Some(latest)) => Some(latest),
                (None, None) => None,
            };
            if let Some(u) = delta {
                add_usage(&rec.model, rec.timestamp.as_deref(), u);
            }
        }
    }

    // Drop zero-token imported transcript stubs without usage records
    if total_buckets.is_zero() {
        return RolloutScan {
            parsed_records,
            skipped_records,
            ..Default::default()
        };
    }

    task_dts.sort();

    let id = session_id.unwrap_or_else(|| fallback_session_id_from_path(path));
    let project = project_label_from_cwd(cwd.as_deref());
    let project_path = cwd.unwrap_or_else(|| project.clone());
    let started_at = first_ts.unwrap_or_else(|| Utc::now().to_rfc3339());
    let last_active_at = last_ts.unwrap_or_else(|| started_at.clone());

    let last_event_kind = lifecycle
        .map(String::from)
        .or_else(|| timeline.last().map(|ev| ev.kind.clone()));
    let last_event_label = if lifecycle.is_some() {
        None
    } else {
        timeline.last().map(|ev| ev.label.clone())
    };

    let session = SessionRecord {
        additional_sources: Vec::new(),
        activity: Default::default(),
        usage,
        id,
        agent_id: AgentId::Codex,
        project,
        project_path,
        source_path: Some(path.display().to_string()),
        model_id: dominant_model(&model_usage),
        started_at,
        last_active_at,
        tasks: task_dts.len() as u64,
        active_seconds: compute_active_time_secs(&task_dts),
        subagent_files: 0,
        tokens: total_buckets,
        token_completeness: TokenCompleteness::Exact,
        latest_context_tokens,
        last_event_kind,
        last_event_label,
        top_tools: top_tools_from_map(&tool_counts, 8),
        prompt_category: dominant_category(&prompt_cats),
        timeline: trim_timeline(timeline, 60),
    };

    RolloutScan {
        parsed_records,
        skipped_records,
        usage_daily,
        task_dts,
        prompt_cats,
        session: Some(session),
    }
}

pub fn scan_codex_roots(roots: &[PathBuf], capabilities: CapabilityFlags) -> ProviderScanOutput {
    let started = Instant::now();
    let display_root = roots
        .first()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "~/.codex/sessions".to_string());
    let mut out = ProviderScanOutput::empty(
        AgentId::Codex,
        "Rollout JSONL / Zstd (canonical + legacy delta)",
        display_root,
        capabilities,
        None,
    );

    // Prefer uncompressed `.jsonl` when a directory temporarily contains both `.jsonl` and `.jsonl.zst`
    // for the same rollout stem during Codex background compression.
    let mut directories = HashMap::<PathBuf, PathBuf>::new();
    let mut by_stem: HashMap<(PathBuf, String), (PathBuf, FileStamp, bool)> = HashMap::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        for entry in WalkDir::new(root)
            .into_iter()
            .take_while(|_| !crate::cancel::cancelled())
            .filter_map(Result::ok)
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.into_path();
            let Some((stem, is_compressed)) = codex_rollout_stem(&p) else {
                continue;
            };
            // Single live stat avoids stale Windows NTFS `WIN32_FIND_DATA` len=0 on open rollout files
            let Some(stamp) = FileStamp::of(&p) else {
                continue;
            };
            if stamp.len == 0 {
                continue;
            }
            let dir_key = p
                .parent()
                .map(|d| {
                    directories
                        .entry(d.to_owned())
                        .or_insert_with(|| d.canonicalize().unwrap_or_else(|_| d.to_path_buf()))
                        .clone()
                })
                .unwrap_or_default();
            by_stem
                .entry((dir_key, stem))
                .and_modify(|existing| {
                    if existing.2 && !is_compressed {
                        *existing = (p.clone(), stamp, false);
                    }
                })
                .or_insert((p, stamp, is_compressed));
        }
    }
    let mut files: Vec<(PathBuf, FileStamp)> = by_stem
        .into_values()
        .map(|(path, stamp, _)| (path, stamp))
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let resolved =
        codex_cache().resolve_files("codex", CODEX_PARSER_VERSION, &files, scan_one_rollout);
    for scan in resolved {
        out.profile.parsed_records += scan.parsed_records;
        out.profile.skipped_records += scan.skipped_records;
        if let Some(session) = &scan.session {
            merge_daily_tokens(&mut out.daily_tokens, &scan.usage_daily);
            let mut session = session.clone();
            session.activity = accumulate_task_metrics(
                &scan.task_dts,
                &mut out.daily_tasks,
                &mut out.daily_active_secs,
                &mut out.hourly_tasks,
            );
            merge_prompt_categories(&mut out.prompt_categories, &scan.prompt_cats);
            out.sessions.push(session);
        }
    }

    // Merge resumed rollout files that share the same native `session_id`
    struct MergedSession {
        record: SessionRecord,
        dominant_tokens: u64,
        tool_counts: BTreeMap<String, u64>,
    }
    let mut merged: BTreeMap<String, MergedSession> = BTreeMap::new();
    for s in out.sessions.drain(..) {
        let s_tokens = s.tokens.total();
        merged
            .entry(s.id.clone())
            .and_modify(|entry| {
                if s_tokens > entry.dominant_tokens {
                    entry.dominant_tokens = s_tokens;
                    entry.record.model_id = s.model_id.clone();
                }
                if let Some(path) = &s.source_path {
                    let current = &mut entry.record;
                    if current.source_path.as_ref() != Some(path)
                        && !current.additional_sources.contains(path)
                    {
                        let additional = if crate::util::cmp_iso_desc(
                            &s.last_active_at,
                            &current.last_active_at,
                        )
                        .is_lt()
                        {
                            current.source_path.replace(path.clone())
                        } else {
                            Some(path.clone())
                        };
                        current.additional_sources.extend(additional);
                    }
                }
                entry.record.tokens.add_assign(&s.tokens);
                entry.record.activity.extend(s.activity.iter().cloned());
                entry.record.usage.extend(s.usage.iter().cloned());
                entry.record.tasks += s.tasks;
                entry.record.active_seconds += s.active_seconds;
                if crate::util::cmp_iso_desc(&s.started_at, &entry.record.started_at).is_gt() {
                    entry.record.started_at = s.started_at.clone();
                }
                if crate::util::cmp_iso_desc(&s.last_active_at, &entry.record.last_active_at)
                    .is_lt()
                {
                    entry.record.last_active_at = s.last_active_at.clone();
                    if s.latest_context_tokens.is_some() {
                        entry.record.latest_context_tokens = s.latest_context_tokens;
                    }
                    if s.last_event_kind.is_some() {
                        entry.record.last_event_kind = s.last_event_kind.clone();
                        entry.record.last_event_label = s.last_event_label.clone();
                    }
                }
                for tc in &s.top_tools {
                    *entry.tool_counts.entry(tc.name.clone()).or_insert(0) += tc.count;
                }
                entry.record.timeline.extend(s.timeline.iter().cloned());
            })
            .or_insert_with(|| {
                let mut tool_counts = BTreeMap::new();
                for tc in &s.top_tools {
                    *tool_counts.entry(tc.name.clone()).or_insert(0) += tc.count;
                }
                MergedSession {
                    record: s,
                    dominant_tokens: s_tokens,
                    tool_counts,
                }
            });
    }
    out.sessions = merged
        .into_values()
        .map(|mut entry| {
            entry.record.top_tools = top_tools_from_map(&entry.tool_counts, 8);
            entry
                .record
                .timeline
                .sort_by(|a, b| crate::util::cmp_iso_desc(&b.t, &a.t));
            entry.record.timeline = trim_timeline(entry.record.timeline, 60);
            entry.record
        })
        .collect();

    finalize_provider_output(&mut out, started);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn desktop_lifecycle_keeps_progress_distinct_from_completion_and_abort() {
        let mut log = String::from(
            r#"{"type":"token_usage_record","payload":{"usage":{"input_tokens":14}}}"#,
        );
        for (entry, kind) in [
            (
                r#"{"type":"event_msg","payload":{"type":"task_started"}}"#,
                "running",
            ),
            (
                r#"{"type":"response_item","payload":{"type":"message","role":"assistant","phase":"commentary"}}"#,
                "running",
            ),
            (
                r#"{"type":"event_msg","payload":{"type":"task_complete"}}"#,
                "assistant_done",
            ),
            (
                r#"{"type":"event_msg","payload":{"type":"task_started"}}"#,
                "running",
            ),
            (
                r#"{"type":"event_msg","payload":{"type":"turn_aborted"}}"#,
                "aborted",
            ),
        ] {
            log.push('\n');
            log.push_str(entry);
            let result = scan_rollout_reader(Path::new("desktop.jsonl"), log.as_bytes());
            let session = result.session.unwrap();
            assert_eq!(session.last_event_kind.as_deref(), Some(kind));
            assert_eq!(session.tokens.total(), 14);
            assert_eq!(session.tasks, 0);
        }
    }

    #[test]
    fn legacy_model_is_bound_when_usage_arrives() {
        let data = br#"{"type":"event_msg","timestamp":"2026-01-01T00:00:00Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1}}}}
{"type":"turn_context","payload":{"model":"gpt-5"}}
{"type":"event_msg","timestamp":"2026-01-01T00:01:00Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":11}}}}
{"type":"turn_context","payload":{"model":"gpt-5.4"}}
{"type":"event_msg","timestamp":"2026-01-01T00:02:00Z","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":111}}}}"#;
        let scan = scan_rollout_reader(Path::new("rollout-test.jsonl"), &data[..]);
        let daily = &scan.usage_daily["2026-01-01"];
        assert_eq!(daily["unknown"].input, 1);
        assert_eq!(daily["gpt-5"].input, 10);
        assert_eq!(daily["gpt-5.4"].input, 100);
        assert_eq!(scan.session.unwrap().usage.len(), 3);
    }

    #[test]
    fn canonical_dedup_and_legacy_delta_work() {
        let dir = TempDir::new().unwrap();
        let mut f1 = File::create(dir.path().join("rollout-1.jsonl")).unwrap();
        writeln!(f1, r#"{{"timestamp":"2026-10-05T08:00:00Z","type":"session_meta","payload":{{"id":"cdx-1","cwd":"D:\\proj","model":"gpt-5.3-codex"}}}}"#).unwrap();
        writeln!(f1, r#"{{"timestamp":"2026-10-05T08:00:01Z","type":"token_usage_record","payload":{{"response_id":"r1","turn_id":"t1","usage":{{"input_tokens":1000,"cached_input_tokens":600,"cache_write_input_tokens":0,"output_tokens":200}}}}}}"#).unwrap();
        writeln!(f1, r#"{{"timestamp":"2026-10-05T08:00:02Z","type":"token_usage_record","payload":{{"response_id":"r1","turn_id":"t1","usage":{{"input_tokens":1000,"cached_input_tokens":600,"cache_write_input_tokens":0,"output_tokens":200}}}}}}"#).unwrap();
        writeln!(f1, r#"{{"timestamp":"2026-10-05T08:00:03Z","type":"turn_context","payload":{{"turn_id":"t1","model":"gpt-6-sol"}}}}"#).unwrap();

        let out = scan_codex_roots(&[dir.path().to_path_buf()], CodexProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.id, "cdx-1");
        assert_eq!(s.model_id, "gpt-6-sol");
        assert_eq!(s.tokens.input, 400);
        assert_eq!(s.tokens.cache_read, 600);
        assert_eq!(s.tokens.output, 200);
    }

    #[test]
    fn survives_multibyte_utf8_timestamp_sorts_tasks_and_merges_resumed_rollouts() {
        let dir = TempDir::new().unwrap();
        let mut f1 = File::create(dir.path().join("rollout-a.jsonl")).unwrap();
        writeln!(f1, r#"{{"timestamp":"2026-10-05T08:00:00Z","type":"session_meta","payload":{{"id":"cdx-resume","cwd":"D:\\proj","model":"gpt-6-sol"}}}}"#).unwrap();
        writeln!(f1, r#"{{"timestamp":"中文坏时间戳边界测试","type":"token_usage_record","payload":{{"response_id":"r0","usage":{{"input_tokens":100,"cached_input_tokens":0,"output_tokens":50}}}}}}"#).unwrap();
        // Out-of-order user tasks
        writeln!(f1, r#"{{"timestamp":"2026-10-05T08:05:00Z","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"second task"}}]}}}}"#).unwrap();
        writeln!(f1, r#"{{"timestamp":"2026-10-05T08:00:00Z","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"first task"}}]}}}}"#).unwrap();

        let mut f2 = File::create(dir.path().join("rollout-b.jsonl")).unwrap();
        writeln!(f2, r#"{{"timestamp":"2026-10-05T09:00:00Z","type":"session_meta","payload":{{"id":"cdx-resume","cwd":"D:\\proj","model":"gpt-6-sol"}}}}"#).unwrap();
        writeln!(f2, r#"{{"timestamp":"2026-10-05T09:00:01Z","type":"token_usage_record","payload":{{"response_id":"r2","usage":{{"input_tokens":200,"cached_input_tokens":50,"output_tokens":100}}}}}}"#).unwrap();

        let out = scan_codex_roots(&[dir.path().to_path_buf()], CodexProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.id, "cdx-resume");
        assert_eq!(s.additional_sources.len(), 1);
        let transcript = crate::transcript::load_session_transcript(s, Some("first task"));
        assert_eq!(transcript.matches, [1]);
        assert_eq!(transcript.total_turns, 2);
        assert_eq!(s.tasks, 2);
        assert_eq!(s.active_seconds, 300);
        assert_eq!(s.tokens.input, 250);
        assert_eq!(s.tokens.cache_read, 50);
        assert_eq!(s.tokens.output, 150);
    }

    #[test]
    fn reads_zstd_rollouts_fast_skips_heavy_records_and_dedups_dual_stems() {
        use crate::util::encode_raw_zstd_frame_for_test;
        let dir = TempDir::new().unwrap();

        let zst_jsonl = concat!(
            r#"{"timestamp":"2026-11-05T08:00:00Z","type":"session_meta","payload":{"id":"cdx-zst-1","cwd":"D:\\proj-zst","model":"gpt-5.3-codex"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-05T08:00:05Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"fix bug"}]}}"#,
            "\n",
            r#"{"timestamp":"2026-11-05T08:00:10Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"c1","output":"very large output payload"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-05T08:00:12Z","type":"event_msg","payload":{"type":"item_completed","item":"x"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-05T08:00:15Z","type":"token_usage_record","payload":{"response_id":"rz1","turn_id":"tz1","usage":{"input_tokens":500,"cached_input_tokens":300,"output_tokens":100}}}"#,
            "\n",
            r#"{"timestamp":"2026-11-05T08:02:05Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"add test"}]}}"#,
            "\n",
            r#"{"timestamp":"2026-11-05T08:02:20Z","type":"response_item","payload":{"type":"reasoning","summary":[]}}"#,
            "\n",
        );
        std::fs::write(
            dir.path().join("rollout-2026-11-05T08-00-00-z1.jsonl.zst"),
            encode_raw_zstd_frame_for_test(zst_jsonl.as_bytes()),
        )
        .unwrap();

        // Duplicate stem: both .jsonl and .jsonl.zst exist -> must only count the uncompressed .jsonl once
        let live_jsonl = concat!(
            r#"{"timestamp":"2026-11-06T09:00:00Z","type":"session_meta","payload":{"id":"cdx-dup-1","cwd":"D:\\proj-zst","model":"gpt-5.3-codex"}}"#,
            "\n",
            r#"{"timestamp":"2026-11-06T09:00:01Z","type":"token_usage_record","payload":{"response_id":"rd1","usage":{"input_tokens":200,"cached_input_tokens":0,"output_tokens":50}}}"#,
            "\n",
        );
        std::fs::write(dir.path().join("rollout-dup.jsonl"), live_jsonl).unwrap();
        std::fs::write(
            dir.path().join("rollout-dup.jsonl.zst"),
            encode_raw_zstd_frame_for_test(live_jsonl.as_bytes()),
        )
        .unwrap();

        let out = scan_codex_roots(&[dir.path().to_path_buf()], CodexProvider.capabilities());
        assert_eq!(out.sessions.len(), 2);

        let zst_sess = out.sessions.iter().find(|s| s.id == "cdx-zst-1").unwrap();
        assert_eq!(zst_sess.tokens.input, 200);
        assert_eq!(zst_sess.tokens.cache_read, 300);
        assert_eq!(zst_sess.tokens.output, 100);
        assert_eq!(zst_sess.tasks, 2);
        assert_eq!(zst_sess.active_seconds, 120);
        assert_eq!(zst_sess.last_active_at, "2026-11-05T08:02:20Z");
        assert!(out.daily_tokens.contains_key("2026-11-05"));

        let dup_sess = out.sessions.iter().find(|s| s.id == "cdx-dup-1").unwrap();
        assert_eq!(dup_sess.tokens.input, 200);
        assert_eq!(dup_sess.tokens.output, 50);
    }
}
