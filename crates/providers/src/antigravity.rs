use crate::file_cache::{DbSnapshotCache, FileParseCache, FileStamp};
use crate::sqlite_snapshot::SqliteSnapshot;
use crate::util::{
    accumulate_task_metrics, decode_file_uri, dominant_category, dominant_model,
    finalize_provider_output, for_each_jsonl_line, json_u64, merge_daily_tokens,
    merge_prompt_categories, parse_iso_utc, resolve_root_ancestor, top_tools_from_map,
    trim_timeline, utc_day_string,
};
use crate::{AgentProvider, ProviderScanOutput};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use statusboard_domain::{
    classify_prompt, compute_active_time_secs, project_label_from_cwd, AgentId, CapabilityFlags,
    ExactTokensSupport, SessionRecord, TimelineEvent, TokenBuckets, TokenCompleteness,
};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use walkdir::WalkDir;

const ANTIGRAVITY_PARSER_VERSION: u32 = 3;
const ANTIGRAVITY_SUMMARIES_VERSION: u32 = 1;

fn antigravity_cache() -> &'static FileParseCache<TranscriptFileScan> {
    static CACHE: OnceLock<FileParseCache<TranscriptFileScan>> = OnceLock::new();
    CACHE.get_or_init(FileParseCache::new)
}

fn antigravity_summaries_cache() -> &'static DbSnapshotCache<BTreeMap<String, ConvSummary>> {
    static CACHE: OnceLock<DbSnapshotCache<BTreeMap<String, ConvSummary>>> = OnceLock::new();
    CACHE.get_or_init(DbSnapshotCache::new)
}

pub fn clear_cache() {
    antigravity_cache().clear();
    antigravity_summaries_cache().clear();
}

pub struct AntigravityProvider;

impl AgentProvider for AntigravityProvider {
    fn id(&self) -> AgentId {
        AgentId::Antigravity
    }

    fn capabilities(&self) -> CapabilityFlags {
        CapabilityFlags {
            exact_tokens: ExactTokensSupport::Yes,
            cache_breakdown: true,
            reasoning_tokens: true,
            tool_calls: true,
            tasks_and_time: true,
            subagent_folding: true,
            realtime_watch: true,
        }
    }

    fn default_paths(&self) -> Vec<PathBuf> {
        dirs::home_dir()
            .map(|h| vec![h.join(".gemini").join("antigravity")])
            .unwrap_or_default()
    }

    fn scan(&self, custom_path: Option<&str>) -> ProviderScanOutput {
        let root = self
            .watch_paths(custom_path)
            .into_iter()
            .next()
            .unwrap_or_else(|| PathBuf::from("~/.gemini/antigravity"));
        scan_antigravity_root(&root, self.capabilities())
    }
}

#[derive(Serialize, Deserialize)]
struct ConvSummary {
    workspace_path: Option<String>,
    parent_id: Option<String>,
}

fn load_conversation_summaries(root: &Path) -> Arc<BTreeMap<String, ConvSummary>> {
    let candidates = [
        root.join("conversation_summaries.db"),
        root.join("brain").join("conversation_summaries.db"),
    ];
    let Some(db_path) = candidates.into_iter().find(|p| p.exists()) else {
        return Arc::new(BTreeMap::new());
    };
    antigravity_summaries_cache()
        .get_or_load_persistent(
            "antigravity_summaries",
            ANTIGRAVITY_SUMMARIES_VERSION,
            &db_path,
            read_conversation_summaries_db,
        )
        .unwrap_or_else(|| Arc::new(BTreeMap::new()))
}

fn read_conversation_summaries_db(db_path: &Path) -> Option<BTreeMap<String, ConvSummary>> {
    let snapshot = SqliteSnapshot::open(db_path).ok()?;
    let conn = snapshot.conn();
    let mut map = BTreeMap::new();

    // Tolerant query against conversation_summaries table (schema may vary slightly across builds)
    let queries = [
        "SELECT conversation_id, workspace_uris, parent_conversation_id FROM conversation_summaries",
        "SELECT id, workspace_uris, parent_conversation_id FROM conversation_summaries",
        "SELECT conversation_id, workspace_uris, NULL FROM conversation_summaries",
    ];
    for sql in queries {
        if let Ok(mut stmt) = conn.prepare(sql) {
            if let Ok(rows) = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1).ok().flatten(),
                    row.get::<_, Option<String>>(2).ok().flatten(),
                ))
            }) {
                for (cid, uris_raw, parent_id) in rows.flatten() {
                    if crate::cancel::cancelled() {
                        break;
                    }
                    let workspace_path = uris_raw.and_then(|raw| {
                        if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&raw) {
                            arr.first().and_then(Value::as_str).map(decode_file_uri)
                        } else if !raw.trim().is_empty() {
                            Some(decode_file_uri(raw.trim()))
                        } else {
                            None
                        }
                    });
                    map.insert(
                        cid,
                        ConvSummary {
                            workspace_path,
                            parent_id: parent_id.filter(|s| !s.is_empty()),
                        },
                    );
                }
                break;
            }
        }
    }
    Some(map)
}

