use crate::file_cache::FileParseCache;
use crate::util::{cmp_iso_desc, extract_utc_day, json_u64};
use crate::ProviderScanOutput;
use serde_json::Value;
use statusboard_domain::{
    project_label_from_cwd, AgentConnectionState, AgentId, SessionRecord, TokenBuckets,
    TokenCompleteness,
};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

fn archive_cache() -> &'static FileParseCache<Option<Value>> {
    static CACHE: OnceLock<FileParseCache<Option<Value>>> = OnceLock::new();
    CACHE.get_or_init(FileParseCache::new)
}

pub fn clear_cache() {
    archive_cache().clear();
}

fn read_archive_json(path: &Path) -> Option<Value> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

pub fn merge_legacy_archives_from_paths(outputs: &mut [ProviderScanOutput], paths: &[PathBuf]) {
    let mut merged_summary_agents: HashSet<AgentId> = HashSet::new();
    let mut agent_merge_totals: BTreeMap<AgentId, (usize, Option<String>)> = BTreeMap::new();
    let cache = archive_cache();

    for path in paths {
        if !path.exists() {
            continue;
        }
        let doc_arc = cache.get_or_parse(path, read_archive_json);
        let Some(doc) = doc_arc.as_ref() else {
            continue;
        };

        // Case A: `.recovered_claude_history.json` envelope `{ artifact: { ... } }`
        if let Some(artifact) = doc.get("artifact").filter(|v| v.is_object()) {
            if let Some(claude_out) = outputs
                .iter_mut()
                .find(|o| o.profile.id == AgentId::ClaudeCode)
            {
                let include_summaries = !merged_summary_agents.contains(&AgentId::ClaudeCode);
                if let Some((added_sessions, earliest)) =
                    merge_single_agent_artifact(claude_out, artifact, include_summaries)
                {
                    merged_summary_agents.insert(AgentId::ClaudeCode);
                    record_archive_note(
                        &mut agent_merge_totals,
                        AgentId::ClaudeCode,
                        added_sessions,
                        earliest,
                    );
                }
            }
            continue;
        }

        // Case B: legacy `statusboard.json` with `agentData.{claude-code, codex}`
        if let Some(agent_data) = doc.get("agentData").and_then(Value::as_object) {
            for (key, artifact) in agent_data {
                let target_id = match key.as_str() {
                    "claude-code" => AgentId::ClaudeCode,
                    "codex" => AgentId::Codex,
                    _ => continue,
                };
                if let Some(out) = outputs.iter_mut().find(|o| o.profile.id == target_id) {
                    let include_summaries = !merged_summary_agents.contains(&target_id);
                    if let Some((added_sessions, earliest)) =
                        merge_single_agent_artifact(out, artifact, include_summaries)
                    {
                        merged_summary_agents.insert(target_id);
                        record_archive_note(
                            &mut agent_merge_totals,
                            target_id,
                            added_sessions,
                            earliest,
                        );
                    }
                }
            }
        }
    }

    for (agent_id, (total_sessions, earliest_day)) in agent_merge_totals {
        if let (Some(since), Some(out)) = (
            earliest_day,
            outputs.iter_mut().find(|o| o.profile.id == agent_id),
        ) {
            out.profile.note = Some(format!(
                "Includes local archived history since {since} (+{total_sessions} sessions)"
            ));
        }
    }
}

fn record_archive_note(
    totals: &mut BTreeMap<AgentId, (usize, Option<String>)>,
    agent_id: AgentId,
    added_sessions: usize,
    earliest: Option<String>,
) {
    let entry = totals.entry(agent_id).or_insert((0, None));
    entry.0 += added_sessions;
    if let Some(day) = earliest {
        entry.1 = Some(match entry.1.take() {
            Some(prev) if prev <= day => prev,
            _ => day,
        });
    }
}

