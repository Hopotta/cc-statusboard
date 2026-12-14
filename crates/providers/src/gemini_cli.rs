use crate::util::{
    accumulate_task_metrics, dominant_category, dominant_model, json_u64, parse_iso_utc,
    top_tools_from_map, trim_timeline, utc_day_string,
};
use crate::{AgentProvider, ProviderScanOutput};
use chrono::{DateTime, Utc};
use serde_json::Value;
use statusboard_domain::{
    classify_prompt, compute_active_time_secs, project_label_from_cwd, AgentConnectionState,
    AgentId, CapabilityFlags, ExactTokensSupport, SessionRecord, TimelineEvent, TokenBuckets,
    TokenCompleteness,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Instant;
use walkdir::WalkDir;

pub struct GeminiCliProvider;

impl AgentProvider for GeminiCliProvider {
    fn id(&self) -> AgentId {
        AgentId::GeminiCli
    }

    fn capabilities(&self) -> CapabilityFlags {
        CapabilityFlags {
            exact_tokens: ExactTokensSupport::Fixture,
            cache_breakdown: true,
            reasoning_tokens: true,
            tool_calls: true,
            tasks_and_time: true,
            subagent_folding: false,
            realtime_watch: true,
        }
    }

    fn default_paths(&self) -> Vec<PathBuf> {
        dirs::home_dir()
            .map(|h| vec![h.join(".gemini").join("tmp")])
            .unwrap_or_default()
    }

    fn scan(&self, custom_path: Option<&str>) -> ProviderScanOutput {
        let root = self
            .watch_paths(custom_path)
            .into_iter()
            .next()
            .unwrap_or_else(|| PathBuf::from("~/.gemini/tmp"));
        scan_gemini_cli_root(&root, self.capabilities())
    }
}

pub fn scan_gemini_cli_root(root: &Path, capabilities: CapabilityFlags) -> ProviderScanOutput {
    let started = Instant::now();
    let mut out = ProviderScanOutput::empty(
        AgentId::GeminiCli,
        "Session JSON (tolerant parser)",
        root.display().to_string(),
        capabilities,
        None,
    );

    if !root.exists() {
        out.profile.note = Some("No local Gemini CLI session directory detected".into());
        out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
        return out;
    }

    for entry in WalkDir::new(root).into_iter().filter_map(Result::ok) {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.into_path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !fname.starts_with("session-") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&p) else {
            out.profile.skipped_records += 1;
            continue;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            out.profile.skipped_records += 1;
            continue;
        };
        out.profile.parsed_records += 1;

        let session_id = doc
            .get("sessionId")
            .and_then(Value::as_str)
            .map(String::from)
            .unwrap_or_else(|| fname.trim_end_matches(".json").to_string());
        let cwd = doc
            .get("projectPath")
            .or_else(|| doc.get("cwd"))
            .and_then(Value::as_str)
            .map(String::from);

        let mut total_buckets = TokenBuckets::default();
        let mut model_usage: BTreeMap<String, TokenBuckets> = BTreeMap::new();
        let mut task_dts: Vec<DateTime<Utc>> = Vec::new();
        let mut tool_counts: BTreeMap<String, u64> = BTreeMap::new();
        let mut prompt_cats: BTreeMap<String, u64> = BTreeMap::new();
        let mut timeline: Vec<TimelineEvent> = Vec::new();
        let mut first_ts: Option<DateTime<Utc>> = doc
            .get("startTime")
            .and_then(Value::as_str)
            .and_then(parse_iso_utc);
        let mut last_ts: Option<DateTime<Utc>> = doc
            .get("lastUpdated")
            .and_then(Value::as_str)
            .and_then(parse_iso_utc);

        if let Some(messages) = doc.get("messages").and_then(Value::as_array) {
            for msg in messages {
                let dt_opt = msg
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_iso_utc);
                if let Some(dt) = dt_opt {
                    first_ts = Some(first_ts.map_or(dt, |p| p.min(dt)));
                    last_ts = Some(last_ts.map_or(dt, |p| p.max(dt)));
                }
                let kind = msg.get("type").and_then(Value::as_str).unwrap_or("");
                if kind == "user" {
                    if let Some(dt) = dt_opt {
                        task_dts.push(dt);
                        timeline.push(TimelineEvent {
                            t: dt.to_rfc3339(),
                            kind: "user".to_string(),
                            label: "user".to_string(),
                        });
                    }
                    if let Some(txt) = msg.get("content").and_then(Value::as_str) {
                        let slug = classify_prompt(txt);
                        *prompt_cats.entry(slug.to_string()).or_insert(0) += 1;
                    }
                } else {
                    if let Some(t) = msg.get("tokens") {
                        let cached = json_u64(t.get("cached"));
                        let raw_in = json_u64(t.get("input"));
                        let buckets = TokenBuckets {
                            input: raw_in.saturating_sub(cached),
                            output: json_u64(t.get("output")),
                            cache_read: cached,
                            cache_write: 0,
                            reasoning: json_u64(t.get("thoughts")),
                        };
                        if !buckets.is_zero() {
                            let model = msg
                                .get("model")
                                .and_then(Value::as_str)
                                .unwrap_or("gemini-2.5-pro")
                                .to_string();
                            total_buckets.add_assign(&buckets);
                            model_usage
                                .entry(model.clone())
                                .or_default()
                                .add_assign(&buckets);
                            if let Some(dt) = dt_opt.or(last_ts) {
                                out.daily_tokens
                                    .entry(utc_day_string(&dt))
                                    .or_default()
                                    .entry(model)
                                    .or_default()
                                    .add_assign(&buckets);
                            }
                        }
                    }
                    if let Some(calls) = msg.get("toolCalls").and_then(Value::as_array) {
                        for call in calls {
                            let name = call
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("tool");
                            *tool_counts.entry(name.to_string()).or_insert(0) += 1;
                            if let Some(dt) = dt_opt {
                                timeline.push(TimelineEvent {
                                    t: dt.to_rfc3339(),
                                    kind: "tool".to_string(),
                                    label: name.to_string(),
                                });
                            }
                        }
                    }
                }
            }
        }

        if total_buckets.is_zero() && task_dts.is_empty() {
            continue;
        }

        task_dts.sort();
        accumulate_task_metrics(
            &task_dts,
            &mut out.daily_tasks,
            &mut out.daily_active_secs,
            &mut out.hourly_tasks,
        );
        for (slug, c) in &prompt_cats {
            *out.prompt_categories.entry(slug.clone()).or_insert(0) += *c;
        }

        let project = project_label_from_cwd(cwd.as_deref());
        let project_path = cwd.unwrap_or_else(|| project.clone());
        let started_at = first_ts.unwrap_or_else(Utc::now).to_rfc3339();
        let last_active_at = last_ts
            .map(|d| d.to_rfc3339())
            .unwrap_or_else(|| started_at.clone());

        out.sessions.push(SessionRecord {
            id: session_id,
            agent_id: AgentId::GeminiCli,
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
        });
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
    use tempfile::TempDir;

    #[test]
    fn parses_gemini_cli_session_fixture() {
        let dir = TempDir::new().unwrap();
        let chats = dir.path().join("hash123").join("chats");
        fs::create_dir_all(&chats).unwrap();
        fs::write(
            chats.join("session-2026-12-01.json"),
            r#"{
              "sessionId": "gem-1",
              "projectPath": "D:\\cli-test",
              "startTime": "2026-12-01T12:00:00Z",
              "lastUpdated": "2026-12-01T12:05:00Z",
              "messages": [
                {"type":"user","timestamp":"2026-12-01T12:00:00Z","content":"review this module"},
                {"type":"gemini","timestamp":"2026-12-01T12:01:00Z","model":"gemini-2.5-pro","tokens":{"input":5000,"cached":3000,"output":600,"thoughts":400},"toolCalls":[{"name":"read_file"}]}
              ]
            }"#,
        )
        .unwrap();

        let out = scan_gemini_cli_root(dir.path(), GeminiCliProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.model_id, "gemini-2.5-pro");
        assert_eq!(s.tokens.input, 2000);
        assert_eq!(s.tokens.cache_read, 3000);
        assert_eq!(s.tokens.output, 600);
        assert_eq!(s.tokens.reasoning, 400);
    }
}
