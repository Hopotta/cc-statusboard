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
    AgentId, CapabilityFlags, ExactTokensSupport, FilterStats, SessionRecord, TimelineEvent,
    TokenBuckets, TokenCompleteness, SENTINEL_INJECTED_SHARE,
};
use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;
use walkdir::WalkDir;

fn claude_cache() -> &'static FileParseCache<FileScan> {
    static CACHE: OnceLock<FileParseCache<FileScan>> = OnceLock::new();
    CACHE.get_or_init(FileParseCache::new)
}

pub fn clear_cache() {
    claude_cache().clear();
}

pub struct ClaudeCodeProvider;

impl AgentProvider for ClaudeCodeProvider {
    fn id(&self) -> AgentId {
        AgentId::ClaudeCode
    }

    fn capabilities(&self) -> CapabilityFlags {
        CapabilityFlags {
            exact_tokens: ExactTokensSupport::Yes,
            cache_breakdown: true,
            reasoning_tokens: false,
            tool_calls: true,
            tasks_and_time: true,
            subagent_folding: true,
            realtime_watch: true,
        }
    }

    fn default_paths(&self) -> Vec<PathBuf> {
        dirs::home_dir()
            .map(|h| vec![h.join(".claude").join("projects")])
            .unwrap_or_default()
    }

    fn scan(&self, custom_path: Option<&str>) -> ProviderScanOutput {
        let root = self
            .watch_paths(custom_path)
            .into_iter()
            .next()
            .unwrap_or_else(|| PathBuf::from("~/.claude/projects"));
        scan_claude_root(&root, self.capabilities())
    }
}

#[derive(Clone, Default)]
struct FileScan {
    path: PathBuf,
    is_subagent: bool,
    cwd: Option<String>,
    first_ts: Option<String>,
    last_ts: Option<String>,
    model_usage: BTreeMap<String, TokenBuckets>,
    usage_daily: BTreeMap<String, BTreeMap<String, TokenBuckets>>,
    task_dts: Vec<DateTime<Utc>>,
    tool_counts: BTreeMap<String, u64>,
    prompt_categories: BTreeMap<String, u64>,
    filter_stats: FilterStats,
    timeline: Vec<TimelineEvent>,
    parsed_lines: u64,
    skipped_lines: u64,
}

fn is_subagent_path(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str().to_str() == Some("subagents"))
}