fn merge_single_agent_artifact(
    out: &mut ProviderScanOutput,
    artifact: &Value,
    include_summaries: bool,
) -> Option<(usize, Option<String>)> {
    let mut seen_session_ids: HashSet<String> = out.sessions.iter().map(|s| s.id.clone()).collect();
    let live_days: HashSet<String> = out
        .daily_tokens
        .keys()
        .chain(out.daily_tasks.keys())
        .cloned()
        .collect();

    // Extract archived model weights for accurate daily model attribution & pricing
    let mut model_weights: Vec<(String, u64)> = Vec::new();
    if let Some(models) = artifact.get("models").and_then(Value::as_array) {
        for m in models {
            let name = m
                .get("modelName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && *s != "<synthetic>")
                .unwrap_or("unknown");
            let total = json_u64(m.get("totalTokens"));
            if total > 0 {
                model_weights.push((name.to_string(), total));
            }
        }
    }
    model_weights.sort_by_key(|a| std::cmp::Reverse(a.1));
    let total_model_weight: u64 = model_weights.iter().map(|(_, w)| *w).sum();
    let default_model = model_weights
        .first()
        .map(|(m, _)| m.clone())
        .unwrap_or_else(|| "unknown".to_string());

    // Overall bucket ratios from archived `tokens` for sessions lacking per-session bucket detail
    let tok_obj = artifact.get("tokens");
    let arch_in = json_u64(tok_obj.and_then(|t| t.get("input")));
    let arch_out = json_u64(tok_obj.and_then(|t| t.get("output")));
    let arch_cw = json_u64(tok_obj.and_then(|t| t.get("cacheCreation")));
    let arch_cr = json_u64(tok_obj.and_then(|t| t.get("cacheRead")));
    let arch_sum = arch_in + arch_out + arch_cw + arch_cr;

    let mut added_days = 0usize;
    let mut earliest_added_day: Option<String> = None;

    // 1. Merge non-overlapping UTC days from `dailyActivity`
    if let Some(daily) = artifact.get("dailyActivity").and_then(Value::as_array) {
        for row in daily {
            let Some(date_str) = row
                .get("date")
                .and_then(Value::as_str)
                .and_then(extract_utc_day)
            else {
                continue;
            };
            if live_days.contains(&date_str) {
                continue;
            }
            let day_buckets = TokenBuckets {
                input: json_u64(row.get("inputTokens")),
                output: json_u64(row.get("outputTokens")),
                cache_write: json_u64(row.get("cacheCreationTokens")),
                cache_read: json_u64(row.get("cacheReadTokens")),
                reasoning: 0,
            };
            let tasks = json_u64(row.get("tasks"));
            let active = json_u64(row.get("activeSeconds"));
            if day_buckets.is_zero() && tasks == 0 && active == 0 {
                continue;
            }

            added_days += 1;
            earliest_added_day = Some(match earliest_added_day {
                Some(prev) if prev <= date_str => prev,
                _ => date_str.clone(),
            });

            if !day_buckets.is_zero() {
                let day_entry = out.daily_tokens.entry(date_str.clone()).or_default();
                distribute_buckets_across_models(
                    day_entry,
                    &day_buckets,
                    &model_weights,
                    total_model_weight,
                    &default_model,
                );
            }
            if tasks > 0 {
                *out.daily_tasks.entry(date_str.clone()).or_insert(0) += tasks;
            }
            if active > 0 {
                *out.daily_active_secs.entry(date_str).or_insert(0) += active;
            }
        }
    }

    // 2. Merge non-overlapping sessions from `sessions`
    let mut added_sessions = 0usize;
    if let Some(sessions) = artifact.get("sessions").and_then(Value::as_array) {
        for row in sessions {
            let Some(id) = row.get("sessionId").and_then(Value::as_str) else {
                continue;
            };
            if id.is_empty() || !seen_session_ids.insert(id.to_string()) {
                continue;
            }
            let total_tokens = json_u64(row.get("tokens"));
            let tasks = json_u64(row.get("tasks"));
            let active_seconds = json_u64(row.get("activeSeconds"));
            if total_tokens == 0 && tasks == 0 {
                continue;
            }

            let project_path = row
                .get("projectPath")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let project = row
                .get("project")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| project_label_from_cwd(project_path.as_deref()));
            let started_at = row
                .get("firstTs")
                .and_then(Value::as_str)
                .unwrap_or("2026-04-02T00:00:00Z")
                .to_string();
            let last_active_at = row
                .get("lastTs")
                .and_then(Value::as_str)
                .unwrap_or(&started_at)
                .to_string();

            // Prefer exact per-session `modelUsage` if present; else split proportionally by archive totals
            let (model_id, buckets, token_completeness) = extract_session_buckets(
                row.get("modelUsage"),
                total_tokens,
                (arch_in, arch_out, arch_cw, arch_cr, arch_sum),
                &default_model,
            );

            let files = json_u64(row.get("files"));
            out.sessions.push(SessionRecord {
                additional_sources: Vec::new(),
                activity: Default::default(),
                usage: Default::default(),
                id: id.to_string(),
                agent_id: out.profile.id,
                project: project.clone(),
                project_path: project_path.unwrap_or(project),
                source_path: None,
                model_id,
                started_at,
                last_active_at,
                tasks,
                active_seconds,
                subagent_files: files.saturating_sub(1),
                tokens: buckets,
                token_completeness,
                latest_context_tokens: None,
                last_event_kind: None,
                last_event_label: None,
                top_tools: Vec::new(),
                prompt_category: "other".to_string(),
                timeline: Vec::new(),
            });
            added_sessions += 1;
        }
    }

    if added_sessions > 0 || added_days > 0 {
        // Merge archived hourly task rhythm & prompt categories at most once per agent across archive files
        if include_summaries {
            if let Some(hourly) = artifact
                .get("tasks")
                .and_then(|t| t.get("hourlyTasks"))
                .and_then(Value::as_array)
            {
                for (h, val) in hourly.iter().enumerate().take(24) {
                    out.hourly_tasks[h] = out.hourly_tasks[h].saturating_add(json_u64(Some(val)));
                }
            }
            if let Some(cats) = artifact
                .get("advanced")
                .and_then(|a| a.get("promptCategories"))
                .and_then(|p| p.get("categories"))
                .and_then(Value::as_array)
            {
                for c in cats {
                    if let Some(slug) = c.get("slug").and_then(Value::as_str) {
                        let cnt = json_u64(c.get("count"));
                        if cnt > 0 {
                            *out.prompt_categories.entry(slug.to_string()).or_insert(0) += cnt;
                        }
                    }
                }
            }
        }

        out.sessions
            .sort_by(|a, b| cmp_iso_desc(&a.last_active_at, &b.last_active_at));
        out.profile.parsed_records += (added_sessions + added_days) as u64;
        if out.profile.state == AgentConnectionState::NotDetected {
            out.profile.state = AgentConnectionState::Connected;
        }
        return Some((added_sessions, earliest_added_day));
    }
    None
}

