use crate::sqlite_snapshot::SqliteSnapshot;
use crate::util::{json_i64, json_u64, parse_epoch_utc, parse_iso_utc, utc_day_string};
use crate::{AgentProvider, ProviderScanOutput};
use chrono::Utc;
use serde_json::Value;
use statusboard_domain::{
    classify_prompt, project_label_from_cwd, AgentConnectionState, AgentId, CapabilityFlags,
    ExactTokensSupport, SessionRecord, TokenBuckets, TokenCompleteness,
};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub struct CursorProvider;

impl AgentProvider for CursorProvider {
    fn id(&self) -> AgentId {
        AgentId::Cursor
    }

    fn capabilities(&self) -> CapabilityFlags {
        CapabilityFlags {
            exact_tokens: ExactTokensSupport::Conditional,
            cache_breakdown: false,
            reasoning_tokens: false,
            tool_calls: true,
            tasks_and_time: true,
            subagent_folding: true,
            realtime_watch: true,
        }
    }

    fn default_paths(&self) -> Vec<PathBuf> {
        dirs::config_dir()
            .map(|c| {
                vec![c
                    .join("Cursor")
                    .join("User")
                    .join("globalStorage")
                    .join("state.vscdb")]
            })
            .unwrap_or_default()
    }

    fn scan(&self, custom_path: Option<&str>) -> ProviderScanOutput {
        let db_path = self
            .watch_paths(custom_path)
            .into_iter()
            .next()
            .unwrap_or_else(|| PathBuf::from("%APPDATA%\\Cursor\\User\\globalStorage\\state.vscdb"));
        scan_cursor_db(&db_path, self.capabilities())
    }
}

pub fn scan_cursor_db(db_path: &Path, capabilities: CapabilityFlags) -> ProviderScanOutput {
    let started = Instant::now();
    let mut out = ProviderScanOutput::empty(
        AgentId::Cursor,
        "SQLite WAL Snapshot (state.vscdb, zero-lock)",
        db_path.display().to_string(),
        capabilities,
        None,
    );

    let snapshot = match SqliteSnapshot::open(db_path) {
        Ok(s) => s,
        Err(err) => {
            tracing::debug!("cursor snapshot skipped: {err}");
            out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
            return out;
        }
    };

    let conn = snapshot.conn();
    let mut has_exact = false;
    let mut has_metadata_only = false;

    if let Ok(mut stmt) = conn.prepare(
        "SELECT key, value FROM cursorDiskKV WHERE key LIKE 'composerData:%'",
    ) {
        if let Ok(rows) = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        }) {
            for (key, raw_val) in rows.flatten() {
                let Ok(v) = serde_json::from_str::<Value>(&raw_val) else {
                    out.profile.skipped_records += 1;
                    continue;
                };
                out.profile.parsed_records += 1;

                let id = v
                    .get("composerId")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .unwrap_or_else(|| key.trim_start_matches("composerData:").to_string());

                let created_dt = v
                    .get("createdAt")
                    .and_then(|ts| {
                        ts.as_str()
                            .and_then(parse_iso_utc)
                            .or_else(|| parse_epoch_utc(json_i64(Some(ts))))
                    })
                    .unwrap_or_else(Utc::now);
                let updated_dt = v
                    .get("lastUpdatedAt")
                    .and_then(|ts| {
                        ts.as_str()
                            .and_then(parse_iso_utc)
                            .or_else(|| parse_epoch_utc(json_i64(Some(ts))))
                    })
                    .unwrap_or(created_dt);

                let model_id = v
                    .get("modelConfig")
                    .and_then(|m| m.get("modelName"))
                    .or_else(|| v.get("model"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && *s != "default")
                    .unwrap_or("claude-sonnet-4-5")
                    .to_string();

                let mut buckets = TokenBuckets::default();
                if let Some(usage_obj) = v.get("usageData").and_then(Value::as_object) {
                    for entry in usage_obj.values() {
                        buckets.input = buckets.input.saturating_add(json_u64(
                            entry
                                .get("inputTokens")
                                .or_else(|| entry.get("promptTokens")),
                        ));
                        buckets.output = buckets.output.saturating_add(json_u64(
                            entry
                                .get("outputTokens")
                                .or_else(|| entry.get("completionTokens")),
                        ));
                        buckets.cache_read = buckets
                            .cache_read
                            .saturating_add(json_u64(entry.get("cacheReadTokens")));
                        buckets.cache_write = buckets
                            .cache_write
                            .saturating_add(json_u64(entry.get("cacheWriteTokens")));
                    }
                }

                let completeness = if buckets.is_zero() {
                    has_metadata_only = true;
                    TokenCompleteness::MetadataOnly
                } else {
                    has_exact = true;
                    out.daily_tokens
                        .entry(utc_day_string(&updated_dt))
                        .or_default()
                        .entry(model_id.clone())
                        .or_default()
                        .add_assign(&buckets);
                    TokenCompleteness::Exact
                };

                let title = v
                    .get("name")
                    .or_else(|| v.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let prompt_category = classify_prompt(title).to_string();

                let subagent_files = v
                    .get("subComposerIds")
                    .and_then(Value::as_array)
                    .map(|a| a.len() as u64)
                    .unwrap_or(0);

                let workspace_path = v
                    .get("workspaceUri")
                    .or_else(|| v.get("projectPath"))
                    .and_then(Value::as_str)
                    .map(String::from);
                let project = project_label_from_cwd(workspace_path.as_deref());
                let project_path = workspace_path.unwrap_or_else(|| project.clone());

                let tasks = v
                    .get("fullConversationHeadersOnly")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter(|h| h.get("type").and_then(Value::as_i64) == Some(1))
                            .count() as u64
                    })
                    .unwrap_or(1)
                    .max(1);

                *out.daily_tasks
                    .entry(utc_day_string(&updated_dt))
                    .or_insert(0) += tasks;
                *out.prompt_categories
                    .entry(prompt_category.clone())
                    .or_insert(0) += 1;

                out.sessions.push(SessionRecord {
                    id,
                    agent_id: AgentId::Cursor,
                    project,
                    project_path,
                    model_id,
                    started_at: created_dt.to_rfc3339(),
                    last_active_at: updated_dt.to_rfc3339(),
                    tasks,
                    active_seconds: (updated_dt - created_dt)
                        .num_seconds()
                        .clamp(0, 7200) as u64,
                    subagent_files,
                    tokens: buckets,
                    token_completeness: completeness,
                    top_tools: Vec::new(),
                    prompt_category,
                    timeline: Vec::new(),
                });
            }
        }
    }

    out.sessions
        .sort_by(|a, b| b.last_active_at.cmp(&a.last_active_at));

    if out.sessions.is_empty() {
        out.profile.state = AgentConnectionState::NotDetected;
    } else if has_metadata_only && !has_exact {
        out.profile.state = AgentConnectionState::Partial;
        out.profile.note =
            Some("Subscription mode sessions contain metadata without local token counters".into());
    } else if has_metadata_only {
        out.profile.state = AgentConnectionState::Partial;
        out.profile.note =
            Some("Some Cursor sessions contain metadata only without local token counters".into());
    } else {
        out.profile.state = AgentConnectionState::Connected;
    }

    out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
    out
}
