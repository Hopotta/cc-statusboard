"""Tests for native usage aggregation (A3: JSONL-native totals/models/daily).

Regression context (2026-08-31 status report §5.1–5.3): the ccusage CLI was
the only source for global totals / model breakdown / daily series.  At
283 MB of JSONL it takes 28–32 s per invocation and times out when run in
parallel, so the dashboard's ccusage-side numbers froze during active use.
The JSONL scan already carries every usage record (deduped per message.id),
so the same rollups must be computable natively in ~0 cost — ccusage is
demoted to an offline cross-check.
"""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector.jsonl_parser import scan_files, summarize
from collector.native_usage import native_usage


def _write_jsonl(path: Path, entries: list) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        "\n".join(json.dumps(e) for e in entries) + "\n", encoding="utf-8"
    )
    return path


def _assistant(model: str, ts: str, inp: int, out: int, cc: int, cr: int,
               mid: str = None, cwd: str = "D:/proj/alpha") -> dict:
    msg = {"model": model, "usage": {
        "input_tokens": inp, "output_tokens": out,
        "cache_creation_input_tokens": cc, "cache_read_input_tokens": cr,
    }}
    if mid:
        msg["id"] = mid
    return {"type": "assistant", "cwd": cwd, "timestamp": ts, "message": msg}


def _user(ts: str, content="hi", cwd: str = "D:/proj/alpha") -> dict:
    return {"type": "user", "cwd": cwd, "timestamp": ts,
            "message": {"role": "user", "content": content}}


def test_native_usage_totals_and_models_dedupe_and_fold_subagents(tmp_path):
    main = _write_jsonl(tmp_path / "slug" / "s1.jsonl", [
        _user("2026-08-01T10:00:00Z"),
        # One API response, two content blocks sharing message.id + full usage.
        _assistant("model-a", "2026-08-01T10:00:05Z", 100, 20, 30, 50, mid="msg_1"),
        _assistant("model-a", "2026-08-01T10:00:06Z", 100, 20, 30, 50, mid="msg_1"),
        _assistant("model-b", "2026-08-02T10:00:07Z", 10, 5, 0, 0),
    ])
    sub = _write_jsonl(tmp_path / "slug" / "s1" / "subagents" / "agent-x.jsonl", [
        _assistant("model-c", "2026-08-01T10:05:00Z", 7, 3, 0, 0,
                   cwd="D:/proj/alpha/.claude/worktrees/agent-x"),
    ])

    scans = scan_files([main, sub])
    out = native_usage(scans)

    # totals include the subagent sidechain, deduped per message.id
    assert out["totals"] == {
        "totalTokens": 225,      # 200 (msg_1 once) + 15 + 10
        "inputTokens": 117,      # 100 + 10 + 7
        "outputTokens": 28,      # 20 + 5 + 3
        "cacheCreationTokens": 30,
        "cacheReadTokens": 50,
        "totalCost": 0.0,        # no pricing passed -> zero
    }
    # models sorted by totalTokens desc: model-a 200, model-c 10, model-b 15?
    # model-a=200, model-b=15, model-c=10 -> order a, b, c
    assert [m["modelName"] for m in out["models"]] == ["model-a", "model-b", "model-c"]
    a = out["models"][0]
    assert a["totalTokens"] == 200
    assert a["inputTokens"] == 100
    assert a["outputTokens"] == 20
    assert a["cacheCreationTokens"] == 30
    assert a["cacheReadTokens"] == 50


def test_native_daily_series_uses_utc_dates_sorted(tmp_path):
    main = _write_jsonl(tmp_path / "a.jsonl", [
        _assistant("model-a", "2026-08-02T23:59:59Z", 10, 0, 0, 0),
        _assistant("model-a", "2026-08-01T00:00:00Z", 20, 0, 0, 0),
        _assistant("model-b", "2026-08-02T12:00:00Z", 5, 5, 0, 0),
    ])

    out = native_usage(scan_files([main]))

    daily = out["daily"]
    assert [d["date"] for d in daily] == ["2026-08-01", "2026-08-02"]
    aug1 = daily[0]
    assert aug1["totalTokens"] == 20
    assert aug1["inputTokens"] == 20
    assert aug1["outputTokens"] == 0
    aug2 = daily[1]
    # 10 + 5 + 5 = 20
    assert aug2["totalTokens"] == 20
    assert aug2["outputTokens"] == 5
    # per-day slots carry the full token shape
    for slot in daily:
        assert set(slot) >= {
            "date", "totalTokens", "inputTokens", "outputTokens",
            "cacheCreationTokens", "cacheReadTokens", "totalCost",
        }