fn distribute_buckets_across_models(
    target: &mut BTreeMap<String, TokenBuckets>,
    total: &TokenBuckets,
    weights: &[(String, u64)],
    weight_sum: u64,
    fallback_model: &str,
) {
    if weights.is_empty() || weight_sum == 0 {
        target
            .entry(fallback_model.to_string())
            .or_default()
            .add_assign(total);
        return;
    }

    let mut rem = *total;
    for (idx, (model, w)) in weights.iter().enumerate() {
        let slice = if idx + 1 == weights.len() {
            rem
        } else {
            let share = TokenBuckets {
                input: ((total.input as u128 * *w as u128) / weight_sum as u128) as u64,
                output: ((total.output as u128 * *w as u128) / weight_sum as u128) as u64,
                cache_write: ((total.cache_write as u128 * *w as u128) / weight_sum as u128) as u64,
                cache_read: ((total.cache_read as u128 * *w as u128) / weight_sum as u128) as u64,
                reasoning: 0,
            };
            rem.input = rem.input.saturating_sub(share.input);
            rem.output = rem.output.saturating_sub(share.output);
            rem.cache_write = rem.cache_write.saturating_sub(share.cache_write);
            rem.cache_read = rem.cache_read.saturating_sub(share.cache_read);
            share
        };
        if !slice.is_zero() {
            target.entry(model.clone()).or_default().add_assign(&slice);
        }
    }
}

