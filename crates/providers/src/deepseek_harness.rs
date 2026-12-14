use crate::file_cache::FileParseCache;
use crate::util::{
    accumulate_task_metrics, dominant_category, dominant_model, for_each_jsonl_line, json_i64,
    json_u64, parse_epoch_utc, parse_iso_utc, top_tools_from_map, trim_timeline, utc_day_string,
};
use crate::{AgentProvider, ProviderScanOutput};
use chrono::{DateTime, Utc};
use ruzstd::StreamingDecoder;
use serde_json::Value;
use statusboard_domain::{
    classify_prompt, compute_active_time_secs, project_label_from_cwd, AgentConnectionState,
    AgentId, CapabilityFlags, ExactTokensSupport, SessionRecord, TimelineEvent, TokenBuckets,
    TokenCompleteness,
};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;
use walkdir::WalkDir;

fn dsh_cache() -> &'static FileParseCache<Option<ZstdFileScan>> {
    static CACHE: OnceLock<FileParseCache<Option<ZstdFileScan>>> = OnceLock::new();
    CACHE.get_or_init(FileParseCache::new)
}

pub fn clear_cache() {
    dsh_cache().clear();
}

pub struct DeepSeekHarnessProvider;

impl AgentProvider for DeepSeekHarnessProvider {
    fn id(&self) -> AgentId {
        AgentId::DeepSeekHarness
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
            .map(|h| vec![h.join(".dsh")])
            .unwrap_or_default()
    }

    fn scan(&self, custom_path: Option<&str>) -> ProviderScanOutput {
        let root = self
            .watch_paths(custom_path)
            .into_iter()
            .next()
            .unwrap_or_else(|| PathBuf::from("~/.dsh"));
        scan_dsh_root(&root, self.capabilities())
    }
}

struct ProjCacheInfo {
    cwd: Option<String>,
    model: Option<String>,
    totals: TokenBuckets,
    updated_at: Option<DateTime<Utc>>,
}

fn load_projcache(root: &Path) -> BTreeMap<String, ProjCacheInfo> {
    let mut map = BTreeMap::new();
    let cache_dir = root
        .join("storages")
        .join("session_projcache")
        .join("sessions");
    if !cache_dir.exists() {
        return map;
    }
    let Ok(entries) = fs::read_dir(&cache_dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let session_id = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let rows = v.get("record").and_then(|r| r.get("rows"));
        let totals_v = rows
            .and_then(|r| r.get("tokenUsage"))
            .and_then(|t| t.get("val"))
            .and_then(|t| t.get("totals"));
        let totals = TokenBuckets {
            input: json_u64(totals_v.and_then(|t| t.get("uncachedInputTokens"))),
            output: json_u64(totals_v.and_then(|t| t.get("outputTokens"))),
            cache_read: json_u64(totals_v.and_then(|t| t.get("cacheReadTokens"))),
            cache_write: json_u64(totals_v.and_then(|t| t.get("cacheWriteTokens"))),
            reasoning: json_u64(totals_v.and_then(|t| t.get("reasoningTokens"))),
        };
        let model = rows
            .and_then(|r| r.get("modelSelection"))
            .and_then(|m| m.get("val"))
            .and_then(|m| m.get("lastUsed"))
            .and_then(Value::as_str)
            .map(String::from);
        let cwd = v
            .get("workingDirectory")
            .or_else(|| v.get("record").and_then(|r| r.get("workingDirectory")))
            .and_then(Value::as_str)
            .map(String::from);
        let updated_at = v
            .get("updatedAt")
            .or_else(|| v.get("lastAccessedAt"))
            .and_then(|ts| {
                ts.as_str()
                    .and_then(parse_iso_utc)
                    .or_else(|| parse_epoch_utc(json_i64(Some(ts))))
            })
            .or_else(|| {
                p.metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .map(DateTime::<Utc>::from)
            });

        map.insert(
            session_id,
            ProjCacheInfo {
                cwd,
                model,
                totals,
                updated_at,
            },
        );
    }
    map
}

fn extract_ts(entry: &Value) -> Option<DateTime<Utc>> {
    for key in ["timestamp", "createdAt", "ts", "time"] {
        if let Some(v) = entry.get(key) {
            if let Some(s) = v.as_str() {
                if let Some(dt) = parse_iso_utc(s) {
                    return Some(dt);
                }
            } else if let Some(dt) = parse_epoch_utc(json_i64(Some(v))) {
                return Some(dt);
            }
        }
    }
    None
}

