mod antigravity;
mod claude;
mod codex;
mod deepseek;
mod gemini;
mod sqlite;

use antigravity::parse_antigravity_turns;
use claude::parse_claude_turns;
use codex::parse_codex_turns;
#[cfg(test)]
use codex::parse_codex_turns_from_reader;
use deepseek::parse_dsh_turns;
use gemini::parse_gemini_turns;
use sqlite::{read_cursor_turns_from_snapshot, read_opencode_turns_from_snapshot};
mod tools;
use crate::sqlite_snapshot::SqliteSnapshot;
use crate::util::{
    for_each_jsonl_line, has_injected_prefix, parse_epoch_utc, MultiFrameZstdReader,
};
use serde::Serialize;
use serde_json::Value;
use statusboard_domain::{AgentId, SessionRecord};
use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::Instant;
pub use tools::{Phase, ToolCall};

const MAX_SNIPPET_CHARS: usize = 180;
const DEFAULT_SEARCH_MAX_HITS: usize = 50;
const MAX_SEARCH_HITS: usize = 100;

#[derive(Debug, Clone)]
pub struct TranscriptTurn {
    pub index: usize,
    pub timestamp: Option<String>,
    pub role: String, // "user" | "assistant" | "tool"
    pub text: String,
    pub model: Option<String>,
    pub tools: Vec<ToolCall>,
    pub phase: Phase,
    pub matched: bool,
}

#[derive(Debug, Clone)]
pub struct SessionTranscriptResponse {
    pub agent_id: AgentId,
    pub session_id: String,
    pub source_path: Option<String>,
    pub total_turns: usize,
    pub matches: Vec<usize>,
    pub turns: Vec<TranscriptTurn>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSearchHit {
    pub agent_id: AgentId,
    pub session_id: String,
    pub project: String,
    pub project_path: String,
    pub source_path: Option<String>,
    pub model_id: String,
    pub role: String,
    pub timestamp: Option<String>,
    pub turn_index: usize,
    pub snippet: String,
    pub match_count: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalSearchResponse {
    pub query: String,
    pub elapsed_ms: u64,
    pub scanned_sessions: usize,
    pub total_hits: usize,
    pub hits: Vec<LocalSearchHit>,
}

#[derive(Debug, Clone)]
struct RawTurn {
    model: Option<String>,
    timestamp: Option<String>,
    role: String,
    text: String,
    tools: Vec<ToolCall>,
    phase: Phase,
}

fn normalize_terms(query: &str) -> Vec<String> {
    query
        .split_whitespace()
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn collapse_whitespace(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(512));
    let mut prev_space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim_end().to_string()
}

/// Build a UTF-8-safe centered excerpt around the first matching query term.
fn build_centered_snippet(text: &str, terms: &[String], max_chars: usize) -> String {
    let clean = collapse_whitespace(text);
    let chars: Vec<char> = clean.chars().collect();
    if chars.len() <= max_chars {
        return clean;
    }

    let lower_chars: Vec<char> = clean.to_lowercase().chars().collect();
    let mut match_char_idx = 0usize;
    if let Some(first_term) = terms.first() {
        let needle: Vec<char> = first_term.chars().collect();
        if !needle.is_empty() && lower_chars.len() >= needle.len() {
            'outer: for i in 0..=(lower_chars.len() - needle.len()) {
                for j in 0..needle.len() {
                    if lower_chars[i + j] != needle[j] {
                        continue 'outer;
                    }
                }
                match_char_idx = i;
                break;
            }
        }
    }

    let half = max_chars / 2;
    let start = match_char_idx.saturating_sub(half);
    let end = (start + max_chars).min(chars.len());
    let start = end.saturating_sub(max_chars);

    let mut out = String::new();
    if start > 0 {
        out.push('…');
    }
    for ch in &chars[start..end] {
        out.push(*ch);
    }
    if end < chars.len() {
        out.push('…');
    }
    out
}

fn turn_matches_terms(text: &str, tools: &[ToolCall], terms: &[String]) -> bool {
    if terms.is_empty() {
        return false;
    }
    let lower = text.to_lowercase();
    let mut missing = terms
        .iter()
        .filter(|term| !lower.contains(term.as_str()))
        .collect::<Vec<_>>();
    for call in tools {
        if missing.is_empty() {
            break;
        }
        let name = call.name.to_lowercase();
        let args = call.input.to_lowercase();
        missing.retain(|term| !name.contains(term.as_str()) && !args.contains(term.as_str()));
    }
    missing.is_empty()
}

impl SessionTranscriptResponse {
    /// Search the same read-only snapshot even when the source has grown or moved.
    pub fn matching_indices(&self, query: &str) -> Vec<usize> {
        let terms = normalize_terms(query);
        self.turns
            .iter()
            .take_while(|_| !crate::cancel::cancelled())
            .filter(|turn| turn_matches_terms(&turn.text, &turn.tools, &terms))
            .map(|turn| turn.index)
            .collect()
    }

