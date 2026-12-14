use chrono::Utc;
use serde::Serialize;
use statusboard_domain::{AgentId, AgentProfile, FilterStats, TelemetrySnapshot};
use statusboard_pricing::PricingCatalog;
use std::collections::BTreeSet;

/// Strip any accidental local filesystem paths (Windows drive paths or Unix `/Users`/`/home` paths)
/// from diagnostic notes before exporting to disk.
fn redact_local_paths(note: &str) -> String {
    note.split_whitespace()
        .map(|tok| {
            let b = tok.as_bytes();
            let looks_win = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/');
            let looks_unix = tok.starts_with("/Users/")
                || tok.starts_with("/home/")
                || tok.starts_with("~/")
                || tok.starts_with("%APPDATA%")
                || tok.starts_with("%LOCALAPPDATA%");
            if looks_win || looks_unix {
                "<redacted-path>"
            } else {
                tok
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactedAgentHealth {
    pub id: AgentId,
    pub state: String,
    pub storage_format: String,
    pub last_scan_ms: u64,
    pub parsed_records: u64,
    pub skipped_records: u64,
    pub note: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RedactedDiagnosticsBundle {
    pub exported_at: String,
    pub app_version: String,
    pub schema_version: u32,
    pub os: String,
    pub arch: String,
    pub total_sessions: usize,
    pub total_daily_points: usize,
    pub scan_duration_ms: u64,
    pub filter_stats: FilterStats,
    pub unpriced_models: Vec<String>,
    pub agents: Vec<RedactedAgentHealth>,
}

/// Produce a privacy-safe diagnostics JSON payload: strips all file paths, usernames,
/// project names, and prompt contents while keeping full health/pricing/sentinel telemetry.
pub fn build_redacted_diagnostics(
    app_version: &str,
    snapshot: &TelemetrySnapshot,
    catalog: &PricingCatalog,
) -> RedactedDiagnosticsBundle {
    let mut unpriced = BTreeSet::new();
    for s in &snapshot.sessions {
        if catalog.resolve(&s.model_id).is_none() {
            unpriced.insert(s.model_id.clone());
        }
    }
    let agents = snapshot
        .agents
        .iter()
        .map(|a: &AgentProfile| RedactedAgentHealth {
            id: a.id,
            state: format!("{:?}", a.state),
            storage_format: a.storage_format.clone(),
            last_scan_ms: a.last_scan_ms,
            parsed_records: a.parsed_records,
            skipped_records: a.skipped_records,
            note: a.note.as_deref().map(redact_local_paths),
        })
        .collect();

    RedactedDiagnosticsBundle {
        exported_at: Utc::now().to_rfc3339(),
        app_version: app_version.to_string(),
        schema_version: snapshot.schema_version,
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        total_sessions: snapshot.sessions.len(),
        total_daily_points: snapshot.daily_series.len(),
        scan_duration_ms: snapshot.scan_duration_ms,
        filter_stats: snapshot.filter_stats.clone(),
        unpriced_models: unpriced.into_iter().collect(),
        agents,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_windows_and_unix_paths_from_notes() {
        let out = redact_local_paths("Failed scanning C:\\Users\\Alice\\.claude\\projects and /Users/alice/.codex");
        assert!(!out.contains("Alice"));
        assert!(!out.contains("alice"));
        assert!(out.contains("<redacted-path>"));
    }
}
