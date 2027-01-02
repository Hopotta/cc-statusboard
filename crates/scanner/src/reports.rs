use crate::insights::DeepInsightsReport;
use chrono::Utc;
use serde::Serialize;
use statusboard_domain::{
    AgentId, LiveSessionState, LiveTelemetryState, PicoUsd, TelemetrySnapshot, TokenBuckets,
};
use statusboard_pricing::{parse_model_identity, PricingCatalog};
use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

/// Stable, lightweight JSON payload written to `%LOCALAPPDATA%\cc-statusboard\live_status.json`
/// for shell prompts (Starship, Oh-My-Posh, PowerShell `$PROFILE`) and external status bars.
/// Contains ZERO raw prompt text.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveStatusFeed {
    pub schema_version: u32,
    pub updated_at: String,
    pub status: LiveSessionState,
    pub running_count: usize,
    pub waiting_count: usize,
    pub active_agent: Option<AgentId>,
    pub active_project: Option<String>,
    pub active_activity: Option<String>,
    pub active_context_pct: Option<u8>,
    pub today_date: String,
    pub today_tokens: u64,
    pub today_cost_usd: f64,
    pub daily_budget_usd: Option<f64>,
    pub daily_budget_pct: Option<u16>,
    pub prompt_segment: String,
}

impl LiveStatusFeed {
    /// Semantic equality ignoring `updated_at` so unchanged states don't rewrite disk unnecessarily.
    pub fn content_eq(&self, other: &Self) -> bool {
        self.status == other.status
            && self.running_count == other.running_count
            && self.waiting_count == other.waiting_count
            && self.active_agent == other.active_agent
            && self.active_project == other.active_project
            && self.active_activity == other.active_activity
            && self.active_context_pct == other.active_context_pct
            && self.today_date == other.today_date
            && self.today_tokens == other.today_tokens
            && (self.today_cost_usd - other.today_cost_usd).abs() < 1e-4
            && self.daily_budget_usd == other.daily_budget_usd
            && self.daily_budget_pct == other.daily_budget_pct
            && self.prompt_segment == other.prompt_segment
    }
}

pub fn build_live_status_feed(live: &LiveTelemetryState, approx_usd: bool) -> LiveStatusFeed {
    let primary = live
        .active_sessions
        .iter()
        .find(|s| s.status == LiveSessionState::Running)
        .or_else(|| {
            live.active_sessions
                .iter()
                .find(|s| s.status == LiveSessionState::Waiting)
        });

    let status = primary.map(|s| s.status).unwrap_or(LiveSessionState::Idle);
    let active_context_pct = primary
        .and_then(|s| s.context_fill_ratio)
        .map(|r| (r * 100.0).round().clamp(0.0, 200.0) as u8);
    let daily_budget_pct = live
        .daily_budget_ratio
        .map(|r| (r * 100.0).round().clamp(0.0, 999.0) as u16);

    let prefix = if approx_usd { "~$" } else { "$" };
    let prompt_segment = match primary {
        Some(p) if p.status == LiveSessionState::Running => {
            format!("● {} {}{:.2}", p.project, prefix, live.today_cost_usd)
        }
        Some(p) => format!("◐ {} {}{:.2}", p.project, prefix, live.today_cost_usd),
        None => format!("{}{:.2}", prefix, live.today_cost_usd),
    };

    LiveStatusFeed {
        schema_version: 1,
        updated_at: if live.computed_at.is_empty() {
            Utc::now().to_rfc3339()
        } else {
            live.computed_at.clone()
        },
        status,
        running_count: live.running_count,
        waiting_count: live.waiting_count,
        active_agent: primary.map(|p| p.agent_id),
        active_project: primary.map(|p| p.project.clone()),
        active_activity: primary.map(|p| p.activity_label.clone()),
        active_context_pct,
        today_date: live.today_date.clone(),
        today_tokens: live.today_tokens,
        today_cost_usd: (live.today_cost_usd * 10_000.0).round() / 10_000.0,
        daily_budget_usd: live.daily_budget_usd,
        daily_budget_pct,
        prompt_segment,
    }
}

fn fmt_tokens(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.2}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

fn fmt_duration(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    if h > 0 {
        format!("{h}h {m}m")
    } else if m > 0 {
        format!("{m}m")
    } else {
        format!("{secs}s")
    }
}