def test_zero_usage_entries_never_become_models(tmp_path):
    # Claude Code emits assistant entries with model "<synthetic>" for
    # non-API responses (error bubbles, interrupt notices).  They carry an
    # all-zero usage block; they must not appear as a model anywhere.
    main = _write_jsonl(tmp_path / "a.jsonl", [
        {"type": "assistant", "cwd": "D:/p", "timestamp": "2026-08-01T10:00:00Z",
         "message": {"model": "<synthetic>", "usage": {
             "input_tokens": 0, "output_tokens": 0,
             "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}}},
        _assistant("model-a", "2026-08-01T10:00:05Z", 10, 0, 0, 0),
    ])

    out = native_usage(scan_files([main]))

    assert [m["modelName"] for m in out["models"]] == ["model-a"]
    assert out["totals"]["totalTokens"] == 10


def test_native_usage_tolerates_unavailable_token_counters(tmp_path):
    main = _write_jsonl(tmp_path / "a.jsonl", [
        {"type": "assistant", "cwd": "D:/p", "timestamp": "2026-08-01T10:00:00Z",
         "message": {"id": "msg_bad_usage", "model": "model-a", "usage": {
             "input_tokens": None,
             "output_tokens": "not-a-number",
             "cache_creation_input_tokens": "12",
             "cache_read_input_tokens": 3,
         }}},
    ])

    out = native_usage(scan_files([main]))

    assert out["totals"] == {
        "totalTokens": 15,
        "inputTokens": 0,
        "outputTokens": 0,
        "cacheCreationTokens": 12,
        "cacheReadTokens": 3,
        "totalCost": 0.0,
    }
    assert out["models"][0]["modelName"] == "model-a"
    assert out["daily"][0]["totalTokens"] == 15


def test_native_usage_without_timestamp_counts_in_totals_not_daily(tmp_path):
    main = _write_jsonl(tmp_path / "a.jsonl", [
        {"type": "assistant", "cwd": "D:/p", "message": {
            "model": "model-a", "usage": {
                "input_tokens": 11, "output_tokens": 0,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}}},
        _assistant("model-a", "2026-08-01T00:00:00Z", 9, 0, 0, 0),
    ])

    out = native_usage(scan_files([main]))

    assert out["totals"]["totalTokens"] == 20
    assert len(out["daily"]) == 1
    assert out["daily"][0]["totalTokens"] == 9


def test_native_usage_empty_scans():
    out = native_usage([])
    assert out["totals"]["totalTokens"] == 0
    assert out["models"] == []
    assert out["daily"] == []


def test_native_usage_pricing_blended_with_average_fallback(tmp_path):
    # price for model-a only; model-b must fall back to the blended average
    # of the PRICED universe (priced cost / priced tokens — the standard
    # weighted average, not diluted by unpriced volume).
    main = _write_jsonl(tmp_path / "a.jsonl", [
        _assistant("model-a", "2026-08-01T10:00:00Z", 1000, 0, 0, 0),
        _assistant("model-b", "2026-08-02T10:00:00Z", 100, 0, 0, 0),
    ])
    scans = scan_files([main])

    out = native_usage(scans, pricing={"model-a": 0.001})

    # model-a: 1000 * 0.001 = 1.0
    a = next(m for m in out["models"] if m["modelName"] == "model-a")
    assert a["cost"] == 1.0
    # avg unit price = 1.0 / 1000 priced tokens (model-a only)
    avg = 1.0 / 1000
    b = next(m for m in out["models"] if m["modelName"] == "model-b")
    assert b["cost"] == round(100 * avg, 6)
    # totals cost = sum of model costs
    assert out["totals"]["totalCost"] == round(1.0 + 100 * avg, 6)
    # daily slots priced with the same table
    d1 = next(d for d in out["daily"] if d["date"] == "2026-08-01")
    assert d1["totalCost"] == 1.0
    d2 = next(d for d in out["daily"] if d["date"] == "2026-08-02")
    assert d2["totalCost"] == round(100 * avg, 6)


def test_explicit_zero_price_is_honored_not_fallback(tmp_path):
    # ccusage sometimes reports a model at $0 (free, or missing from its
    # LiteLLM table).  A price of 0.0 present in the table is an explicit
    # price — the model must be billed 0, never the blended fallback.
    main = _write_jsonl(tmp_path / "a.jsonl", [
        _assistant("free-model", "2026-08-01T10:00:00Z", 500, 0, 0, 0),
        _assistant("model-a", "2026-08-01T11:00:00Z", 1000, 0, 0, 0),
    ])

    out = native_usage(scan_files([main]), pricing={"free-model": 0.0, "model-a": 0.001})

    free = next(m for m in out["models"] if m["modelName"] == "free-model")
    assert free["cost"] == 0.0
    a = next(m for m in out["models"] if m["modelName"] == "model-a")
    assert a["cost"] == 1.0
    assert out["totals"]["totalCost"] == 1.0


def test_native_usage_supports_token_type_rates_without_missing_model_fallback(tmp_path):
    main = _write_jsonl(tmp_path / "a.jsonl", [
        _assistant("priced", "2026-08-01T10:00:00Z", 100, 10, 20, 30),
        _assistant("unpriced", "2026-08-01T10:01:00Z", 100, 0, 0, 0),
    ])

    out = native_usage(scan_files([main]), pricing={
        "priced": {
            "input": 0.01, "cacheRead": 0.001,
            "cacheCreation": 0.0125, "output": 0.1,
        },
    }, fallback_missing=False)

    priced = next(row for row in out["models"] if row["modelName"] == "priced")
    unpriced = next(row for row in out["models"] if row["modelName"] == "unpriced")
    # 100 input * .01 + 30 cached * .001 + 20 writes * .0125 + 10 output * .1
    assert priced["cost"] == 2.28
    assert unpriced["cost"] == 0.0
    assert out["totals"]["totalCost"] == 2.28


def test_summarize_filter_stats_describe_task_population(tmp_path):
    # Precedence: toolResult > isMeta > injected-prefix > task.
    main = _write_jsonl(tmp_path / "slug" / "s1.jsonl", [
        _user("2026-08-01T10:00:00Z"),                                     # task
        {"type": "user", "timestamp": "2026-08-01T10:00:01Z",
         "message": {"role": "user", "content": "tool out"},
         "toolUseResult": {"stdout": "..."}},                              # toolResult
        {"type": "user", "timestamp": "2026-08-01T10:00:02Z", "isMeta": True,
         "message": {"role": "user", "content": "caveat"}},                # isMeta
        {"type": "user", "timestamp": "2026-08-01T10:00:03Z",
         "message": {"role": "user",
                     "content": "<command-name>/compact</command-name>"}},  # injected
        _user("2026-08-01T10:00:04Z"),                                     # task
    ])
    sub = _write_jsonl(tmp_path / "slug" / "s1" / "subagents" / "agent-x.jsonl", [
        _user("2026-08-01T10:05:00Z", cwd="D:/p/wt"),  # must NOT inflate stats
    ])

    res = summarize(scan_files([main, sub]))

    fs = res["filterStats"]
    assert fs == {
        "userEntries": 5,   # main file only; subagent excluded
        "toolResult": 1,
        "isMeta": 1,
        "injected": 1,
        "tasks": 2,
    }
    assert res["totalTasks"] == fs["tasks"]


def test_summarize_filter_stats_list_content_injection(tmp_path):
    # task-notification placeholder arriving as list-shaped content counts
    # as injected, not as a task.
    main = _write_jsonl(tmp_path / "a.jsonl", [
        {"type": "user", "timestamp": "2026-08-01T10:00:00Z",
         "message": {"role": "user", "content": [
             {"type": "text", "text": "<task-notification>done</task-notification>"}]}},
    ])

    res = summarize(scan_files([main]))

    assert res["filterStats"]["injected"] == 1
    assert res["filterStats"]["tasks"] == 0
