use crate::file_cache::DbSnapshotCache;
use crate::sqlite_snapshot::SqliteSnapshot;
use crate::util::{
    accumulate_task_metrics, dominant_category, dominant_model, finalize_provider_output, json_u64,
    merge_prompt_categories, parse_epoch_utc, resolve_root_ancestor, top_tools_from_map,
    trim_timeline, utc_day_string,
};
use crate::{AgentProvider, ProviderScanOutput};
use chrono::{DateTime, Utc};
use serde_json::Value;
use statusboard_domain::{
    classify_prompt, compute_active_time_secs, project_label_from_cwd, AgentId, CapabilityFlags,
    ExactTokensSupport, SessionRecord, TimelineEvent, TokenBuckets, TokenCompleteness,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;

const OPENCODE_PARSER_VERSION: u32 = 3;

fn opencode_cache() -> &'static DbSnapshotCache<ProviderScanOutput> {
    static CACHE: OnceLock<DbSnapshotCache<ProviderScanOutput>> = OnceLock::new();
    CACHE.get_or_init(DbSnapshotCache::new)
}

pub fn clear_cache() {
    opencode_cache().clear();
}

pub struct OpenCodeProvider;

impl AgentProvider for OpenCodeProvider {
    fn id(&self) -> AgentId {
        AgentId::OpenCode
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
            .map(|h| {
                vec![h
                    .join(".local")
                    .join("share")
                    .join("opencode")
                    .join("opencode.db")]
            })
            .unwrap_or_default()
    }

    fn scan(&self, custom_path: Option<&str>) -> ProviderScanOutput {
        let db_path = self
            .watch_paths(custom_path)
            .into_iter()
            .next()
            .unwrap_or_else(|| PathBuf::from("~/.local/share/opencode/opencode.db"));
        scan_opencode_db(&db_path, self.capabilities())
    }
}

struct SessionRow {
    id: String,
    parent_id: Option<String>,
    directory: Option<String>,
    time_created: i64,
    time_updated: i64,
}