fn fmt_usd(usd: f64, approx: bool) -> String {
    let prefix = if approx { "~$" } else { "$" };
    if usd < 0.0 {
        format!("-{prefix}{:.2}", usd.abs())
    } else {
        format!("{prefix}{usd:.2}")
    }
}

fn escape_md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn escape_csv_field(s: &str) -> String {
    if s.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", s.replace('"', "\"\""))
    } else {
        s.to_string()
    }
}

pub(crate) fn day_in_range(day: &str, start: Option<&str>, end: Option<&str>) -> bool {
    if let Some(s) = start.filter(|v| !v.is_empty()) {
        if day < s {
            return false;
        }
    }
    if let Some(e) = end.filter(|v| !v.is_empty()) {
        if day > e {
            return false;
        }
    }
    true
}

/// Build a privacy-safe Markdown summary report (zero raw prompt text).
#[allow(clippy::too_many_arguments)]
pub fn build_markdown_report(
    snapshot: &TelemetrySnapshot,
    catalog: &PricingCatalog,
    insights: &DeepInsightsReport,
    range_label: &str,
    start_date: Option<&str>,
    end_date: Option<&str>,
    agent_filter: Option<&[AgentId]>,
    locale: &str,
    approx_usd: bool,
) -> String {
    let zh = locale.to_ascii_lowercase().starts_with("zh");
    let allowed: Option<HashSet<AgentId>> = agent_filter.map(|a| a.iter().copied().collect());

    let mut total_buckets = TokenBuckets::default();
    let mut total_cost = PicoUsd::ZERO;
    let mut total_tasks = 0u64;
    let mut total_active = 0u64;
    let mut model_totals: BTreeMap<String, (TokenBuckets, PicoUsd)> = BTreeMap::new();
    let mut daily_rows: Vec<(String, u64, PicoUsd, u64, u64)> = Vec::new();

    let prices = catalog.daily_prices(&snapshot.sessions);
    for day in &snapshot.daily_series {
        if !day_in_range(&day.date, start_date, end_date) {
            continue;
        }
        let mut day_tokens = 0u64;
        let mut day_cost = PicoUsd::ZERO;
        let mut day_tasks = 0u64;
        let mut day_secs = 0u64;

        for (aid, b) in &day.by_agent {
            if allowed.as_ref().is_some_and(|set| !set.contains(aid)) {
                continue;
            }
            total_buckets.add_assign(b);
            day_tokens = day_tokens.saturating_add(b.total());
        }
        for (aid, t) in &day.tasks_by_agent {
            if allowed.as_ref().is_some_and(|set| !set.contains(aid)) {
                continue;
            }
            total_tasks = total_tasks.saturating_add(*t);
            day_tasks = day_tasks.saturating_add(*t);
        }
        for (aid, sec) in &day.active_sec_by_agent {
            if allowed.as_ref().is_some_and(|set| !set.contains(aid)) {
                continue;
            }
            total_active = total_active.saturating_add(*sec);
            day_secs = day_secs.saturating_add(*sec);
        }
        for share in &day.model_shares {
            if allowed
                .as_ref()
                .is_some_and(|set| !set.contains(&share.agent_id))
            {
                continue;
            }
            let (p, _) = prices.price(&day.date, share);
            total_cost += p;
            day_cost += p;
            let disp = parse_model_identity(&share.model_id).base_model;
            let m = model_totals.entry(disp).or_default();
            m.0.add_assign(&share.tokens);
            m.1 += p;
        }

        if day_tokens > 0 || day_tasks > 0 {
            daily_rows.push((day.date.clone(), day_tokens, day_cost, day_tasks, day_secs));
        }
    }

    let mut md = String::with_capacity(4096);
    if zh {
        let _ = writeln!(md, "# Statusboard 用量与效率报告（{range_label}）");
        let _ = writeln!(md);
        let _ = writeln!(
            md,
            "> 生成时间：{} · 范围：{} 至 {} · 零原始提示词脱敏统计",
            Utc::now().format("%Y-%m-%d %H:%M UTC"),
            start_date.unwrap_or(&snapshot.min_date),
            end_date.unwrap_or(&snapshot.max_date),
        );
        let _ = writeln!(md);
        let _ = writeln!(md, "## 核心概览");
        let _ = writeln!(md);
        let _ = writeln!(md, "| 指标 | 数值 |");
        let _ = writeln!(md, "| --- | ---: |");
        let _ = writeln!(md, "| 总令牌 | {} |", fmt_tokens(total_buckets.total()));
        let _ = writeln!(
            md,
            "| 估算总费用 | {} |",
            fmt_usd(total_cost.to_usd(), approx_usd)
        );
        let _ = writeln!(
            md,
            "| 会话 / 任务数 | {} / {} |",
            insights.session_count, total_tasks
        );
        let _ = writeln!(md, "| 估算活跃时长 | {} |", fmt_duration(total_active));
        let _ = writeln!(
            md,
            "| 缓存命中率 | {:.1}% |",
            insights.cache_economics.cache_hit_ratio * 100.0
        );
        let _ = writeln!(
            md,
            "| 缓存净节省 | {} |",
            fmt_usd(insights.cache_economics.net_cache_savings_usd, approx_usd)
        );
    } else {
        let _ = writeln!(md, "# Statusboard Telemetry Report ({range_label})");
        let _ = writeln!(md);
        let _ = writeln!(
            md,
            "> Generated: {} · Range: {} to {} · Privacy-safe summary (zero raw prompts)",
            Utc::now().format("%Y-%m-%d %H:%M UTC"),
            start_date.unwrap_or(&snapshot.min_date),
            end_date.unwrap_or(&snapshot.max_date),
        );
        let _ = writeln!(md);
        let _ = writeln!(md, "## Executive Summary");
        let _ = writeln!(md);
        let _ = writeln!(md, "| Metric | Value |");
        let _ = writeln!(md, "| --- | ---: |");
        let _ = writeln!(
            md,
            "| Total Tokens | {} |",
            fmt_tokens(total_buckets.total())
        );
        let _ = writeln!(
            md,
            "| Estimated Spend | {} |",
            fmt_usd(total_cost.to_usd(), approx_usd)
        );
        let _ = writeln!(
            md,
            "| Sessions / Tasks | {} / {} |",
            insights.session_count, total_tasks
        );
        let _ = writeln!(md, "| Active Duration | {} |", fmt_duration(total_active));
        let _ = writeln!(
            md,
            "| Cache Hit Rate | {:.1}% |",
            insights.cache_economics.cache_hit_ratio * 100.0
        );
        let _ = writeln!(
            md,
            "| Net Cache Savings | {} |",
            fmt_usd(insights.cache_economics.net_cache_savings_usd, approx_usd)
        );
    }

    // Agent breakdown
    if !insights.agent_efficiency.is_empty() {
        let _ = writeln!(md);
        if zh {
            let _ = writeln!(md, "## 各 Agent 效率对比");
            let _ = writeln!(md);
            let _ = writeln!(
                md,
                "| Agent | 会话 | 任务 | 令牌 | 估算费用 | 单任务费用 | 缓存命中 | 缓存净省 |"
            );
            let _ = writeln!(
                md,
                "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
            );
        } else {
            let _ = writeln!(md, "## Agent Efficiency Breakdown");
            let _ = writeln!(md);
            let _ = writeln!(md, "| Agent | Sessions | Tasks | Tokens | Spend | Cost/Task | Cache Hit | Net Cache Saved |");
            let _ = writeln!(
                md,
                "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"
            );
        }
        for row in &insights.agent_efficiency {
            let _ = writeln!(
                md,
                "| {} | {} | {} | {} | {} | {} | {:.1}% | {} |",
                row.agent_id.display_name(),
                row.sessions,
                row.tasks,
                fmt_tokens(row.total_tokens),
                fmt_usd(row.cost_usd, approx_usd),
                fmt_usd(row.cost_per_task_usd, approx_usd),
                row.cache_hit_ratio * 100.0,
                fmt_usd(row.net_cache_savings_usd, approx_usd),
            );
        }
    }

    // Top projects
    if !insights.project_comparisons.is_empty() {
        let _ = writeln!(md);
        if zh {
            let _ = writeln!(md, "## 热门项目（Top 10）");
            let _ = writeln!(md);
            let _ = writeln!(md, "| 项目 | 使用 Agent | 会话 | 令牌 | 估算费用 |");
            let _ = writeln!(md, "| --- | --- | ---: | ---: | ---: |");
        } else {
            let _ = writeln!(md, "## Top Projects (Top 10)");
            let _ = writeln!(md);
            let _ = writeln!(md, "| Project | Agents | Sessions | Tokens | Spend |");
            let _ = writeln!(md, "| --- | --- | ---: | ---: | ---: |");
        }
        for p in insights.project_comparisons.iter().take(10) {
            let agent_list: Vec<&str> = p.agents.iter().map(|a| a.agent_id.short_name()).collect();
            let _ = writeln!(
                md,
                "| {} | {} | {} | {} | {} |",
                escape_md_cell(&p.project),
                agent_list.join(", "),
                p.total_sessions,
                fmt_tokens(p.total_tokens),
                fmt_usd(p.total_cost_usd, approx_usd),
            );
        }
    }

    // Top models
    if !model_totals.is_empty() {
        let mut sorted_models: Vec<(String, TokenBuckets, PicoUsd)> = model_totals
            .into_iter()
            .map(|(m, (b, p))| (m, b, p))
            .collect();
        sorted_models.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| b.1.total().cmp(&a.1.total())));

        let _ = writeln!(md);
        if zh {
            let _ = writeln!(md, "## 模型消耗（Top 10）");
            let _ = writeln!(md);
            let _ = writeln!(md, "| 模型 | 总令牌 | 估算费用 |");
            let _ = writeln!(md, "| --- | ---: | ---: |");
        } else {
            let _ = writeln!(md, "## Model Breakdown (Top 10)");
            let _ = writeln!(md);
            let _ = writeln!(md, "| Model | Tokens | Spend |");
            let _ = writeln!(md, "| --- | ---: | ---: |");
        }
        for (model, b, p) in sorted_models.into_iter().take(10) {
            let _ = writeln!(
                md,
                "| `{}` | {} | {} |",
                escape_md_cell(&model),
                fmt_tokens(b.total()),
                fmt_usd(p.to_usd(), approx_usd),
            );
        }
    }

    // Recent daily trend (up to 14 active days)
    if !daily_rows.is_empty() {
        let _ = writeln!(md);
        if zh {
            let _ = writeln!(md, "## 近期每日趋势（最多 14 天）");
            let _ = writeln!(md);
            let _ = writeln!(md, "| 日期 (UTC) | 令牌 | 估算费用 | 任务 | 活跃时长 |");
            let _ = writeln!(md, "| --- | ---: | ---: | ---: | ---: |");
        } else {
            let _ = writeln!(md, "## Recent Daily Trend (up to 14 active days)");
            let _ = writeln!(md);
            let _ = writeln!(md, "| Date (UTC) | Tokens | Spend | Tasks | Active |");
            let _ = writeln!(md, "| --- | ---: | ---: | ---: | ---: |");
        }
        let skip = daily_rows.len().saturating_sub(14);
        for (date, toks, cost, tasks, secs) in daily_rows.into_iter().skip(skip).rev() {
            let _ = writeln!(
                md,
                "| {} | {} | {} | {} | {} |",
                date,
                fmt_tokens(toks),
                fmt_usd(cost.to_usd(), approx_usd),
                tasks,
                fmt_duration(secs),
            );
        }
    }

    md
}