fn extract_usage_from_dsh_entry(entry: &Value) -> Option<(TokenBuckets, Option<String>)> {
    let usage = entry
        .get("usage")
        .or_else(|| entry.get("tokenUsage"))
        .or_else(|| entry.get("payload").and_then(|p| p.get("usage")))
        .or_else(|| entry.get("data").and_then(|d| d.get("usage")))?;
    if !usage.is_object() {
        return None;
    }

    let uncached = usage
        .get("uncachedInputTokens")
        .or_else(|| usage.get("input_tokens"))
        .or_else(|| usage.get("inputTokens"))
        .or_else(|| usage.get("prompt_tokens"));
    let cache_read = json_u64(
        usage
            .get("cacheReadTokens")
            .or_else(|| usage.get("cache_read_input_tokens"))
            .or_else(|| usage.get("prompt_cache_hit_tokens")),
    );
    let cache_write = json_u64(
        usage
            .get("cacheWriteTokens")
            .or_else(|| usage.get("cache_creation_input_tokens")),
    );
    let mut input = json_u64(uncached);
    // If prompt_tokens includes cache hit tokens (OpenAI/DeepSeek API shape), subtract cache_read safely
    if usage.get("uncachedInputTokens").is_none()
        && usage.get("prompt_cache_hit_tokens").is_some()
        && input >= cache_read
    {
        input = input.saturating_sub(cache_read);
    }

    let buckets = TokenBuckets {
        input,
        output: json_u64(
            usage
                .get("outputTokens")
                .or_else(|| usage.get("output_tokens"))
                .or_else(|| usage.get("completion_tokens")),
        ),
        cache_read,
        cache_write,
        reasoning: json_u64(
            usage
                .get("reasoningTokens")
                .or_else(|| usage.get("reasoning_tokens")),
        ),
    };
    if buckets.is_zero() {
        return None;
    }

    let model = entry
        .get("model")
        .or_else(|| entry.get("modelId"))
        .or_else(|| entry.get("payload").and_then(|p| p.get("model")))
        .and_then(Value::as_str)
        .map(String::from);

    Some((buckets, model))
}

#[derive(Clone, Default)]
struct ZstdFileScan {
    parsed_records: u64,
    skipped_records: u64,
    cwd: Option<String>,
    last_model: Option<String>,
    first_ts: Option<DateTime<Utc>>,
    last_ts: Option<DateTime<Utc>>,
    total_buckets: TokenBuckets,
    model_usage: BTreeMap<String, TokenBuckets>,
    daily_usage: BTreeMap<String, BTreeMap<String, TokenBuckets>>,
    task_dts: Vec<DateTime<Utc>>,
    tool_counts: BTreeMap<String, u64>,
    prompt_cats: BTreeMap<String, u64>,
    timeline: Vec<TimelineEvent>,
}