fn user_plain_text(entry: &Value) -> String {
    let content = entry.get("message").and_then(|m| m.get("content"));
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter_map(|b| {
                if b.get("type").and_then(Value::as_str) == Some("text") {
                    b.get("text").and_then(Value::as_str)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

fn scan_one_file(path: &Path) -> FileScan {
    let mut scan = FileScan {
        path: path.to_path_buf(),
        is_subagent: is_subagent_path(path),
        ..Default::default()
    };

    let Ok(file) = File::open(path) else {
        return scan;
    };
    let reader = BufReader::with_capacity(64 * 1024, file);
    let mut seen_ids: HashSet<String> = HashSet::new();

    let (parsed_lines, skipped_lines) = for_each_jsonl_line(reader, |entry| {
        let ts_str = entry.get("timestamp").and_then(Value::as_str);
        if let Some(ts) = ts_str {
            if scan.first_ts.is_none() {
                scan.first_ts = Some(ts.to_string());
            }
            scan.last_ts = Some(ts.to_string());
        }
        if scan.cwd.is_none() {
            if let Some(cwd) = entry.get("cwd").and_then(Value::as_str) {
                if !cwd.is_empty() {
                    scan.cwd = Some(cwd.to_string());
                }
            }
        }

        match entry.get("type").and_then(Value::as_str) {
            Some("user") => {
                let has_tool_result = entry.get("toolUseResult").is_some();
                let is_meta = entry.get("isMeta").and_then(Value::as_bool).unwrap_or(false);
                let plain = user_plain_text(&entry);
                let is_injected = has_injected_prefix(&plain);

                scan.filter_stats.user_entries += 1;
                if has_tool_result {
                    scan.filter_stats.tool_result += 1;
                    return;
                }
                if let Some(ts) = ts_str {
                    if !scan.is_subagent {
                        scan.timeline.push(TimelineEvent {
                            t: ts.to_string(),
                            kind: "user".to_string(),
                            label: "user".to_string(),
                        });
                    }
                }
                if is_meta {
                    scan.filter_stats.is_meta += 1;
                    return;
                }
                if is_injected {
                    scan.filter_stats.injected += 1;
                    return;
                }

                scan.filter_stats.tasks += 1;
                if let Some(dt) = ts_str.and_then(parse_iso_utc) {
                    scan.task_dts.push(dt);
                }
                if !scan.is_subagent && !plain.trim().is_empty() {
                    let slug = classify_prompt(&plain);
                    *scan.prompt_categories.entry(slug.to_string()).or_insert(0) += 1;
                }
            }
            Some("assistant") => {
                let Some(msg) = entry.get("message") else {
                    return;
                };
                if let Some(blocks) = msg.get("content").and_then(Value::as_array) {
                    let mut tool_names = Vec::new();
                    for b in blocks {
                        if b.get("type").and_then(Value::as_str) == Some("tool_use") {
                            let name = b
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown");
                            *scan.tool_counts.entry(name.to_string()).or_insert(0) += 1;
                            tool_names.push(name);
                        }
                    }
                    if !scan.is_subagent {
                        if let Some(ts) = ts_str {
                            if !tool_names.is_empty() {
                                scan.timeline.push(TimelineEvent {
                                    t: ts.to_string(),
                                    kind: "tool".to_string(),
                                    label: tool_names.join(", "),
                                });
                            } else {
                                scan.timeline.push(TimelineEvent {
                                    t: ts.to_string(),
                                    kind: "assistant".to_string(),
                                    label: "reply".to_string(),
                                });
                            }
                        }
                    }
                }

                let Some(u) = msg.get("usage") else { return };
                if let Some(mid) = msg.get("id").and_then(Value::as_str) {
                    if !mid.is_empty() && !seen_ids.insert(mid.to_string()) {
                        return;
                    }
                }

                let buckets = TokenBuckets {
                    input: json_u64(u.get("input_tokens")),
                    output: json_u64(u.get("output_tokens")),
                    cache_write: json_u64(u.get("cache_creation_input_tokens")),
                    cache_read: json_u64(u.get("cache_read_input_tokens")),
                    reasoning: 0,
                };
                if buckets.is_zero() {
                    return;
                }

                let model = msg
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|m| !m.is_empty())
                    .unwrap_or("unknown")
                    .to_string();

                scan.model_usage
                    .entry(model.clone())
                    .or_default()
                    .add_assign(&buckets);

                if let Some(day) = ts_str.and_then(extract_utc_day) {
                    scan.usage_daily
                        .entry(day)
                        .or_default()
                        .entry(model)
                        .or_default()
                        .add_assign(&buckets);
                }
            }
            _ => {}
        }
    });

    scan.parsed_lines = parsed_lines;
    scan.skipped_lines = skipped_lines;
    scan.task_dts.sort();
    scan
}

pub fn scan_claude_root(root: &Path, capabilities: CapabilityFlags) -> ProviderScanOutput {
    let started = Instant::now();
    let mut out = ProviderScanOutput::empty(
        AgentId::ClaudeCode,
        "Append-only JSONL (message.id dedup)",
        root.display().to_string(),
        capabilities,
        None,
    );

    if !root.exists() {
        out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
        return out;
    }

    let mut files: Vec<PathBuf> = WalkDir::new(root)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| e.into_path())
        .filter(|p| {
            p.extension().and_then(|s| s.to_str()) == Some("jsonl")
                && !p
                    .components()
                    .any(|c| c.as_os_str().to_str() == Some("memory"))
                && p.metadata().map(|m| m.len() > 0).unwrap_or(false)
        })
        .collect();
    files.sort();

    if files.is_empty() {
        out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
        return out;
    }

    let cache = claude_cache();
    let scans: Vec<FileScan> = files
        .iter()
        .map(|p| cache.get_or_parse(p, scan_one_file))
        .collect();

    // Group main + subagent files by session UUID
    let mut session_groups: BTreeMap<String, Vec<&FileScan>> = BTreeMap::new();
    let mut slug_cwd_map: BTreeMap<PathBuf, String> = BTreeMap::new();

    for s in &scans {
        out.profile.parsed_records += s.parsed_lines;
        out.profile.skipped_records += s.skipped_lines;

        if !s.is_subagent {
            out.filter_stats.add_assign(&s.filter_stats);
            if let (Some(parent), Some(cwd)) = (s.path.parent(), s.cwd.as_ref()) {
                slug_cwd_map
                    .entry(parent.to_path_buf())
                    .or_insert_with(|| cwd.clone());
            }
        }

        // Accumulate daily tokens across main + subagents
        for (day, models) in &s.usage_daily {
            let day_entry = out.daily_tokens.entry(day.clone()).or_default();
            for (model, buckets) in models {
                day_entry
                    .entry(model.clone())
                    .or_default()
                    .add_assign(buckets);
            }
        }

        if !s.is_subagent {
            accumulate_task_metrics(
                &s.task_dts,
                &mut out.daily_tasks,
                &mut out.daily_active_secs,
                &mut out.hourly_tasks,
            );
            for (slug, count) in &s.prompt_categories {
                *out.prompt_categories.entry(slug.clone()).or_insert(0) += *count;
            }
        }

        let session_uuid = if s.is_subagent {
            s.path
                .parent()
                .and_then(|p| p.parent())
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
                .to_string()
        } else {
            s.path
                .file_stem()
                .and_then(|n| n.to_str())
                .unwrap_or("unknown")
                .to_string()
        };
        session_groups.entry(session_uuid).or_default().push(s);
    }

    for (session_id, group) in session_groups {
        let main: Vec<&FileScan> = group.iter().copied().filter(|s| !s.is_subagent).collect();
        let anchor = main.first().copied().unwrap_or(group[0]);
        let subagent_files = group.iter().filter(|s| s.is_subagent).count() as u64;

        let mut total_buckets = TokenBuckets::default();
        let mut model_usage: BTreeMap<String, TokenBuckets> = BTreeMap::new();
        let mut tool_counts: BTreeMap<String, u64> = BTreeMap::new();
        let mut prompt_cats: BTreeMap<String, u64> = BTreeMap::new();
        let mut timeline: Vec<TimelineEvent> = Vec::new();
        let mut tasks = 0u64;
        let mut active_seconds = 0u64;

        for s in &group {
            for (m, b) in &s.model_usage {
                total_buckets.add_assign(b);
                model_usage.entry(m.clone()).or_default().add_assign(b);
            }
            for (t, c) in &s.tool_counts {
                *tool_counts.entry(t.clone()).or_insert(0) += *c;
            }
            if !s.is_subagent {
                tasks += s.task_dts.len() as u64;
                active_seconds += compute_active_time_secs(&s.task_dts);
                for (slug, c) in &s.prompt_categories {
                    *prompt_cats.entry(slug.clone()).or_insert(0) += *c;
                }
                timeline.extend(s.timeline.iter().cloned());
            }
        }

        if total_buckets.is_zero() && tasks == 0 && active_seconds == 0 {
            continue;
        }

        // Resolve parent project CWD even for orphan subagent files
        let raw_cwd = anchor.cwd.clone().or_else(|| {
            let slug_dir = if anchor.is_subagent {
                anchor.path.parent()?.parent()?.parent()?.to_path_buf()
            } else {
                anchor.path.parent()?.to_path_buf()
            };
            slug_cwd_map.get(&slug_dir).cloned()
        });

        let project = project_label_from_cwd(raw_cwd.as_deref());
        let project_path = raw_cwd.unwrap_or_else(|| project.clone());
        let started_at = anchor
            .first_ts
            .clone()
            .unwrap_or_else(|| Utc::now().to_rfc3339());
        let last_active_at = anchor.last_ts.clone().unwrap_or_else(|| started_at.clone());

        out.sessions.push(SessionRecord {
            id: session_id,
            agent_id: AgentId::ClaudeCode,
            project,
            project_path,
            model_id: dominant_model(&model_usage),
            started_at,
            last_active_at,
            tasks,
            active_seconds,
            subagent_files,
            tokens: total_buckets,
            token_completeness: TokenCompleteness::Exact,
            top_tools: top_tools_from_map(&tool_counts, 8),
            prompt_category: dominant_category(&prompt_cats),
            timeline: trim_timeline(timeline, 60),
        });
    }

    if out.filter_stats.injected_share() > SENTINEL_INJECTED_SHARE {
        tracing::warn!(
            share = out.filter_stats.injected_share(),
            "Claude Code injected user entry share exceeded sentinel threshold"
        );
    }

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
    fn dedups_message_id_and_folds_subagents_and_filters_injected() {
        let dir = TempDir::new().unwrap();
        let slug = dir.path().join("proj-demo");
        let sub_dir = slug.join("sess-1").join("subagents");
        std::fs::create_dir_all(&sub_dir).unwrap();

        let mut main_f = File::create(slug.join("sess-1.jsonl")).unwrap();
        writeln!(main_f, r#"{{"type":"user","timestamp":"2026-10-01T10:00:00Z","cwd":"D:\\demo","message":{{"role":"user","content":"fix crash bug"}}}}"#).unwrap();
        writeln!(main_f, r#"{{"type":"user","timestamp":"2026-10-01T10:01:00Z","isMeta":true,"message":{{"role":"user","content":"meta"}}}}"#).unwrap();
        writeln!(main_f, r#"{{"type":"user","timestamp":"2026-10-01T10:02:00Z","message":{{"role":"user","content":"<command-name>/clear</command-name>"}}}}"#).unwrap();
        writeln!(main_f, r#"{{"type":"assistant","timestamp":"2026-10-01T10:02:10Z","message":{{"id":"msg_1","model":"claude-sonnet-4-5-20250929","content":[{{"type":"tool_use","name":"Read"}}],"usage":{{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":20,"cache_read_input_tokens":300}}}}}}"#).unwrap();
        // Duplicate message.id must NOT double count!
        writeln!(main_f, r#"{{"type":"assistant","timestamp":"2026-10-01T10:02:11Z","message":{{"id":"msg_1","model":"claude-sonnet-4-5-20250929","content":[{{"type":"text","text":"done"}}],"usage":{{"input_tokens":100,"output_tokens":50,"cache_creation_input_tokens":20,"cache_read_input_tokens":300}}}}}}"#).unwrap();
        writeln!(main_f, r#"{{"type":"user","timestamp":"2026-10-01T10:10:00Z","message":{{"role":"user","content":"add new feature"}}}}"#).unwrap();

        let mut sub_f = File::create(sub_dir.join("agent-1.jsonl")).unwrap();
        writeln!(sub_f, r#"{{"type":"assistant","isSidechain":true,"timestamp":"2026-10-01T10:05:00Z","cwd":"D:\\worktree-tmp","message":{{"id":"msg_sub","model":"claude-sonnet-4-5-20250929","usage":{{"input_tokens":50,"output_tokens":25,"cache_creation_input_tokens":0,"cache_read_input_tokens":100}}}}}}"#).unwrap();

        let out = scan_claude_root(dir.path(), ClaudeCodeProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.project, "demo");
        assert_eq!(s.tasks, 2);
        assert_eq!(s.active_seconds, 600);
        assert_eq!(s.subagent_files, 1);
        assert_eq!(s.tokens.input, 150);
        assert_eq!(s.tokens.output, 75);
        assert_eq!(s.tokens.cache_write, 20);
        assert_eq!(s.tokens.cache_read, 400);
        assert_eq!(out.filter_stats.is_meta, 1);
        assert_eq!(out.filter_stats.injected, 1);
        assert_eq!(out.filter_stats.tasks, 2);
    }

    #[test]
    fn survives_multibyte_utf8_timestamp_and_sorts_out_of_order_tasks() {
        let dir = TempDir::new().unwrap();
        let slug = dir.path().join("proj-edge");
        std::fs::create_dir_all(&slug).unwrap();
        let mut f = File::create(slug.join("sess-edge.jsonl")).unwrap();
        // Multi-byte UTF-8 timestamp whose byte index 10 splits a char boundary — must NOT panic!
        writeln!(f, r#"{{"type":"assistant","timestamp":"中文时间戳异常格式","message":{{"id":"m1","model":"claude-sonnet-4-5","usage":{{"input_tokens":50,"output_tokens":20}}}}}}"#).unwrap();
        // Out-of-order user tasks (10:10 before 10:00) -> active_seconds must still be 600s
        writeln!(f, r#"{{"type":"user","timestamp":"2026-10-02T10:10:00Z","cwd":"D:\\edge","message":{{"role":"user","content":"second"}}}}"#).unwrap();
        writeln!(f, r#"{{"type":"user","timestamp":"2026-10-02T10:00:00Z","cwd":"D:\\edge","message":{{"role":"user","content":"first"}}}}"#).unwrap();

        let out = scan_claude_root(dir.path(), ClaudeCodeProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        assert_eq!(out.sessions[0].tasks, 2);
        assert_eq!(out.sessions[0].active_seconds, 600);
        assert_eq!(out.daily_active_secs.get("2026-10-02").copied(), Some(600));
    }
}