    pub fn find(&mut self, query: &str) {
        self.matches = self.matching_indices(query);
        for turn in &mut self.turns {
            turn.matched = self.matches.binary_search(&turn.index).is_ok();
        }
    }
}

fn model_id(v: &Value) -> Option<String> {
    ["model", "modelID", "model_id", "modelName"]
        .iter()
        .find_map(|key| {
            v.get(key)
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .map(String::from)
}

fn index_calls(
    calls: &mut HashMap<String, (usize, usize)>,
    tools: &[ToolCall],
    row: usize,
    offset: usize,
) {
    for (j, tool) in tools.iter().enumerate() {
        if let Some(id) = &tool.id {
            calls.insert(id.clone(), (row, offset + j));
        }
    }
}

/// Stream raw or compressed records before allocating a parsed conversation.
fn file_might_contain_terms(path: &Path, terms: &[String]) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    if terms.iter().any(|t| t.contains(['"', char::from(92), '/'])) {
        return true;
    }
    let source: Box<dyn std::io::Read> = if path
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("zst") || s.eq_ignore_ascii_case("zstd"))
    {
        Box::new(MultiFrameZstdReader::new(file))
    } else {
        Box::new(file)
    };
    let mut reader = BufReader::with_capacity(64 * 1024, source);
    let mut found = vec![false; terms.len()];
    let mut remaining = terms.len();
    let mut line = String::new();
    while !crate::cancel::cancelled() {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if line.contains(r"\u") {
                    return true;
                }
                let lower = line.to_lowercase();
                for (i, term) in terms.iter().enumerate() {
                    if !found[i] && lower.contains(term) {
                        found[i] = true;
                        remaining -= 1;
                        if remaining == 0 {
                            return true;
                        }
                    }
                }
            }
            Err(_) => break,
        }
    }
    false
}

fn load_turns_for_file_session(agent_id: AgentId, path: &Path) -> Vec<RawTurn> {
    match agent_id {
        AgentId::ClaudeCode => parse_claude_turns(path),
        AgentId::Codex => parse_codex_turns(path),
        AgentId::Antigravity => parse_antigravity_turns(path),
        AgentId::DeepSeekHarness => parse_dsh_turns(path),
        AgentId::GeminiCli => parse_gemini_turns(path),
        AgentId::OpenCode | AgentId::Cursor => Vec::new(),
    }
}

/// Owned by the interactive reader thread, never shared with telemetry scans.
/// Keep at most the two most recently used sources (Cursor and OpenCode).
#[derive(Default)]
pub struct TranscriptStore {
    snapshots: Vec<(PathBuf, crate::file_cache::DbStamp, SqliteSnapshot)>,
}

impl TranscriptStore {
    fn open(&mut self, path: &Path) -> Option<&SqliteSnapshot> {
        use crate::file_cache::DbStamp;
        let stamp = DbStamp::of(path)?;
        if let Some(i) = self.snapshots.iter().position(|(p, _, _)| p == path) {
            let entry = self.snapshots.remove(i);
            if entry.1 == stamp {
                self.snapshots.push(entry);
                return self.snapshots.last().map(|v| &v.2);
            }
        }
        if self.snapshots.len() >= 2 {
            self.snapshots.remove(0);
        }
        let snap = SqliteSnapshot::open(path).ok()?;
        self.snapshots.push((path.to_owned(), stamp, snap));
        self.snapshots.last().map(|v| &v.2)
    }
}

/// On-demand strictly read-only transcript reader for a verified `SessionRecord`.
/// Zero prompt or response content is ever persisted to disk or cache.
pub fn load_session_transcript(
    session: &SessionRecord,
    query: Option<&str>,
) -> SessionTranscriptResponse {
    TranscriptStore::default().load(session, query)
}

