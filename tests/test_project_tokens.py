"""Tests for real per-project token accounting.

Regression: project tokens used to be estimated as
`files / filesScanned * ccusage_total`, which gave every single-file
project (e.g. worktrees) an identical fake number.  Tokens must come from
the JSONL `message.usage` records themselves, and cost must be priced per
model using unit prices derived from ccusage daily modelBreakdowns.
"""

import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector.aggregator import aggregate
from collector.ccusage_parser import daily_series, model_breakdown_from_daily, normalize_totals
from collector.jsonl_parser import parse_all, project_breakdown


def _aggregate(session_raw, daily_raw, jsonl_summary):
    return aggregate(
        normalize_totals(session_raw),
        model_breakdown_from_daily(daily_raw),
        daily_series(daily_raw),
        jsonl_summary,
    )


def _assistant(cwd: str, model: str, inp: int, out: int, cc: int, cr: int) -> dict:
    return {
        "type": "assistant",
        "cwd": cwd,
        "timestamp": "2026-08-01T10:00:00Z",
        "message": {
            "model": model,
            "usage": {
                "input_tokens": inp,
                "output_tokens": out,
                "cache_creation_input_tokens": cc,
                "cache_read_input_tokens": cr,
            },
        },
    }


def _user(cwd: str, ts: str) -> dict:
    return {"type": "user", "cwd": cwd, "timestamp": ts, "message": {"role": "user", "content": "hi"}}


def _write_jsonl(path: Path, entries: list) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(
        "\n".join(json.dumps(e) for e in entries) + "\n", encoding="utf-8"
    )
    return path


