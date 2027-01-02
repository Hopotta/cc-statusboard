#![forbid(unsafe_code)]

pub mod diagnostics;
pub mod engine;
pub use statusboard_providers::cancel::CancellationToken;
pub use statusboard_providers::file_cache::ScanCache;
pub mod insights;
pub mod live;
mod reader;
pub use reader::{ReadJob, ReaderJobs};
pub mod reports;
pub mod scheduler;

pub use diagnostics::build_redacted_diagnostics;
pub use engine::{clear_scan_caches, scan_all_providers, ScanOptions};
pub use insights::{compute_deep_insights, DeepInsightsReport};
pub use live::{
    derive_session_live_state, resolve_context_limit, supports_cli_resume, WatchdogTracker,
};
pub use reports::{
    build_csv_report, build_live_status_feed, build_markdown_report, LiveStatusFeed,
};
pub use scheduler::{SchedulerHandle, SchedulerTrigger};
pub use statusboard_providers::transcript::{
    load_session_transcript, search_local_sessions, LocalSearchHit, LocalSearchResponse, Phase,
    SessionTranscriptResponse, ToolCall, TranscriptTurn,
};

pub use statusboard_providers::util::extract_utc_day;
