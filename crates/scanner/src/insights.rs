use crate::live::resolve_context_limit;
use crate::reports::day_in_range;
use serde::Serialize;
use statusboard_domain::{
    AgentId, ModelRateCard, PicoUsd, PricingStatus, SessionRecord, TelemetrySnapshot,
    TokenCompleteness,
};
use statusboard_pricing::{parse_model_identity, PricingCatalog};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};

const PICO_PER_TOKEN_PER_USD_PER_M: f64 = 1_000_000.0;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheThrashSession {
    pub session_key: String,
    pub id: String,
    pub agent_id: AgentId,
    pub project: String,
    pub model_id: String,
    pub last_active_at: String,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub hit_ratio: f64,
    pub cache_write_cost_usd: f64,
    pub net_savings_usd: f64,
    pub reason_code: String, // "negative_roi" | "cold_write_heavy" | "low_reuse_ttl"
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CacheEconomicsSummary {
    pub total_cache_read_tokens: u64,
    pub total_cache_write_tokens: u64,
    pub total_uncached_input_tokens: u64,
    pub cache_hit_ratio: f64,
    pub gross_cache_savings_usd: f64,
    pub cache_write_cost_usd: f64,
    pub cache_write_premium_usd: f64,
    pub net_cache_savings_usd: f64,
    pub cache_roi_multiple: Option<f64>,
    pub thrash_sessions: Vec<CacheThrashSession>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LongContextSession {
    pub session_key: String,
    pub id: String,
    pub agent_id: AgentId,
    pub project: String,
    pub model_id: String,
    pub last_active_at: String,
    pub latest_context_tokens: u64,
    pub threshold_tokens: u64,
    pub fill_ratio: f64,
    pub exceeded_threshold: bool,
    pub input_multiplier: f64,
    pub output_multiplier: f64,
    pub estimated_cost_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LongContextSummary {
    pub exceeded_count: usize,
    pub near_limit_count: usize,
    pub max_fill_ratio: f64,
    pub sessions: Vec<LongContextSession>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentEfficiencyRow {
    pub agent_id: AgentId,
    pub sessions: usize,
    pub tasks: u64,
    pub active_seconds: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub tokens_per_task: f64,
    pub cost_per_task_usd: f64,
    pub avg_task_seconds: f64,
    pub cache_hit_ratio: f64,
    pub net_cache_savings_usd: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectAgentComparisonRow {
    pub agent_id: AgentId,
    pub sessions: usize,
    pub tasks: u64,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub tokens_per_task: f64,
    pub cost_per_task_usd: f64,
    pub avg_task_seconds: f64,
    pub cache_hit_ratio: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectComparisonCard {
    pub project: String,
    pub project_path: String,
    pub multi_agent: bool,
    pub total_sessions: usize,
    pub total_cost_usd: f64,
    pub total_tokens: u64,
    pub agents: Vec<ProjectAgentComparisonRow>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeepInsightsReport {
    pub session_count: usize,
    pub cache_economics: CacheEconomicsSummary,
    pub long_context: LongContextSummary,
    pub agent_efficiency: Vec<AgentEfficiencyRow>,
    pub project_comparisons: Vec<ProjectComparisonCard>,
}

fn rate_to_pico_per_token(usd_per_m: f64) -> i128 {
    if !usd_per_m.is_finite() || usd_per_m <= 0.0 {
        return 0;
    }
    (usd_per_m * PICO_PER_TOKEN_PER_USD_PER_M).round() as i128
}

/// Exact integer PicoUsd counterfactual cache accounting for a single session.
/// Returns `(gross_read_savings, total_write_cost, write_surcharge_premium, net_savings)`.
fn compute_session_cache_pico(
    tokens: &statusboard_domain::TokenBuckets,
    single: bool,
    card: Option<&ModelRateCard>,
) -> (PicoUsd, PicoUsd, PicoUsd, PicoUsd) {
    let Some(card) = card else {
        return (PicoUsd::ZERO, PicoUsd::ZERO, PicoUsd::ZERO, PicoUsd::ZERO);
    };
    if !matches!(
        card.status,
        PricingStatus::Catalog | PricingStatus::UserOverride
    ) {
        return (PicoUsd::ZERO, PicoUsd::ZERO, PicoUsd::ZERO, PicoUsd::ZERO);
    }

    let discount = card
        .discount_multiplier
        .filter(|d| d.is_finite() && *d >= 0.0)
        .unwrap_or(1.0);

    let discount = if single
        && card
            .long_context_threshold
            .is_some_and(|t| tokens.prompt_total() > t)
    {
        discount
            * card
                .long_context_input_multiplier
                .filter(|v| v.is_finite() && *v >= 0.)
                .unwrap_or(1.)
    } else {
        discount
    };
    let in_rate = rate_to_pico_per_token(card.input_per_m * discount);
    let cr_rate = rate_to_pico_per_token(card.cache_read_per_m * discount);
    let cw_rate = rate_to_pico_per_token(card.cache_write_per_m * discount);

    let gross_savings = (tokens.cache_read as i128).saturating_mul((in_rate - cr_rate).max(0));
    let write_cost = (tokens.cache_write as i128).saturating_mul(cw_rate);
    let write_premium = (tokens.cache_write as i128).saturating_mul((cw_rate - in_rate).max(0));
    let net_savings = gross_savings.saturating_sub(write_premium);

    (
        PicoUsd(gross_savings),
        PicoUsd(write_cost),
        PicoUsd(write_premium),
        PicoUsd(net_savings),
    )
}

/// Borrow unchanged sessions. Only a session spanning the range boundary
/// needs a temporary projection of its measured requests and task intervals.
fn in_period<'a>(
    s: &'a SessionRecord,
    start: Option<&str>,
    end: Option<&str>,
) -> Option<Cow<'a, SessionRecord>> {
    if start.is_none() && end.is_none() {
        return Some(Cow::Borrowed(s));
    }
    let includes = |day: &str| day_in_range(day, start, end);
    let last = crate::extract_utc_day(&s.last_active_at).is_some_and(|day| includes(&day));
    let hit = |day: &str| if day.is_empty() { last } else { includes(day) };
    if last && s.usage.iter().all(|g| hit(&g.day)) && s.activity.iter().all(|a| hit(&a.day)) {
        return Some(Cow::Borrowed(s));
    }
    if !last && !s.usage.iter().any(|g| hit(&g.day)) && !s.activity.iter().any(|a| hit(&a.day)) {
        return None;
    }
    let mut scoped = s.clone();
    if !last {
        scoped.latest_context_tokens = None;
    }
    if !s.activity.is_empty() || !last {
        scoped.activity.retain(|a| hit(&a.day));
        scoped.tasks = scoped.activity.iter().map(|a| a.tasks).sum();
        scoped.active_seconds = scoped.activity.iter().map(|a| a.seconds).sum();
    }
    if !s.usage.is_empty() || !last {
        scoped.usage.retain(|g| hit(&g.day));
        scoped.tokens = Default::default();
        for b in scoped.usage.iter().flat_map(|g| g.buckets()) {
            scoped.tokens.add_assign(&b);
        }
    }
    Some(Cow::Owned(scoped))
}

pub fn compute_deep_insights(
    snapshot: &TelemetrySnapshot,
    catalog: &PricingCatalog,
    start_date: Option<&str>,
    end_date: Option<&str>,
    agent_filter: Option<&[AgentId]>,
) -> DeepInsightsReport {
    let allowed_agents: Option<HashSet<AgentId>> =
        agent_filter.map(|slice| slice.iter().copied().collect());

    let filtered_sessions: Vec<_> = snapshot
        .sessions
        .iter()
        .filter(|s| {
            allowed_agents
                .as_ref()
                .is_none_or(|set| set.contains(&s.agent_id))
        })
        .filter_map(|s| in_period(s, start_date, end_date))
        .collect();

    let mut total_cache_read = 0u64;
    let mut total_cache_write = 0u64;
    let mut total_uncached_input = 0u64;
    let mut total_gross_savings = PicoUsd::ZERO;
    let mut total_write_cost = PicoUsd::ZERO;
    let mut total_write_premium = PicoUsd::ZERO;
    let mut total_net_savings = PicoUsd::ZERO;

    let mut thrash_sessions: Vec<CacheThrashSession> = Vec::new();
    let mut long_context_sessions: Vec<LongContextSession> = Vec::new();

    #[derive(Default)]
    struct AgentAcc {
        sessions: usize,
        tasks: u64,
        active_seconds: u64,
        total_tokens: u64,
        prompt_tokens: u64,
        cache_read_tokens: u64,
        cost_pico: PicoUsd,
        net_cache_savings_pico: PicoUsd,
    }

    #[derive(Default)]
    struct ProjectAcc {
        project_path: String,
        by_agent: BTreeMap<AgentId, AgentAcc>,
    }

    let mut agent_acc: BTreeMap<AgentId, AgentAcc> = BTreeMap::new();
    let labels = snapshot.project_labels();
    let mut project_acc: BTreeMap<String, ProjectAcc> = BTreeMap::new();

    for s in &filtered_sessions {
        let rate = catalog.resolve(&s.model_id);
        let cost_pico = if s.token_completeness == TokenCompleteness::Exact {
            catalog.price_session(s).0
        } else {
            PicoUsd::ZERO
        };
        let display_model = parse_model_identity(&s.model_id).base_model;
        let session_key = format!("{}:{}", s.agent_id.as_str(), s.id);
        let is_exact = s.token_completeness == TokenCompleteness::Exact;

        let (gross_p, cw_cost_p, cw_prem_p, net_p) = if is_exact {
            if s.usage.is_empty() {
                compute_session_cache_pico(&s.tokens, false, rate)
            } else {
                let mut totals = (PicoUsd::ZERO, PicoUsd::ZERO, PicoUsd::ZERO, PicoUsd::ZERO);
                for g in &s.usage {
                    let rate = catalog.resolve(&g.model);
                    for b in g.buckets() {
                        let (gross, write, premium, net) =
                            compute_session_cache_pico(&b, true, rate);
                        totals.0 += gross;
                        totals.1 += write;
                        totals.2 += premium;
                        totals.3 += net;
                    }
                }
                totals
            }
        } else {
            (PicoUsd::ZERO, PicoUsd::ZERO, PicoUsd::ZERO, PicoUsd::ZERO)
        };

        if is_exact {
            total_cache_read = total_cache_read.saturating_add(s.tokens.cache_read);
            total_cache_write = total_cache_write.saturating_add(s.tokens.cache_write);
            total_uncached_input = total_uncached_input.saturating_add(s.tokens.input);
            total_gross_savings += gross_p;
            total_write_cost += cw_cost_p;
            total_write_premium += cw_prem_p;
            total_net_savings += net_p;

            // Detect cache thrash / cold write-heavy sessions
            let prompt_sum = s.tokens.prompt_total();
            let hit_ratio = if prompt_sum > 0 {
                s.tokens.cache_read as f64 / prompt_sum as f64
            } else {
                0.0
            };
            if s.tokens.cache_write >= 20_000
                && (net_p.0 < 0 || s.tokens.cache_read < s.tokens.cache_write.saturating_mul(2))
            {
                let reason_code = if net_p.0 < 0 {
                    "negative_roi"
                } else if s.tokens.cache_read == 0 || hit_ratio < 0.25 {
                    "cold_write_heavy"
                } else {
                    "low_reuse_ttl"
                };
                thrash_sessions.push(CacheThrashSession {
                    session_key: session_key.clone(),
                    id: s.id.clone(),
                    agent_id: s.agent_id,
                    project: s.project.clone(),
                    model_id: display_model.clone(),
                    last_active_at: s.last_active_at.clone(),
                    cache_write_tokens: s.tokens.cache_write,
                    cache_read_tokens: s.tokens.cache_read,
                    hit_ratio,
                    cache_write_cost_usd: cw_cost_p.to_usd(),
                    net_savings_usd: net_p.to_usd(),
                    reason_code: reason_code.to_string(),
                });
            }
        }

        // Long-context surcharge / saturation diagnostics
        if let Some(ctx_tokens) = s.latest_context_tokens.filter(|v| *v > 0) {
            if let Some(threshold) = resolve_context_limit(&s.model_id) {
                let fill_ratio = ctx_tokens as f64 / threshold as f64;
                if fill_ratio >= 0.65 {
                    let rate =
                        rate.filter(|c| c.long_context_threshold.is_some_and(|t| ctx_tokens > t));
                    let in_mult = rate
                        .and_then(|c| c.long_context_input_multiplier)
                        .filter(|m| m.is_finite() && *m > 0.0)
                        .unwrap_or(1.0);
                    let out_mult = rate
                        .and_then(|c| c.long_context_output_multiplier)
                        .filter(|m| m.is_finite() && *m > 0.0)
                        .unwrap_or(1.0);
                    long_context_sessions.push(LongContextSession {
                        session_key: session_key.clone(),
                        id: s.id.clone(),
                        agent_id: s.agent_id,
                        project: s.project.clone(),
                        model_id: display_model.clone(),
                        last_active_at: s.last_active_at.clone(),
                        latest_context_tokens: ctx_tokens,
                        threshold_tokens: threshold,
                        fill_ratio,
                        exceeded_threshold: ctx_tokens > threshold,
                        input_multiplier: in_mult,
                        output_multiplier: out_mult,
                        estimated_cost_usd: cost_pico.to_usd(),
                    });
                }
            }
        }

        // Per-agent & per-project efficiency accumulation
        let sess_tokens = if is_exact { s.tokens.total() } else { 0 };
        let sess_prompt = if is_exact { s.tokens.prompt_total() } else { 0 };
        let sess_cr = if is_exact { s.tokens.cache_read } else { 0 };

        let a_entry = agent_acc.entry(s.agent_id).or_default();
        a_entry.sessions += 1;
        if snapshot.daily_series.is_empty() {
            a_entry.tasks = a_entry.tasks.saturating_add(s.tasks);
            a_entry.active_seconds = a_entry.active_seconds.saturating_add(s.active_seconds);
            a_entry.total_tokens = a_entry.total_tokens.saturating_add(sess_tokens);
            a_entry.prompt_tokens = a_entry.prompt_tokens.saturating_add(sess_prompt);
            a_entry.cache_read_tokens = a_entry.cache_read_tokens.saturating_add(sess_cr);
            a_entry.cost_pico += cost_pico;
        }
        a_entry.net_cache_savings_pico += net_p;

        let p_entry = project_acc
            .entry(s.project_key())
            .or_insert_with(|| ProjectAcc {
                project_path: s.project_path.clone(),
                by_agent: BTreeMap::new(),
            });
        let pa = p_entry.by_agent.entry(s.agent_id).or_default();
        pa.sessions += 1;
        pa.tasks = pa.tasks.saturating_add(s.tasks);
        pa.active_seconds = pa.active_seconds.saturating_add(s.active_seconds);
        pa.total_tokens = pa.total_tokens.saturating_add(sess_tokens);
        pa.prompt_tokens = pa.prompt_tokens.saturating_add(sess_prompt);
        pa.cache_read_tokens = pa.cache_read_tokens.saturating_add(sess_cr);
        pa.cost_pico += cost_pico;
        pa.net_cache_savings_pico += net_p;
    }

    // Daily telemetry is authoritative for agent totals, including archives
    // that lack attributable per-session usage.
    if !snapshot.daily_series.is_empty() {
        let prices = catalog.daily_prices(&snapshot.sessions);
        let allowed = |id: &AgentId| allowed_agents.as_ref().is_none_or(|set| set.contains(id));
        for day in snapshot
            .daily_series
            .iter()
            .filter(|d| day_in_range(&d.date, start_date, end_date))
        {
            for (&id, b) in &day.by_agent {
                if allowed(&id) {
                    let a = agent_acc.entry(id).or_default();
                    a.total_tokens += b.total();
                    a.prompt_tokens += b.prompt_total();
                    a.cache_read_tokens += b.cache_read;
                }
            }
            for (&id, n) in &day.tasks_by_agent {
                if allowed(&id) {
                    agent_acc.entry(id).or_default().tasks += n;
                }
            }
            for (&id, n) in &day.active_sec_by_agent {
                if allowed(&id) {
                    agent_acc.entry(id).or_default().active_seconds += n;
                }
            }
            for share in &day.model_shares {
                if allowed(&share.agent_id) {
                    agent_acc.entry(share.agent_id).or_default().cost_pico +=
                        prices.price(&day.date, share).0;
                }
            }
        }
    }

    // Sort thrash sessions by worst net savings first, then largest cache write cost
    thrash_sessions.sort_by(|a, b| {
        a.net_savings_usd
            .total_cmp(&b.net_savings_usd)
            .then_with(|| b.cache_write_cost_usd.total_cmp(&a.cache_write_cost_usd))
    });
    thrash_sessions.truncate(12);

    // Sort long-context sessions by fill_ratio descending
    long_context_sessions.sort_by(|a, b| {
        b.fill_ratio
            .total_cmp(&a.fill_ratio)
            .then_with(|| b.latest_context_tokens.cmp(&a.latest_context_tokens))
    });
    let exceeded_count = long_context_sessions
        .iter()
        .filter(|s| s.exceeded_threshold)
        .count();
    let near_limit_count = long_context_sessions
        .iter()
        .filter(|s| !s.exceeded_threshold && s.fill_ratio >= 0.80)
        .count();
    let max_fill_ratio = long_context_sessions
        .first()
        .map(|s| s.fill_ratio)
        .unwrap_or(0.0);
    long_context_sessions.truncate(15);

    let total_prompt = total_uncached_input
        .saturating_add(total_cache_write)
        .saturating_add(total_cache_read);
    let cache_hit_ratio = if total_prompt > 0 {
        total_cache_read as f64 / total_prompt as f64
    } else {
        0.0
    };
    let cache_roi_multiple = if total_write_premium.0 > 0 {
        Some(total_gross_savings.to_usd() / total_write_premium.to_usd())
    } else {
        None
    };

    let mut agent_efficiency: Vec<AgentEfficiencyRow> = agent_acc
        .into_iter()
        .map(|(agent_id, a)| {
            let tasks_f = a.tasks.max(1) as f64;
            let cost_usd = a.cost_pico.to_usd();
            AgentEfficiencyRow {
                agent_id,
                sessions: a.sessions,
                tasks: a.tasks,
                active_seconds: a.active_seconds,
                total_tokens: a.total_tokens,
                cost_usd,
                tokens_per_task: if a.tasks > 0 {
                    a.total_tokens as f64 / tasks_f
                } else {
                    0.0
                },
                cost_per_task_usd: if a.tasks > 0 { cost_usd / tasks_f } else { 0.0 },
                avg_task_seconds: if a.tasks > 0 {
                    a.active_seconds as f64 / tasks_f
                } else {
                    0.0
                },
                cache_hit_ratio: if a.prompt_tokens > 0 {
                    a.cache_read_tokens as f64 / a.prompt_tokens as f64
                } else {
                    0.0
                },
                net_cache_savings_usd: a.net_cache_savings_pico.to_usd(),
            }
        })
        .collect();
    agent_efficiency.sort_by(|a, b| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
    });

    let mut project_comparisons: Vec<ProjectComparisonCard> = project_acc
        .into_iter()
        .map(|(project, p)| {
            let mut rows: Vec<ProjectAgentComparisonRow> = p
                .by_agent
                .into_iter()
                .map(|(agent_id, a)| {
                    let tasks_f = a.tasks.max(1) as f64;
                    let cost_usd = a.cost_pico.to_usd();
                    ProjectAgentComparisonRow {
                        agent_id,
                        sessions: a.sessions,
                        tasks: a.tasks,
                        total_tokens: a.total_tokens,
                        cost_usd,
                        tokens_per_task: if a.tasks > 0 {
                            a.total_tokens as f64 / tasks_f
                        } else {
                            0.0
                        },
                        cost_per_task_usd: if a.tasks > 0 { cost_usd / tasks_f } else { 0.0 },
                        avg_task_seconds: if a.tasks > 0 {
                            a.active_seconds as f64 / tasks_f
                        } else {
                            0.0
                        },
                        cache_hit_ratio: if a.prompt_tokens > 0 {
                            a.cache_read_tokens as f64 / a.prompt_tokens as f64
                        } else {
                            0.0
                        },
                    }
                })
                .collect();
            rows.sort_by(|a, b| {
                b.cost_usd
                    .total_cmp(&a.cost_usd)
                    .then_with(|| b.total_tokens.cmp(&a.total_tokens))
            });
            let total_sessions = rows.iter().map(|r| r.sessions).sum();
            let total_cost_usd = rows.iter().map(|r| r.cost_usd).sum();
            let total_tokens = rows.iter().map(|r| r.total_tokens).sum();
            ProjectComparisonCard {
                project: labels[&project].clone(),
                project_path: p.project_path,
                multi_agent: rows.len() >= 2,
                total_sessions,
                total_cost_usd,
                total_tokens,
                agents: rows,
            }
        })
        .collect();

    // Prioritize multi-agent projects first so cross-agent comparisons surface immediately
    project_comparisons.sort_by(|a, b| {
        b.multi_agent
            .cmp(&a.multi_agent)
            .then_with(|| b.total_cost_usd.total_cmp(&a.total_cost_usd))
            .then_with(|| b.total_tokens.cmp(&a.total_tokens))
    });
    project_comparisons.truncate(16);

    DeepInsightsReport {
        session_count: filtered_sessions.len(),
        cache_economics: CacheEconomicsSummary {
            total_cache_read_tokens: total_cache_read,
            total_cache_write_tokens: total_cache_write,
            total_uncached_input_tokens: total_uncached_input,
            cache_hit_ratio,
            gross_cache_savings_usd: total_gross_savings.to_usd(),
            cache_write_cost_usd: total_write_cost.to_usd(),
            cache_write_premium_usd: total_write_premium.to_usd(),
            net_cache_savings_usd: total_net_savings.to_usd(),
            cache_roi_multiple,
            thrash_sessions,
        },
        long_context: LongContextSummary {
            exceeded_count,
            near_limit_count,
            max_fill_ratio,
            sessions: long_context_sessions,
        },
        agent_efficiency,
        project_comparisons,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use statusboard_domain::{FilterStats, TokenBuckets};

    fn make_session(
        id: &str,
        agent_id: AgentId,
        project: &str,
        model_id: &str,
        tokens: TokenBuckets,
        latest_context_tokens: Option<u64>,
    ) -> SessionRecord {
        SessionRecord {
            additional_sources: Vec::new(),
            activity: Default::default(),
            usage: Default::default(),
            id: id.into(),
            agent_id,
            project: project.into(),
            project_path: format!("D:\\work\\{project}"),
            source_path: None,
            model_id: model_id.into(),
            started_at: "2026-12-24T10:00:00Z".into(),
            last_active_at: "2026-12-25T10:00:00Z".into(),
            tasks: 4,
            active_seconds: 600,
            subagent_files: 0,
            tokens,
            token_completeness: TokenCompleteness::Exact,
            latest_context_tokens,
            last_event_kind: None,
            last_event_label: None,
            top_tools: Vec::new(),
            prompt_category: "feature".into(),
            timeline: Vec::new(),
        }
    }

    #[test]
    fn computes_exact_cache_savings_thrash_long_context_and_multi_agent_comparison() {
        let catalog = PricingCatalog::load_bundled();
        // Good cache session: 1M cache_read (saves $2.70 on Sonnet 4.5), 100k cache_write ($0.075 premium) -> net +$2.625
        let good = make_session(
            "s-good",
            AgentId::ClaudeCode,
            "shared-app",
            "claude-sonnet-4-5",
            TokenBuckets {
                input: 50_000,
                output: 10_000,
                cache_write: 100_000,
                cache_read: 1_000_000,
                reasoning: 0,
            },
            Some(210_000), // exceeds 200k long-context threshold
        );
        // Thrashing session: 200k cache_write ($0.15 premium), 0 cache_read -> negative ROI
        let thrash = make_session(
            "s-thrash",
            AgentId::Codex,
            "shared-app",
            "claude-sonnet-4-5",
            TokenBuckets {
                input: 10_000,
                output: 5_000,
                cache_write: 200_000,
                cache_read: 0,
                reasoning: 0,
            },
            Some(170_000), // 85% near limit
        );

        let snap = TelemetrySnapshot {
            schema_version: 3,
            generated_at: "2026-12-25T10:05:00Z".into(),
            from_cache: false,
            scan_duration_ms: 12,
            agents: Vec::new(),
            sessions: vec![good, thrash],
            daily_series: Vec::new(),
            hourly_tasks_by_agent: BTreeMap::new(),
            prompt_category_counts_by_agent: BTreeMap::new(),
            filter_stats: FilterStats::default(),
            min_date: "2026-12-24".into(),
            max_date: "2026-12-25".into(),
        };

        let report = compute_deep_insights(&snap, &catalog, None, None, None);
        assert_eq!(report.session_count, 2);
        assert!(report.cache_economics.gross_cache_savings_usd > 2.5);
        assert!(report.cache_economics.net_cache_savings_usd > 2.0);
        assert_eq!(report.cache_economics.thrash_sessions.len(), 1);
        assert_eq!(report.cache_economics.thrash_sessions[0].id, "s-thrash");
        assert_eq!(
            report.cache_economics.thrash_sessions[0].reason_code,
            "negative_roi"
        );

        assert_eq!(report.long_context.exceeded_count, 1);
        assert_eq!(report.long_context.near_limit_count, 1);
        assert_eq!(report.project_comparisons.len(), 1);
        assert!(report.project_comparisons[0].multi_agent);
        assert_eq!(report.project_comparisons[0].agents.len(), 2);
    }
}