fn parse_zstd_file(path: &Path) -> Option<ZstdFileScan> {
    let file = File::open(path).ok()?;
    let decoder = StreamingDecoder::new(BufReader::new(file)).ok()?;
    let reader = BufReader::with_capacity(64 * 1024, decoder);

    let mut scan = ZstdFileScan::default();
    let mut current_model: Option<String> = None;

    let (parsed_records, skipped_records) = for_each_jsonl_line(reader, |entry| {
        let dt_opt = extract_ts(&entry);
        if let Some(dt) = dt_opt {
            scan.first_ts = Some(scan.first_ts.map_or(dt, |p| p.min(dt)));
            scan.last_ts = Some(scan.last_ts.map_or(dt, |p| p.max(dt)));
        }

        if scan.cwd.is_none() {
            scan.cwd = entry
                .get("cwd")
                .or_else(|| entry.get("workingDirectory"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from);
        }
        if let Some(m) = entry
            .get("model")
            .or_else(|| entry.get("modelId"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            current_model = Some(m.to_string());
        }

        let role = entry
            .get("role")
            .or_else(|| entry.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if role == "user" || role == "user_message" {
            if let Some(dt) = dt_opt {
                scan.task_dts.push(dt);
                scan.timeline.push(TimelineEvent {
                    t: dt.to_rfc3339(),
                    kind: "user".to_string(),
                    label: "user".to_string(),
                });
            }
            if let Some(txt) = entry
                .get("content")
                .or_else(|| entry.get("text"))
                .and_then(Value::as_str)
            {
                let slug = classify_prompt(txt);
                *scan.prompt_cats.entry(slug.to_string()).or_insert(0) += 1;
            }
        } else if role == "tool" || role == "tool_call" || role == "tool_use" {
            let name = entry
                .get("name")
                .or_else(|| entry.get("toolName"))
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
        } else if let Some(calls) = entry.get("tool_calls").and_then(Value::as_array) {
            for call in calls {
                let name = call
                    .get("function")
                    .and_then(|f| f.get("name"))
                    .or_else(|| call.get("name"))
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
        }

        if let Some((buckets, model_opt)) = extract_usage_from_dsh_entry(&entry) {
            let m = model_opt
                .or_else(|| current_model.clone())
                .unwrap_or_default();
            scan.total_buckets.add_assign(&buckets);
            scan.model_usage
                .entry(m.clone())
                .or_default()
                .add_assign(&buckets);
            if let Some(dt) = dt_opt {
                scan.daily_usage
                    .entry(utc_day_string(&dt))
                    .or_default()
                    .entry(m)
                    .or_default()
                    .add_assign(&buckets);
            }
        }
    });

    scan.parsed_records = parsed_records;
    scan.skipped_records = skipped_records;
    scan.last_model = current_model;
    scan.task_dts.sort();
    Some(scan)
}

fn scan_zstd_session(
    path: &Path,
    session_id: &str,
    cache_hint: Option<&ProjCacheInfo>,
    out: &mut ProviderScanOutput,
) -> Option<SessionRecord> {
    let mut scan = dsh_cache().get_or_parse(path, parse_zstd_file)?;
    out.profile.parsed_records += scan.parsed_records;
    out.profile.skipped_records += scan.skipped_records;

    let default_model = cache_hint
        .and_then(|c| c.model.clone())
        .or_else(|| scan.last_model.clone())
        .unwrap_or_else(|| "deepseek-flash".to_string());

    // Fill any empty-key usage records with hint/default model
    if let Some(empty_buckets) = scan.model_usage.remove("") {
        scan.model_usage
            .entry(default_model.clone())
            .or_default()
            .add_assign(&empty_buckets);
    }
    for models in scan.daily_usage.values_mut() {
        if let Some(empty_buckets) = models.remove("") {
            models
                .entry(default_model.clone())
                .or_default()
                .add_assign(&empty_buckets);
        }
    }

    let cwd = scan.cwd.or_else(|| cache_hint.and_then(|c| c.cwd.clone()));
    let mut first_ts = scan.first_ts;
    let mut last_ts = scan.last_ts;

    // Fallback to exact projcache totals if zstd stream used a newer schema for usage rows
    if scan.total_buckets.is_zero() {
        if let Some(hint) = cache_hint {
            if !hint.totals.is_zero() {
                scan.total_buckets = hint.totals;
                let m = hint
                    .model
                    .clone()
                    .unwrap_or_else(|| default_model.clone());
                scan.model_usage
                    .entry(m.clone())
                    .or_default()
                    .add_assign(&scan.total_buckets);
                let dt = last_ts
                    .or(hint.updated_at)
                    .unwrap_or_else(Utc::now);
                scan.daily_usage
                    .entry(utc_day_string(&dt))
                    .or_default()
                    .entry(m)
                    .or_default()
                    .add_assign(&scan.total_buckets);
                first_ts = first_ts.or(Some(dt));
                last_ts = last_ts.or(Some(dt));
            }
        }
    }

    if scan.total_buckets.is_zero() && scan.task_dts.is_empty() {
        return None;
    }

    for (day, models) in scan.daily_usage {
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

    let fallback_dt = cache_hint
        .and_then(|c| c.updated_at)
        .or_else(|| {
            path.metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(DateTime::<Utc>::from)
        })
        .unwrap_or_else(Utc::now);
    let started_at = first_ts.unwrap_or(fallback_dt).to_rfc3339();
    let last_active_at = last_ts.unwrap_or(fallback_dt).to_rfc3339();
    let project = project_label_from_cwd(cwd.as_deref());
    let project_path = cwd.unwrap_or_else(|| project.clone());

    Some(SessionRecord {
        id: session_id.to_string(),
        agent_id: AgentId::DeepSeekHarness,
        project,
        project_path,
        model_id: dominant_model(&scan.model_usage),
        started_at,
        last_active_at,
        tasks: scan.task_dts.len() as u64,
        active_seconds: compute_active_time_secs(&scan.task_dts),
        subagent_files: 0,
        tokens: scan.total_buckets,
        token_completeness: TokenCompleteness::Exact,
        top_tools: top_tools_from_map(&scan.tool_counts, 8),
        prompt_category: dominant_category(&scan.prompt_cats),
        timeline: trim_timeline(scan.timeline, 60),
    })
}

pub fn scan_dsh_root(root: &Path, capabilities: CapabilityFlags) -> ProviderScanOutput {
    let started = Instant::now();
    let mut out = ProviderScanOutput::empty(
        AgentId::DeepSeekHarness,
        "Zstd JSONL (ruzstd) + JSON projcache",
        root.display().to_string(),
        capabilities,
        None,
    );

    if !root.exists() {
        out.profile.last_scan_ms = started.elapsed().as_millis() as u64;
        return out;
    }

    let projcache = load_projcache(root);
    let mut seen_sessions: std::collections::HashSet<String> = std::collections::HashSet::new();

    let sessions_dir = root.join("sessions");
    if sessions_dir.exists() {
        for entry in WalkDir::new(&sessions_dir).into_iter().filter_map(Result::ok) {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.into_path();
            if p.extension().and_then(|s| s.to_str()) != Some("zstd") {
                continue;
            }
            let session_id = p
                .parent()
                .and_then(|dir| dir.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("dsh-session")
                .to_string();
            let hint = projcache.get(&session_id);
            if let Some(rec) = scan_zstd_session(&p, &session_id, hint, &mut out) {
                seen_sessions.insert(session_id);
                out.sessions.push(rec);
            }
        }
    }

    // Add any projcache-only sessions not already parsed from `.zstd`
    for (session_id, info) in &projcache {
        if seen_sessions.contains(session_id) || info.totals.is_zero() {
            continue;
        }
        out.profile.parsed_records += 1;
        let model = info
            .model
            .clone()
            .unwrap_or_else(|| "deepseek-flash".to_string());
        let dt = info.updated_at.unwrap_or_else(Utc::now);
        let day = utc_day_string(&dt);
        out.daily_tokens
            .entry(day)
            .or_default()
            .entry(model.clone())
            .or_default()
            .add_assign(&info.totals);

        let project = project_label_from_cwd(info.cwd.as_deref());
        let project_path = info.cwd.clone().unwrap_or_else(|| project.clone());
        let iso = dt.to_rfc3339();
        out.sessions.push(SessionRecord {
            id: session_id.clone(),
            agent_id: AgentId::DeepSeekHarness,
            project,
            project_path,
            model_id: model,
            started_at: iso.clone(),
            last_active_at: iso,
            tasks: 1,
            active_seconds: 0,
            subagent_files: 0,
            tokens: info.totals,
            token_completeness: TokenCompleteness::Exact,
            top_tools: Vec::new(),
            prompt_category: "other".to_string(),
            timeline: Vec::new(),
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
    fn loads_dsh_projcache_totals() {
        let dir = TempDir::new().unwrap();
        let sess_dir = dir
            .path()
            .join("storages")
            .join("session_projcache")
            .join("sessions");
        fs::create_dir_all(&sess_dir).unwrap();
        fs::write(
            sess_dir.join("session-abc.json"),
            r#"{
              "workingDirectory": "D:\\my-repo",
              "updatedAt": "2026-12-10T09:30:00Z",
              "record": {
                "rows": {
                  "modelSelection": { "val": { "lastUsed": "deepseek-flash-high" } },
                  "tokenUsage": { "val": { "totals": {
                    "uncachedInputTokens": 1200,
                    "outputTokens": 400,
                    "cacheReadTokens": 8000,
                    "cacheWriteTokens": 200
                  } } }
                }
              }
            }"#,
        )
        .unwrap();

        let out = scan_dsh_root(dir.path(), DeepSeekHarnessProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.project, "my-repo");
        assert_eq!(s.model_id, "deepseek-flash-high");
        assert_eq!(s.tokens.input, 1200);
        assert_eq!(s.tokens.output, 400);
        assert_eq!(s.tokens.cache_read, 8000);
        assert_eq!(s.tokens.cache_write, 200);
    }
}
