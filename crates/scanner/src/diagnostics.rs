use chrono::Utc;
use regex::Regex;
use serde::Serialize;
use statusboard_domain::{AgentId, AgentProfile, FilterStats, TelemetrySnapshot};
use statusboard_pricing::PricingCatalog;
use std::collections::BTreeSet;
use std::sync::OnceLock;

fn path_redactor_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Redact Windows drive paths (including spaces inside directory segments like `John Doe`),
        // UNC paths (\\host\share\...), Unix home paths (/Users/..., /home/...), ~/..., and env-prefixed paths
        Regex::new(
            r#"(?i)(?:[A-Z]:[\\/](?:[^"'<>|\r\n,;():\\/\s]+(?:\s+[^"'<>|\r\n,;():\\/\s]+){0,2}[\\/])*[^"'<>|\r\n\s,;()]*|\\\\[A-Za-z0-9._-]+\\[^"'<>|\r\n\s,;()]+|/(?:Users|home)/[^"'<>|\r\n\s,;()]+|~[\\/][^"'<>|\r\n\s,;()]+|%(?:APPDATA|LOCALAPPDATA|USERPROFILE)%[^"'<>|\r\n\s,;()]*)"#,
        )
        .expect("valid path redactor regex")
    })
}

/// Strip any accidental local filesystem paths (Windows drive paths including spaces,
/// UNC paths, Unix `/Users`/`/home` paths, or env-prefixed paths) from diagnostic notes.
fn redact_local_paths(note: &str) -> String {
    path_redactor_re()
        .replace_all(note, "<redacted-path>")
        .into_owned()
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
        if !s.tokens.is_zero() && catalog.resolve(&s.model_id).is_none() {
            unpriced.insert(s.model_id.clone());
        }
    }
    for day in &snapshot.daily_series {
        for share in &day.model_shares {
            if !share.tokens.is_zero() && catalog.resolve(&share.model_id).is_none() {
                unpriced.insert(share.model_id.clone());
            }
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
        let out = redact_local_paths(
            r#"Failed scanning "C:\Users\John Doe\.claude\projects", (\\FILESRV\team\logs) and /Users/alice/.codex"#,
        );
        assert!(!out.contains("John"), "leaked first name: {out}");
        assert!(!out.contains("Doe"), "leaked last name: {out}");
        assert!(!out.contains("FILESRV"), "leaked UNC server: {out}");
        assert!(!out.contains("alice"), "leaked unix user: {out}");
        assert!(out.contains("<redacted-path>"));
    }
}
