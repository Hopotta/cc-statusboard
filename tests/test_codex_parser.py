"""Regression coverage for the Codex rollout adapter."""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector.advanced import build_workflow_timeline
from collector.codex_parser import _scan_file, scan_files
from collector.jsonl_parser import summarize
from collector.native_usage import native_usage


def _write(path: Path, entries: list[dict]) -> Path:
    path.write_text("\n".join(json.dumps(entry) for entry in entries), encoding="utf-8")
    return path


def test_codex_usage_splits_cached_input_without_double_counting(tmp_path):
    path = _write(tmp_path / "rollout.jsonl", [
        {"timestamp": "2026-09-01T10:00:00Z", "type": "session_meta",
         "payload": {"cwd": "D:/work/statusboard"}},
        {"timestamp": "2026-09-01T10:00:01Z", "type": "turn_context",
         "payload": {"turn_id": "turn-1", "root_turn_id": "turn-1", "model": "gpt-5"}},
        {"timestamp": "2026-09-01T10:00:02Z", "type": "token_usage_record",
         "payload": {"response_id": "response-1", "turn_id": "turn-1",
                     "usage": {"input_tokens": 100, "cached_input_tokens": 30,
                               "cache_write_input_tokens": 0, "output_tokens": 20}}},
        # The same response may be mirrored during session compaction; only
        # one accounting record is a billable response.
        {"timestamp": "2026-09-01T10:00:03Z", "type": "token_usage_record",
         "payload": {"response_id": "response-1", "turn_id": "turn-1",
                     "usage": {"input_tokens": 100, "cached_input_tokens": 30,
                               "cache_write_input_tokens": 0, "output_tokens": 20}}},
        {"timestamp": "2026-09-01T10:01:00Z", "type": "response_item",
         "payload": {"type": "message", "role": "user",
                     "content": [{"type": "input_text", "text": "check the build"}]}},
        {"timestamp": "2026-09-01T10:02:00Z", "type": "response_item",
         "payload": {"type": "custom_tool_call", "name": "exec_command"}},
    ])

    scans = scan_files([path])
    usage = native_usage(scans)

    assert scans[0].cwd == "D:/work/statusboard"
    assert scans[0].task_isos == ["2026-09-01T10:01:00Z"]
    assert scans[0].tool_counts["exec_command"] == 1
    assert usage["totals"] == {
        "totalTokens": 120,
        "inputTokens": 70,
        "outputTokens": 20,
        "cacheCreationTokens": 0,
        "cacheReadTokens": 30,
        "totalCost": 0.0,
    }
    assert usage["models"][0]["modelName"] == "gpt-5"


def test_codex_cache_write_is_kept_inside_the_total(tmp_path):
    path = _write(tmp_path / "rollout.jsonl", [
        {"timestamp": "2026-09-01T10:00:00Z", "type": "token_usage_record",
         "payload": {"response_id": "response-1", "usage": {
             "input_tokens": 100, "cached_input_tokens": 20,
             "cache_write_input_tokens": 10, "output_tokens": 5}}},
    ])

    usage = native_usage(scan_files([path]))
    assert usage["totals"]["totalTokens"] == 105
    assert usage["totals"]["inputTokens"] == 70
    assert usage["totals"]["cacheCreationTokens"] == 10
    assert usage["totals"]["cacheReadTokens"] == 20


def test_codex_scan_reads_once_and_resolves_late_model_context(tmp_path, monkeypatch):
    path = _write(tmp_path / "rollout.jsonl", [
        {"timestamp": "2026-09-01T10:00:00Z", "type": "token_usage_record",
         "payload": {"response_id": "response-1", "turn_id": "turn-1",
                     "usage": {"input_tokens": 100, "output_tokens": 20}}},
        {"timestamp": "2026-09-01T10:00:01Z", "type": "turn_context",
         "payload": {"turn_id": "turn-1", "model": "gpt-5-codex"}},
        {"timestamp": "2026-09-01T10:00:02Z", "type": "event_msg",
         "payload": {"type": "token_count", "info": {"last_token_usage": {
             "input_tokens": 100, "output_tokens": 20}}}},
    ])
    opens = []
    original_open = Path.open

    def counted_open(self, *args, **kwargs):
        if self == path:
            opens.append(1)
        return original_open(self, *args, **kwargs)

    monkeypatch.setattr(Path, "open", counted_open)
    (scan,) = scan_files([path])

    assert len(opens) == 1
    assert scan.tokens == 120
    assert scan.model_usage["gpt-5-codex"]["inputTokens"] == 100


def test_legacy_token_count_events_supply_usage_and_session_id(tmp_path):
    """Pre-token_usage_record rollouts report per-turn deltas in event_msg."""
    path = _write(tmp_path / "rollout-2026-05-18T16-48-11.jsonl", [
        {"timestamp": "2026-05-18T08:48:11Z", "type": "session_meta",
         "payload": {"id": "01a0-legacy-session", "cwd": "D:/work/alpha",
                     "model": "gpt-5-codex"}},
        {"timestamp": "2026-05-18T08:49:00Z", "type": "response_item",
         "payload": {"type": "message", "role": "user",
                     "content": [{"type": "input_text", "text": "inspect this"}]}},
        {"timestamp": "2026-05-18T08:49:03Z", "type": "event_msg",
         "payload": {"type": "token_count", "info": {"last_token_usage": {
             "input_tokens": 100, "cached_input_tokens": 30,
             "cache_write_input_tokens": 10, "output_tokens": 20}}}},
    ])

    scans = scan_files([path])
    usage = native_usage(scans)
    (session,) = summarize(scans)["sessions"]
    timeline = build_workflow_timeline([_scan_file(path, 0, want_timeline=True)])

    assert usage["totals"]["totalTokens"] == 120
    assert usage["totals"]["inputTokens"] == 60
    assert usage["totals"]["cacheCreationTokens"] == 10
    assert usage["totals"]["cacheReadTokens"] == 30
    assert scans[0].session_id == "01a0-legacy-session"
    assert session["sessionId"] == "01a0-legacy-session"
    assert timeline["sessions"][0]["sessionId"] == "01a0-legacy-session"


def test_empty_codex_rollouts_do_not_become_project_or_session_rows(tmp_path):
    path = _write(tmp_path / "rollout-empty.jsonl", [
        {"timestamp": "2026-09-01T10:00:00Z", "type": "session_meta",
         "payload": {"id": "empty-session", "cwd": "D:/work/empty"}},
    ])

    summary = summarize(scan_files([path]))

    assert summary["projects"] == []
    assert summary["sessions"] == []


def test_unmetered_codex_transcript_events_do_not_count_as_usage_tasks(tmp_path):
    path = _write(tmp_path / "rollout-imported-transcript.jsonl", [
        {"timestamp": "2026-09-01T10:00:00Z", "type": "session_meta",
         "payload": {"id": "transcript-only", "cwd": "D:/work/import"}},
        {"timestamp": "2026-09-01T10:00:01Z", "type": "response_item",
         "payload": {"type": "message", "role": "user",
                     "content": [{"type": "input_text", "text": "historical text"}]}},
    ])

    (scan,) = scan_files([path])

    assert scan.tokens == 0
    assert scan.task_isos == []
