use chrono::{DateTime, Duration, Utc};
use statusboard_domain::{
    AgentId, AlertEvent, AlertKind, AlertSeverity, AppSettings, LiveSessionState,
    LiveSessionStatus, LiveTelemetryState, PicoUsd, SessionRecord, TelemetrySnapshot,
};
use statusboard_pricing::{parse_model_identity, PricingCatalog};
use statusboard_providers::util::parse_iso_utc;
use std::collections::{HashMap, VecDeque};

const RUNNING_WINDOW_SECS: u64 = 90;
const WAITING_WINDOW_SECS: u64 = 600;
const RECENT_ACTIVE_CUTOFF_SECS: u64 = 900;
const BURN_WINDOW_SECS: i64 = 300; // 5-minute sliding burn window
const SPIKE_COOLDOWN_SECS: i64 = 900; // 15-minute cooldown per session
const MAX_RECENT_ALERTS: usize = 20;
const RECENT_SESSION_LIMIT: usize = 8;

#[derive(Debug, Clone)]
struct BurnSample {
    at: DateTime<Utc>,
    delta_tokens: u64,
    delta_cost_pico: i128,
}

#[derive(Debug, Clone)]
struct TrackedSession {
    last_tokens: u64,
    last_cost_pico: i128,
    last_status: LiveSessionState,
    running_since: Option<DateTime<Utc>>,
    run_start_tokens: u64,
    run_start_cost_pico: i128,
    burn_samples: VecDeque<BurnSample>,
    last_spike_alert_at: Option<DateTime<Utc>>,
    context_alert_armed: bool,
}

struct PendingAlert {
    kind: AlertKind,
    severity: AlertSeverity,
    title: String,
    body: String,
    agent_id: Option<AgentId>,
    session_id: Option<String>,
    project: Option<String>,
}

/// Pure, deterministic Rust state machine that derives real-time Coding Agent presence,
/// context-window fill, burn velocity, and low-noise alert transitions across scans.
#[derive(Debug, Default)]
pub struct WatchdogTracker {
    baseline_ready: bool,
    sessions: HashMap<String, TrackedSession>,
    budget_warn_day: Option<String>,
    budget_exceeded_day: Option<String>,
    muted_until: Option<DateTime<Utc>>,
    recent_alerts: VecDeque<AlertEvent>,
    alert_seq: u64,
}