impl TranscriptStore {
    pub fn load(
        &mut self,
        session: &SessionRecord,
        query: Option<&str>,
    ) -> SessionTranscriptResponse {
        let Some(raw_path) = session.source_path.as_deref() else {
            return SessionTranscriptResponse {
                agent_id: session.agent_id,
                session_id: session.id.clone(),
                source_path: None,
                total_turns: 0,
                matches: Vec::new(),
                turns: Vec::new(),
                note: Some("No local log source path recorded for this session.".to_string()),
            };
        };

        let path = PathBuf::from(raw_path);
        if !path.exists()
            && !session
                .additional_sources
                .iter()
                .any(|p| Path::new(p).exists())
        {
            return SessionTranscriptResponse {
                agent_id: session.agent_id,
                session_id: session.id.clone(),
                source_path: session.source_path.clone(),
                total_turns: 0,
                matches: Vec::new(),
                turns: Vec::new(),
                note: Some("Source log file no longer exists on disk.".to_string()),
            };
        }

        let raw_turns = match session.agent_id {
            AgentId::OpenCode => self
                .open(&path)
                .map(|snap| read_opencode_turns_from_snapshot(snap, &session.id))
                .unwrap_or_default(),
            AgentId::Cursor => self
                .open(&path)
                .map(|snap| read_cursor_turns_from_snapshot(snap, &session.id))
                .unwrap_or_default(),
            _ => session_turns(session),
        };

        let total_turns = raw_turns.len();
        let turns = raw_turns
            .into_iter()
            .enumerate()
            .map(|(idx, t)| TranscriptTurn {
                index: idx + 1,
                timestamp: t.timestamp,
                role: t.role,
                text: t.text,
                model: t.model,
                tools: t.tools,
                phase: t.phase,
                matched: false,
            })
            .collect();

        let mut response = SessionTranscriptResponse {
            agent_id: session.agent_id,
            session_id: session.id.clone(),
            source_path: session.source_path.clone(),
            total_turns,
            matches: vec![],
            turns,
            note: None,
        };
        if let Some(query) = query {
            response.find(query);
        }
        response
    }
}

fn source_files(session: &SessionRecord) -> impl Iterator<Item = &Path> {
    session
        .additional_sources
        .iter()
        .chain(&session.source_path)
        .map(Path::new)
}

fn session_turns(session: &SessionRecord) -> Vec<RawTurn> {
    if session.additional_sources.is_empty() {
        return source_files(session)
            .take_while(|_| !crate::cancel::cancelled())
            .flat_map(|path| load_turns_for_file_session(session.agent_id, path))
            .collect();
    }
    let mut dated: Vec<(Option<chrono::DateTime<chrono::Utc>>, RawTurn)> = Vec::new();
    for path in source_files(session) {
        if crate::cancel::cancelled() {
            break;
        }
        let file_turns = load_turns_for_file_session(session.agent_id, path);
        let first_ts = file_turns
            .iter()
            .find_map(|t| t.timestamp.as_deref().and_then(crate::util::parse_iso_utc));
        let mut carry = first_ts;
        for turn in file_turns {
            let parsed = turn
                .timestamp
                .as_deref()
                .and_then(crate::util::parse_iso_utc);
            if parsed.is_some() {
                carry = parsed;
            }
            dated.push((parsed.or(carry), turn));
        }
    }
    dated.sort_by_key(|(ts, _)| (ts.is_none(), *ts));
    dated.into_iter().map(|(_, turn)| turn).collect()
}

fn search_one_file_session(session: &SessionRecord, terms: &[String]) -> Option<LocalSearchHit> {
    if !source_files(session).any(|path| file_might_contain_terms(path, terms)) {
        return None;
    }
    match_turns_into_hit(session, &session_turns(session), terms)
}

