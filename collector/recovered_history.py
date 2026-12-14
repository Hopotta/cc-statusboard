"""Merge a prior Claude-only artifact when its raw sessions are no longer present.

The recovery source is a statusboard snapshot, not fabricated JSONL. It can
restore the aggregate fields the snapshot actually retained, but not raw
prompts or exact per-task duration distributions.
"""

from __future__ import annotations

import copy
import json
import os
import sys
import tempfile
from pathlib import Path
from typing import Any, Dict, Optional

_TOKEN_TOTALS = ("total", "input", "output", "cacheCreation", "cacheRead")
_MODEL_TOTALS = (
    "totalTokens", "inputTokens", "outputTokens",
    "cacheCreationTokens", "cacheReadTokens", "cost",
)
_DAILY_TOTALS = (
    "tokens", "inputTokens", "outputTokens", "cacheCreationTokens",
    "cacheReadTokens", "cost", "tasks", "activeSeconds",
)
_PROJECT_TOTALS = ("tasks", "activeSeconds", "tokens", "cost", "files")


def _sum_rows(left, right, key: str, fields) -> list[dict[str, Any]]:
    rows = {row[key]: copy.deepcopy(row) for row in left}
    for incoming in right:
        row = rows.get(incoming[key])
        if row is None:
            rows[incoming[key]] = copy.deepcopy(incoming)
            continue
        for field in fields:
            row[field] = row.get(field, 0) + incoming.get(field, 0)
    return list(rows.values())


def _human_duration(seconds: int) -> str:
    if seconds <= 0:
        return "0m"
    hours, remainder = divmod(int(seconds), 3600)
    minutes = remainder // 60
    if hours and minutes:
        return f"{hours}h {minutes}m"
    if hours:
        return f"{hours}h"
    return f"{minutes}m"


def _consistent_snapshot(artifact: Dict[str, Any]) -> bool:
    try:
        total = artifact["summary"]["totalTokens"]
        token_total = artifact["tokens"]["total"]
        model_total = sum(row["totalTokens"] for row in artifact["models"])
        daily_total = sum(row["tokens"] for row in artifact["dailyActivity"])
        session_total = sum(row["tokens"] for row in artifact["sessions"])
        return (
            total > 0
            and total == token_total == model_total == daily_total == session_total
            and len({row["sessionId"] for row in artifact["sessions"]})
            == len(artifact["sessions"])
        )
    except (KeyError, TypeError, ValueError):
        return False


def safe_to_merge(archived: Dict[str, Any], current: Dict[str, Any]) -> bool:
    """Only import a self-consistent snapshot with no session/date overlap."""
    if not _consistent_snapshot(archived) or not _consistent_snapshot(current):
        return False
    old_sessions = {row["sessionId"] for row in archived["sessions"]}
    new_sessions = {row["sessionId"] for row in current["sessions"]}
    old_dates = {row["date"] for row in archived["dailyActivity"]}
    new_dates = {row["date"] for row in current["dailyActivity"]}
    return not (old_sessions & new_sessions or old_dates & new_dates)


def _read_json(path: Path) -> Optional[Dict[str, Any]]:
    try:
        value = json.loads(path.read_text(encoding="utf-8"))
        return value if isinstance(value, dict) else None
    except (OSError, ValueError):
        return None


def _write_json_atomic(path: Path, value: Dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", dir=path.parent,
        prefix=path.name + ".", suffix=".tmp", delete=False,
    ) as handle:
        temp_path = Path(handle.name)
        json.dump(value, handle, separators=(",", ":"), ensure_ascii=False)
    try:
        os.replace(temp_path, path)
    finally:
        temp_path.unlink(missing_ok=True)


def load_recovered_claude(
    cache_path: Path,
    previous_artifact_path: Path,
    current_claude: Dict[str, Any],
    current_all: Optional[Dict[str, Any]] = None,
) -> Optional[Dict[str, Any]]:
    """Load or bootstrap the local archive, refusing any possible double count."""
    archive_path = cache_path.with_name(".recovered_claude_history.json")
    envelope = _read_json(archive_path)
    if envelope is None:
        previous = _read_json(previous_artifact_path)
        archived = ((previous or {}).get("agentData") or {}).get("claude-code")
        if not isinstance(archived, dict) or not safe_to_merge(archived, current_claude):
            return None
        if current_all is not None:
            all_ids = {row.get("sessionId") for row in current_all.get("sessions", [])}
            if all_ids & {row.get("sessionId") for row in archived.get("sessions", [])}:
                return None
        envelope = {
            "source": str(previous_artifact_path.name),
            "sourceGeneratedAt": (previous or {}).get("generatedAt"),
            "artifact": archived,
        }
        try:
            _write_json_atomic(archive_path, envelope)
        except OSError as exc:
            print(f"[recovery] couldn't preserve old Claude snapshot: {exc}",
                  file=sys.stderr)
            return None

    archived = envelope.get("artifact")
    if not isinstance(archived, dict) or not safe_to_merge(archived, current_claude):
        print("[recovery] old Claude snapshot overlaps current sessions/dates; "
              "skipping it to avoid duplicate totals", file=sys.stderr)
        return None
    if current_all is not None:
        all_ids = {row.get("sessionId") for row in current_all.get("sessions", [])}
        if all_ids & {row.get("sessionId") for row in archived.get("sessions", [])}:
            print("[recovery] old Claude session IDs overlap current report; "
                  "skipping archive", file=sys.stderr)
            return None
    return archived