impl WatchdogTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_muted_until(&mut self, until: Option<DateTime<Utc>>) {
        self.muted_until = until;
    }

    pub fn muted_until(&self) -> Option<DateTime<Utc>> {
        self.muted_until
    }

    pub fn clear_alerts(&mut self) {
        self.recent_alerts.clear();
    }

    pub fn recent_alerts(&self) -> Vec<AlertEvent> {
        self.recent_alerts.iter().cloned().collect()
    }

    /// Evaluate a fresh telemetry snapshot against previous state, returning the updated
    /// `LiveTelemetryState` plus any newly triggered `AlertEvent`s eligible for OS notification.
    pub fn evaluate(
        &mut self,
        snapshot: &TelemetrySnapshot,
        catalog: &PricingCatalog,
        settings: &AppSettings,
        now: DateTime<Utc>,
    ) -> (LiveTelemetryState, Vec<AlertEvent>) {
        // Expire elapsed mute window automatically
        if self.muted_until.is_some_and(|until| now >= until) {
            self.muted_until = None;
        }
        let is_muted = self.muted_until.is_some_and(|until| now < until);
        let can_notify = self.baseline_ready && settings.notifications_enabled && !is_muted;
        let is_zh = settings.locale.to_ascii_lowercase().starts_with("zh");
        let usd_prefix = if settings.approx_usd_prefix {
            "~$"
        } else {
            "$"
        };

        let mut new_alerts: Vec<AlertEvent> = Vec::new();
        let mut active_sessions: Vec<LiveSessionStatus> = Vec::new();
        let mut generated_alerts: Vec<PendingAlert> = Vec::new();

        for session in &snapshot.sessions {
            let key = format!("{}:{}", session.agent_id.as_str(), session.id);
            let total_tokens = session.tokens.total();
            let (cost_pico, _) = catalog.price_session(session);

            let prev = self.sessions.get(&key);
            let delta_tokens = prev
                .map(|p| total_tokens.saturating_sub(p.last_tokens))
                .unwrap_or(0);
            let delta_cost_pico = prev
                .map(|p| (cost_pico.0 - p.last_cost_pico).max(0))
                .unwrap_or(0);
            let just_grew = self.baseline_ready && delta_tokens > 0;

            let (status, idle_seconds, activity_label) =
                derive_session_live_state(session, now, just_grew, is_zh);

            let context_limit = resolve_context_limit(&session.model_id);
            let context_fill_ratio = match (session.latest_context_tokens, context_limit) {
                (Some(used), Some(limit)) if limit > 0 => Some((used as f64) / (limit as f64)),
                _ => None,
            };

            let tracked = self
                .sessions
                .entry(key.clone())
                .or_insert_with(|| TrackedSession {
                    last_tokens: total_tokens,
                    last_cost_pico: cost_pico.0,
                    last_status: status,
                    running_since: (status == LiveSessionState::Running).then_some(now),
                    run_start_tokens: total_tokens,
                    run_start_cost_pico: cost_pico.0,
                    burn_samples: VecDeque::new(),
                    last_spike_alert_at: None,
                    context_alert_armed: true,
                });

            // Record sliding 5-minute burn samples after baseline is established
            if self.baseline_ready && (delta_tokens > 0 || delta_cost_pico > 0) {
                tracked.burn_samples.push_back(BurnSample {
                    at: now,
                    delta_tokens,
                    delta_cost_pico,
                });
            }
            let burn_cutoff = now - Duration::seconds(BURN_WINDOW_SECS);
            while tracked
                .burn_samples
                .front()
                .is_some_and(|sample| sample.at < burn_cutoff)
            {
                tracked.burn_samples.pop_front();
            }

            let window_tokens: u64 = tracked
                .burn_samples
                .iter()
                .map(|s| s.delta_tokens)
                .fold(0u64, u64::saturating_add);
            let window_cost_pico: i128 =
                tracked.burn_samples.iter().map(|s| s.delta_cost_pico).sum();
            let window_cost_usd = PicoUsd(window_cost_pico).to_usd();

            let (burn_tok_per_min, burn_usd_per_hr) = if window_tokens == 0 {
                (0, 0.0)
            } else {
                let span_secs = tracked
                    .burn_samples
                    .front()
                    .map(|first| (now - first.at).num_seconds().clamp(60, BURN_WINDOW_SECS))
                    .unwrap_or(60) as f64;
                let tpm = ((window_tokens as f64) * 60.0 / span_secs).round() as u64;
                let uph = window_cost_usd * 3600.0 / span_secs;
                (tpm, uph)
            };

            // Evaluate transitions & session-scoped alerts once baseline is ready
            if self.baseline_ready {
                let prev_status = tracked.last_status;
                if status == LiveSessionState::Running {
                    if prev_status != LiveSessionState::Running {
                        tracked.running_since = Some(now);
                        tracked.run_start_tokens = tracked.last_tokens;
                        tracked.run_start_cost_pico = tracked.last_cost_pico;
                    }
                } else if prev_status == LiveSessionState::Running
                    && status == LiveSessionState::Waiting
                {
                    let elapsed = tracked
                        .running_since
                        .map(|started| (now - started).num_seconds().max(0) as u64)
                        .unwrap_or(0);
                    let run_delta_tok = total_tokens.saturating_sub(tracked.run_start_tokens);
                    let run_delta_usd =
                        PicoUsd((cost_pico.0 - tracked.run_start_cost_pico).max(0)).to_usd();
                    let long_enough = elapsed >= settings.task_complete_min_secs;

                    if settings.notify_task_complete && long_enough {
                        let title = if is_zh {
                            format!(
                                "{} · {} 已完成回复",
                                session.agent_id.short_name(),
                                session.project
                            )
                        } else {
                            format!(
                                "{} · {} finished replying",
                                session.agent_id.short_name(),
                                session.project
                            )
                        };
                        let body = if is_zh {
                            format!(
                                "本轮消耗 +{} tok（{}{:.2}），正在等待下一步指令。",
                                format_compact_tokens(run_delta_tok),
                                usd_prefix,
                                run_delta_usd
                            )
                        } else {
                            format!(
                                "Used +{} tok ({}{:.2}) in this run — ready for your next input.",
                                format_compact_tokens(run_delta_tok),
                                usd_prefix,
                                run_delta_usd
                            )
                        };
                        generated_alerts.push(PendingAlert {
                            kind: AlertKind::TaskCompleted,
                            severity: AlertSeverity::Info,
                            title,
                            body,
                            agent_id: Some(session.agent_id),
                            session_id: Some(session.id.clone()),
                            project: Some(session.project.clone()),
                        });
                    }
                    tracked.running_since = None;
                } else {
                    tracked.running_since = None;
                }

                // Rule 2: 5-minute burn spike guard
                if settings.notify_burn_spike
                    && settings.burn_spike_usd_5m > 0.0
                    && window_cost_usd >= settings.burn_spike_usd_5m
                {
                    let cooled_down = tracked
                        .last_spike_alert_at
                        .is_none_or(|t| (now - t).num_seconds() >= SPIKE_COOLDOWN_SECS);
                    if cooled_down {
                        tracked.last_spike_alert_at = Some(now);
                        let title = if is_zh {
                            format!(
                                "异常消耗预警 · {} ({})",
                                session.project,
                                session.agent_id.short_name()
                            )
                        } else {
                            format!(
                                "Burn Spike Alert · {} ({})",
                                session.project,
                                session.agent_id.short_name()
                            )
                        };
                        let body = if is_zh {
                            format!(
                                "近 5 分钟已消耗 {}{:.2}（+{} tok），请检查是否存在重复重试循环。",
                                usd_prefix,
                                window_cost_usd,
                                format_compact_tokens(window_tokens)
                            )
                        } else {
                            format!(
                                "Spent {}{:.2} (+{} tok) in the last 5 min. Check for runaway retry loops.",
                                usd_prefix,
                                window_cost_usd,
                                format_compact_tokens(window_tokens)
                            )
                        };
                        generated_alerts.push(PendingAlert {
                            kind: AlertKind::BurnSpike,
                            severity: AlertSeverity::Warning,
                            title,
                            body,
                            agent_id: Some(session.agent_id),
                            session_id: Some(session.id.clone()),
                            project: Some(session.project.clone()),
                        });
                    }
                }

                // Rule 3: Context window saturation guard (only for live Running/Waiting sessions)
                if let Some(ratio) = context_fill_ratio {
                    let limits = statusboard_domain::settings::CONTEXT_ALERT_RANGE;
                    let threshold = f64::from(
                        settings
                            .context_alert_pct
                            .clamp(*limits.start(), *limits.end()),
                    ) / 100.0;
                    if ratio < 0.50 {
                        tracked.context_alert_armed = true;
                    } else if settings.notify_context_high
                        && tracked.context_alert_armed
                        && status != LiveSessionState::Idle
                        && ratio >= threshold
                    {
                        tracked.context_alert_armed = false;
                        let used = session.latest_context_tokens.unwrap_or(0);
                        let limit = context_limit.unwrap_or(200_000);
                        let pct = (ratio * 100.0).round() as u64;
                        let title = if is_zh {
                            format!("上下文水位偏高 ({pct}%) · {}", session.project)
                        } else {
                            format!("High Context Fill ({pct}%) · {}", session.project)
                        };
                        let body = if is_zh {
                            format!(
                                "{} 当前上下文约 {} / {}，建议适时执行 /compact 或开启新会话。",
                                session.agent_id.short_name(),
                                format_compact_tokens(used),
                                format_compact_tokens(limit)
                            )
                        } else {
                            format!(
                                "{} context is ~{} / {}. Consider compacting or starting a fresh session.",
                                session.agent_id.short_name(),
                                format_compact_tokens(used),
                                format_compact_tokens(limit)
                            )
                        };
                        generated_alerts.push(PendingAlert {
                            kind: AlertKind::ContextHigh,
                            severity: AlertSeverity::Warning,
                            title,
                            body,
                            agent_id: Some(session.agent_id),
                            session_id: Some(session.id.clone()),
                            project: Some(session.project.clone()),
                        });
                    }
                }
            }

            tracked.last_tokens = total_tokens;
            tracked.last_cost_pico = cost_pico.0;
            tracked.last_status = status;

            if status != LiveSessionState::Idle || idle_seconds <= RECENT_ACTIVE_CUTOFF_SECS {
                active_sessions.push(LiveSessionStatus {
                    session_key: key,
                    id: session.id.clone(),
                    agent_id: session.agent_id,
                    project: session.project.clone(),
                    project_path: session.project_path.clone(),
                    source_path: session.source_path.clone(),
                    model_id: session.model_id.clone(),
                    status,
                    activity_label,
                    last_active_at: session.last_active_at.clone(),
                    idle_seconds,
                    session_tokens: total_tokens,
                    session_cost_usd: cost_pico.to_usd(),
                    latest_context_tokens: session.latest_context_tokens,
                    context_limit_tokens: context_limit,
                    context_fill_ratio,
                    recent_burn_tokens_per_min: burn_tok_per_min,
                    recent_burn_usd_per_hour: burn_usd_per_hr,
                    subagent_files: session.subagent_files,
                    can_resume: supports_cli_resume(session.agent_id),
                });
            }
        }

        for pending in generated_alerts {
            let ev = self.make_alert(
                pending.kind,
                pending.severity,
                now,
                pending.title,
                pending.body,
                pending.agent_id,
                pending.session_id,
                pending.project,
            );
            self.push_alert(ev.clone());
            if can_notify {
                new_alerts.push(ev);
            }
        }

        // Compute UTC today summary (matches tray tooltip & daily_series)
        let today_date = now.format("%Y-%m-%d").to_string();
        let mut today_tokens: u64 = 0;
        let mut today_cost_pico = PicoUsd::ZERO;
        if let Some(day) = snapshot.daily_series.iter().find(|d| d.date == today_date) {
            let prices = catalog.daily_prices(&snapshot.sessions);
            for share in &day.model_shares {
                today_tokens = today_tokens.saturating_add(share.tokens.total());
                let (cost, _) = prices.price(&day.date, share);
                today_cost_pico += cost;
            }
        }
        let today_cost_usd = today_cost_pico.to_usd();
        let daily_budget_usd = settings
            .daily_budget_usd
            .filter(|v| v.is_finite() && *v > 0.0);
        let daily_budget_ratio = daily_budget_usd.map(|budget| today_cost_usd / budget);

        // Rule 4: Daily budget 80% / 100% guard (deduplicated once per UTC day)
        if let (Some(budget), Some(ratio)) = (daily_budget_usd, daily_budget_ratio) {
            if self.baseline_ready {
                if ratio >= 1.0 && self.budget_exceeded_day.as_deref() != Some(&today_date) {
                    self.budget_exceeded_day = Some(today_date.clone());
                    self.budget_warn_day = Some(today_date.clone());
                    let title = if is_zh {
                        "今日预算已超限".to_string()
                    } else {
                        "Daily Budget Exceeded".to_string()
                    };
                    let body = if is_zh {
                        format!(
                            "今日估算花费已达 {}{:.2}，超过设定上限 ${:.2}。",
                            usd_prefix, today_cost_usd, budget
                        )
                    } else {
                        format!(
                            "Today's estimated spend reached {}{:.2}, exceeding your ${:.2} daily budget.",
                            usd_prefix, today_cost_usd, budget
                        )
                    };
                    let ev = self.make_alert(
                        AlertKind::BudgetExceeded,
                        AlertSeverity::Critical,
                        now,
                        title,
                        body,
                        None,
                        None,
                        None,
                    );
                    self.push_alert(ev.clone());
                    if can_notify {
                        new_alerts.push(ev);
                    }
                } else if (0.8..1.0).contains(&ratio)
                    && self.budget_warn_day.as_deref() != Some(&today_date)
                {
                    self.budget_warn_day = Some(today_date.clone());
                    let pct = (ratio * 100.0).round() as u64;
                    let title = if is_zh {
                        format!("今日预算已用 {pct}%")
                    } else {
                        format!("Daily Budget at {pct}%")
                    };
                    let body = if is_zh {
                        format!(
                            "今日估算花费 {}{:.2} / 预算 ${:.2}。",
                            usd_prefix, today_cost_usd, budget
                        )
                    } else {
                        format!(
                            "Estimated spend today is {}{:.2} of your ${:.2} budget.",
                            usd_prefix, today_cost_usd, budget
                        )
                    };
                    let ev = self.make_alert(
                        AlertKind::BudgetWarning,
                        AlertSeverity::Warning,
                        now,
                        title,
                        body,
                        None,
                        None,
                        None,
                    );
                    self.push_alert(ev.clone());
                    if can_notify {
                        new_alerts.push(ev);
                    }
                }
            }
        }

        // Sort active sessions: Running -> Waiting -> Idle, then lowest idle_seconds
        active_sessions.sort_by(|a, b| {
            status_rank(a.status)
                .cmp(&status_rank(b.status))
                .then_with(|| a.idle_seconds.cmp(&b.idle_seconds))
        });

        let running_count = active_sessions
            .iter()
            .filter(|s| s.status == LiveSessionState::Running)
            .count();
        let waiting_count = active_sessions
            .iter()
            .filter(|s| s.status == LiveSessionState::Waiting)
            .count();

        // Never hide running or waiting sessions from the main session filters.
        active_sessions.truncate(RECENT_SESSION_LIMIT.max(running_count + waiting_count));
        self.baseline_ready = true;

        let state = LiveTelemetryState {
            computed_at: now.to_rfc3339(),
            running_count,
            waiting_count,
            active_sessions,
            today_date,
            today_tokens,
            today_cost_usd,
            daily_budget_usd,
            daily_budget_ratio,
            muted_until: self.muted_until.map(|dt| dt.to_rfc3339()),
            recent_alerts: self.recent_alerts.iter().cloned().collect(),
        };

        (state, new_alerts)
    }

    #[allow(clippy::too_many_arguments)]
    fn make_alert(
        &mut self,
        kind: AlertKind,
        severity: AlertSeverity,
        now: DateTime<Utc>,
        title: String,
        body: String,
        agent_id: Option<AgentId>,
        session_id: Option<String>,
        project: Option<String>,
    ) -> AlertEvent {
        self.alert_seq = self.alert_seq.wrapping_add(1);
        AlertEvent {
            id: format!("alert-{}-{}", now.timestamp_millis(), self.alert_seq),
            kind,
            severity,
            created_at: now.to_rfc3339(),
            title,
            body,
            agent_id,
            session_id,
            project,
        }
    }

    fn push_alert(&mut self, ev: AlertEvent) {
        self.recent_alerts.push_front(ev);
        while self.recent_alerts.len() > MAX_RECENT_ALERTS {
            self.recent_alerts.pop_back();
        }
    }
}

