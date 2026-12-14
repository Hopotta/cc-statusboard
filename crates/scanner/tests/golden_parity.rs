#![forbid(unsafe_code)]

use statusboard_domain::{
    classify_prompt, compute_active_time_secs, AgentConnectionState, AgentId, PricingStatus,
    TokenBuckets, MAX_TASK_DURATION_SECONDS,
};
use statusboard_pricing::{parse_model_identity, PricingCatalog};
use statusboard_providers::{
    claude_code::{scan_claude_root, ClaudeCodeProvider},
    codex::{scan_codex_roots, CodexProvider},
    AgentProvider,
};
use statusboard_scanner::{build_redacted_diagnostics, scan_all_providers, ScanOptions};
use std::fs::File;
use std::io::Write;
use tempfile::TempDir;

#[test]
fn claude_active_time_caps_at_2h_and_skips_synthetic_zero() {
    let dir = TempDir::new().unwrap();
    let proj = dir.path().join("proj-a");
    std::fs::create_dir_all(&proj).unwrap();
    let mut f = File::create(proj.join("s1.jsonl")).unwrap();
    // 3h gap between task 1 and task 2 -> must clamp to 7200s
    writeln!(f, r#"{{"type":"user","timestamp":"2026-10-01T08:00:00Z","cwd":"D:\\repo","message":{{"role":"user","content":"debug crash"}}}}"#).unwrap();
    writeln!(f, r#"{{"type":"assistant","timestamp":"2026-10-01T08:01:00Z","message":{{"id":"syn","model":"<synthetic>","usage":{{"input_tokens":0,"output_tokens":0,"cache_creation_input_tokens":0,"cache_read_input_tokens":0}}}}}}"#).unwrap();
    writeln!(f, r#"{{"type":"assistant","timestamp":"2026-10-01T08:02:00Z","message":{{"id":"m1","model":"claude-opus-4-6","usage":{{"input_tokens":1000,"output_tokens":500,"cache_creation_input_tokens":0,"cache_read_input_tokens":2000}}}}}}"#).unwrap();
    writeln!(f, r#"{{"type":"user","timestamp":"2026-10-01T11:00:00Z","message":{{"role":"user","content":"update README.md"}}}}"#).unwrap();

    let out = scan_claude_root(dir.path(), ClaudeCodeProvider.capabilities());
    assert_eq!(out.sessions.len(), 1);
    assert_eq!(out.sessions[0].active_seconds, MAX_TASK_DURATION_SECONDS);
    assert_eq!(out.sessions[0].model_id, "claude-opus-4-6");
    assert_eq!(out.sessions[0].tokens.total(), 3500);
    assert_eq!(out.prompt_categories.get("debug"), Some(&1));
    assert_eq!(out.prompt_categories.get("report"), Some(&1));
}

#[test]
fn codex_legacy_reset_uses_last_token_usage_and_drops_stubs() {
    let dir = TempDir::new().unwrap();
    // Stub file with user prompt but zero usage -> dropped
    let mut stub = File::create(dir.path().join("stub.jsonl")).unwrap();
    writeln!(stub, r#"{{"timestamp":"2026-10-02T10:00:00Z","type":"response_item","payload":{{"type":"message","role":"user","content":[{{"type":"input_text","text":"hello"}}]}}}}"#).unwrap();

    // Legacy cumulative counter with reset
    let mut leg = File::create(dir.path().join("legacy.jsonl")).unwrap();
    writeln!(leg, r#"{{"timestamp":"2026-10-02T10:00:00Z","type":"session_meta","payload":{{"id":"legacy-1","cwd":"D:\\proj","model":"gpt-5-codex"}}}}"#).unwrap();
    writeln!(leg, r#"{{"timestamp":"2026-10-02T10:01:00Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":100}}}}}}}}"#).unwrap();
    writeln!(leg, r#"{{"timestamp":"2026-10-02T10:02:00Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":1500,"cached_input_tokens":500,"output_tokens":250}}}}}}}}"#).unwrap();
    // Reset counter -> must use last_token_usage (300/100/50)
    writeln!(leg, r#"{{"timestamp":"2026-10-02T10:03:00Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":300,"cached_input_tokens":100,"output_tokens":50}},"last_token_usage":{{"input_tokens":300,"cached_input_tokens":100,"output_tokens":50}}}}}}}}"#).unwrap();

    let out = scan_codex_roots(&[dir.path().to_path_buf()], CodexProvider.capabilities());
    assert_eq!(out.sessions.len(), 1);
    let s = &out.sessions[0];
    // Total raw input = 1000 + 500 + 300 = 1800; cached = 200 + 300 + 100 = 600 -> plain input = 1200
    assert_eq!(s.tokens.input, 1200);
    assert_eq!(s.tokens.cache_read, 600);
    assert_eq!(s.tokens.output, 300);
}

#[test]
fn pricing_handles_thinking_effort_and_unpriced_gracefully() {
    let catalog = PricingCatalog::load_bundled();
    let id = parse_model_identity("gemini-4-neon-xhigh");
    assert_eq!(id.base_model, "gemini-4-neon");
    assert_eq!(id.thinking_effort.as_deref(), Some("xhigh"));

    let b = TokenBuckets {
        input: 1_000_000,
        output: 1_000_000,
        cache_write: 0,
        cache_read: 0,
        reasoning: 0,
    };
    let (cost, status) = catalog.price("gemini-4-neon-xhigh", &b);
    assert_eq!(status, PricingStatus::Catalog);
    assert!((cost.to_usd() - 18.0).abs() < 1e-9);

    let (u_cost, u_status) = catalog.price("unregistered-beta-model", &b);
    assert_eq!(u_status, PricingStatus::Unpriced);
    assert_eq!(u_cost.0, 0);

    let (z_cost, z_status) = catalog.price("dots3-note-prev", &b);
    assert_eq!(z_status, PricingStatus::ExplicitZero);
    assert_eq!(z_cost.0, 0);
}

#[test]
fn prompt_classifier_and_active_time_edge_cases() {
    assert_eq!(classify_prompt("帮我排查崩溃报错"), "debug");
    assert_eq!(classify_prompt("refactor this crate"), "refactor");
    assert_eq!(compute_active_time_secs(&[]), 0);
}

#[test]
fn live_local_scan_diagnostics_smoke() {
    let catalog = PricingCatalog::load_bundled();
    let snap = scan_all_providers(&ScanOptions::default(), None).expect("scan succeeds");
    let diag = build_redacted_diagnostics("0.8.0-beta.1", &snap, &catalog);
    assert_eq!(diag.agents.len(), 7);
    let connected = snap
        .agents
        .iter()
        .filter(|a| a.state != AgentConnectionState::NotDetected)
        .count();
    println!(
        "[LIVE SCAN] duration={}ms connected_agents={} sessions={} daily_days={} unpriced={:?}",
        snap.scan_duration_ms,
        connected,
        snap.sessions.len(),
        snap.daily_series.len(),
        diag.unpriced_models
    );
    for a in &snap.agents {
        let sess_count = snap.sessions.iter().filter(|s| s.agent_id == a.id).count();
        let tokens: u64 = snap
            .sessions
            .iter()
            .filter(|s| s.agent_id == a.id)
            .map(|s| s.tokens.total())
            .sum();
        println!(
            "  - {:16} state={:?} scan={}ms sessions={} tokens={} parsed={} skipped={}",
            a.id.as_str(),
            a.state,
            a.last_scan_ms,
            sess_count,
            tokens,
            a.parsed_records,
            a.skipped_records
        );
    }
    assert!(snap.agents.iter().any(|a| a.id == AgentId::ClaudeCode));
}

#[test]
fn warm_file_parse_cache_matches_cold_scan_and_invalidates_on_append() {
    use statusboard_providers::claude_code::{scan_claude_root, ClaudeCodeProvider};
    use statusboard_providers::AgentProvider;
    use std::fs::{File, OpenOptions};
    use std::io::Write;
    use tempfile::TempDir;

    let dir = TempDir::new().unwrap();
    let slug = dir.path().join("proj-cache");
    std::fs::create_dir_all(&slug).unwrap();
    let file_path = slug.join("sess-cache.jsonl");

    {
        let mut f = File::create(&file_path).unwrap();
        writeln!(f, r#"{{"type":"user","timestamp":"2026-11-01T10:00:00Z","cwd":"D:\\cache","message":{{"role":"user","content":"init"}}}}"#).unwrap();
        writeln!(f, r#"{{"type":"assistant","timestamp":"2026-11-01T10:00:10Z","message":{{"id":"m1","model":"claude-sonnet-4-5","usage":{{"input_tokens":100,"output_tokens":50}}}}}}"#).unwrap();
    }

    statusboard_scanner::clear_scan_caches();
    let cold = scan_claude_root(dir.path(), ClaudeCodeProvider.capabilities());
    let warm = scan_claude_root(dir.path(), ClaudeCodeProvider.capabilities());
    assert_eq!(cold.sessions.len(), 1);
    assert_eq!(cold.sessions[0].tokens, warm.sessions[0].tokens);
    assert_eq!(cold.daily_tokens, warm.daily_tokens);

    // Append a new assistant message -> file length changes -> cache must invalidate immediately
    {
        let mut f = OpenOptions::new().append(true).open(&file_path).unwrap();
        writeln!(f, r#"{{"type":"assistant","timestamp":"2026-11-01T10:01:00Z","message":{{"id":"m2","model":"claude-sonnet-4-5","usage":{{"input_tokens":200,"output_tokens":75}}}}}}"#).unwrap();
    }
    let after_append = scan_claude_root(dir.path(), ClaudeCodeProvider.capabilities());
    assert_eq!(after_append.sessions[0].tokens.input, 300);
    assert_eq!(after_append.sessions[0].tokens.output, 125);
}