def test_project_breakdown_counts_one_api_response_once(tmp_path):
    # Multiple content blocks of a single API response share the same
    # message.id and each carry the full usage — count it only once.
    response_usage = {"input_tokens": 100, "output_tokens": 20,
                      "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}
    blocks = [
        {"type": "assistant", "cwd": "D:/proj/alpha", "timestamp": "2026-08-01T10:00:00Z",
         "message": {"id": "msg_1", "model": "model-a", "content": [{"type": "text", "text": "part1"}],
                     "usage": dict(response_usage)}},
        {"type": "assistant", "cwd": "D:/proj/alpha", "timestamp": "2026-08-01T10:00:01Z",
         "message": {"id": "msg_1", "model": "model-a", "content": [{"type": "tool_use", "id": "t1"}],
                     "usage": dict(response_usage)}},
    ]
    f = _write_jsonl(tmp_path / "a.jsonl", blocks)

    (rollup,) = project_breakdown([f])
    assert rollup["tokens"] == 120
    assert rollup["modelUsage"]["model-a"]["inputTokens"] == 100


def test_subagent_files_fold_into_parent_project(tmp_path):
    # Task-tool subagent logs live under <project>/<session>/subagents/ and
    # carry a worktree cwd.  They must not become their own project: their
    # tokens belong to the parent project, but their prompts are not user
    # tasks.
    slug = tmp_path / "proj-alpha-slug"
    session = "b62c29ae-2047-48b8-b70f-4975b44c3011"
    main = _write_jsonl(slug / f"{session}.jsonl", [
        _user("D:/proj/alpha", "2026-08-01T10:00:00Z"),
        _assistant("D:/proj/alpha", "model-a", 60, 40, 0, 0),
    ])
    sub = _write_jsonl(slug / session / "subagents" / "agent-x.jsonl", [
        _user("D:/proj/alpha/.claude/worktrees/agent-x", "2026-08-01T10:05:00Z"),
        _assistant("D:/proj/alpha/.claude/worktrees/agent-x", "model-b", 30, 20, 0, 0),
    ])
    other = _write_jsonl(tmp_path / "proj-beta-slug" / "u.jsonl", [
        _user("D:/proj/beta", "2026-08-01T11:00:00Z"),
    ])

    rollup = project_breakdown([main, sub, other])

    assert len(rollup) == 2
    alpha = next(p for p in rollup if p["projectPath"] == "D:/proj/alpha")
    assert alpha["tokens"] == 150
    assert alpha["tasks"] == 1  # subagent prompt is not a user task
    assert set(alpha["modelUsage"]) == {"model-a", "model-b"}


def test_parse_all_excludes_subagent_tasks(tmp_path):
    slug = tmp_path / "proj-alpha-slug"
    session = "b62c29ae-2047-48b8-b70f-4975b44c3011"
    _write_jsonl(slug / f"{session}.jsonl", [
        _user("D:/proj/alpha", "2026-08-01T10:00:00Z"),
        _assistant("D:/proj/alpha", "model-a", 60, 40, 0, 0),
    ])
    _write_jsonl(slug / session / "subagents" / "agent-x.jsonl", [
        _user("D:/proj/alpha/.claude/worktrees/agent-x", "2026-08-01T10:05:00Z"),
        _assistant("D:/proj/alpha/.claude/worktrees/agent-x", "model-b", 30, 20, 0, 0),
    ])

    res = parse_all(tmp_path)

    assert res["totalTasks"] == 1
    assert len(res["projects"]) == 1
    assert res["projects"][0]["tokens"] == 150

    # Hour-of-day buckets: 24 ints, task counted in its LOCAL hour, and the
    # subagent prompt (10:05Z) must not be counted.
    hourly = res["hourlyTasks"]
    assert len(hourly) == 24
    assert sum(hourly) == 1
    from datetime import datetime
    expect_hour = datetime.fromisoformat("2026-08-01T10:00:00+00:00").astimezone().hour
    assert hourly[expect_hour] == 1


def test_project_breakdown_sums_real_token_usage(tmp_path):
    f_a = _write_jsonl(tmp_path / "a.jsonl", [
        _user("D:/proj/alpha", "2026-08-01T10:00:00Z"),
        _assistant("D:/proj/alpha", "model-a", 100, 20, 30, 50),
        _assistant("D:/proj/alpha", "model-a", 10, 2, 0, 0),
    ])
    f_b = _write_jsonl(tmp_path / "b.jsonl", [
        _user("D:/proj/beta", "2026-08-01T11:00:00Z"),
        _assistant("D:/proj/beta", "model-b", 7, 3, 0, 40),
    ])

    rollup = project_breakdown([f_a, f_b])
    by_proj = {p["projectPath"]: p for p in rollup}

    alpha = by_proj["D:/proj/alpha"]
    beta = by_proj["D:/proj/beta"]

    # alpha: (100+20+30+50) + (10+2) = 212
    assert alpha["tokens"] == 212
    assert alpha["modelUsage"] == {
        "model-a": {
            "inputTokens": 110,
            "outputTokens": 22,
            "cacheCreationTokens": 30,
            "cacheReadTokens": 50,
        }
    }
    # beta: 7+3+0+40 = 50
    assert beta["tokens"] == 50
    assert beta["modelUsage"] == {
        "model-b": {
            "inputTokens": 7,
            "outputTokens": 3,
            "cacheCreationTokens": 0,
            "cacheReadTokens": 40,
        }
    }


def test_aggregator_uses_measured_tokens_and_model_prices():
    # Unit prices: model-a = 1.0 / 1000 = 0.001, model-b = 2.0 / 4000 = 0.0005
    daily_raw = {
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
    session_raw = {"totals": daily_raw["totals"]}

    jsonl_summary = {
        "totalTasks": 2,
        "totalActiveSeconds": 10,
        "filesScanned": 2,
        "dailyTasks": [],
        "dailyActive": [],
        "hourlyTasks": [0, 0, 0, 5],
        "projects": [
            {
                "project": "p1", "projectPath": "D:/p1",
                "files": 1, "tasks": 1, "activeSeconds": 5,
                "tokens": 1500,  # 1000 model-a + 500 model-b
                "modelUsage": {
                    "model-a": {"inputTokens": 1000, "outputTokens": 0,
                                "cacheCreationTokens": 0, "cacheReadTokens": 0},
                    "model-b": {"inputTokens": 0, "outputTokens": 0,
                                "cacheCreationTokens": 0, "cacheReadTokens": 500},
                },
            },
            {
                "project": "p2", "projectPath": "D:/p2",
                "files": 1, "tasks": 1, "activeSeconds": 5,
                "tokens": 200,
                "modelUsage": {
                    "model-unknown": {"inputTokens": 200, "outputTokens": 0,
                                      "cacheCreationTokens": 0, "cacheReadTokens": 0},
                },
            },
        ],
    }

    out = _aggregate(session_raw, daily_raw, jsonl_summary)
    projects = {p["project"]: p for p in out["projects"]}

    # Old file-share code would have given both projects 2500 (1/2 * 5000).
    assert projects["p1"]["tokens"] == 1500
    assert projects["p2"]["tokens"] == 200

    assert out["tasks"]["hourlyTasks"] == [0, 0, 0, 5]

    # p1 cost: 1000*0.001 + 500*0.0005 = 1.25
    assert projects["p1"]["cost"] == 1.25


def test_aggregator_falls_back_to_average_price_for_unknown_models():
    # Global average unit price = 3.0 / 5000 = 0.0006
    daily_raw = {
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
                ],
            }
        ],
        "totals": {"totalTokens": 5000, "inputTokens": 5000, "outputTokens": 0,
                   "cacheCreationTokens": 0, "cacheReadTokens": 0, "totalCost": 3.0},
    }
    session_raw = {"totals": daily_raw["totals"]}
    jsonl_summary = {
        "totalTasks": 1,
        "totalActiveSeconds": 5,
        "filesScanned": 1,
        "dailyTasks": [],
        "dailyActive": [],
        "projects": [
            {
                "project": "p2", "projectPath": "D:/p2",
                "files": 1, "tasks": 1, "activeSeconds": 5,
                "tokens": 200,
                "modelUsage": {
                    "model-unknown": {"inputTokens": 200, "outputTokens": 0,
                                      "cacheCreationTokens": 0, "cacheReadTokens": 0},
                },
            },
        ],
    }

    out = _aggregate(session_raw, daily_raw, jsonl_summary)
    assert out["projects"][0]["cost"] == round(200 * 0.0006, 4)