fn match_turns_into_hit(
    session: &SessionRecord,
    turns: &[RawTurn],
    terms: &[String],
) -> Option<LocalSearchHit> {
    let mut match_count = 0usize;
    let mut best: Option<(usize, &RawTurn)> = None;
    for (idx, turn) in turns.iter().enumerate() {
        if turn_matches_terms(&turn.text, &turn.tools, terms) {
            match_count += 1;
            // Prefer the most recent matching turn (or first user match if later turns are pure tools)
            best = Some((idx, turn));
        }
    }
    let (turn_idx, turn) = best?;
    let snippet_source = if turn.text.trim().is_empty() && !turn.tools.is_empty() {
        turn.tools
            .iter()
            .map(|t| format!("{} {}", t.name, t.input))
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        turn.text.clone()
    };
    let snippet = build_centered_snippet(&snippet_source, terms, MAX_SNIPPET_CHARS);
    Some(LocalSearchHit {
        agent_id: session.agent_id,
        session_id: session.id.clone(),
        project: session.project.clone(),
        project_path: session.project_path.clone(),
        source_path: session.source_path.clone(),
        model_id: session.model_id.clone(),
        role: turn.role.clone(),
        timestamp: turn
            .timestamp
            .clone()
            .or_else(|| Some(session.last_active_at.clone())),
        turn_index: turn_idx + 1,
        snippet,
        match_count,
    })
}

/// Zero-persistence parallel full-text search across local logs of all 7 Coding Agents.
/// Streams original local files/SQLite snapshots on demand without storing raw prompt text.
pub fn search_local_sessions(
    sessions: &[SessionRecord],
    query: &str,
    agent_filter: Option<AgentId>,
    max_hits: Option<usize>,
) -> LocalSearchResponse {
    TranscriptStore::default().search(sessions, query, agent_filter, max_hits)
}

