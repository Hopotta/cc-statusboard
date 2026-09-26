"""Tests for the A3 rebuild pipeline: the critical path never runs ccusage.

Global totals / models / daily come from the native JSONL aggregation
(native_usage.py); ccusage only supplies pricing + a cross-check via its
cache, and the reconciler (reconcile.py) refreshes that cache in the
background.  A ccusage outage can therefore never stall or falsify a
rebuild — see 2026-08-31 status report §5.1–5.3.
"""

import json
import sys
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector import ccusage_parser
from collector.generate_statusboard import build_statusboard
from collector.reconcile import ccusage_fingerprint, write_cache
from collector.jsonl_parser import iter_jsonl_files


def _write_jsonl(path: Path, entries: list) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        "\n".join(json.dumps(e) for e in entries) + "\n", encoding="utf-8"
    )
    return path


def _usage_root(tmp_path: Path) -> Path:
    """One project whose assistant usage: 1000 input tokens via model-a."""
    root = tmp_path / "projects"
    _write_jsonl(root / "a.jsonl", [{
        "type": "user", "cwd": "D:/p", "timestamp": "2026-08-01T10:00:00Z",
        "message": {"role": "user", "content": "hi"},
    }, {
        "type": "assistant", "cwd": "D:/p", "timestamp": "2026-08-01T10:00:05Z",
        "message": {"model": "model-a", "usage": {
            "input_tokens": 1000, "output_tokens": 0,
            "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}},
    }])
    return root


def _pricing_cache(tmp_path: Path) -> Path:
    """ccusage cache pricing model-a at 1.0 / 1000 = 0.001 per token."""
    daily_raw = {"daily": [{
        "period": "2026-08-01", "totalTokens": 5000, "inputTokens": 5000,
        "outputTokens": 0, "cacheCreationTokens": 0, "cacheReadTokens": 0,
        "totalCost": 5.0, "modelBreakdowns": [
            {"modelName": "model-a", "inputTokens": 5000, "outputTokens": 0,
             "cacheCreationTokens": 0, "cacheReadTokens": 0, "cost": 5.0},
        ],
    }], "totals": {"totalTokens": 5000, "inputTokens": 5000, "outputTokens": 0,
                   "cacheCreationTokens": 0, "cacheReadTokens": 0,
                   "totalCost": 5.0}}
    cache = tmp_path / "cache.json"
    write_cache(cache, ccusage_fingerprint(iter_jsonl_files(tmp_path / "projects")),
                daily_raw, "2026-08-31T00:00:00+00:00")
    return cache


def _forbid_ccusage(monkeypatch):
    def boom(*a, **k):
        raise RuntimeError("ccusage subprocess must not run")

    monkeypatch.setattr(ccusage_parser, "parse_session", boom)
    monkeypatch.setattr(ccusage_parser, "parse_daily", boom)


def test_build_statusboard_never_runs_ccusage_and_prices_from_cache(tmp_path, monkeypatch):
    root = _usage_root(tmp_path)
    cache = _pricing_cache(tmp_path)
    _forbid_ccusage(monkeypatch)

    payload = build_statusboard(jsonl_root=root, cache_path=cache)

    # Totals are native (from the JSONL usage record), not ccusage's 5000.
    assert payload["summary"]["totalTokens"] == 1000
    assert payload["summary"]["totalCost"] == 1.0          # 1000 × 0.001
    assert payload["meta"]["pricingSource"] == "ccusage"
    assert payload["meta"]["pricingAsOf"] == "2026-08-31T00:00:00+00:00"
    # model-a is priced and is the whole native volume → full coverage.
    assert payload["meta"]["pricingCoverage"] == 1.0
    # Cross-check against the cached ccusage totals.
    assert payload["meta"]["ccusageTotalTokens"] == 5000
    assert payload["meta"]["totalTokensDiffPct"] == -80.0
    assert payload["meta"]["ccusageReconciledAt"] == "2026-08-31T00:00:00+00:00"


def test_build_statusboard_without_cache_succeeds_with_zero_costs(tmp_path, monkeypatch):
    root = _usage_root(tmp_path)
    _forbid_ccusage(monkeypatch)

    payload = build_statusboard(jsonl_root=root,
                                cache_path=tmp_path / "missing.json")

    # The A3 win: no ccusage and no cache can no longer fail a rebuild.
    assert payload["summary"]["totalTokens"] == 1000
    assert payload["summary"]["totalCost"] == 0.0
    assert payload["meta"]["pricingSource"] == "none"
    assert payload["meta"]["pricingCoverage"] is None
    assert payload["meta"]["totalTokensDiffPct"] is None


def test_build_statusboard_uses_stale_cache_of_any_age_for_pricing(tmp_path, monkeypatch):
    root = _usage_root(tmp_path)
    cache = tmp_path / "cache.json"
    write_cache(cache, "long-stale-fingerprint", {
        "daily": [{"period": "2026-08-01", "totalTokens": 9000, "inputTokens": 9000,
                   "outputTokens": 0, "cacheCreationTokens": 0, "cacheReadTokens": 0,
                   "totalCost": 9.0, "modelBreakdowns": [
                       {"modelName": "model-a", "inputTokens": 9000, "outputTokens": 0,
                        "cacheCreationTokens": 0, "cacheReadTokens": 0, "cost": 9.0}]}],
        "totals": {"totalTokens": 9000}},
        "2026-08-01T00:00:00+00:00")
    _forbid_ccusage(monkeypatch)

    payload = build_statusboard(jsonl_root=root, cache_path=cache)

    # Pricing is not fingerprint-gated: any last known price is better than 0.
    assert payload["summary"]["totalCost"] == 1.0
    assert payload["meta"]["pricingSource"] == "ccusage"


def test_meta_crosscheck_excludes_models_absent_from_native(tmp_path, monkeypatch):
    # ccusage's daily output also covers other agents' session logs
    # (~/.codex: gpt-*/codex-* models).  Those must not pollute the
    # native-vs-ccusage cross-check: it compares the matched models only,
    # and the excluded volume is reported separately.
    root = _usage_root(tmp_path)
    cache = tmp_path / "cache.json"
    write_cache(cache, ccusage_fingerprint(iter_jsonl_files(root)), {
        "daily": [{
            "period": "2026-08-01", "totalTokens": 14000, "inputTokens": 14000,
            "outputTokens": 0, "cacheCreationTokens": 0, "cacheReadTokens": 0,
            "totalCost": 14.0, "modelBreakdowns": [
                {"modelName": "model-a", "inputTokens": 5000, "outputTokens": 0,
                 "cacheCreationTokens": 0, "cacheReadTokens": 0, "cost": 5.0},
                {"modelName": "gpt-5.6-terra", "inputTokens": 9000, "outputTokens": 0,
                 "cacheCreationTokens": 0, "cacheReadTokens": 0, "cost": 9.0},
            ],
        }],
        "totals": {"totalTokens": 14000}},
        "2026-08-31T00:00:00+00:00")
    _forbid_ccusage(monkeypatch)

    payload = build_statusboard(jsonl_root=root, cache_path=cache)

    meta = payload["meta"]
    assert meta["ccusageTotalTokens"] == 5000          # matched models only
    assert meta["ccusageOtherAgentsTokens"] == 9000    # excluded, reported
    assert meta["totalTokensDiffPct"] == -80.0         # (1000-5000)/5000


def test_pricing_coverage_reports_unpriced_token_share(tmp_path, monkeypatch):
    # Half the native volume runs on a model the pricing table has never
    # heard of: coverage must say so, so the UI can label the estimate.
    root = tmp_path / "projects"
    _write_jsonl(root / "a.jsonl", [{
        "type": "assistant", "cwd": "D:/p", "timestamp": "2026-08-01T10:00:05Z",
        "message": {"model": "model-a", "usage": {
            "input_tokens": 1000, "output_tokens": 0,
            "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}},
    }, {
        "type": "assistant", "cwd": "D:/p", "timestamp": "2026-08-01T10:01:05Z",
        "message": {"model": "model-exotic", "usage": {
            "input_tokens": 500, "output_tokens": 0,
            "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}},
    }])
    cache = _pricing_cache(tmp_path)
    _forbid_ccusage(monkeypatch)

    payload = build_statusboard(jsonl_root=root, cache_path=cache)

    assert payload["meta"]["pricingCoverage"] == round(1000 / 1500, 4)


def test_build_statusboard_carries_filter_stats_and_daily(tmp_path, monkeypatch):
    root = _usage_root(tmp_path)
    _forbid_ccusage(monkeypatch)

    payload = build_statusboard(jsonl_root=root,
                                cache_path=tmp_path / "missing.json")

    fs = payload["tasks"]["filterStats"]
    assert fs["userEntries"] == 1
    assert fs["tasks"] == 1
    dates = [d["date"] for d in payload["dailyActivity"]]
    assert "2026-08-01" in dates
    slot = next(d for d in payload["dailyActivity"] if d["date"] == "2026-08-01")
    assert slot["tokens"] == 1000
    assert slot["tasks"] == 1