fn extract_session_buckets(
    model_usage: Option<&Value>,
    total_tokens: u64,
    arch_ratios: (u64, u64, u64, u64, u64),
    default_model: &str,
) -> (String, TokenBuckets, TokenCompleteness) {
    if let Some(obj) = model_usage.and_then(Value::as_object) {
        let mut sum = TokenBuckets::default();
        let mut best_model = default_model.to_string();
        let mut best_tok = 0u64;
        for (m, u) in obj {
            let b = TokenBuckets {
                input: json_u64(u.get("inputTokens")),
                output: json_u64(u.get("outputTokens")),
                cache_write: json_u64(u.get("cacheCreationTokens")),
                cache_read: json_u64(u.get("cacheReadTokens")),
                reasoning: 0,
            };
            let t = b.total();
            if t > best_tok {
                best_tok = t;
                best_model = m.clone();
            }
            sum.add_assign(&b);
        }
        if !sum.is_zero() {
            return (best_model, sum, TokenCompleteness::Exact);
        }
    }

    let (arch_in, arch_out, arch_cw, arch_cr, arch_sum) = arch_ratios;
    if arch_sum == 0 {
        return (
            default_model.to_string(),
            TokenBuckets {
                input: total_tokens,
                ..Default::default()
            },
            TokenCompleteness::Estimated,
        );
    }
    let input = ((total_tokens as u128 * arch_in as u128) / arch_sum as u128) as u64;
    let output = ((total_tokens as u128 * arch_out as u128) / arch_sum as u128) as u64;
    let cache_write = ((total_tokens as u128 * arch_cw as u128) / arch_sum as u128) as u64;
    let cache_read = total_tokens
        .saturating_sub(input)
        .saturating_sub(output)
        .saturating_sub(cache_write);
    let _ = arch_cr;
    (
        default_model.to_string(),
        TokenBuckets {
            input,
            output,
            cache_write,
            cache_read,
            reasoning: 0,
        },
        TokenCompleteness::Estimated,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude_code::ClaudeCodeProvider;
    use crate::AgentProvider;
    use tempfile::TempDir;

    #[test]
    fn archive_ratios_are_estimates() {
        assert_eq!(
            extract_session_buckets(None, 100, (3, 1, 0, 0, 4), "unknown").2,
            TokenCompleteness::Estimated
        );
    }

    #[test]
    fn normalizes_iso_dates_and_avoids_double_adding_summaries_across_two_archives() {
        let dir = TempDir::new().unwrap();
        let arch1 = dir.path().join("statusboard.json");
        let arch2 = dir.path().join(".recovered_claude_history.json");

        let artifact = r#"{
            "models": [{"modelName": "claude-sonnet-4-5", "totalTokens": 1000}],
            "tokens": {"input": 400, "output": 200, "cacheCreation": 100, "cacheRead": 300},
            "dailyActivity": [
                {"date": "2026-09-29T00:00:00Z", "inputTokens": 500, "outputTokens": 100, "tasks": 3, "activeSeconds": 120},
                {"date": "2026-05-01T12:00:00Z", "inputTokens": 400, "outputTokens": 200, "tasks": 2, "activeSeconds": 90}
            ],
            "sessions": [
                {"sessionId": "arch-1", "project": "demo", "tokens": 600, "tasks": 2, "activeSeconds": 90, "firstTs": "2026-05-01T08:00:00Z", "lastTs": "2026-05-01T08:02:00Z"}
            ],
            "tasks": {"hourlyTasks": [1,0,0,0,0,0,0,0,5,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]},
            "advanced": {"promptCategories": {"categories": [{"slug": "bugfix", "count": 4}]}}
        }"#;

        fs::write(
            &arch1,
            format!(r#"{{"agentData":{{"claude-code":{artifact}}}}}"#),
        )
        .unwrap();
        // Second archive has a different old session + same summary block -> hourly/categories must not double!
        let artifact2 = r#"{
            "models": [{"modelName": "claude-sonnet-4-5", "totalTokens": 1000}],
            "tokens": {"input": 400, "output": 200, "cacheCreation": 100, "cacheRead": 300},
            "dailyActivity": [
                {"date": "2026-04-10", "inputTokens": 200, "outputTokens": 100, "tasks": 1, "activeSeconds": 60}
            ],
            "sessions": [
                {"sessionId": "arch-2", "project": "demo", "tokens": 300, "tasks": 1, "activeSeconds": 60, "firstTs": "2026-04-10T08:00:00Z", "lastTs": "2026-04-10T08:01:00Z"}
            ],
            "tasks": {"hourlyTasks": [1,0,0,0,0,0,0,0,5,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]},
            "advanced": {"promptCategories": {"categories": [{"slug": "bugfix", "count": 4}]}}
        }"#;
        fs::write(&arch2, format!(r#"{{"artifact":{artifact2}}}"#)).unwrap();

        let mut claude = ProviderScanOutput::empty(
            AgentId::ClaudeCode,
            "jsonl",
            String::new(),
            ClaudeCodeProvider.capabilities(),
            None,
        );
        // Live scan already has 2026-09-29 -> ISO date "2026-09-29T00:00:00Z" in arch1 must be skipped!
        claude.daily_tasks.insert("2026-09-29".to_string(), 10);

        let mut outputs = vec![claude];
        merge_legacy_archives_from_paths(&mut outputs, &[arch1, arch2]);

        let out = &outputs[0];
        assert_eq!(out.daily_tasks.get("2026-09-29").copied(), Some(10));
        assert_eq!(out.daily_tasks.get("2026-05-01").copied(), Some(2));
        assert_eq!(out.daily_tasks.get("2026-04-10").copied(), Some(1));
        assert_eq!(out.sessions.len(), 2);
        // Hourly & prompt category summaries merged once, NOT doubled to 10 and 8
        assert_eq!(out.hourly_tasks[8], 5);
        assert_eq!(out.prompt_categories.get("bugfix").copied(), Some(4));
    }
}