#[derive(Default)]
struct SessionAgg {
    project_path: Option<String>,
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

fn resolve_root_session(id: &str, parent_map: &BTreeMap<String, Option<String>>) -> String {
    resolve_root_ancestor(id, |cur| {
        parent_map
            .get(cur)
            .and_then(|p| p.as_deref())
            .filter(|parent| parent_map.contains_key(*parent))
    })
}

pub fn scan_opencode_db(db_path: &Path, capabilities: CapabilityFlags) -> ProviderScanOutput {
    let started = Instant::now();
    if let Some(cached) =
        opencode_cache().get_or_load_persistent("opencode", OPENCODE_PARSER_VERSION, db_path, |p| {
            Some(scan_opencode_db_uncached(p, capabilities.clone()))
        })
    {
        let mut out = (*cached).clone();
        out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
        return out;
    }

    let mut out = ProviderScanOutput::empty(
        AgentId::OpenCode,
        "SQLite WAL Snapshot (opencode.db)",
        db_path.display().to_string(),
        capabilities,
        None,
    );
    out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
    out
}

fn scan_opencode_db_uncached(db_path: &Path, capabilities: CapabilityFlags) -> ProviderScanOutput {
    let started = Instant::now();
    let mut out = ProviderScanOutput::empty(
        AgentId::OpenCode,
        "SQLite WAL Snapshot (opencode.db)",
        db_path.display().to_string(),
        capabilities,
        None,
    );

    let snapshot = match SqliteSnapshot::open(db_path) {
        Ok(s) => s,
        Err(err) => {
            tracing::debug!("opencode snapshot skipped: {err}");
            out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
            return out;
        }
    };

    let conn = snapshot.conn();

    // 1. Load sessions and parent_id links
    let mut sessions_raw: Vec<SessionRow> = Vec::new();
    if let Ok(mut stmt) =
        conn.prepare("SELECT id, parent_id, directory, time_created, time_updated FROM session")
    {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok(SessionRow {
                id: row.get::<_, String>(0)?,
                parent_id: row.get::<_, Option<String>>(1).ok().flatten(),
                directory: row.get::<_, Option<String>>(2).ok().flatten(),
                time_created: row.get::<_, i64>(3).unwrap_or(0),
                time_updated: row.get::<_, i64>(4).unwrap_or(0),
            })
        }) {
            for r in rows.flatten() {
                if crate::cancel::cancelled() {
                    break;
                }
                sessions_raw.push(r);
            }
        }
    }

    let parent_map: BTreeMap<String, Option<String>> = sessions_raw
        .iter()
        .map(|s| (s.id.clone(), s.parent_id.clone()))
        .collect();

    let mut aggs: BTreeMap<String, SessionAgg> = BTreeMap::new();
    for s in &sessions_raw {
        let root_id = resolve_root_session(&s.id, &parent_map);
        let agg = aggs.entry(root_id.clone()).or_default();
        if s.id != root_id {
            agg.subagent_files += 1;
        } else if agg.project_path.is_none() {
            agg.project_path = s.directory.clone();
        }
        if let Some(dt) = parse_epoch_utc(s.time_created) {
            agg.first_ts = Some(match agg.first_ts {
                Some(prev) => prev.min(dt),
                None => dt,
            });
        }
        if let Some(dt) = parse_epoch_utc(s.time_updated) {
            agg.last_ts = Some(match agg.last_ts {
                Some(prev) => prev.max(dt),
                None => dt,
            });
        }
    }

    // 2. Read `message` table ONLY for token usage (never `part(step-finish)` to avoid 2x count)
    if let Ok(mut stmt) =
        conn.prepare("SELECT session_id, time_created, data FROM message ORDER BY time_created ASC")
    {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1).unwrap_or(0),
                row.get::<_, String>(2)?,
            ))
        }) {
            for item in rows.flatten() {
                if crate::cancel::cancelled() {
                    break;
                }
                let (session_id, time_created, data_str) = item;
                let Ok(data) = serde_json::from_str::<Value>(&data_str) else {
                    out.profile.skipped_records += 1;
                    continue;
                };
                out.profile.parsed_records += 1;

                let root_id = resolve_root_session(&session_id, &parent_map);
                let is_subagent = root_id != session_id;
                let agg = aggs.entry(root_id).or_default();
                let dt_opt = parse_epoch_utc(time_created);

                if let Some(dt) = dt_opt {
                    agg.first_ts = Some(agg.first_ts.map_or(dt, |p| p.min(dt)));
                    agg.last_ts = Some(agg.last_ts.map_or(dt, |p| p.max(dt)));
                }

                match data.get("role").and_then(Value::as_str) {
                    Some("user") => {
                        if !is_subagent {
                            if let Some(dt) = dt_opt {
                                agg.task_dts.push(dt);
                                agg.timeline.push(TimelineEvent {
                                    t: dt.to_rfc3339(),
                                    kind: "user".to_string(),
                                    label: "user".to_string(),
                                });
                            }
                            if let Some(summary) = data
                                .get("summary")
                                .and_then(|s| s.get("title"))
                                .and_then(Value::as_str)
                            {
                                let slug = classify_prompt(summary);
                                *agg.prompt_cats.entry(slug.to_string()).or_insert(0) += 1;
                            }
                        }
                    }
                    Some("assistant") => {
                        if !is_subagent {
                            if let Some(dt) = dt_opt {
                                agg.timeline.push(TimelineEvent {
                                    t: dt.to_rfc3339(),
                                    kind: "assistant".to_string(),
                                    label: "reply".to_string(),
                                });
                            }
                        }
                        let Some(tokens) = data.get("tokens") else {
                            continue;
                        };
                        let cache = tokens.get("cache");
                        // Empirically verified: OpenCode `tokens.input` is already uncached input
                        let buckets = TokenBuckets {
                            input: json_u64(tokens.get("input")),
                            output: json_u64(tokens.get("output")),
                            reasoning: json_u64(tokens.get("reasoning")),
                            cache_read: json_u64(cache.and_then(|c| c.get("read"))),
                            cache_write: json_u64(cache.and_then(|c| c.get("write"))),
                        };
                        if buckets.is_zero() {
                            continue;
                        }
                        let model = data
                            .get("modelID")
                            .or_else(|| data.get("model").and_then(|m| m.get("modelID")))
                            .or_else(|| data.get("model"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .unwrap_or("unknown")
                            .to_string();

                        if !is_subagent {
                            let ctx = buckets.prompt_total();
                            if ctx > 0 {
                                agg.latest_context_tokens = Some(ctx);
                            }
                        }
                        statusboard_domain::RequestGroup::record(
                            &mut agg.usage,
                            dt_opt.as_ref().map(utc_day_string).unwrap_or_default(),
                            &model,
                            buckets,
                        );
                        agg.total_buckets.add_assign(&buckets);
                        agg.model_usage
                            .entry(model.clone())
                            .or_default()
                            .add_assign(&buckets);

                        if let Some(dt) = dt_opt {
                            let day = utc_day_string(&dt);
                            out.daily_tokens
                                .entry(day)
                                .or_default()
                                .entry(model)
                                .or_default()
                                .add_assign(&buckets);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // 3. Read `part` table for tool calls ONLY
    if let Ok(mut stmt) = conn.prepare(
        "SELECT session_id, time_created, data FROM part WHERE data LIKE '%\"type\":\"tool\"%'",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1).unwrap_or(0),
                row.get::<_, String>(2)?,
            ))
        }) {
            for (session_id, time_created, data_str) in rows.flatten() {
                if crate::cancel::cancelled() {
                    break;
                }
                let Ok(data) = serde_json::from_str::<Value>(&data_str) else {
                    continue;
                };
                if data.get("type").and_then(Value::as_str) != Some("tool") {
                    continue;
                }
                let tool_name = data
                    .get("tool")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_string();
                let root_id = resolve_root_session(&session_id, &parent_map);
                let is_subagent = root_id != session_id;
                let agg = aggs.entry(root_id).or_default();
                *agg.tool_counts.entry(tool_name.clone()).or_insert(0) += 1;
                if !is_subagent {
                    if let Some(dt) = parse_epoch_utc(time_created) {
                        agg.timeline.push(TimelineEvent {
                            t: dt.to_rfc3339(),
                            kind: "tool".to_string(),
                            label: tool_name,
                        });
                    }
                }
            }
        }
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
        merge_prompt_categories(&mut out.prompt_categories, &agg.prompt_cats);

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
            agent_id: AgentId::OpenCode,
            project,
            project_path,
            source_path: Some(db_path.display().to_string()),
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
    use rusqlite::Connection;
    use tempfile::TempDir;

    #[test]
    fn reads_opencode_without_double_counting_step_finish() {
        let dir = TempDir::new().unwrap();
        let db = dir.path().join("opencode.db");
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE session (id TEXT, parent_id TEXT, directory TEXT, time_created INTEGER, time_updated INTEGER);
             CREATE TABLE message (id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
             CREATE TABLE part (id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
             INSERT INTO session VALUES ('s1', NULL, 'D:\\work\\app', 1760000000000, 1760000600000);
             INSERT INTO session VALUES ('s2', 's1', 'D:\\work\\app', 1760000100000, 1760000200000);
             INSERT INTO message VALUES ('m1', 's1', 1760000000000, '{\"role\":\"user\",\"summary\":{\"title\":\"fix test error\"}}');
             INSERT INTO message VALUES ('m2', 's1', 1760000050000, '{\"role\":\"assistant\",\"modelID\":\"MiniMax-M3\",\"tokens\":{\"input\":500,\"output\":200,\"reasoning\":100,\"cache\":{\"read\":4000,\"write\":300}}}');
             INSERT INTO message VALUES ('m3', 's2', 1760000150000, '{\"role\":\"assistant\",\"modelID\":\"MiniMax-M3\",\"tokens\":{\"input\":100,\"output\":50,\"reasoning\":0,\"cache\":{\"read\":500,\"write\":0}}}');
             INSERT INTO part VALUES ('p1', 's1', 1760000040000, '{\"type\":\"step-finish\",\"tokens\":{\"input\":500,\"output\":200}}');
             INSERT INTO part VALUES ('p2', 's1', 1760000045000, '{\"type\":\"tool\",\"tool\":\"bash\"}');",
        )
        .unwrap();
        drop(conn);

        let out = scan_opencode_db(&db, OpenCodeProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.subagent_files, 1);
        assert_eq!(s.tokens.input, 600);
        assert_eq!(s.tokens.output, 250);
        assert_eq!(s.tokens.reasoning, 100);
        assert_eq!(s.tokens.cache_read, 4500);
        assert_eq!(s.tokens.cache_write, 300);
        assert_eq!(s.top_tools.len(), 1);
        assert_eq!(s.top_tools[0].name, "bash");

        // Warm cache hit matches cold scan; WAL append invalidates cache immediately
        let warm = scan_opencode_db(&db, OpenCodeProvider.capabilities());
        assert_eq!(warm.sessions[0].tokens, s.tokens);

        let writer = Connection::open(&db).unwrap();
        writer.pragma_update(None, "journal_mode", "WAL").unwrap();
        writer
            .execute(
                "INSERT INTO message VALUES ('m4', 's1', 1760000200000, '{\"role\":\"assistant\",\"modelID\":\"MiniMax-M3\",\"tokens\":{\"input\":200,\"output\":50,\"reasoning\":0,\"cache\":{\"read\":0,\"write\":0}}}')",
                [],
            )
            .unwrap();
        let after_wal = scan_opencode_db(&db, OpenCodeProvider.capabilities());
        assert_eq!(after_wal.sessions[0].tokens.input, 800);
        drop(writer);
    }
}
