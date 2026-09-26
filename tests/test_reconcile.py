"""Tests for the ccusage background reconciler (A3).

ccusage no longer sits on the rebuild critical path: it runs serially in
the background (startup + every 6 h), refreshes the daily cache used for
pricing, and its totals serve only as a cross-check.  See 2026-08-31
status report §5.1–5.3 and Decision A3.
"""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector import ccusage_parser, reconcile


DAILY_RAW = {
    "daily": [
        {
            "period": "2026-08-01",
            "totalTokens": 5000,
            "inputTokens": 5000,
            "outputTokens": 0,
            "cacheCreationTokens": 0,
            "cacheReadTokens": 0,
            "totalCost": 3.0,
            "modelBreakdowns": [
                {"modelName": "model-a", "inputTokens": 1000, "outputTokens": 0,
                 "cacheCreationTokens": 0, "cacheReadTokens": 0, "cost": 1.0},
                {"modelName": "model-b", "inputTokens": 4000, "outputTokens": 0,
                 "cacheCreationTokens": 0, "cacheReadTokens": 0, "cost": 2.0},
            ],
        }
    ],
    "totals": {"totalTokens": 5000, "inputTokens": 5000, "outputTokens": 0,
               "cacheCreationTokens": 0, "cacheReadTokens": 0, "totalCost": 3.0},
}


def _jsonl_root(tmp_path: Path) -> Path:
    f = tmp_path / "proj" / "s.jsonl"
    f.parent.mkdir(parents=True, exist_ok=True)
    f.write_text('{"type":"user"}\n', encoding="utf-8")
    return tmp_path


def test_refresh_runs_ccusage_and_writes_cache_with_ranat(tmp_path, monkeypatch):
    calls = []
    monkeypatch.setattr(ccusage_parser, "parse_daily",
                        lambda timeout=None: calls.append(timeout) or DAILY_RAW)
    cache = tmp_path / "cc.json"
    root = _jsonl_root(tmp_path)

    out = reconcile.refresh(cache, timeout=300, jsonl_root=root)

    assert out is not None
    assert calls == [300]                     # serial, generous timeout
    data = json.loads(cache.read_text(encoding="utf-8"))
    assert data["daily"] == DAILY_RAW
    assert data["fingerprint"] == reconcile.ccusage_fingerprint(
        list(reconcile.iter_jsonl_files(root)))
    assert data["ranAt"]                       # ISO timestamp present


def test_refresh_skips_when_fingerprint_unchanged(tmp_path, monkeypatch):
    ran = []
    monkeypatch.setattr(ccusage_parser, "parse_daily",
                        lambda timeout=None: ran.append(1) or DAILY_RAW)
    cache = tmp_path / "cc.json"
    root = _jsonl_root(tmp_path)

    reconcile.refresh(cache, timeout=300, jsonl_root=root)
    out = reconcile.refresh(cache, timeout=300, jsonl_root=root)

    assert ran == [1]                          # second call skipped the CLI
    assert out is None


def test_refresh_failure_keeps_old_cache_and_returns_none(tmp_path, monkeypatch):
    def boom(timeout=None):
        raise RuntimeError("ccusage exploded")
    cache = tmp_path / "cc.json"
    root = _jsonl_root(tmp_path)
    reconcile.write_cache(cache, "old-fingerprint", DAILY_RAW,
                          "2026-08-31T00:00:00+00:00")

    monkeypatch.setattr(ccusage_parser, "parse_daily", boom)
    out = reconcile.refresh(cache, timeout=300, jsonl_root=root)

    assert out is None
    data = json.loads(cache.read_text(encoding="utf-8"))
    assert data["daily"] == DAILY_RAW          # last known-good preserved


def test_derive_pricing_from_daily_model_breakdowns():
    prices = reconcile.derive_pricing(DAILY_RAW)

    # unit price = model cost / model tokens
    assert prices["model-a"] == 1.0 / 1000
    assert prices["model-b"] == 2.0 / 4000


def test_load_pricing_reads_cache_without_fingerprint_match(tmp_path):
    cache = tmp_path / "cc.json"
    root = _jsonl_root(tmp_path)
    reconcile.write_cache(cache, "some-fingerprint", DAILY_RAW,
                          "2026-08-31T00:00:00+00:00")
    # Simulate drift: the current fingerprint no longer matches the cache.
    (root / "proj" / "s.jsonl").write_text('{"type":"user"}\nextra\n', encoding="utf-8")

    pricing = reconcile.load_pricing(cache)

    assert pricing is not None
    assert pricing["prices"]["model-a"] == 1.0 / 1000
    assert pricing["asOf"] == "2026-08-31T00:00:00+00:00"
    assert pricing["modelTokens"] == {"model-a": 1000, "model-b": 4000}


def test_load_pricing_missing_cache_returns_none(tmp_path):
    assert reconcile.load_pricing(tmp_path / "nope.json") is None


def test_load_pricing_tolerates_legacy_cache_with_session(tmp_path):
    # Cache written by the pre-A3 pipeline: {fingerprint, session, daily}.
    cache = tmp_path / "cc.json"
    cache.write_text(json.dumps({
        "fingerprint": "legacy",
        "session": {"totals": DAILY_RAW["totals"]},
        "daily": DAILY_RAW,
    }), encoding="utf-8")

    pricing = reconcile.load_pricing(cache)

    assert pricing is not None
    assert pricing["prices"]["model-b"] == 2.0 / 4000
    assert pricing["asOf"] is not None         # file-mtime fallback for legacy
