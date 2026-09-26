"""Regressions for published metrics and rebuild behavior."""

import json
import os
import threading
import time
import tracemalloc
from datetime import datetime, timedelta, timezone
from pathlib import Path

from collector import aggregator, ccusage_parser, codex_parser, jsonl_parser, reconcile
from collector.generate_statusboard import _build_meta, write_statusboard
from collector.native_usage import native_usage


def test_crosscheck_uses_the_same_model_set_on_both_sides():
    native = [
        {"modelName": "matched", "totalTokens": 100},
        {"modelName": "native-only", "totalTokens": 100},
    ]
    pricing = {
        "prices": {"matched": 0.01},
        "asOf": "2026-09-01T00:00:00+00:00",
        "modelTokens": {"matched": 100},
    }

    meta = _build_meta(pricing, native)

    assert meta["ccusageTotalTokens"] == 100
    assert meta["totalTokensDiffPct"] == 0.0


def test_concurrent_artifact_writes_use_distinct_temporary_files(tmp_path, monkeypatch):
    out = tmp_path / "statusboard.json"
    original_replace = os.replace
    errors = []
    sources = []
    active_replaces = 0
    max_active_replaces = 0
    counter_lock = threading.Lock()

    def simultaneous_replace(source, destination):
        nonlocal active_replaces, max_active_replaces
        sources.append(source)
        with counter_lock:
            active_replaces += 1
            max_active_replaces = max(max_active_replaces, active_replaces)
        try:
            time.sleep(0.03)
            return original_replace(source, destination)
        finally:
            with counter_lock:
                active_replaces -= 1

    monkeypatch.setattr(os, "replace", simultaneous_replace)

    def write(number):
        try:
            write_statusboard(out, {"summary": {"totalTokens": number}, "meta": {}})
        except Exception as exc:
            errors.append(exc)

    threads = [threading.Thread(target=write, args=(number,)) for number in (1, 2)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join(timeout=10)

    assert not errors
    assert len({str(source) for source in sources}) == 2
    assert max_active_replaces == 1
    assert json.loads(out.read_text(encoding="utf-8"))["summary"]["totalTokens"] in (1, 2)


def test_project_cost_uses_its_own_token_type_mix(tmp_path):
    input_scan = jsonl_parser.FileScan(
        path=tmp_path / "input" / "a.jsonl", is_subagent=False, cwd="D:/input",
        tokens=100, model_usage={"model": {"inputTokens": 100, "outputTokens": 0,
                                             "cacheCreationTokens": 0, "cacheReadTokens": 0}},
    )
    output_scan = jsonl_parser.FileScan(
        path=tmp_path / "output" / "b.jsonl", is_subagent=False, cwd="D:/output",
        tokens=100, model_usage={"model": {"inputTokens": 0, "outputTokens": 100,
                                             "cacheCreationTokens": 0, "cacheReadTokens": 0}},
    )
    scans = [input_scan, output_scan]
    usage = native_usage(scans, pricing={"model": {
        "input": 0.01, "output": 0.10, "cacheCreation": 0, "cacheRead": 0,
    }}, fallback_missing=False)
    summary = jsonl_parser.summarize(scans, file_costs=usage["fileCosts"])
    artifact = aggregator.aggregate(usage["totals"], usage["models"], usage["daily"], summary)

    project_costs = {project["project"]: project["cost"] for project in artifact["projects"]}
    assert project_costs == {"input": 1.0, "output": 10.0}
    assert sorted(session["cost"] for session in artifact["sessions"]) == [1.0, 10.0]
    assert artifact["summary"]["totalCost"] == 11.0


def test_unchanged_logs_refresh_expired_pricing(tmp_path, monkeypatch):
    root = tmp_path / "projects"
    root.mkdir()
    (root / "session.jsonl").write_text('{}\n', encoding="utf-8")
    cache = tmp_path / "cache.json"
    fingerprint = reconcile.ccusage_fingerprint(jsonl_parser.iter_jsonl_files(root))
    expired = (datetime.now(timezone.utc) - timedelta(hours=7)).isoformat()
    reconcile.write_cache(cache, fingerprint, {"daily": []}, expired)
    calls = []
    monkeypatch.setattr(ccusage_parser, "parse_daily", lambda timeout: calls.append(timeout) or {"daily": []})

    assert reconcile.refresh(cache, jsonl_root=root) == {"daily": []}
    assert calls == [reconcile.DEFAULT_TIMEOUT]


def test_scanners_do_not_hold_whole_jsonl_files_in_memory(tmp_path):
    # Unknown fields in upstream logs can be large. They should be discarded
    # as each line is scanned rather than retained in a parsed-file list.
    junk = "x" * 250_000
    claude = tmp_path / "claude.jsonl"
    codex = tmp_path / "codex.jsonl"
    claude.write_text("".join(json.dumps({"type": "system", "junk": junk}) + "\n" for _ in range(24)), encoding="utf-8")
    codex.write_text("".join(json.dumps({"type": "unknown", "junk": junk}) + "\n" for _ in range(24)), encoding="utf-8")

    for scanner, path in ((jsonl_parser.scan_files, claude), (codex_parser.scan_files, codex)):
        tracemalloc.start()
        try:
            scanner([path])
            _, peak = tracemalloc.get_traced_memory()
        finally:
            tracemalloc.stop()
        assert peak < 5_000_000