#[derive(Default)]
struct ConvAgg {
    project_path: Option<String>,
    source_path: Option<String>,
    first_ts: Option<DateTime<Utc>>,
    last_ts: Option<DateTime<Utc>>,
    subagent_files: u64,
    total_buckets: TokenBuckets,
    usage: Vec<statusboard_domain::RequestGroup>,
    model_usage: BTreeMap<String, TokenBuckets>,
    task_dts: Vec<DateTime<Utc>>,
    tool_counts: BTreeMap<String, u64>,
    prompt_cats: BTreeMap<String, u64>,
    timeline: Vec<TimelineEvent>,
    latest_context_tokens: Option<u64>,
}

fn resolve_root_conv(id: &str, summaries: &BTreeMap<String, ConvSummary>) -> String {
    resolve_root_ancestor(id, |cur| {
        summaries
            .get(cur)
            .and_then(|s| s.parent_id.as_deref())
            .filter(|parent| summaries.contains_key(*parent))
    })
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct TranscriptFileScan {
    parsed_records: u64,
    skipped_records: u64,
    first_ts: Option<DateTime<Utc>>,
    last_ts: Option<DateTime<Utc>>,
    total_buckets: TokenBuckets,
    usage: Vec<statusboard_domain::RequestGroup>,
    model_usage: BTreeMap<String, TokenBuckets>,
    daily_tokens: BTreeMap<String, BTreeMap<String, TokenBuckets>>,
    task_dts: Vec<DateTime<Utc>>,
    tool_counts: BTreeMap<String, u64>,
    prompt_cats: BTreeMap<String, u64>,
    timeline: Vec<TimelineEvent>,
    latest_context_tokens: Option<u64>,
}

fn parse_transcript_file(path: &Path) -> TranscriptFileScan {
    let mut scan = TranscriptFileScan::default();
    let Ok(file) = File::open(path) else {
        return scan;
    };
    let reader = BufReader::with_capacity(64 * 1024, file);

    let (parsed_records, skipped_records) = for_each_jsonl_line(reader, |val| {
        let ts_str = val
            .get("timestamp")
            .or_else(|| val.get("created_at"))
            .and_then(Value::as_str);
        let dt_opt = ts_str.and_then(parse_iso_utc);
        if let Some(dt) = dt_opt {
            scan.first_ts = Some(scan.first_ts.map_or(dt, |p| p.min(dt)));
            scan.last_ts = Some(scan.last_ts.map_or(dt, |p| p.max(dt)));
        }

        let kind = val
            .get("type")
            .or_else(|| val.get("event_type"))
            .or_else(|| val.get("kind"))
            .and_then(Value::as_str)
            .unwrap_or("");

        if kind.contains("USER_INPUT") || kind == "user" {
            if let Some(dt) = dt_opt {
                scan.task_dts.push(dt);
                scan.timeline.push(TimelineEvent {
                    t: dt.to_rfc3339(),
                    kind: "user".to_string(),
                    label: "user".to_string(),
                });
            }
            if let Some(text) = val
                .get("content")
                .or_else(|| val.get("text"))
                .or_else(|| val.get("message"))
                .and_then(Value::as_str)
            {
                let slug = classify_prompt(text);
                *scan.prompt_cats.entry(slug.to_string()).or_insert(0) += 1;
            }
        } else {
            // Both `MODEL:PLANNER_RESPONSE` and `SYSTEM:CHECKPOINT` are independent LLM calls
            if let Some((buckets, model)) = extract_ag_usage(&val) {
                let ctx = buckets.prompt_total();
                if ctx > 0 {
                    scan.latest_context_tokens = Some(ctx);
                }
                statusboard_domain::RequestGroup::record(
                    &mut scan.usage,
                    dt_opt.as_ref().map(utc_day_string).unwrap_or_default(),
                    &model,
                    buckets,
                );
                scan.total_buckets.add_assign(&buckets);
                scan.model_usage
                    .entry(model.clone())
                    .or_default()
                    .add_assign(&buckets);
                if let Some(dt) = dt_opt {
                    scan.daily_tokens
                        .entry(utc_day_string(&dt))
                        .or_default()
                        .entry(model)
                        .or_default()
                        .add_assign(&buckets);
                }
            }

            if let Some(calls) = val.get("tool_calls").and_then(Value::as_array) {
                for call in calls {
                    let name = call
                        .get("name")
                        .or_else(|| call.get("tool"))
                        .and_then(Value::as_str)
                        .unwrap_or("tool");
                    *scan.tool_counts.entry(name.to_string()).or_insert(0) += 1;
                    if let Some(dt) = dt_opt {
                        scan.timeline.push(TimelineEvent {
                            t: dt.to_rfc3339(),
                            kind: "tool".to_string(),
                            label: name.to_string(),
                        });
                    }
                }
            } else if kind.contains("PLANNER_RESPONSE") {
                if let Some(dt) = dt_opt {
                    scan.timeline.push(TimelineEvent {
                        t: dt.to_rfc3339(),
                        kind: "assistant".to_string(),
                        label: "reply".to_string(),
                    });
                }
            }
        }
    });

    scan.parsed_records = parsed_records;
    scan.skipped_records = skipped_records;
    scan.timeline = trim_timeline(scan.timeline, 60);
    scan
}

fn extract_ag_usage(entry: &Value) -> Option<(TokenBuckets, String)> {
    // Check common locations: top-level `usage`, `token_usage`, `metadata.usage`, or flat fields
    let u = entry
        .get("usage")
        .or_else(|| entry.get("token_usage"))
        .or_else(|| entry.get("metadata").and_then(|m| m.get("usage")))
        .unwrap_or(entry);

    let input = json_u64(
        u.get("input_tokens")
            .or_else(|| u.get("inputTokens"))
            .or_else(|| u.get("prompt_tokens")),
    );
    let output = json_u64(
        u.get("output_tokens")
            .or_else(|| u.get("outputTokens"))
            .or_else(|| u.get("completion_tokens")),
    );
    let cache_read = json_u64(
        u.get("cache_read_tokens")
            .or_else(|| u.get("cacheReadTokens"))
            .or_else(|| u.get("cached_content_token_count")),
    );
    let cache_write = json_u64(
        u.get("cache_write_tokens")
            .or_else(|| u.get("cacheWriteTokens"))
            .or_else(|| u.get("cache_creation_input_tokens")),
    );
    let reasoning = json_u64(
        u.get("thinking_tokens")
            .or_else(|| u.get("reasoning_tokens"))
            .or_else(|| u.get("thoughts_token_count")),
    );

    let buckets = TokenBuckets {
        input,
        output,
        cache_write,
        cache_read,
        reasoning,
    };
    if buckets.is_zero() {
        return None;
    }

    let model = crate::util::model_name(
        entry
            .get("model")
            .or_else(|| entry.get("model_id"))
            .or_else(|| entry.get("metadata").and_then(|m| m.get("model")))
            .and_then(Value::as_str),
    )
    .to_string();

    Some((buckets, model))
}

pub fn scan_antigravity_root(root: &Path, capabilities: CapabilityFlags) -> ProviderScanOutput {
    let started = Instant::now();
    let brain_dir = if root.join("brain").exists() {
        root.join("brain")
    } else {
        root.to_path_buf()
    };

    let mut out = ProviderScanOutput::empty(
        AgentId::Antigravity,
        "transcript.jsonl + SQLite WAL snapshot",
        brain_dir.display().to_string(),
        capabilities,
        None,
    );

    if !brain_dir.exists() {
        out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
        return out;
    }

    let summaries = load_conversation_summaries(root);
    let mut aggs: BTreeMap<String, ConvAgg> = BTreeMap::new();
    let cache = antigravity_cache();
    cache.hydrate_from_disk_once("antigravity", ANTIGRAVITY_PARSER_VERSION);
    let mut newly_parsed: Vec<(PathBuf, FileStamp, Arc<TranscriptFileScan>)> = Vec::new();

    for entry in WalkDir::new(&brain_dir)
        .max_depth(5)
        .into_iter()
        .take_while(|_| !crate::cancel::cancelled())
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.into_path();
        if p.file_name().and_then(|n| n.to_str()) != Some("transcript.jsonl") {
            continue;
        }
        // Conversation ID is the directory right under `brain/`
        let conv_id = p
            .strip_prefix(&brain_dir)
            .ok()
            .and_then(|rel| rel.components().next())
            .and_then(|c| c.as_os_str().to_str())
            .unwrap_or("antigravity-conv")
            .to_string();

        let root_id = resolve_root_conv(&conv_id, summaries.as_ref());
        let is_subagent = root_id != conv_id;
        let agg = aggs.entry(root_id.clone()).or_default();
        if is_subagent {
            agg.subagent_files += 1;
        }
        if agg.project_path.is_none() {
            if let Some(ws) = summaries
                .get(&root_id)
                .or_else(|| summaries.get(&conv_id))
                .and_then(|s| s.workspace_path.clone())
            {
                agg.project_path = Some(ws);
            }
        }

        let file_scan = match FileStamp::of(&p) {
            Some(stamp) => {
                if let Some(hit) = cache.get_if_fresh(&p, stamp) {
                    hit
                } else {
                    let parsed =
                        cache.insert_with_stamp(p.clone(), stamp, parse_transcript_file(&p));
                    newly_parsed.push((p.clone(), stamp, Arc::clone(&parsed)));
                    parsed
                }
            }
            None => Arc::new(parse_transcript_file(&p)),
        };
        out.profile.parsed_records += file_scan.parsed_records;
        out.profile.skipped_records += file_scan.skipped_records;

        if let Some(dt) = file_scan.first_ts {
            agg.first_ts = Some(agg.first_ts.map_or(dt, |p| p.min(dt)));
        }
        if let Some(dt) = file_scan.last_ts {
            agg.last_ts = Some(agg.last_ts.map_or(dt, |p| p.max(dt)));
        }
        agg.usage.extend(file_scan.usage.iter().cloned());
        agg.total_buckets.add_assign(&file_scan.total_buckets);
        for (model, buckets) in &file_scan.model_usage {
            agg.model_usage
                .entry(model.clone())
                .or_default()
                .add_assign(buckets);
        }
        merge_daily_tokens(&mut out.daily_tokens, &file_scan.daily_tokens);
        for (tool, count) in &file_scan.tool_counts {
            *agg.tool_counts.entry(tool.clone()).or_insert(0) += *count;
        }
        if !is_subagent {
            if agg.source_path.is_none() {
                agg.source_path = Some(p.display().to_string());
            }
            if file_scan.latest_context_tokens.is_some() {
                agg.latest_context_tokens = file_scan.latest_context_tokens;
            }
            agg.task_dts.extend_from_slice(&file_scan.task_dts);
            merge_prompt_categories(&mut agg.prompt_cats, &file_scan.prompt_cats);
            agg.timeline.extend(file_scan.timeline.iter().cloned());
        }
    }

    if !newly_parsed.is_empty() {
        cache.persist_batch_to_disk("antigravity", ANTIGRAVITY_PARSER_VERSION, &newly_parsed);
    }

    for (id, mut agg) in aggs {
        agg.task_dts.sort();
        let active_seconds = compute_active_time_secs(&agg.task_dts);
        let tasks = agg.task_dts.len() as u64;
        if agg.total_buckets.is_zero() && tasks == 0 {
            continue;
        }
        let activity = accumulate_task_metrics(
            &agg.task_dts,
            &mut out.daily_tasks,
            &mut out.daily_active_secs,
            &mut out.hourly_tasks,
        );
        for (slug, c) in &agg.prompt_cats {
            *out.prompt_categories.entry(slug.clone()).or_insert(0) += *c;
        }
        let project = project_label_from_cwd(agg.project_path.as_deref());
        let project_path = agg.project_path.unwrap_or_else(|| project.clone());
        let started_at = agg.first_ts.unwrap_or_else(Utc::now).to_rfc3339();
        let last_active_at = agg
            .last_ts
            .map(|d| d.to_rfc3339())
            .unwrap_or_else(|| started_at.clone());
        agg.timeline
            .sort_by(|a, b| crate::util::cmp_iso_desc(&b.t, &a.t));
        let last_event_kind = agg.timeline.last().map(|e| e.kind.clone());
        let last_event_label = agg.timeline.last().map(|e| e.label.clone());

        out.sessions.push(SessionRecord {
            additional_sources: Vec::new(),
            activity,
            usage: agg.usage,
            id,
            agent_id: AgentId::Antigravity,
            project,
            project_path,
            source_path: agg.source_path,
            model_id: dominant_model(&agg.model_usage),
            started_at,
            last_active_at,
            tasks,
            active_seconds,
            subagent_files: agg.subagent_files,
            tokens: agg.total_buckets,
            token_completeness: TokenCompleteness::Exact,
            latest_context_tokens: agg.latest_context_tokens,
            last_event_kind,
            last_event_label,
            top_tools: top_tools_from_map(&agg.tool_counts, 8),
            prompt_category: dominant_category(&agg.prompt_cats),
            timeline: trim_timeline(agg.timeline, 60),
        });
    }

    finalize_provider_output(&mut out, started);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn parses_planner_and_checkpoint_independently() {
        let dir = TempDir::new().unwrap();
        let logs = dir
            .path()
            .join("brain")
            .join("conv-1")
            .join(".system_generated")
            .join("logs");
        std::fs::create_dir_all(&logs).unwrap();
        let mut f = File::create(logs.join("transcript.jsonl")).unwrap();
        writeln!(f, r#"{{"type":"USER_EXPLICIT:USER_INPUT","timestamp":"2026-12-10T10:00:00Z","content":"implement pricing sync"}}"#).unwrap();
        writeln!(f, r#"{{"type":"MODEL:PLANNER_RESPONSE","timestamp":"2026-12-10T10:01:00Z","model":"gemini-4-neon-xhigh","usage":{{"input_tokens":1000,"output_tokens":300,"cache_read_tokens":5000,"thinking_tokens":400}},"tool_calls":[{{"name":"read_file"}}]}}"#).unwrap();
        writeln!(f, r#"{{"type":"SYSTEM:CHECKPOINT","timestamp":"2026-12-10T10:02:00Z","model":"gemini-4-neon-xhigh","usage":{{"input_tokens":200,"output_tokens":100,"cache_read_tokens":6000}}}}"#).unwrap();

        let out = scan_antigravity_root(dir.path(), AntigravityProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.model_id, "gemini-4-neon-xhigh");
        assert_eq!(s.tokens.input, 1200);
        assert_eq!(s.tokens.output, 400);
        assert_eq!(s.tokens.cache_read, 11000);
        assert_eq!(s.tokens.reasoning, 400);
        assert_eq!(s.tasks, 1);
    }

    #[test]
    fn folds_nested_subagents_via_summaries_db_and_guards_cycles() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("conversation_summaries.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE conversation_summaries (
                conversation_id TEXT PRIMARY KEY,
                workspace_uris TEXT,
                parent_conversation_id TEXT
             );
             INSERT INTO conversation_summaries VALUES ('root-1', '[\"file:///d%3A/repo/my%20app\"]', NULL);
             INSERT INTO conversation_summaries VALUES ('child-1', NULL, 'root-1');
             INSERT INTO conversation_summaries VALUES ('grandchild-1', NULL, 'child-1');
             INSERT INTO conversation_summaries VALUES ('cyc-a', NULL, 'cyc-b');
             INSERT INTO conversation_summaries VALUES ('cyc-b', NULL, 'cyc-a');",
        )
        .unwrap();
        drop(conn);

        for (cid, line) in [
            (
                "root-1",
                r#"{"type":"USER_EXPLICIT:USER_INPUT","timestamp":"2026-12-10T10:00:00Z","content":"plan"}"#,
            ),
            (
                "grandchild-1",
                r#"{"type":"MODEL:PLANNER_RESPONSE","timestamp":"2026-12-10T10:01:00Z","model":"gemini-4-neon","usage":{"input_tokens":300,"output_tokens":100}}"#,
            ),
            (
                "cyc-a",
                r#"{"type":"MODEL:PLANNER_RESPONSE","timestamp":"2026-12-10T10:02:00Z","model":"gemini-4-neon","usage":{"input_tokens":50,"output_tokens":20}}"#,
            ),
        ] {
            let logs = dir.path().join("brain").join(cid);
            std::fs::create_dir_all(&logs).unwrap();
            let mut f = File::create(logs.join("transcript.jsonl")).unwrap();
            writeln!(f, "{line}").unwrap();
        }

        let out = scan_antigravity_root(dir.path(), AntigravityProvider.capabilities());
        let root = out.sessions.iter().find(|s| s.id == "root-1").unwrap();
        assert_eq!(root.project, "my app");
        assert_eq!(root.subagent_files, 1);
        assert_eq!(root.tokens.input, 300);
        assert_eq!(root.tasks, 1);
        // Cycle conversations must terminate cleanly without infinite loop
        assert!(out.sessions.len() >= 2);
    }
}
