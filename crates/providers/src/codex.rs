use crate::file_cache::FileParseCache;
use crate::util::{
    accumulate_task_metrics, dominant_category, dominant_model, extract_utc_day,
    for_each_jsonl_line, has_injected_prefix, json_u64, parse_iso_utc, top_tools_from_map,
    trim_timeline,
};
use crate::{AgentProvider, ProviderScanOutput};
use chrono::{DateTime, Utc};
use serde_json::Value;
use statusboard_domain::{
    classify_prompt, compute_active_time_secs, project_label_from_cwd, AgentConnectionState,
    AgentId, CapabilityFlags, ExactTokensSupport, SessionRecord, TimelineEvent, TokenBuckets,
    TokenCompleteness,
};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;
use walkdir::WalkDir;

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
    timestamp: Option<String>,
    response_id: Option<String>,
    turn_id: Option<String>,
    root_turn_id: Option<String>,
    usage: RawCodexUsage,
}

struct LegacyRecord {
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

#[derive(Clone, Default)]
struct RolloutScan {
    parsed_records: u64,
    skipped_records: u64,
    usage_daily: BTreeMap<String, BTreeMap<String, TokenBuckets>>,
    task_dts: Vec<DateTime<Utc>>,
    prompt_cats: BTreeMap<String, u64>,
    session: Option<SessionRecord>,
}

fn scan_one_rollout(path: &Path) -> RolloutScan {
    let Ok(file) = File::open(path) else {
        return RolloutScan::default();
    };
    let reader = BufReader::with_capacity(64 * 1024, file);

    let mut cwd: Option<String> = None;
    let mut session_id: Option<String> = None;
    let mut first_ts: Option<String> = None;
    let mut last_ts: Option<String> = None;
    let mut fallback_model = "gpt-5-codex".to_string();
    let mut model_by_turn: BTreeMap<String, String> = BTreeMap::new();
    let mut canonical_records: Vec<CanonicalRecord> = Vec::new();
    let mut legacy_records: Vec<LegacyRecord> = Vec::new();
    let mut has_canonical = false;

    let mut task_dts: Vec<DateTime<Utc>> = Vec::new();
    let mut tool_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut prompt_cats: BTreeMap<String, u64> = BTreeMap::new();
    let mut timeline: Vec<TimelineEvent> = Vec::new();

    let (parsed_records, skipped_records) = for_each_jsonl_line(reader, |entry| {
        let ts_str = entry.get("timestamp").and_then(Value::as_str);
        if let Some(ts) = ts_str {
            if first_ts.is_none() {
                first_ts = Some(ts.to_string());
            }
            last_ts = Some(ts.to_string());
        }
        let Some(payload) = entry.get("payload").filter(|v| v.is_object()) else {
            return;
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
                    fallback_model = m.to_string();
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
                    fallback_model = m.to_string();
                    for key in ["turn_id", "root_turn_id"] {
                        if let Some(tid) = payload.get(key).and_then(Value::as_str) {
                            model_by_turn.insert(tid.to_string(), m.to_string());
                        }
                    }
                }
            }
            Some("token_usage_record") => {
                has_canonical = true;
                if let Some(usage) = payload.get("usage").and_then(RawCodexUsage::from_value) {
                    canonical_records.push(CanonicalRecord {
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
                if payload.get("type").and_then(Value::as_str) == Some("token_count") {
                    if let Some(info) = payload.get("info").filter(|v| v.is_object()) {
                        legacy_records.push(LegacyRecord {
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
    });

    let mut total_buckets = TokenBuckets::default();
    let mut model_usage: BTreeMap<String, TokenBuckets> = BTreeMap::new();
    let mut usage_daily: BTreeMap<String, BTreeMap<String, TokenBuckets>> = BTreeMap::new();

    let mut add_usage = |model: &str, ts: Option<&str>, raw: RawCodexUsage| {
        let buckets = raw.to_buckets();
        if buckets.is_zero() {
            return;
        }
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
                .or_else(|| rec.root_turn_id.as_deref().and_then(|t| model_by_turn.get(t)))
                .cloned()
                .unwrap_or_else(|| fallback_model.clone());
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
                add_usage(&fallback_model, rec.timestamp.as_deref(), u);
            }
        }
    }

    // Drop zero-token imported transcript stubs (exact parity with collector/codex_parser.py)
    if total_buckets.is_zero() {
        return RolloutScan {
            parsed_records,
            skipped_records,
            ..Default::default()
        };
    }

    task_dts.sort();

    let id = session_id.unwrap_or_else(|| {
        path.file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("codex-session")
            .to_string()
    });
    let project = project_label_from_cwd(cwd.as_deref());
    let project_path = cwd.unwrap_or_else(|| project.clone());
    let started_at = first_ts.unwrap_or_else(|| Utc::now().to_rfc3339());
    let last_active_at = last_ts.unwrap_or_else(|| started_at.clone());

    let session = SessionRecord {
        id,
        agent_id: AgentId::Codex,
        project,
        project_path,
        model_id: dominant_model(&model_usage),
        started_at,
        last_active_at,
        tasks: task_dts.len() as u64,
        active_seconds: compute_active_time_secs(&task_dts),
        subagent_files: 0,
        tokens: total_buckets,
        token_completeness: TokenCompleteness::Exact,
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
        "Rollout JSONL (canonical + legacy delta)",
        display_root,
        capabilities,
        None,
    );

    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        for entry in WalkDir::new(root).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.into_path();
            if p.extension().and_then(|s| s.to_str()) != Some("jsonl") {
                continue;
            }
            if p.metadata().map(|m| m.len() == 0).unwrap_or(true) {
                continue;
            }
            let key = p.canonicalize().unwrap_or_else(|_| p.clone());
            if seen_paths.insert(key) {
                files.push(p);
            }
        }
    }
    files.sort();

    let cache = codex_cache();
    for path in &files {
        let scan = cache.get_or_parse(path, scan_one_rollout);
        out.profile.parsed_records += scan.parsed_records;
        out.profile.skipped_records += scan.skipped_records;
        if let Some(session) = scan.session {
            for (day, models) in scan.usage_daily {
                let day_entry = out.daily_tokens.entry(day).or_default();
                for (m, b) in models {
                    day_entry.entry(m).or_default().add_assign(&b);
                }
            }
            accumulate_task_metrics(
                &scan.task_dts,
                &mut out.daily_tasks,
                &mut out.daily_active_secs,
                &mut out.hourly_tasks,
            );
            for (slug, c) in &scan.prompt_cats {
                *out.prompt_categories.entry(slug.clone()).or_insert(0) += *c;
            }
            out.sessions.push(session);
        }
    }

    // Merge resumed rollout files that share the same native `session_id`
    let mut merged: BTreeMap<String, SessionRecord> = BTreeMap::new();
    for s in out.sessions.drain(..) {
        merged
            .entry(s.id.clone())
            .and_modify(|existing| {
                existing.tokens.add_assign(&s.tokens);
                existing.tasks += s.tasks;
                existing.active_seconds += s.active_seconds;
                if s.started_at < existing.started_at {
                    existing.started_at = s.started_at.clone();
                }
                if s.last_active_at > existing.last_active_at {
                    existing.last_active_at = s.last_active_at.clone();
                }
            })
            .or_insert(s);
    }
    out.sessions = merged.into_values().collect();
    out.sessions
        .sort_by(|a, b| b.last_active_at.cmp(&a.last_active_at));
    out.profile.state = if out.sessions.is_empty() {
        AgentConnectionState::NotDetected
    } else {
        AgentConnectionState::Connected
    };
    out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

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
        assert_eq!(s.tasks, 2);
        assert_eq!(s.active_seconds, 300);
        assert_eq!(s.tokens.input, 250);
        assert_eq!(s.tokens.cache_read, 50);
        assert_eq!(s.tokens.output, 150);
    }
}