impl TranscriptStore {
    pub fn search(
        &mut self,
        sessions: &[SessionRecord],
        query: &str,
        agent_filter: Option<AgentId>,
        max_hits: Option<usize>,
    ) -> LocalSearchResponse {
        let started = Instant::now();
        let trimmed_query = query.trim().to_string();
        let terms = normalize_terms(&trimmed_query);
        if terms.is_empty() {
            return LocalSearchResponse {
                query: trimmed_query,
                elapsed_ms: 0,
                scanned_sessions: 0,
                total_hits: 0,
                hits: Vec::new(),
            };
        }

        let hit_cap = max_hits
            .unwrap_or(DEFAULT_SEARCH_MAX_HITS)
            .clamp(1, MAX_SEARCH_HITS);

        let candidates: Vec<&SessionRecord> = sessions
            .iter()
            .filter(|s| agent_filter.is_none_or(|af| s.agent_id == af))
            .filter(|s| s.source_path.is_some())
            .collect();
        let scanned_sessions = candidates.len();

        let mut file_sessions: Vec<(usize, &SessionRecord)> = Vec::new();
        let mut sqlite_groups: BTreeMap<(AgentId, PathBuf), Vec<(usize, &SessionRecord)>> =
            BTreeMap::new();

        for (rank, s) in candidates.into_iter().enumerate() {
            match s.agent_id {
                AgentId::OpenCode | AgentId::Cursor => {
                    if let Some(p) = s.source_path.as_deref() {
                        sqlite_groups
                            .entry((s.agent_id, PathBuf::from(p)))
                            .or_default()
                            .push((rank, s));
                    }
                }
                _ => file_sessions.push((rank, s)),
            }
        }

        let mut ranked_hits: Vec<_> =
            crate::util::parallel_map(&file_sessions, |&(rank, session)| {
                search_one_file_session(session, &terms).map(|hit| (rank, hit))
            })
            .into_iter()
            .flatten()
            .collect();

        // Single-snapshot scan per SQLite database (OpenCode / Cursor)
        for ((agent_id, db_path), group) in sqlite_groups {
            if crate::cancel::cancelled() {
                break;
            }
            let Some(snap) = self.open(&db_path) else {
                continue;
            };
            for (rank, sess) in group {
                if crate::cancel::cancelled() {
                    break;
                }
                let turns = match agent_id {
                    AgentId::OpenCode => read_opencode_turns_from_snapshot(snap, &sess.id),
                    AgentId::Cursor => read_cursor_turns_from_snapshot(snap, &sess.id),
                    _ => Vec::new(),
                };
                if let Some(hit) = match_turns_into_hit(sess, &turns, &terms) {
                    ranked_hits.push((rank, hit));
                }
            }
        }

        // Preserve newest-first session ordering
        ranked_hits.sort_by_key(|(rank, _)| *rank);
        let total_hits = ranked_hits.len();
        let hits: Vec<LocalSearchHit> = ranked_hits
            .into_iter()
            .take(hit_cap)
            .map(|(_, h)| h)
            .collect();

        LocalSearchResponse {
            query: trimmed_query,
            elapsed_ms: started.elapsed().as_millis() as u64,
            scanned_sessions,
            total_hits,
            hits,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use statusboard_domain::{TokenBuckets, TokenCompleteness};
    use std::io::Write;
    use tempfile::TempDir;

    fn dummy_session(id: &str, agent_id: AgentId, source_path: Option<String>) -> SessionRecord {
        SessionRecord {
            additional_sources: Vec::new(),
            activity: Default::default(),
            usage: Default::default(),
            id: id.to_string(),
            agent_id,
            project: "demo-repo".to_string(),
            project_path: "D:\\demo-repo".to_string(),
            source_path,
            model_id: "claude-sonnet-4-5".to_string(),
            started_at: "2026-12-25T10:00:00Z".to_string(),
            last_active_at: "2026-12-25T10:15:00Z".to_string(),
            tasks: 2,
            active_seconds: 300,
            subagent_files: 0,
            tokens: TokenBuckets::default(),
            token_completeness: TokenCompleteness::Exact,
            latest_context_tokens: Some(50_000),
            last_event_kind: Some("assistant_done".to_string()),
            last_event_label: Some("end_turn".to_string()),
            top_tools: Vec::new(),
            prompt_category: "debug".to_string(),
            timeline: Vec::new(),
        }
    }

    #[test]
    fn compressed_history_beyond_400_sessions_is_searchable() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.zst");
        let line = r#"{"kind":"user","data":{"text":"needle"}}"#;
        fs::write(
            &path,
            crate::util::encode_raw_zstd_frame_for_test(line.as_bytes()),
        )
        .unwrap();
        let mut sessions = vec![
            dummy_session(
                "missing",
                AgentId::Codex,
                Some(dir.path().join("missing").display().to_string())
            );
            400
        ];
        sessions.push(dummy_session(
            "old",
            AgentId::DeepSeekHarness,
            Some(path.display().to_string()),
        ));
        let result = search_local_sessions(&sessions, "needle", None, None);
        assert_eq!(result.scanned_sessions, 401);
        assert_eq!(result.hits[0].session_id, "old");
    }

    #[test]
    fn reader_reuses_only_unchanged_wal_snapshots() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t(i);")
            .unwrap();
        let mut store = TranscriptStore::default();
        let first = store.open(&path).unwrap().temp_dir_path().to_owned();
        assert_eq!(store.open(&path).unwrap().temp_dir_path(), first);
        db.execute_batch("INSERT INTO t VALUES (42);").unwrap();
        let next = store.open(&path).unwrap();
        assert_ne!(next.temp_dir_path(), first);
        assert!(!first.exists());
        assert_eq!(
            next.conn()
                .query_row("SELECT i FROM t", [], |r| r.get::<_, i32>(0))
                .unwrap(),
            42
        );
        let second = next.temp_dir_path().to_owned();
        drop(store);
        assert!(!second.exists());
    }