fn status_rank(s: LiveSessionState) -> u8 {
    match s {
        LiveSessionState::Running => 0,
        LiveSessionState::Waiting => 1,
        LiveSessionState::Idle => 2,
    }
}

pub fn supports_cli_resume(agent_id: AgentId) -> bool {
    matches!(
        agent_id,
        AgentId::ClaudeCode | AgentId::Codex | AgentId::OpenCode
    )
}

pub fn resolve_context_limit(model_id: &str) -> Option<u64> {
    let lower = parse_model_identity(model_id)
        .base_model
        .to_ascii_lowercase();
    if lower.starts_with("claude-") {
        Some(200_000)
    } else if lower.starts_with("gemini-") {
        Some(1_000_000)
    } else if lower.starts_with("gpt-5")
        || lower.starts_with("gpt-6")
        || lower.starts_with("o3")
        || lower.starts_with("o4")
    {
        Some(200_000)
    } else if lower.starts_with("deepseek-") {
        Some(128_000)
    } else {
        None
    }
}

pub fn derive_session_live_state(
    session: &SessionRecord,
    now: DateTime<Utc>,
    just_grew: bool,
    is_zh: bool,
) -> (LiveSessionState, u64, String) {
    let idle_seconds = parse_iso_utc(&session.last_active_at)
        .map(|dt| (now - dt).num_seconds().max(0) as u64)
        .unwrap_or(u64::MAX);

    let kind = session.last_event_kind.as_deref();
    let label = session
        .last_event_label
        .as_deref()
        .map(str::trim)
        .unwrap_or("");

    match kind {
        Some("tool") => {
            if idle_seconds <= RUNNING_WINDOW_SECS || (just_grew && idle_seconds <= 180) {
                let text = if !label.is_empty() {
                    label.to_string()
                } else if is_zh {
                    "调用工具".to_string()
                } else {
                    "Running tool".to_string()
                };
                (LiveSessionState::Running, idle_seconds, text)
            } else {
                (
                    LiveSessionState::Idle,
                    idle_seconds,
                    if is_zh { "已静止" } else { "Idle" }.to_string(),
                )
            }
        }
        Some("aborted") => (
            LiveSessionState::Idle,
            idle_seconds,
            if is_zh { "已中断" } else { "Interrupted" }.to_string(),
        ),
        Some("running") | Some("tool_result") | Some("user") => {
            if idle_seconds <= RUNNING_WINDOW_SECS || (just_grew && idle_seconds <= 180) {
                let text = if is_zh { "思考执行中" } else { "Thinking" }.to_string();
                (LiveSessionState::Running, idle_seconds, text)
            } else {
                (
                    LiveSessionState::Idle,
                    idle_seconds,
                    if is_zh { "已静止" } else { "Idle" }.to_string(),
                )
            }
        }
        Some("assistant_done") => {
            if idle_seconds <= WAITING_WINDOW_SECS {
                let text = if is_zh {
                    "等待输入"
                } else {
                    "Waiting for input"
                }
                .to_string();
                (LiveSessionState::Waiting, idle_seconds, text)
            } else {
                (
                    LiveSessionState::Idle,
                    idle_seconds,
                    if is_zh { "已完成" } else { "Completed" }.to_string(),
                )
            }
        }
        Some("assistant") => {
            if just_grew && idle_seconds <= 8 {
                (
                    LiveSessionState::Running,
                    idle_seconds,
                    if is_zh { "生成回复中" } else { "Replying" }.to_string(),
                )
            } else if idle_seconds <= WAITING_WINDOW_SECS {
                (
                    LiveSessionState::Waiting,
                    idle_seconds,
                    if is_zh {
                        "等待输入"
                    } else {
                        "Waiting for input"
                    }
                    .to_string(),
                )
            } else {
                (
                    LiveSessionState::Idle,
                    idle_seconds,
                    if is_zh { "已静止" } else { "Idle" }.to_string(),
                )
            }
        }
        _ => {
            if just_grew && idle_seconds <= 45 {
                (
                    LiveSessionState::Running,
                    idle_seconds,
                    if is_zh { "活跃中" } else { "Active" }.to_string(),
                )
            } else if idle_seconds <= 300 {
                (
                    LiveSessionState::Waiting,
                    idle_seconds,
                    if is_zh { "近期活跃" } else { "Recent" }.to_string(),
                )
            } else {
                (
                    LiveSessionState::Idle,
                    idle_seconds,
                    if is_zh { "已静止" } else { "Idle" }.to_string(),
                )
            }
        }
    }
}