/// Build an Excel-safe UTF-8-with-BOM RFC-4180 CSV export of daily agent telemetry (zero raw prompts).
pub fn build_csv_report(
    snapshot: &TelemetrySnapshot,
    catalog: &PricingCatalog,
    start_date: Option<&str>,
    end_date: Option<&str>,
    agent_filter: Option<&[AgentId]>,
) -> String {
    let allowed: Option<HashSet<AgentId>> = agent_filter.map(|a| a.iter().copied().collect());
    let mut csv = String::with_capacity(4096);
    // UTF-8 BOM ensures Microsoft Excel on Windows detects UTF-8 automatically
    csv.push('\u{FEFF}');
    csv.push_str(
        "date_utc,agent_id,agent_name,tasks,active_seconds,input_tokens,output_tokens,cache_write_tokens,cache_read_tokens,reasoning_tokens,total_tokens,estimated_cost_usd\r\n",
    );

    let prices = catalog.daily_prices(&snapshot.sessions);
    for day in &snapshot.daily_series {
        if !day_in_range(&day.date, start_date, end_date) {
            continue;
        }
        let mut cost_by_agent: BTreeMap<AgentId, PicoUsd> = BTreeMap::new();
        for share in &day.model_shares {
            let (p, _) = prices.price(&day.date, share);
            *cost_by_agent.entry(share.agent_id).or_default() += p;
        }
        let mut day_agents: BTreeMap<AgentId, TokenBuckets> = BTreeMap::new();
        for (aid, b) in &day.by_agent {
            if allowed.as_ref().is_some_and(|set| !set.contains(aid)) {
                continue;
            }
            day_agents.insert(*aid, *b);
        }
        for aid in day.tasks_by_agent.keys() {
            if allowed.as_ref().is_some_and(|set| !set.contains(aid)) {
                continue;
            }
            day_agents.entry(*aid).or_default();
        }
        for (aid, b) in day_agents {
            let tasks = day.tasks_by_agent.get(&aid).copied().unwrap_or(0);
            let secs = day.active_sec_by_agent.get(&aid).copied().unwrap_or(0);
            let cost = cost_by_agent.get(&aid).copied().unwrap_or(PicoUsd::ZERO);
            let _ = write!(
                csv,
                "{},{},{},{},{},{},{},{},{},{},{},{:.6}\r\n",
                escape_csv_field(&day.date),
                escape_csv_field(aid.as_str()),
                escape_csv_field(aid.display_name()),
                tasks,
                secs,
                b.input,
                b.output,
                b.cache_write,
                b.cache_read,
                b.reasoning,
                b.total(),
                cost.to_usd(),
            );
        }
    }

    csv
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insights::compute_deep_insights;
    use statusboard_domain::{DailyModelShare, DailyPoint, FilterStats};

    #[test]
    fn builds_markdown_csv_and_live_status_feed_cleanly() {
        let catalog = PricingCatalog::load_bundled();
        let mut by_agent = BTreeMap::new();
        let buckets = TokenBuckets {
            input: 100_000,
            output: 20_000,
            cache_write: 50_000,
            cache_read: 500_000,
            reasoning: 0,
        };
        by_agent.insert(AgentId::ClaudeCode, buckets);
        let mut tasks_by_agent = BTreeMap::new();
        tasks_by_agent.insert(AgentId::ClaudeCode, 5);
        let mut active_sec_by_agent = BTreeMap::new();
        active_sec_by_agent.insert(AgentId::ClaudeCode, 900);

        let snap = TelemetrySnapshot {
            schema_version: 3,
            generated_at: "2026-12-25T10:00:00Z".into(),
            from_cache: false,
            scan_duration_ms: 15,
            agents: Vec::new(),
            sessions: Vec::new(),
            daily_series: vec![DailyPoint {
                date: "2026-12-25".into(),
                by_agent,
                tasks_by_agent,
                active_sec_by_agent,
                model_shares: vec![DailyModelShare {
                    model_id: "claude-sonnet-4-5".into(),
                    agent_id: AgentId::ClaudeCode,
                    tokens: buckets,
                }],
            }],
            hourly_tasks_by_agent: BTreeMap::new(),
            prompt_category_counts_by_agent: BTreeMap::new(),
            filter_stats: FilterStats::default(),
            min_date: "2026-12-25".into(),
            max_date: "2026-12-25".into(),
        };

        let insights = compute_deep_insights(&snap, &catalog, None, None, None);
        let md = build_markdown_report(
            &snap, &catalog, &insights, "30d", None, None, None, "zh-CN", true,
        );
        assert!(md.contains("Statusboard 用量与效率报告"));
        assert!(md.contains("claude-sonnet-4-5"));
        assert_eq!(insights.agent_efficiency[0].tasks, 5);
        assert_eq!(insights.agent_efficiency[0].total_tokens, buckets.total());

        let csv = build_csv_report(&snap, &catalog, None, None, None);
        assert!(csv.starts_with('\u{FEFF}'));
        assert!(csv.contains("2026-12-25,claude-code,Claude Code,5,900"));

        let live = LiveTelemetryState {
            today_date: "2026-12-25".into(),
            today_tokens: 670_000,
            today_cost_usd: 1.25,
            ..Default::default()
        };
        let feed = build_live_status_feed(&live, true);
        assert_eq!(feed.schema_version, 1);
        assert_eq!(feed.prompt_segment, "~$1.25");
        assert!(feed.content_eq(&feed));
    }
}
