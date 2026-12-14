#![forbid(unsafe_code)]

pub mod antigravity;
pub mod claude_code;
pub mod codex;
pub mod cursor;
pub mod deepseek_harness;
pub mod gemini_cli;
pub mod legacy_archive;
pub mod opencode;
pub mod sqlite_snapshot;
pub mod util;

use statusboard_domain::{
    AgentConnectionState, AgentId, AgentProfile, CapabilityFlags, DailyModelShare, FilterStats,
    SessionRecord, TokenBuckets,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Normalized per-provider scan result ready to merge into `TelemetrySnapshot`.
#[derive(Debug, Clone)]
pub struct ProviderScanOutput {
    pub profile: AgentProfile,
    pub sessions: Vec<SessionRecord>,
    /// UTC date ("YYYY-MM-DD") -> model_id -> TokenBuckets
    pub daily_tokens: BTreeMap<String, BTreeMap<String, TokenBuckets>>,
    /// UTC date ("YYYY-MM-DD") -> real user task count
    pub daily_tasks: BTreeMap<String, u64>,
    /// UTC date ("YYYY-MM-DD") -> bounded active interaction seconds
    pub daily_active_secs: BTreeMap<String, u64>,
    /// Local hour-of-day (0..23) -> task count
    pub hourly_tasks: [u64; 24],
    /// Prompt category slug -> count (raw prompt text never retained)
    pub prompt_categories: BTreeMap<String, u64>,
    /// Sentinel counts (meaningful for JSONL agents with injected user entries)
    pub filter_stats: FilterStats,
}

impl ProviderScanOutput {
    pub fn empty(
        id: AgentId,
        storage_format: &str,
        detected_path: String,
        capabilities: CapabilityFlags,
        note: Option<String>,
    ) -> Self {
        Self {
            profile: AgentProfile {
                id,
                name: id.display_name().to_string(),
                short_name: id.short_name().to_string(),
                color: id.accent_color().to_string(),
                state: AgentConnectionState::NotDetected,
                storage_format: storage_format.to_string(),
                detected_path,
                last_scan_ms: 0,
                parsed_records: 0,
                skipped_records: 0,
                capabilities,
                note,
            },
            sessions: Vec::new(),
            daily_tokens: BTreeMap::new(),
            daily_tasks: BTreeMap::new(),
            daily_active_secs: BTreeMap::new(),
            hourly_tasks: [0; 24],
            prompt_categories: BTreeMap::new(),
            filter_stats: FilterStats::default(),
        }
    }

    pub fn daily_model_shares_for(&self, date: &str) -> Vec<DailyModelShare> {
        self.daily_tokens
            .get(date)
            .map(|models| {
                models
                    .iter()
                    .filter(|(_, b)| !b.is_zero())
                    .map(|(model_id, buckets)| DailyModelShare {
                        model_id: model_id.clone(),
                        agent_id: self.profile.id,
                        tokens: *buckets,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }
}

pub trait AgentProvider: Send + Sync {
    fn id(&self) -> AgentId;
    fn capabilities(&self) -> CapabilityFlags;
    fn default_paths(&self) -> Vec<PathBuf>;
    fn watch_paths(&self, custom_path: Option<&str>) -> Vec<PathBuf> {
        if let Some(p) = custom_path.filter(|s| !s.trim().is_empty()) {
            vec![PathBuf::from(p.trim())]
        } else {
            self.default_paths()
        }
    }
    fn scan(&self, custom_path: Option<&str>) -> ProviderScanOutput;
}

pub fn all_providers() -> Vec<Box<dyn AgentProvider>> {
    vec![
        Box::new(claude_code::ClaudeCodeProvider),
        Box::new(deepseek_harness::DeepSeekHarnessProvider),
        Box::new(antigravity::AntigravityProvider),
        Box::new(codex::CodexProvider),
        Box::new(opencode::OpenCodeProvider),
        Box::new(cursor::CursorProvider),
        Box::new(gemini_cli::GeminiCliProvider),
    ]
}