pub fn format_compact_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000_000 {
        format!("{:.2}B", tokens as f64 / 1_000_000_000.0)
    } else if tokens >= 1_000_000 {
        format!("{:.1}M", tokens as f64 / 1_000_000.0)
    } else if tokens >= 1_000 {
        format!("{:.1}K", tokens as f64 / 1_000.0)
    } else {
        tokens.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use statusboard_domain::{
        DailyModelShare, DailyPoint, FilterStats, TokenBuckets, TokenCompleteness,
    };
    use std::collections::BTreeMap;

    fn make_session(
        id: &str,
        last_active_at: DateTime<Utc>,
        tokens: TokenBuckets,
        ctx: Option<u64>,
        kind: Option<&str>,
        label: Option<&str>,
    ) -> SessionRecord {
        SessionRecord {
            additional_sources: Vec::new(),
            activity: Default::default(),
            usage: Default::default(),
            id: id.to_string(),
            agent_id: AgentId::ClaudeCode,
            project: "demo-repo".to_string(),
            project_path: "D:\\work\\demo-repo".to_string(),
            source_path: Some("C:\\Users\\dev\\.claude\\projects\\demo\\s1.jsonl".to_string()),
            model_id: "claude-sonnet-4-5".to_string(),
            started_at: (last_active_at - Duration::minutes(5)).to_rfc3339(),
            last_active_at: last_active_at.to_rfc3339(),
            tasks: 2,
            active_seconds: 120,
            subagent_files: 0,
            tokens,
            token_completeness: TokenCompleteness::Exact,
            latest_context_tokens: ctx,
            last_event_kind: kind.map(String::from),
            last_event_label: label.map(String::from),
            top_tools: Vec::new(),
            prompt_category: "debug".to_string(),
            timeline: Vec::new(),
        }
    }

    fn make_snapshot(
        now: DateTime<Utc>,
        sessions: Vec<SessionRecord>,
        daily_tok: TokenBuckets,
    ) -> TelemetrySnapshot {
        let day = now.format("%Y-%m-%d").to_string();
        let mut by_agent = BTreeMap::new();
        by_agent.insert(AgentId::ClaudeCode, daily_tok);
        TelemetrySnapshot {
            schema_version: 3,
            generated_at: now.to_rfc3339(),
            from_cache: false,
            scan_duration_ms: 12,
            agents: Vec::new(),
            sessions,
            daily_series: vec![DailyPoint {
                date: day.clone(),
                by_agent,
                tasks_by_agent: BTreeMap::new(),
                active_sec_by_agent: BTreeMap::new(),
                model_shares: vec![DailyModelShare {
                    model_id: "claude-sonnet-4-5".to_string(),
                    agent_id: AgentId::ClaudeCode,
                    tokens: daily_tok,
                }],
            }],
            hourly_tasks_by_agent: BTreeMap::new(),
            prompt_category_counts_by_agent: BTreeMap::new(),
            filter_stats: FilterStats::default(),
            min_date: day.clone(),
            max_date: day,
        }
    }

    #[test]
    fn pricing_uses_individual_request_context_even_after_repricing() {
        let now = Utc::now();
        let mut catalog = PricingCatalog::load_bundled();
        let mut s = make_session("mixed", now, TokenBuckets::default(), None, None, None);
        s.model_id = "grok-4.7".into();
        let day = now.date_naive().to_string();
        for input in std::iter::repeat_n(15_000, 20).chain([200_000, 200_001]) {
            let b = TokenBuckets {
                input,
                ..Default::default()
            };
            statusboard_domain::RequestGroup::record(&mut s.usage, day.clone(), &s.model_id, b);
            s.tokens.add_assign(&b);
        }
        let mut snap = make_snapshot(now, vec![s.clone()], s.tokens);
        let share = &mut snap.daily_series[0].model_shares[0];
        share.model_id = s.model_id.clone();
        for (limit, billed) in [(200_000, 900_002), (500_000, 700_001)] {
            let mut card = catalog.resolve(&s.model_id).unwrap().clone();
            card.long_context_threshold = Some(limit);
            catalog.upsert_user_override(card);
            let cost = PicoUsd(billed * 2_000_000);
            assert_eq!(catalog.price_session(&s).0, cost);
            assert_eq!(
                catalog.daily_prices(&snap.sessions).price(&day, share).0,
                cost
            );
            assert_eq!(resolve_context_limit(&s.model_id), None);
        }
    }

    #[test]
    fn desktop_progress_and_abort_do_not_emit_completion() {
        let catalog = PricingCatalog::load_bundled();
        let settings = AppSettings {
            task_complete_min_secs: 1,
            ..Default::default()
        };
        let mut tracker = WatchdogTracker::new();
        let t = Utc::now();
        for (step, kind) in ["running", "running", "aborted"].into_iter().enumerate() {
            let now = t + Duration::seconds(step as i64 * 5);
            let sessions = (0..10)
                .map(|n| {
                    let mut s = make_session(
                        &n.to_string(),
                        now,
                        TokenBuckets::default(),
                        None,
                        Some(kind),
                        None,
                    );
                    s.agent_id = AgentId::Codex;
                    s
                })
                .collect();
            let snap = make_snapshot(now, sessions, TokenBuckets::default());
            let (live, alerts) = tracker.evaluate(&snap, &catalog, &settings, now);
            assert!(alerts.is_empty());
            assert_eq!(live.waiting_count, 0);
            if kind == "running" {
                assert_eq!(live.active_sessions.len(), 10);
                assert_eq!(live.running_count, 10);
            } else {
                assert_eq!(live.running_count, 0);
            }
        }
    }

    #[test]
    fn baseline_does_not_spam_and_running_to_waiting_triggers_task_completed() {
        let catalog = PricingCatalog::load_bundled();
        let settings = AppSettings {
            locale: "en-US".into(),
            task_complete_min_secs: 30,
            ..Default::default()
        };
        let mut tracker = WatchdogTracker::new();

        let t0 = Utc::now();
        let b0 = TokenBuckets {
            input: 10_000,
            output: 2_000,
            cache_write: 0,
            cache_read: 40_000,
            reasoning: 0,
        };
        let snap0 = make_snapshot(
            t0,
            vec![make_session(
                "cc-1",
                t0,
                b0,
                Some(50_000),
                Some("tool"),
                Some("Bash"),
            )],
            b0,
        );
        let (live0, alerts0) = tracker.evaluate(&snap0, &catalog, &settings, t0);
        assert!(alerts0.is_empty(), "baseline scan must never fire alerts");
        assert_eq!(live0.running_count, 1);
        assert_eq!(live0.active_sessions[0].activity_label, "Bash");
        assert!(live0.active_sessions[0].can_resume);

        // 40 seconds later, session finishes turn with end_turn -> Waiting + TaskCompleted alert
        let t1 = t0 + Duration::seconds(40);
        let b1 = TokenBuckets {
            input: 20_000,
            output: 5_000,
            cache_write: 0,
            cache_read: 80_000,
            reasoning: 0,
        };
        let snap1 = make_snapshot(
            t1,
            vec![make_session(
                "cc-1",
                t1,
                b1,
                Some(100_000),
                Some("assistant_done"),
                Some("end_turn"),
            )],
            b1,
        );
        let (live1, alerts1) = tracker.evaluate(&snap1, &catalog, &settings, t1);
        assert_eq!(live1.running_count, 0);
        assert_eq!(live1.waiting_count, 1);
        assert_eq!(alerts1.len(), 1);
        assert_eq!(alerts1[0].kind, AlertKind::TaskCompleted);
        assert_eq!(alerts1[0].session_id.as_deref(), Some("cc-1"));
    }

    #[test]
    fn budget_burn_spike_context_and_mute_guards_behave_deterministically() {
        let catalog = PricingCatalog::load_bundled();
        let settings = AppSettings {
            daily_budget_usd: Some(1.0),
            burn_spike_usd_5m: 0.5,
            context_alert_pct: 85,
            ..Default::default()
        };
        let mut tracker = WatchdogTracker::new();

        let t0 = Utc::now();
        let b0 = TokenBuckets {
            input: 50_000,
            output: 5_000,
            cache_write: 0,
            cache_read: 0,
            reasoning: 0,
        };
        let snap0 = make_snapshot(
            t0,
            vec![make_session(
                "cc-2",
                t0,
                b0,
                Some(50_000),
                Some("tool"),
                Some("Edit"),
            )],
            b0,
        );
        let (_, a0) = tracker.evaluate(&snap0, &catalog, &settings, t0);
        assert!(a0.is_empty());

        // Big jump: +300K input ($0.90) + +30K output ($0.45) = +$1.35 in 1 min, ctx = 180K / 200K (90%)
        let t1 = t0 + Duration::seconds(60);
        let b1 = TokenBuckets {
            input: 350_000,
            output: 35_000,
            cache_write: 0,
            cache_read: 0,
            reasoning: 0,
        };
        let snap1 = make_snapshot(
            t1,
            vec![make_session(
                "cc-2",
                t1,
                b1,
                Some(180_000),
                Some("tool_result"),
                Some("tool result"),
            )],
            b1,
        );
        let (live1, a1) = tracker.evaluate(&snap1, &catalog, &settings, t1);
        assert!(live1.today_cost_usd > 1.0);
        assert!(a1.iter().any(|a| a.kind == AlertKind::BurnSpike));
        assert!(a1.iter().any(|a| a.kind == AlertKind::ContextHigh));
        assert!(a1.iter().any(|a| a.kind == AlertKind::BudgetExceeded));

        // Immediate repeat scan must NOT duplicate any of those 3 alerts
        let t2 = t1 + Duration::seconds(10);
        let (_, a2) = tracker.evaluate(&snap1, &catalog, &settings, t2);
        assert!(
            a2.is_empty(),
            "cooldowns & daily dedup must suppress repeats"
        );

        // Context drops below 50% (e.g. /compact), then rises back above 85% while muted -> suppressed from OS toast
        tracker.set_muted_until(Some(t2 + Duration::minutes(60)));
        let t3 = t2 + Duration::seconds(10);
        let snap_compact = make_snapshot(
            t3,
            vec![make_session(
                "cc-2",
                t3,
                b1,
                Some(40_000),
                Some("tool"),
                Some("Read"),
            )],
            b1,
        );
        let _ = tracker.evaluate(&snap_compact, &catalog, &settings, t3);

        let t4 = t3 + Duration::seconds(10);
        let snap_rehigh = make_snapshot(
            t4,
            vec![make_session(
                "cc-2",
                t4,
                b1,
                Some(185_000),
                Some("tool"),
                Some("Read"),
            )],
            b1,
        );
        let (live4, a4) = tracker.evaluate(&snap_rehigh, &catalog, &settings, t4);
        assert!(
            a4.is_empty(),
            "mute window must suppress outbound OS notifications"
        );
        assert!(live4.muted_until.is_some());
    }
}
