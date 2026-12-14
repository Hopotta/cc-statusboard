use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Maximum inferred active duration between consecutive real user prompts (2 hours).
pub const MAX_TASK_DURATION_SECONDS: u64 = 2 * 60 * 60;

/// Task-population sentinel threshold: warn if injected user entries exceed 55%.
pub const SENTINEL_INJECTED_SHARE: f64 = 0.55;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AgentId {
    #[serde(rename = "claude-code")]
    ClaudeCode,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "cursor")]
    Cursor,
    #[serde(rename = "gemini-cli")]
    GeminiCli,
    #[serde(rename = "opencode")]
    OpenCode,
    #[serde(rename = "deepseek-harness")]
    DeepSeekHarness,
    #[serde(rename = "antigravity")]
    Antigravity,
}

impl AgentId {
    pub const ALL: [AgentId; 7] = [
        AgentId::ClaudeCode,
        AgentId::DeepSeekHarness,
        AgentId::Antigravity,
        AgentId::Codex,
        AgentId::OpenCode,
        AgentId::Cursor,
        AgentId::GeminiCli,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AgentId::ClaudeCode => "claude-code",
            AgentId::Codex => "codex",
            AgentId::Cursor => "cursor",
            AgentId::GeminiCli => "gemini-cli",
            AgentId::OpenCode => "opencode",
            AgentId::DeepSeekHarness => "deepseek-harness",
            AgentId::Antigravity => "antigravity",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            AgentId::ClaudeCode => "Claude Code",
            AgentId::Codex => "Codex",
            AgentId::Cursor => "Cursor",
            AgentId::GeminiCli => "Gemini CLI",
            AgentId::OpenCode => "OpenCode",
            AgentId::DeepSeekHarness => "DeepSeek Harness",
            AgentId::Antigravity => "Antigravity",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            AgentId::ClaudeCode => "Claude",
            AgentId::Codex => "Codex",
            AgentId::Cursor => "Cursor",
            AgentId::GeminiCli => "Gemini CLI",
            AgentId::OpenCode => "OpenCode",
            AgentId::DeepSeekHarness => "DeepSeek",
            AgentId::Antigravity => "Antigravity",
        }
    }

    pub fn accent_color(self) -> &'static str {
        match self {
            AgentId::ClaudeCode => "#E07A47",
            AgentId::DeepSeekHarness => "#4F7CFF",
            AgentId::Antigravity => "#10B981",
            AgentId::Codex => "#6366F1",
            AgentId::OpenCode => "#0EA5E9",
            AgentId::Cursor => "#8B5CF6",
            AgentId::GeminiCli => "#F59E0B",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExactTokensSupport {
    Yes,
    Conditional,
    Fixture,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapabilityFlags {
    pub exact_tokens: ExactTokensSupport,
    pub cache_breakdown: bool,
    pub reasoning_tokens: bool,
    pub tool_calls: bool,
    pub tasks_and_time: bool,
    pub subagent_folding: bool,
    pub realtime_watch: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentConnectionState {
    Connected,
    Partial,
    NotDetected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentProfile {
    pub id: AgentId,
    pub name: String,
    pub short_name: String,
    pub color: String,
    pub state: AgentConnectionState,
    pub storage_format: String,
    pub detected_path: String,
    pub last_scan_ms: u64,
    pub parsed_records: u64,
    pub skipped_records: u64,
    pub capabilities: CapabilityFlags,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PricingStatus {
    Catalog,
    UserOverride,
    ExplicitZero,
    Unpriced,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelRateCard {
    pub model_id: String,
    pub vendor: String,
    pub input_per_m: f64,
    pub output_per_m: f64,
    pub cache_write_per_m: f64,
    pub cache_read_per_m: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_per_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_1h_per_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_context_threshold: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_context_input_multiplier: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_context_output_multiplier: Option<f64>,
    pub status: PricingStatus,
    pub effective_from: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discount_multiplier: Option<f64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TokenBuckets {
    pub input: u64,
    pub output: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub reasoning: u64,
}

impl TokenBuckets {
    pub fn total(&self) -> u64 {
        self.input
            .saturating_add(self.output)
            .saturating_add(self.cache_write)
            .saturating_add(self.cache_read)
            .saturating_add(self.reasoning)
    }

    pub fn is_zero(&self) -> bool {
        self.total() == 0
    }

    pub fn add_assign(&mut self, other: &TokenBuckets) {
        self.input = self.input.saturating_add(other.input);
        self.output = self.output.saturating_add(other.output);
        self.cache_write = self.cache_write.saturating_add(other.cache_write);
        self.cache_read = self.cache_read.saturating_add(other.cache_read);
        self.reasoning = self.reasoning.saturating_add(other.reasoning);
    }

    pub fn prompt_total(&self) -> u64 {
        self.input
            .saturating_add(self.cache_write)
            .saturating_add(self.cache_read)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenCompleteness {
    Exact,
    MetadataOnly,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolCount {
    pub name: String,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineEvent {
    pub t: String,
    pub kind: String, // "user" | "assistant" | "tool"
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterStats {
    pub user_entries: u64,
    pub tool_result: u64,
    pub is_meta: u64,
    pub injected: u64,
    pub tasks: u64,
}

impl FilterStats {
    pub fn add_assign(&mut self, other: &FilterStats) {
        self.user_entries = self.user_entries.saturating_add(other.user_entries);
        self.tool_result = self.tool_result.saturating_add(other.tool_result);
        self.is_meta = self.is_meta.saturating_add(other.is_meta);
        self.injected = self.injected.saturating_add(other.injected);
        self.tasks = self.tasks.saturating_add(other.tasks);
    }

    pub fn injected_share(&self) -> f64 {
        if self.user_entries == 0 {
            0.0
        } else {
            (self.is_meta + self.injected) as f64 / self.user_entries as f64
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionRecord {
    pub id: String,
    pub agent_id: AgentId,
    pub project: String,
    pub project_path: String,
    pub model_id: String,
    pub started_at: String,
    pub last_active_at: String,
    pub tasks: u64,
    pub active_seconds: u64,
    pub subagent_files: u64,
    pub tokens: TokenBuckets,
    pub token_completeness: TokenCompleteness,
    pub top_tools: Vec<ToolCount>,
    pub prompt_category: String,
    pub timeline: Vec<TimelineEvent>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyModelShare {
    pub model_id: String,
    pub agent_id: AgentId,
    pub tokens: TokenBuckets,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyPoint {
    pub date: String, // YYYY-MM-DD UTC
    pub by_agent: BTreeMap<AgentId, TokenBuckets>,
    pub tasks_by_agent: BTreeMap<AgentId, u64>,
    pub active_sec_by_agent: BTreeMap<AgentId, u64>,
    pub model_shares: Vec<DailyModelShare>,
}

/// Complete snapshot returned over Tauri IPC and cached in SQLite WAL for `<300ms` cold start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetrySnapshot {
    pub schema_version: u32,
    pub generated_at: String,
    pub from_cache: bool,
    pub scan_duration_ms: u64,
    pub agents: Vec<AgentProfile>,
    pub sessions: Vec<SessionRecord>,
    pub daily_series: Vec<DailyPoint>,
    pub hourly_tasks_by_agent: BTreeMap<AgentId, [u64; 24]>,
    pub prompt_category_counts_by_agent: BTreeMap<AgentId, BTreeMap<String, u64>>,
    pub filter_stats: FilterStats,
    pub min_date: String,
    pub max_date: String,
}

/// Compute bounded inferred active interaction time from sorted or unsorted UTC timestamps.
/// Matches `collector/jsonl_parser.py::compute_active_time` exactly: each gap is clamped to `[0, 2h]`.
pub fn compute_active_time_secs(timestamps: &[DateTime<Utc>]) -> u64 {
    if timestamps.len() < 2 {
        return 0;
    }
    let mut total = 0u64;
    for pair in timestamps.windows(2) {
        let delta = (pair[1] - pair[0]).num_seconds();
        if delta <= 0 {
            continue;
        }
        total = total.saturating_add((delta as u64).min(MAX_TASK_DURATION_SECONDS));
    }
    total
}

/// Extract a clean short project label from a filesystem path (`D:\Agent-RAG` -> `Agent-RAG`).
pub fn project_label_from_cwd(cwd: Option<&str>) -> String {
    let Some(raw) = cwd else {
        return "unknown".to_string();
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "unknown".to_string();
    }
    let normalized = trimmed.replace('\\', "/");
    let stripped = normalized.trim_end_matches('/');
    if stripped.is_empty() {
        return trimmed.to_string();
    }
    let last = stripped.rsplit('/').next().unwrap_or("");
    if last.is_empty() || (last.len() <= 2 && last.ends_with(':')) {
        let parts: Vec<&str> = stripped.split('/').filter(|p| !p.is_empty()).collect();
        if parts.len() >= 2 {
            return parts[parts.len() - 1].to_string();
        }
        return trimmed.to_string();
    }
    last.to_string()
}

/// Normalize a project directory path into a stable case-insensitive grouping key.
pub fn normalize_cwd_key(cwd: &str) -> String {
    let key = cwd
        .trim()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase();
    if key.is_empty() {
        "<unknown>".to_string()
    } else {
        key
    }
}
