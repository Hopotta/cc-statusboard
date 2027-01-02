use crate::file_cache::{FileParseCache, FileStamp};
use crate::util::{
    accumulate_task_metrics, dominant_category, dominant_model, finalize_provider_output,
    for_each_jsonl_line, has_injected_prefix, json_i64, json_u64, merge_daily_tokens,
    merge_prompt_categories, parse_epoch_utc, parse_iso_utc, top_tools_from_map, trim_timeline,
    utc_day_string, MultiFrameZstdReader,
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
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Instant;
use walkdir::WalkDir;

const DSH_PARSER_VERSION: u32 = 5;

fn dsh_cache() -> &'static FileParseCache<Option<ZstdFileScan>> {
    static CACHE: OnceLock<FileParseCache<Option<ZstdFileScan>>> = OnceLock::new();
    CACHE.get_or_init(FileParseCache::new)
}

fn dsh_projcache_cache() -> &'static FileParseCache<Option<ProjCacheInfo>> {
    static CACHE: OnceLock<FileParseCache<Option<ProjCacheInfo>>> = OnceLock::new();
    CACHE.get_or_init(FileParseCache::new)
}

pub fn clear_cache() {
    dsh_cache().clear();
    dsh_projcache_cache().clear();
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

#[derive(Clone)]
struct ProjCacheInfo {
    cwd: Option<String>,
    model: Option<String>,
    totals: TokenBuckets,
    updated_at: Option<DateTime<Utc>>,
}

fn parse_projcache_file(p: &Path) -> Option<ProjCacheInfo> {
    let raw = fs::read_to_string(p).ok()?;
    let v = serde_json::from_str::<Value>(&raw).ok()?;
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
        .map(|m| crate::util::model_name(Some(m)))
        .filter(|m| !m.eq_ignore_ascii_case("unknown"))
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

    Some(ProjCacheInfo {
        cwd,
        model,
        totals,
        updated_at,
    })
}

fn load_projcache(root: &Path) -> BTreeMap<String, Arc<Option<ProjCacheInfo>>> {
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
    let cache = dsh_projcache_cache();
    for entry in entries.flatten() {
        if crate::cancel::cancelled() {
            break;
        }
        let p = entry.path();
        if p.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let session_id = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();
        let parsed = cache.get_or_parse(&p, parse_projcache_file);
        if parsed.is_some() {
            map.insert(session_id, parsed);
        }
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
        .or_else(|| entry.get("data").and_then(|d| d.get("model")))
        .and_then(Value::as_str)
        .map(|m| crate::util::model_name(Some(m)))
        .filter(|m| !m.eq_ignore_ascii_case("unknown"))
        .map(String::from);

    Some((buckets, model))
}

pub(crate) fn extract_dsh_text_content(val: Option<&Value>) -> String {
    match val {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .and_then(Value::as_str)
                    .or_else(|| item.as_str())
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct ZstdFileScan {
    parsed_records: u64,
    skipped_records: u64,
    cwd: Option<String>,
    last_model: Option<String>,
    first_ts: Option<DateTime<Utc>>,
    last_ts: Option<DateTime<Utc>>,
    total_buckets: TokenBuckets,
    usage: Vec<statusboard_domain::RequestGroup>,
    model_usage: BTreeMap<String, TokenBuckets>,
    daily_usage: BTreeMap<String, BTreeMap<String, TokenBuckets>>,
    task_dts: Vec<DateTime<Utc>>,
    tool_counts: BTreeMap<String, u64>,
    prompt_cats: BTreeMap<String, u64>,
    timeline: Vec<TimelineEvent>,
    latest_context_tokens: Option<u64>,
}

fn parse_zstd_file(path: &Path) -> Option<ZstdFileScan> {
    let file = File::open(path).ok()?;
    let reader = BufReader::with_capacity(64 * 1024, MultiFrameZstdReader::new(file));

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

        let data_obj = entry.get("data").filter(|v| v.is_object());
        if let Some(m) = entry
            .get("model")
            .or_else(|| entry.get("modelId"))
            .or_else(|| data_obj.and_then(|d| d.get("model")))
            .or_else(|| {
                data_obj
                    .and_then(|d| d.get("header"))
                    .and_then(|h| h.get("config"))
                    .and_then(|c| c.get("model"))
            })
            .and_then(Value::as_str)
            .map(|m| crate::util::model_name(Some(m)))
            .filter(|m| !m.eq_ignore_ascii_case("unknown"))
        {
            current_model = Some(m.to_owned());
        }

        let event_type = entry.get("type").and_then(Value::as_str).unwrap_or("");
        let role = entry
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or(event_type);

        if event_type == "user/message" {
            // DeepSeek Harness v4 logs system injections (time-context, runtime-context, tool-jobs, etc.)
            // as `user/message` with non-user `data.source.kind`; count only genuine user turns.
            let source_kind = data_obj
                .and_then(|d| d.get("source"))
                .and_then(|s| s.get("kind"))
                .and_then(Value::as_str);
            if source_kind.is_none() || source_kind == Some("user") {
                let text = extract_dsh_text_content(
                    data_obj
                        .and_then(|d| d.get("content"))
                        .or_else(|| entry.get("content")),
                );
                if !has_injected_prefix(&text) {
                    if let Some(dt) = dt_opt {
                        scan.task_dts.push(dt);
                        scan.timeline.push(TimelineEvent {
                            t: dt.to_rfc3339(),
                            kind: "user".to_string(),
                            label: "user".to_string(),
                        });
                    }
                    if !text.trim().is_empty() {
                        let slug = classify_prompt(&text);
                        *scan.prompt_cats.entry(slug.to_string()).or_insert(0) += 1;
                    }
                }
            }
        } else if event_type == "tool/call" {
            let name = data_obj
                .and_then(|d| d.get("name"))
                .or_else(|| entry.get("name"))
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
        } else if event_type == "assistant/message" {
            if let Some(dt) = dt_opt {
                scan.timeline.push(TimelineEvent {
                    t: dt.to_rfc3339(),
                    kind: "assistant".to_string(),
                    label: "reply".to_string(),
                });
            }
        } else if role == "user" || role == "user_message" {
            if let Some(dt) = dt_opt {
                scan.task_dts.push(dt);
                scan.timeline.push(TimelineEvent {
                    t: dt.to_rfc3339(),
                    kind: "user".to_string(),
                    label: "user".to_string(),
                });
            }
            let txt = extract_dsh_text_content(entry.get("content").or_else(|| entry.get("text")));
            if !txt.trim().is_empty() {
                let slug = classify_prompt(&txt);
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
            let ctx = buckets.prompt_total();
            if ctx > 0 {
                scan.latest_context_tokens = Some(ctx);
            }
            let m = model_opt.or_else(|| current_model.clone());
            let m = crate::util::model_name(m.as_deref()).to_owned();
            statusboard_domain::RequestGroup::record(
                &mut scan.usage,
                dt_opt.as_ref().map(utc_day_string).unwrap_or_default(),
                &m,
                buckets,
            );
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

/// Extract the logical session ID from either v4 workspace-nested paths
/// (`<workspace-slug>/session-<uuid>/session.v4.jsonl.zstd`) or flat paths
/// (`<session-id>/main.jsonl.zstd` and `<session-id>/subagents/child.jsonl.zstd`).
fn extract_dsh_session_id(rel: &Path) -> String {
    let comps: Vec<&str> = rel
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    // Prefer an explicit `session-...` directory component (not the filename itself)
    if comps.len() >= 2 {
        if let Some(sid) = comps[..comps.len() - 1]
            .iter()
            .find(|c| c.starts_with("session-"))
        {
            return (*sid).to_string();
        }
    }
    if comps.len() >= 3
        && comps[0].starts_with("--")
        && !matches!(comps[1], "subagents" | "subagent" | "agents")
    {
        return comps[1].to_string();
    }
    comps.first().copied().unwrap_or("dsh-session").to_string()
}

fn is_subagent_zstd(rel: &Path) -> bool {
    rel.components().any(|c| {
        matches!(
            c.as_os_str().to_str(),
            Some("subagents") | Some("subagent") | Some("agents")
        )
    })
}

fn scan_zstd_session_group(
    files: &[(PathBuf, FileStamp, bool)],
    session_id: &str,
    cache_hint: Option<&ProjCacheInfo>,
    out: &mut ProviderScanOutput,
    scans: &[Arc<Option<ZstdFileScan>>],
) -> Option<SessionRecord> {
    let mut parsed_files = Vec::with_capacity(files.len());
    for ((p, _, is_sub), cached) in files.iter().zip(scans) {
        if let Some(scan) = cached.as_ref() {
            out.profile.parsed_records += scan.parsed_records;
            out.profile.skipped_records += scan.skipped_records;
            parsed_files.push((p, cached.clone(), *is_sub));
        }
    }
    if parsed_files.is_empty() {
        return None;
    }

    let mut cwd: Option<String> = None;
    let mut last_model: Option<String> = None;
    let mut first_ts: Option<DateTime<Utc>> = None;
    let mut last_ts: Option<DateTime<Utc>> = None;
    let mut usage = Vec::new();
    let mut total_buckets = TokenBuckets::default();
    let mut model_usage: BTreeMap<String, TokenBuckets> = BTreeMap::new();
    let mut daily_usage: BTreeMap<String, BTreeMap<String, TokenBuckets>> = BTreeMap::new();
    let mut task_dts: Vec<DateTime<Utc>> = Vec::new();
    let mut tool_counts: BTreeMap<String, u64> = BTreeMap::new();
    let mut prompt_cats: BTreeMap<String, u64> = BTreeMap::new();
    let mut timeline: Vec<TimelineEvent> = Vec::new();
    let mut subagent_files = 0u64;
    let mut latest_context_tokens: Option<u64> = None;

    for (_, arc_opt, is_sub) in &parsed_files {
        let Some(scan) = arc_opt.as_ref() else {
            continue;
        };
        if *is_sub {
            subagent_files += 1;
        }
        if !*is_sub && scan.latest_context_tokens.is_some() {
            latest_context_tokens = scan.latest_context_tokens;
        }
        if cwd.is_none() && !*is_sub {
            cwd = scan.cwd.clone();
        }
        if scan.last_model.is_some() {
            last_model = scan.last_model.clone();
        }
        if let Some(dt) = scan.first_ts {
            first_ts = Some(first_ts.map_or(dt, |p| p.min(dt)));
        }
        if let Some(dt) = scan.last_ts {
            last_ts = Some(last_ts.map_or(dt, |p| p.max(dt)));
        }
        usage.extend(scan.usage.iter().cloned());
        total_buckets.add_assign(&scan.total_buckets);
        for (m, b) in &scan.model_usage {
            model_usage.entry(m.clone()).or_default().add_assign(b);
        }
        merge_daily_tokens(&mut daily_usage, &scan.daily_usage);
        for (t, c) in &scan.tool_counts {
            *tool_counts.entry(t.clone()).or_insert(0) += *c;
        }
        if !*is_sub {
            task_dts.extend_from_slice(&scan.task_dts);
            merge_prompt_categories(&mut prompt_cats, &scan.prompt_cats);
            timeline.extend(scan.timeline.iter().cloned());
        }
    }

    if cwd.is_none() {
        cwd = parsed_files
            .iter()
            .find_map(|(_, arc_opt, _)| arc_opt.as_ref().as_ref().and_then(|s| s.cwd.clone()))
            .or_else(|| cache_hint.and_then(|c| c.cwd.clone()));
    }

    let default_model = cache_hint
        .and_then(|c| c.model.as_deref())
        .filter(|m| !m.eq_ignore_ascii_case("unknown"))
        .or_else(|| {
            last_model
                .as_deref()
                .filter(|m| !m.eq_ignore_ascii_case("unknown"))
        })
        .unwrap_or("unknown")
        .to_string();

    // Backfill unattributed usage rows with the real recorded projcache/session model
    // when available, without ever inventing a fake default model name.
    if default_model != "unknown" {
        for group in &mut usage {
            if group.model.is_empty() || group.model.eq_ignore_ascii_case("unknown") {
                group.model = default_model.clone();
            }
        }
        for key in ["", "unknown"] {
            if let Some(missing) = model_usage.remove(key) {
                model_usage
                    .entry(default_model.clone())
                    .or_default()
                    .add_assign(&missing);
            }
            for models in daily_usage.values_mut() {
                if let Some(missing) = models.remove(key) {
                    models
                        .entry(default_model.clone())
                        .or_default()
                        .add_assign(&missing);
                }
            }
        }
    }

    // Fallback to exact projcache totals if zstd stream used a newer schema for usage rows
    if total_buckets.is_zero() {
        if let Some(hint) = cache_hint {
            if !hint.totals.is_zero() {
                total_buckets = hint.totals;
                let m = hint.model.clone().unwrap_or_else(|| default_model.clone());
                model_usage
                    .entry(m.clone())
                    .or_default()
                    .add_assign(&total_buckets);
                let dt = last_ts.or(hint.updated_at).unwrap_or_else(Utc::now);
                daily_usage
                    .entry(utc_day_string(&dt))
                    .or_default()
                    .entry(m)
                    .or_default()
                    .add_assign(&total_buckets);
                first_ts = first_ts.or(Some(dt));
                last_ts = last_ts.or(Some(dt));
            }
        }
    }

    if total_buckets.is_zero() && task_dts.is_empty() {
        return None;
    }

    task_dts.sort();
    timeline.sort_by(|a, b| crate::util::cmp_iso_desc(&b.t, &a.t));

    merge_daily_tokens(&mut out.daily_tokens, &daily_usage);
    let activity = accumulate_task_metrics(
        &task_dts,
        &mut out.daily_tasks,
        &mut out.daily_active_secs,
        &mut out.hourly_tasks,
    );
    merge_prompt_categories(&mut out.prompt_categories, &prompt_cats);

    let first_path = parsed_files
        .iter()
        .find(|(_, _, sub)| !sub)
        .unwrap_or(&parsed_files[0])
        .0;
    let fallback_dt = cache_hint
        .and_then(|c| c.updated_at)
        .or_else(|| {
            first_path
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(DateTime::<Utc>::from)
        })
        .unwrap_or_else(Utc::now);
    let started_at = first_ts.unwrap_or(fallback_dt).to_rfc3339();
    let last_active_at = last_ts.unwrap_or(fallback_dt).to_rfc3339();
    let project = project_label_from_cwd(cwd.as_deref());
    let project_path = cwd.unwrap_or_else(|| project.clone());

    let last_event_kind = timeline.last().map(|e| e.kind.clone());
    let last_event_label = timeline.last().map(|e| e.label.clone());

    Some(SessionRecord {
        additional_sources: parsed_files
            .iter()
            .filter(|(path, _, sub)| !sub && *path != first_path)
            .map(|(path, _, _)| path.display().to_string())
            .collect(),
        activity,
        usage,
        id: session_id.to_string(),
        agent_id: AgentId::DeepSeekHarness,
        project,
        project_path,
        source_path: Some(first_path.display().to_string()),
        model_id: dominant_model(&model_usage),
        started_at,
        last_active_at,
        tasks: task_dts.len() as u64,
        active_seconds: compute_active_time_secs(&task_dts),
        subagent_files,
        tokens: total_buckets,
        token_completeness: TokenCompleteness::Exact,
        latest_context_tokens,
        last_event_kind,
        last_event_label,
        top_tools: top_tools_from_map(&tool_counts, 8),
        prompt_category: dominant_category(&prompt_cats),
        timeline: trim_timeline(timeline, 60),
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
        let cache = dsh_cache();

        let mut grouped: BTreeMap<String, Vec<(PathBuf, FileStamp, bool)>> = BTreeMap::new();
        for entry in WalkDir::new(&sessions_dir)
            .into_iter()
            .take_while(|_| !crate::cancel::cancelled())
            .filter_map(Result::ok)
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.into_path();
            let ext = p.extension().and_then(|s| s.to_str());
            if !matches!(ext, Some("zstd") | Some("zst")) {
                continue;
            }
            let Some(stamp) = FileStamp::of(&p) else {
                continue;
            };
            let rel = p.strip_prefix(&sessions_dir).unwrap_or(&p);
            let session_id = extract_dsh_session_id(rel);
            let is_sub = is_subagent_zstd(rel);
            grouped
                .entry(session_id)
                .or_default()
                .push((p, stamp, is_sub));
        }

        for files in grouped.values_mut() {
            files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
        }
        let jobs: Vec<_> = grouped
            .values()
            .flatten()
            .map(|(p, stamp, _)| (p.clone(), *stamp))
            .collect();
        let scans = cache.resolve_files(
            "deepseek_harness",
            DSH_PARSER_VERSION,
            &jobs,
            parse_zstd_file,
        );
        let mut remaining = scans.as_slice();
        for (session_id, files) in grouped {
            if crate::cancel::cancelled() {
                break;
            }
            let Some((group, rest)) = remaining.split_at_checked(files.len()) else {
                break;
            };
            remaining = rest;
            let hint = projcache.get(&session_id).and_then(|a| a.as_ref().as_ref());
            if let Some(rec) = scan_zstd_session_group(&files, &session_id, hint, &mut out, group) {
                seen_sessions.insert(session_id);
                out.sessions.push(rec);
            }
        }
    }

    // Add any projcache-only sessions not already parsed from `.zstd`
    for (session_id, info_arc) in &projcache {
        if crate::cancel::cancelled() {
            break;
        }
        let Some(info) = info_arc.as_ref() else {
            continue;
        };
        if seen_sessions.contains(session_id) || info.totals.is_zero() {
            continue;
        }
        out.profile.parsed_records += 1;
        let model = info.model.clone().unwrap_or_else(|| "unknown".to_string());
        let dt = info.updated_at.unwrap_or_else(Utc::now);
        let day = utc_day_string(&dt);
        *out.daily_tasks.entry(day.clone()).or_default() += 1;
        out.hourly_tasks[crate::util::local_hour(&dt)] += 1;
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
            additional_sources: Vec::new(),
            activity: Default::default(),
            usage: Default::default(),
            id: session_id.clone(),
            agent_id: AgentId::DeepSeekHarness,
            project,
            project_path,
            source_path: None,
            model_id: model,
            started_at: iso.clone(),
            last_active_at: iso,
            tasks: 1,
            active_seconds: 0,
            subagent_files: 0,
            tokens: info.totals,
            token_completeness: TokenCompleteness::Exact,
            latest_context_tokens: None,
            last_event_kind: None,
            last_event_label: None,
            top_tools: Vec::new(),
            prompt_category: "other".to_string(),
            timeline: Vec::new(),
        });
    }

    finalize_provider_output(&mut out, started);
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
        assert_eq!(out.daily_tasks["2026-12-10"], 1);
        assert_eq!(out.hourly_tasks.iter().sum::<u64>(), 1);
        assert_eq!(s.model_id, "deepseek-flash-high");
        assert_eq!(s.tokens.input, 1200);
        assert_eq!(s.tokens.output, 400);
        assert_eq!(s.tokens.cache_read, 8000);
        assert_eq!(s.tokens.cache_write, 200);
    }

    /// Encode a raw (uncompressed) RFC 8878 Zstd frame so `ruzstd` exercises the real streaming decoder.
    fn encode_raw_zstd_frame(payload: &[u8]) -> Vec<u8> {
        assert!(payload.len() < (1 << 21));
        let mut out = Vec::with_capacity(payload.len() + 12);
        // Magic number
        out.extend_from_slice(&[0x28, 0xB5, 0x2F, 0xFD]);
        // Frame_Header_Descriptor: Single_Segment_Flag=1 (0x20), FCS_Field_Size=01 (2-byte LE, 0x40)
        out.push(0x20 | 0x40);
        let fcs = (payload.len() as u16).wrapping_sub(256);
        out.extend_from_slice(&fcs.to_le_bytes());
        // Last_Block=1, Block_Type=0 (Raw), Block_Size=payload.len()
        let block_hdr: u32 = ((payload.len() as u32) << 3) | 1;
        out.extend_from_slice(&block_hdr.to_le_bytes()[..3]);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn decodes_zstd_stream_and_folds_subagent_zstd_into_parent_session() {
        let dir = TempDir::new().unwrap();
        let sess_dir = dir.path().join("sessions").join("dsh-parent-1");
        let sub_dir = sess_dir.join("subagents");
        fs::create_dir_all(&sub_dir).unwrap();

        let main_jsonl = concat!(
            r#"{"timestamp":"2026-12-12T10:00:00Z","cwd":"D:\\dsh-proj","role":"user","content":"implement cache"}"#,
            "\n",
            r#"{"timestamp":"2026-12-12T10:00:10Z","model":"deepseek-flash","role":"assistant","usage":{"uncachedInputTokens":1000,"outputTokens":300,"cacheReadTokens":4000,"reasoningTokens":150},"tool_calls":[{"name":"read_file"}]}"#,
            "\n",
            r#"{"timestamp":"2026-12-12T10:02:00Z","role":"user","content":"add tests"}"#,
            "\n",
        );
        let sub_jsonl = concat!(
            r#"{"timestamp":"2026-12-12T10:01:00Z","model":"deepseek-flash","role":"assistant","usage":{"uncachedInputTokens":250,"outputTokens":100,"cacheReadTokens":1000,"reasoningTokens":50},"tool_calls":[{"name":"grep"}]}"#,
            "\n",
        );

        // Pad above 256 bytes so the 2-byte FCS encoding (len - 256) is valid
        let mut main_bytes = main_jsonl.as_bytes().to_vec();
        while main_bytes.len() < 300 {
            main_bytes.push(b'\n');
        }
        let mut sub_bytes = sub_jsonl.as_bytes().to_vec();
        while sub_bytes.len() < 300 {
            sub_bytes.push(b'\n');
        }

        fs::write(
            sess_dir.join("main.jsonl.zstd"),
            encode_raw_zstd_frame(&main_bytes),
        )
        .unwrap();
        fs::write(
            sub_dir.join("child.jsonl.zstd"),
            encode_raw_zstd_frame(&sub_bytes),
        )
        .unwrap();

        let out = scan_dsh_root(dir.path(), DeepSeekHarnessProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.id, "dsh-parent-1");
        assert_eq!(s.project, "dsh-proj");
        assert_eq!(s.subagent_files, 1);
        assert_eq!(s.tasks, 2);
        assert_eq!(s.active_seconds, 120);
        assert_eq!(s.tokens.input, 1250);
        assert_eq!(s.tokens.output, 400);
        assert_eq!(s.tokens.cache_read, 5000);
        assert_eq!(s.tokens.reasoning, 200);
        assert_eq!(s.top_tools.len(), 2);
    }

    #[test]
    fn decodes_multiframe_v4_workspace_layout_and_filters_system_user_messages() {
        use crate::util::encode_raw_zstd_frame_for_test;
        let dir = TempDir::new().unwrap();
        let sess_dir = dir
            .path()
            .join("sessions")
            .join("--D-vscode-proj--")
            .join("session-v4-demo");
        fs::create_dir_all(&sess_dir).unwrap();

        // 3 concatenated Zstd frames (matching DeepSeek Harness v4 incremental append logs)
        let frame1 = concat!(
            r#"{"type":"session","version":4,"id":"session-v4-demo","createdAt":1794182400000,"cwd":"D:\\vscode\\proj"}"#,
            "\n",
            r#"{"type":"request/context","seq":1,"time":1794182401000,"data":{"provider":"deepseek-account","model":"deepseek-flash"}}"#,
            "\n",
        );
        let frame2 = concat!(
            r#"{"type":"user/message","seq":2,"time":1794182405000,"data":{"source":{"kind":"user"},"content":[{"type":"text","text":"build rag pipeline"}]}}"#,
            "\n",
            r#"{"type":"user/message","seq":3,"time":1794182406000,"data":{"source":{"kind":"time-context"},"content":[{"type":"text","text":"current time"}]}}"#,
            "\n",
            r#"{"type":"tool/call","seq":4,"time":1794182410000,"data":{"name":"pwsh"}}"#,
            "\n",
            r#"{"type":"assistant/message","seq":5,"time":1794182420000,"data":{"usage":{"inputTokens":1200,"outputTokens":300,"cacheReadTokens":9000,"cacheWriteTokens":0,"totalTokens":10500}}}"#,
            "\n",
        );
        // Next UTC day (2026-11-10)
        let frame3 = concat!(
            r#"{"type":"user/message","seq":6,"time":1794268805000,"data":{"source":{"kind":"user"},"content":[{"type":"text","text":"run tests"}]}}"#,
            "\n",
            r#"{"type":"compaction/summary","seq":7,"time":1794268810000,"data":{"model":"deepseek-flash","usage":{"inputTokens":500,"outputTokens":200,"cacheReadTokens":4000,"cacheWriteTokens":0}}}"#,
            "\n",
        );

        let mut multi_frame = Vec::new();
        multi_frame.extend_from_slice(&encode_raw_zstd_frame_for_test(frame1.as_bytes()));
        multi_frame.extend_from_slice(&encode_raw_zstd_frame_for_test(frame2.as_bytes()));
        multi_frame.extend_from_slice(&encode_raw_zstd_frame_for_test(frame3.as_bytes()));
        fs::write(sess_dir.join("session.v4.jsonl.zstd"), multi_frame).unwrap();

        let out = scan_dsh_root(dir.path(), DeepSeekHarnessProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.id, "session-v4-demo");
        let transcript = crate::transcript::load_session_transcript(s, None);
        assert_eq!(transcript.turns.len(), 3);
        assert_eq!(transcript.turns[0].text, "build rag pipeline");
        assert_eq!(transcript.turns[1].tools[0].name, "pwsh");
        assert_eq!(transcript.turns[2].text, "run tests");
        assert_eq!(s.project, "proj");
        assert_eq!(s.model_id, "deepseek-flash");
        assert_eq!(s.tasks, 2); // `time-context` excluded
        assert_eq!(s.tokens.input, 1700);
        assert_eq!(s.tokens.output, 500);
        assert_eq!(s.tokens.cache_read, 13000);
        assert_eq!(s.top_tools.len(), 1);
        assert_eq!(s.top_tools[0].name, "pwsh");
        assert_eq!(out.daily_tokens.len(), 2);
        assert!(out.daily_tokens.contains_key("2026-11-09"));
        assert!(out.daily_tokens.contains_key("2026-11-10"));
    }

    #[test]
    fn backfills_unattributed_zstd_usage_from_projcache_without_overwriting_explicit_models() {
        use crate::util::encode_raw_zstd_frame_for_test;
        let dir = TempDir::new().unwrap();
        let sess_dir = dir.path().join("sessions").join("session-backfill");
        let cache_dir = dir
            .path()
            .join("storages")
            .join("session_projcache")
            .join("sessions");
        fs::create_dir_all(&sess_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();

        fs::write(
            cache_dir.join("session-backfill.json"),
            r#"{
              "workingDirectory": "D:\\backfill-repo",
              "updatedAt": "2026-12-15T10:05:00Z",
              "record": {
                "rows": {
                  "modelSelection": { "val": { "lastUsed": "deepseek-v4-pro" } }
                }
              }
            }"#,
        )
        .unwrap();

        let jsonl = concat!(
            r#"{"timestamp":"2026-12-15T10:00:00Z","role":"user","content":"investigate"}"#,
            "\n",
            r#"{"timestamp":"2026-12-15T10:00:10Z","role":"assistant","usage":{"uncachedInputTokens":1000,"outputTokens":250,"cacheReadTokens":3000}}"#,
            "\n",
            r#"{"timestamp":"2026-12-15T10:01:00Z","model":"deepseek-chat","role":"assistant","usage":{"uncachedInputTokens":200,"outputTokens":50}}"#,
            "\n",
        );
        fs::write(
            sess_dir.join("main.jsonl.zstd"),
            encode_raw_zstd_frame_for_test(jsonl.as_bytes()),
        )
        .unwrap();

        let out = scan_dsh_root(dir.path(), DeepSeekHarnessProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.model_id, "deepseek-v4-pro");
        assert!(s.usage.iter().all(|g| g.model != "unknown"));
        assert!(s.usage.iter().any(|g| g.model == "deepseek-v4-pro"));
        assert!(s.usage.iter().any(|g| g.model == "deepseek-chat"));

        let day = &out.daily_tokens["2026-12-15"];
        assert!(!day.contains_key("unknown"));
        assert_eq!(day["deepseek-v4-pro"].input, 1000);
        assert_eq!(day["deepseek-v4-pro"].output, 250);
        assert_eq!(day["deepseek-v4-pro"].cache_read, 3000);
        assert_eq!(day["deepseek-chat"].input, 200);
        assert_eq!(day["deepseek-chat"].output, 50);
    }

    #[test]
    fn leaves_unattributed_zstd_usage_unknown_when_projcache_lacks_model() {
        use crate::util::encode_raw_zstd_frame_for_test;
        let dir = TempDir::new().unwrap();
        let sess_dir = dir.path().join("sessions").join("session-no-model");
        fs::create_dir_all(&sess_dir).unwrap();

        let jsonl = concat!(
            r#"{"timestamp":"2026-12-16T08:00:00Z","cwd":"D:\\no-model","role":"user","content":"hello"}"#,
            "\n",
            r#"{"timestamp":"2026-12-16T08:00:05Z","role":"assistant","usage":{"uncachedInputTokens":400,"outputTokens":100}}"#,
            "\n",
        );
        fs::write(
            sess_dir.join("main.jsonl.zstd"),
            encode_raw_zstd_frame_for_test(jsonl.as_bytes()),
        )
        .unwrap();

        let out = scan_dsh_root(dir.path(), DeepSeekHarnessProvider.capabilities());
        assert_eq!(out.sessions.len(), 1);
        let s = &out.sessions[0];
        assert_eq!(s.model_id, "unknown");
        assert!(s.usage.iter().all(|g| g.model == "unknown"));
        assert_eq!(out.daily_tokens["2026-12-16"]["unknown"].input, 400);
    }
}
