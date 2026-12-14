use chrono::Utc;
use rayon::prelude::*;
use statusboard_domain::{
    AgentConnectionState, AgentId, AgentProfile, DailyModelShare, DailyPoint, FilterStats,
    SessionRecord, TelemetrySnapshot, TokenBuckets,
};
use statusboard_providers::{all_providers, ProviderScanOutput};
use std::collections::{BTreeMap, BTreeSet};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

pub const SNAPSHOT_SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Default)]
pub struct ScanOptions {
    pub custom_paths: BTreeMap<AgentId, String>,
}

/// Scan all 7 Coding Agents in parallel (bounded thread pool, per-provider panic isolation)
/// and merge into a single normalized `TelemetrySnapshot`.
pub fn scan_all_providers(
    options: &ScanOptions,
    cancel: Option<&CancellationToken>,
) -> Option<TelemetrySnapshot> {
    let started = Instant::now();
    let providers = all_providers();

    // Run on a bounded pool of at most 4 workers so background scanning stays light on CPU/IO
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(4)
        .thread_name(|i| format!("sb-scan-{i}"))
        .build()
        .ok();

    let run_scan = || -> Vec<ProviderScanOutput> {
        providers
            .par_iter()
            .map(|provider| {
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    return ProviderScanOutput::empty(
                        provider.id(),
                        "cancelled",
                        String::new(),
                        provider.capabilities(),
                        Some("Scan cancelled".into()),
                    );
                }
                let custom = options.custom_paths.get(&provider.id()).map(String::as_str);
                match catch_unwind(AssertUnwindSafe(|| provider.scan(custom))) {
                    Ok(output) => output,
                    Err(_) => {
                        tracing::error!(agent = provider.id().as_str(), "provider panicked during scan");
                        ProviderScanOutput::empty(
                            provider.id(),
                            "isolated error",
                            custom.unwrap_or_default().to_string(),
                            provider.capabilities(),
                            Some("Provider isolated after unexpected parse error".into()),
                        )
                    }
                }
            })
            .collect()
    };

    let mut outputs = match pool {
        Some(p) => p.install(run_scan),
        None => run_scan(),
    };

    if cancel.is_some_and(CancellationToken::is_cancelled) {
        return None;
    }

    // Merge non-overlapping historical archives (e.g., pre-pruning Claude/Codex snapshots)
    statusboard_providers::legacy_archive::merge_legacy_archives(&mut outputs);

    Some(merge_provider_outputs(
        outputs,
        started.elapsed().as_millis() as u64,
    ))
}

pub fn merge_provider_outputs(
    outputs: Vec<ProviderScanOutput>,
    scan_duration_ms: u64,
) -> TelemetrySnapshot {
    let mut agents: Vec<AgentProfile> = Vec::with_capacity(outputs.len());
    let mut sessions: Vec<SessionRecord> = Vec::new();
    let mut all_dates: BTreeSet<String> = BTreeSet::new();
    let mut hourly_tasks_by_agent: BTreeMap<AgentId, [u64; 24]> = BTreeMap::new();
    let mut prompt_category_counts_by_agent: BTreeMap<AgentId, BTreeMap<String, u64>> =
        BTreeMap::new();
    let mut filter_stats = FilterStats::default();

    for out in &outputs {
        agents.push(out.profile.clone());
        sessions.extend(out.sessions.iter().cloned());
        hourly_tasks_by_agent.insert(out.profile.id, out.hourly_tasks);
        prompt_category_counts_by_agent.insert(out.profile.id, out.prompt_categories.clone());
        filter_stats.add_assign(&out.filter_stats);

        for d in out.daily_tokens.keys() {
            all_dates.insert(d.clone());
        }
        for d in out.daily_tasks.keys() {
            all_dates.insert(d.clone());
        }
    }

    sessions.sort_by(|a, b| b.last_active_at.cmp(&a.last_active_at));

    let mut daily_series: Vec<DailyPoint> = Vec::with_capacity(all_dates.len());
    for date in &all_dates {
        let mut by_agent: BTreeMap<AgentId, TokenBuckets> = BTreeMap::new();
        let mut tasks_by_agent: BTreeMap<AgentId, u64> = BTreeMap::new();
        let mut active_sec_by_agent: BTreeMap<AgentId, u64> = BTreeMap::new();
        let mut model_shares: Vec<DailyModelShare> = Vec::new();

        for out in &outputs {
            let aid = out.profile.id;
            if let Some(models) = out.daily_tokens.get(date) {
                let mut sum = TokenBuckets::default();
                for (model_id, b) in models {
                    if !b.is_zero() {
                        sum.add_assign(b);
                        model_shares.push(DailyModelShare {
                            model_id: model_id.clone(),
                            agent_id: aid,
                            tokens: *b,
                        });
                    }
                }
                if !sum.is_zero() {
                    by_agent.insert(aid, sum);
                }
            }
            if let Some(&t) = out.daily_tasks.get(date) {
                if t > 0 {
                    tasks_by_agent.insert(aid, t);
                }
            }
            if let Some(&sec) = out.daily_active_secs.get(date) {
                if sec > 0 {
                    active_sec_by_agent.insert(aid, sec);
                }
            }
        }

        daily_series.push(DailyPoint {
            date: date.clone(),
            by_agent,
            tasks_by_agent,
            active_sec_by_agent,
            model_shares,
        });
    }

    let today = Utc::now().format("%Y-%m-%d").to_string();
    let min_date = all_dates
        .iter()
        .next()
        .cloned()
        .unwrap_or_else(|| today.clone());
    let max_date = all_dates
        .iter()
        .next_back()
        .cloned()
        .unwrap_or_else(|| today.clone());

    // Keep deterministic agent ordering by connection state then canonical order
    agents.sort_by_key(|a| match a.state {
        AgentConnectionState::Connected => 0,
        AgentConnectionState::Partial => 1,
        AgentConnectionState::NotDetected => 2,
    });

    TelemetrySnapshot {
        schema_version: SNAPSHOT_SCHEMA_VERSION,
        generated_at: Utc::now().to_rfc3339(),
        from_cache: false,
        scan_duration_ms,
        agents,
        sessions,
        daily_series,
        hourly_tasks_by_agent,
        prompt_category_counts_by_agent,
        filter_stats,
        min_date,
        max_date,
    }
}