def _merge_tool_usage(old: Dict[str, Any], new: Dict[str, Any]) -> Dict[str, Any]:
    def add_counts(left, right):
        counts = {row["name"]: row["count"] for row in left}
        for row in right:
            counts[row["name"]] = counts.get(row["name"], 0) + row["count"]
        return [{"name": name, "count": count}
                for name, count in sorted(counts.items(),
                                          key=lambda item: (-item[1], item[0]))]

    tools = add_counts(old.get("tools", []), new.get("tools", []))
    by_project: Dict[str, list] = {}
    for source in (old.get("byProject", {}), new.get("byProject", {})):
        for project, rows in source.items():
            by_project[project] = add_counts(by_project.get(project, []), rows)
    return {
        "tools": tools,
        "byProject": by_project,
        "total": sum(row["count"] for row in tools),
        "uniqueTools": len(tools),
    }


def merge_payloads(archived: Dict[str, Any], current: Dict[str, Any]) -> Dict[str, Any]:
    """Combine summary-only history with a current artifact, preserving facts."""
    merged = copy.deepcopy(current)
    old_tokens, new_tokens = archived["tokens"], current["tokens"]
    merged["tokens"] = {
        **{field: old_tokens.get(field, 0) + new_tokens.get(field, 0)
           for field in _TOKEN_TOTALS},
        "cost": old_tokens.get("cost", 0) + new_tokens.get("cost", 0),
    }
    total_tokens = merged["tokens"]["total"]

    models = _sum_rows(archived["models"], current["models"],
                       "modelName", _MODEL_TOTALS)
    models.sort(key=lambda row: (-row["totalTokens"], row["modelName"]))
    for row in models:
        row["sharePct"] = round(100 * row["totalTokens"] / total_tokens, 1) if total_tokens else 0
    merged["models"] = models

    daily = _sum_rows(archived["dailyActivity"], current["dailyActivity"],
                      "date", _DAILY_TOTALS)
    daily.sort(key=lambda row: row["date"])
    merged["dailyActivity"] = daily

    projects = _sum_rows(
        archived["projects"], current["projects"],
        "projectPath", _PROJECT_TOTALS,
    )
    for row in projects:
        row["activeHuman"] = _human_duration(row["activeSeconds"])
        row["averageSeconds"] = int(row["activeSeconds"] / row["tasks"]) if row["tasks"] else 0
    projects.sort(key=lambda row: (-row["tokens"], row["project"]))
    merged["projects"] = projects

    sessions = copy.deepcopy(archived["sessions"]) + copy.deepcopy(current["sessions"])
    sessions.sort(key=lambda row: row.get("lastTs") or "", reverse=True)
    merged["sessions"] = sessions

    total_tasks = archived["summary"]["totalTasks"] + current["summary"]["totalTasks"]
    total_time = archived["summary"]["totalTime"] + current["summary"]["totalTime"]
    total_cost = merged["tokens"]["cost"]
    average_task = int(total_time / total_tasks) if total_tasks else 0
    most_used = models[0] if models else None
    merged["summary"] = {
        "totalTokens": total_tokens,
        "totalTasks": total_tasks,
        "totalTime": total_time,
        "totalTimeHuman": _human_duration(total_time),
        "averageTask": average_task,
        "averageTaskHuman": _human_duration(average_task),
        "mostUsedModel": ({
            "modelName": most_used["modelName"],
            "totalTokens": most_used["totalTokens"],
            "sharePct": most_used["sharePct"],
        } if most_used else None),
        "totalCost": total_cost,
    }

    old_tasks, new_tasks = archived["tasks"], current["tasks"]
    hourly = old_tasks.get("hourlyTasks", [])
    new_hourly = new_tasks.get("hourlyTasks", [])
    hourly = [
        (hourly[i] if i < len(hourly) else 0)
        + (new_hourly[i] if i < len(new_hourly) else 0)
        for i in range(max(len(hourly), len(new_hourly)))
    ]
    filters = {}
    for source in (old_tasks.get("filterStats") or {}, new_tasks.get("filterStats") or {}):
        for key, count in source.items():
            filters[key] = filters.get(key, 0) + count
    busiest = max(daily, key=lambda row: row.get("tasks", 0), default=None)
    merged["tasks"] = {
        "total": total_tasks,
        "activeSeconds": total_time,
        "activeHuman": _human_duration(total_time),
        "averageSeconds": average_task,
        "averageHuman": _human_duration(average_task),
        "longestSeconds": max(old_tasks.get("longestSeconds", 0),
                               new_tasks.get("longestSeconds", 0)),
        "longestAverageSeconds": max(
            (row["averageSeconds"] for row in projects), default=0
        ),
        "busiestDay": busiest,
        "hourlyTasks": hourly,
        "filterStats": filters,
    }

    old_advanced, new_advanced = archived["advanced"], current["advanced"]
    old_timeline = old_advanced["workflowTimeline"]
    new_timeline = new_advanced["workflowTimeline"]
    timeline_sessions = copy.deepcopy(old_timeline.get("sessions", []))
    timeline_sessions.extend(copy.deepcopy(new_timeline.get("sessions", [])))
    timeline_sessions.sort(key=lambda row: row.get("lastEvent", ""), reverse=True)
    old_categories = old_advanced["promptCategories"]
    new_categories = new_advanced["promptCategories"]
    category_rows = _sum_rows(
        old_categories.get("categories", []), new_categories.get("categories", []),
        "slug", ("count",),
    )
    category_rows.sort(key=lambda row: row["slug"])
    category_total = sum(row["count"] for row in category_rows)
    for row in category_rows:
        row["sharePct"] = round(100 * row["count"] / category_total, 1) if category_total else 0

    old_durations = old_advanced["taskDurations"]
    new_durations = new_advanced["taskDurations"]
    old_eff = old_advanced.get("modelEfficiency") or {}
    new_eff = new_advanced.get("modelEfficiency") or {}
    cache_read = merged["tokens"]["cacheRead"]
    cache_creation = merged["tokens"]["cacheCreation"]
    prompt_tokens = (merged["tokens"]["input"] + cache_creation + cache_read)
    merged["advanced"] = {
        "toolUsage": _merge_tool_usage(old_advanced["toolUsage"],
                                        new_advanced["toolUsage"]),
        "workflowTimeline": {
            "sessions": timeline_sessions[:10],
            "count": old_timeline.get("count", 0) + new_timeline.get("count", 0),
        },
        "promptCategories": {
            "classifierVersion": new_categories.get("classifierVersion")
            or old_categories.get("classifierVersion"),
            "categories": category_rows,
            "total": category_total,
        },
        "taskDurations": {
            "longest": max(old_durations.get("longest", 0),
                            new_durations.get("longest", 0)),
            "count": old_durations.get("count", 0) + new_durations.get("count", 0),
            # Only percentile summaries exist in the old artifact; follow the
            # UI's multi-agent aggregation convention instead of inventing raw
            # durations from summary values.
            "p50": max(old_durations.get("p50", 0), new_durations.get("p50", 0)),
            "p90": max(old_durations.get("p90", 0), new_durations.get("p90", 0)),
        },
        "modelEfficiency": {
            "tokensPerTask": int(total_tokens / total_tasks) if total_tasks else 0,
            "costPerTask": total_cost / total_tasks if total_tasks else 0,
            "outputRatio": merged["tokens"]["output"] / total_tokens if total_tokens else 0,
            "cacheShare": cache_read / prompt_tokens if prompt_tokens else 0,
            "cacheReadTokens": cache_read,
            "cacheCreationTokens": cache_creation,
            "inputTokens": merged["tokens"]["input"],
            "totalTokens": total_tokens,
            "totalCost": total_cost,
        },
    }

    old_meta, new_meta = archived.get("meta") or {}, current.get("meta") or {}
    meta = copy.deepcopy(new_meta)
    old_coverage = old_meta.get("pricingCoverage")
    new_coverage = new_meta.get("pricingCoverage")
    if old_coverage is not None and new_coverage is not None:
        old_tokens = archived["summary"]["totalTokens"]
        new_tokens = current["summary"]["totalTokens"]
        denom = old_tokens + new_tokens
        meta["pricingCoverage"] = round(
            (old_coverage * old_tokens + new_coverage * new_tokens) / denom, 4
        ) if denom else None
    if old_meta.get("pricingAsOf") != new_meta.get("pricingAsOf"):
        meta["pricingAsOf"] = "mixed"
    # ccusage reconciliation has no per-model-per-day history for the archive,
    # so its current comparison cannot describe this merged historical total.
    meta["ccusageTotalTokens"] = None
    meta["ccusageOtherAgentsTokens"] = None
    meta["totalTokensDiffPct"] = None
    merged["meta"] = meta
    return merged