    #[test]
    fn claude_code_transcript_peek_and_multibyte_utf8_search_work() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("cc-1.jsonl");
        let mut f = File::create(&path).unwrap();
        writeln!(f, r#"{{"type":"user","timestamp":"2026-12-25T10:00:00Z","isMeta":true,"message":{{"role":"user","content":"hidden meta prompt"}}}}"#).unwrap();
        writeln!(f, r#"{{"type":"user","timestamp":"2026-12-25T10:01:00Z","message":{{"role":"user","content":"<command-name>/clear</command-name>"}}}}"#).unwrap();
        writeln!(f, r#"{{"type":"user","timestamp":"2026-12-25T10:02:00Z","message":{{"role":"user","content":"请帮我排查 SQLite WAL 缓存失效和中文多字节切片问题"}}}}"#).unwrap();
        writeln!(f, r#"{{"type":"assistant","timestamp":"2026-12-25T10:02:10Z","message":{{"id":"msg_a","content":[{{"type":"tool_use","name":"Read","id":"1"}},{{"type":"tool_use","name":"Read","id":"2"}}]}}}}"#).unwrap();
        writeln!(f, r#"{{"type":"assistant","timestamp":"2026-12-25T10:02:15Z","message":{{"id":"msg_a","content":[{{"type":"text","text":"已经定位到 schema_version 过滤导致的缓存未命中。"}}]}}}}"#).unwrap();

        let sess = dummy_session(
            "cc-1",
            AgentId::ClaudeCode,
            Some(path.display().to_string()),
        );

        let resp = load_session_transcript(&sess, None);
        assert_eq!(resp.total_turns, 2);
        assert_eq!(resp.turns[0].role, "user");
        assert_eq!(resp.turns[1].role, "assistant");
        assert_eq!(
            resp.turns[1]
                .tools
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Read", "Read"]
        );

        // Multi-term AND search (ASCII + Chinese)
        let search = search_local_sessions(std::slice::from_ref(&sess), "sqlite 中文", None, None);
        assert_eq!(search.total_hits, 1);
        assert_eq!(search.hits[0].session_id, "cc-1");
        assert!(search.hits[0].snippet.contains("中文多字节切片"));

        // Meta prompt must be ignored
        let meta_search = search_local_sessions(&[sess], "hidden meta", None, None);
        assert_eq!(meta_search.total_hits, 0);
    }

    #[test]
    fn complete_session_retains_context_and_absolute_search_positions() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("session.jsonl");
        let mut file = File::create(&path).unwrap();
        for i in 1..=1500 {
            let msg = if i == 3 || i == 13 {
                format!("{}关键词", "字".repeat(800))
            } else {
                format!("turn {i}")
            };
            writeln!(file, r#"{{"type":"user","message":{{"content":"{msg}"}}}}"#).unwrap();
        }
        let session = dummy_session("a", AgentId::ClaudeCode, Some(path.display().to_string()));
        let mut search = load_session_transcript(&session, Some("关键词"));
        assert_eq!(search.matches, [3, 13]);
        assert_eq!(search.turns.len(), 1500);
        assert_eq!(search.turns[0].index, 1);
        assert_eq!(search.turns[1499].text, "turn 1500");
        assert!(search.turns[12].matched);
        search.find("turn 1500");
        assert_eq!(search.matches, [1500]);
        assert!(!search.turns[12].matched);
        search.find("");
        assert!(search.matches.is_empty());
        assert_eq!(search.turns[2].text, format!("{}关键词", "字".repeat(800)));
    }

    #[test]
    fn codex_preserves_commands_model_switches_and_repeated_prompts() {
        let log = r#"{"type":"turn_context","payload":{"model":"gpt-a"}}
{"type":"response_item","payload":{"type":"message","role":"user","content":[{"text":"again"}]}}
{"type":"event_msg","payload":{"type":"user_message","message":"again"}}
{"type":"event_msg","payload":{"type":"user_message","message":"again"}}
{"type":"response_item","payload":{"type":"function_call","name":"exec","arguments":"{\"cmd\":\"cargo test\",\"env\":\"hidden\"}"}}
{"type":"turn_context","payload":{"model":"gpt-b"}}
{"type":"event_msg","payload":{"type":"agent_message","message":"    indented"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","content":[{"text":"    indented"}]}}"#;
        let turns = parse_codex_turns_from_reader(log.as_bytes());
        assert_eq!(turns.len(), 4);
        assert_eq!(turns[2].tools[0].input, "cargo test");
        assert_eq!(turns[2].model.as_deref(), Some("gpt-a"));
        assert_eq!(turns[3].model.as_deref(), Some("gpt-b"));
        assert_eq!(turns[3].text, "    indented");
    }

    #[test]
    fn opencode_keeps_errors_with_and_without_parts() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("local.db");
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(r#"CREATE TABLE message (id TEXT,session_id TEXT,time_created INTEGER,data TEXT);
            CREATE TABLE part (message_id TEXT,data TEXT);
            INSERT INTO message VALUES ('a','s',1,'{"role":"assistant","error":{"data":{"message":"overloaded"}}}');
            INSERT INTO message VALUES ('b','s',2,'{"role":"assistant","finish":"stop","error":{"name":"MessageAbortedError"}}');
            INSERT INTO part VALUES ('b','{"type":"tool","tool":"bash","state":{"status":"error","input":{"command":"cargo"},"error":"cancelled"}}');"#).unwrap();
        drop(db);
        let turns = read_opencode_turns_from_snapshot(&SqliteSnapshot::open(&path).unwrap(), "s");
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[0].phase, Phase::Error);
        assert_eq!(turns[0].text, "overloaded");
        assert_eq!(turns[1].phase, Phase::Interrupted);
        assert_eq!(turns[1].tools[0].output().as_deref(), Some("cancelled"));
        assert!(turns[1].tools[0].failed);
    }

    #[test]
    fn claude_results_and_interruption_keep_their_roles() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("interrupted.jsonl");
        fs::write(&path,r#"{"type":"assistant","message":{"id":"a","content":[{"type":"text","text":"checking"},{"type":"tool_use","name":"Read","id":"a1","input":{"file_path":"a.txt"}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a1","is_error":true,"content":"not found"}]}}
{"type":"user","message":{"content":"[Request interrupted by user]"}}"#).unwrap();
        let turns = parse_claude_turns(&path);
        assert_eq!(turns.len(), 2);
        assert!(turns[0].tools[0].failed);
        assert_eq!(turns[0].tools[0].output().as_deref(), Some("not found"));
        assert_eq!(turns[1].phase, Phase::Interrupted);
    }

    #[test]
    fn progress_results_and_abort_are_retained_without_extra_tool_calls() {
        let output = "内容\n".repeat(5000);
        let log = format!(
            "{}\n{}\n{}",
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"checking"}}
{"type":"response_item","payload":{"type":"message","role":"assistant","phase":"commentary","content":[{"text":"checking"}]}}
{"type":"response_item","payload":{"type":"function_call","name":"exec","call_id":"a","arguments":{"cmd":"cargo test","env":{"secret":"hidden"}}}}
{"type":"response_item","payload":{"type":"function_call","name":"exec","call_id":"b","arguments":{"cmd":"cargo fmt"}}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"b","output":"Process exited with code 1\nOutput: error"}}"#,
            serde_json::json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"a","output":output}}),
            r#"{"type":"event_msg","payload":{"type":"turn_aborted","reason":"interrupted"}}"#
        );
        let turns = parse_codex_turns_from_reader(log.as_bytes());
        assert_eq!(turns.len(), 4);
        assert_eq!(turns[0].phase, Phase::Progress);
        assert_eq!(turns[1].tools[0].input, "cargo test");
        assert_eq!(turns[1].tools[0].output().as_deref(), Some(output.as_str()));
        assert!(turns[2].tools[0].failed);
        assert_eq!(turns[3].phase, Phase::Interrupted);
    }

    #[test]
    fn snippet_builder_handles_long_multibyte_text_safely() {
        let long_cjk = format!(
            "{}关键字命中{}",
            "甲乙丙丁戊己庚辛壬癸".repeat(20),
            "子丑寅卯辰巳午未申酉".repeat(20)
        );
        let snippet = build_centered_snippet(&long_cjk, &["关键字命中".to_string()], 40);
        assert!(snippet.contains("关键字命中"));
        assert!(snippet.chars().count() <= 42); // 40 + leading/trailing ellipsis
    }

    #[test]
    fn multi_file_session_preserves_undated_turns_in_context_order() {
        let dir = TempDir::new().unwrap();
        let shard1 = dir.path().join("shard1.jsonl");
        let shard2 = dir.path().join("shard2.jsonl");
        fs::write(
            &shard1,
            concat!(
                r#"{"timestamp":"2026-12-25T10:00:00Z","type":"event_msg","payload":{"type":"user_message","message":"first prompt"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"agent_message","message":"undated reply in shard1"}}"#,
                "\n",
                r#"{"timestamp":"2026-12-25T10:05:00Z","type":"event_msg","payload":{"type":"user_message","message":"second prompt"}}"#,
                "\n",
            ),
        )
        .unwrap();
        fs::write(
            &shard2,
            concat!(
                r#"{"timestamp":"2026-12-25T11:00:00Z","type":"event_msg","payload":{"type":"user_message","message":"resumed prompt"}}"#,
                "\n",
            ),
        )
        .unwrap();

        let mut session = dummy_session(
            "cdx-multi",
            AgentId::Codex,
            Some(shard2.display().to_string()),
        );
        session.additional_sources = vec![shard1.display().to_string()];

        let resp = load_session_transcript(&session, None);
        let texts: Vec<&str> = resp.turns.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(
            texts,
            vec![
                "first prompt",
                "undated reply in shard1",
                "second prompt",
                "resumed prompt",
            ]
        );
    }
}
