"""
generate_statusboard.py
=======================

CLI entrypoint. Runs all collectors and writes statusboard.json.

Usage:
    python collector/generate_statusboard.py                 # writes ./statusboard.json
    python collector/generate_statusboard.py --out path.json # writes to custom path
    python collector/generate_statusboard.py --watch         # regenerate on JSONL change
    python collector/generate_statusboard.py --reconcile     # refresh ccusage cache first

Data flow (A3, 2026-08-31):
    cached JSONL session scans -> native totals/models/daily -> aggregate
    ccusage cache -> pricing (per-model unit prices) + cross-check totals

The rebuild critical path NEVER runs the ccusage CLI — it is an
O(all-data) external process (28–32 s per call at ~283 MB) that froze the
dashboard during active use. Unchanged sessions are reused from a local
SQLite cache; new or changed sessions refresh their individual snapshots.
ccusage is reconciled in the background instead (see reconcile.py); its cached
output of any age still supplies pricing, and a missing cache simply prices
everything at 0 with
`meta.pricingSource = "none"`.
"""

from __future__ import annotations

import argparse
import json
import sys
import threading
import time
from pathlib import Path
from typing import TYPE_CHECKING, Any, Dict, List, Mapping, Optional, cast

# Allow `python collector/generate_statusboard.py` from project root.
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector import (  # noqa: E402
    aggregator,
    codex_parser,
    codex_pricing,
    jsonl_parser,
    native_usage,
    reconcile,
)
from collector.advanced import build as build_advanced  # noqa: E402
from collector.watcher import watch_loop  # noqa: E402

if TYPE_CHECKING:
    from collector.contracts import (
        FilterStats,
        AgentDescriptor,
        ModelUsageRow,
        PricingInfo,
        StatusboardArtifact,
        StatusboardMeta,
    )

DEFAULT_OUT = Path(__file__).resolve().parent.parent / "statusboard.json"
CCUSAGE_CACHE_PATH = Path(__file__).resolve().parent.parent / ".ccusage_cache.json"
_publish_lock = threading.Lock()

# Sentinel (status report §5.4): the task definition filters system-injected
# user-shaped entries by prefix/regex heuristics against an unversioned,
# schema-less upstream format.  If the injected share among non-tool-result
# user entries jumps past this threshold, the format has probably shifted and
# the filter is silently over- or under-matching.  Warn loudly at build time;
# the distribution itself ships in the artifact as `tasks.filterStats`.
SENTINEL_INJECTED_SHARE = 0.55


def _warn_injection_share(filter_stats: Optional["FilterStats"]) -> None:
    if not filter_stats:
        return
    injected = filter_stats.get("isMeta", 0) + filter_stats.get("injected", 0)
    non_tool = injected + filter_stats.get("tasks", 0)
    if non_tool <= 0:
        return
    share = injected / non_tool
    if share > SENTINEL_INJECTED_SHARE:
        print(
            f"[sentinel] WARNING: injected share among non-tool-result user "
            f"entries is {share:.0%} ({injected}/{non_tool}) — above the "
            f"{SENTINEL_INJECTED_SHARE:.0%} baseline.  The upstream JSONL "
            f"format may have changed; inspect tasks.filterStats.",
            file=sys.stderr,
        )


def _build_meta(pricing_info: Optional["PricingInfo"],
                native_models: List["ModelUsageRow"]) -> "StatusboardMeta":
    """Provenance metadata (status report §5.3): what is fresh by
    construction (everything native) vs. what leans on ccusage (pricing),
    plus the signed native-vs-ccusage totals cross-check.

    The cross-check compares only models that exist natively: ccusage's
    daily rollup also covers other agents' session logs (~/.codex →
    gpt-*/codex-* models, ~5% of its volume here), which would otherwise
    mask the real gap.  The excluded volume is reported separately."""
    prices: Optional[Dict[str, float]] = (
        pricing_info.get("prices") if pricing_info else None)
    as_of = pricing_info.get("asOf") if pricing_info else None
    model_tokens: Dict[str, int] = (
        pricing_info.get("modelTokens") if pricing_info else None) or {}
    native_names = {m["modelName"] for m in native_models}
    cc_total = sum(v for k, v in model_tokens.items() if k in native_names) or None
    cc_other = sum(v for k, v in model_tokens.items()
                   if k not in native_names) or None
    native_total = sum(m["totalTokens"] for m in native_models)
    matched_native_total = sum(
        m["totalTokens"] for m in native_models if m["modelName"] in model_tokens
    )
    diff = None
    if prices and cc_total:
        diff = round((matched_native_total - cc_total) / cc_total * 100, 2)
    # Share of the native token volume covered by a model-level price.
    # A 0.0 price in the table counts as covered (explicit free/unknown
    # pricing per ccusage); models absent from the table are the gap.
    coverage = None
    if prices and native_total:
        priced = sum(m["totalTokens"] for m in native_models
                     if m["modelName"] in prices)
        coverage = round(priced / native_total, 4)
    return cast("StatusboardMeta", {
        "pricingSource": "ccusage" if prices else "none",
        "pricingAsOf": as_of,
        "pricingCoverage": coverage,
        "ccusageReconciledAt": as_of,
        "ccusageTotalTokens": cc_total,
        "ccusageOtherAgentsTokens": cc_other,
        "totalTokensDiffPct": diff,
    })


def _build_codex_meta(native_models: List["ModelUsageRow"],
                      pricing_info: Mapping[str, Any]) -> "StatusboardMeta":
    """Describe the local Codex API-equivalent pricing estimate."""
    coverage = codex_pricing.pricing_coverage(
        native_models, pricing_info.get("prices")
    )
    return cast("StatusboardMeta", {
        "pricingSource": "openai-api" if coverage else "none",
        "pricingAsOf": pricing_info.get("asOf") if coverage else None,
        "pricingCoverage": coverage,
        "ccusageReconciledAt": None,
        "ccusageTotalTokens": None,
        "ccusageOtherAgentsTokens": None,
        "totalTokensDiffPct": None,
    })


def _build_combined_meta(claude_meta: "StatusboardMeta",
                         codex_meta: "StatusboardMeta",
                         claude_tokens: int, codex_tokens: int) -> "StatusboardMeta":
    """Keep the distinct pricing provenance visible in the default view."""
    total_tokens = claude_tokens + codex_tokens
    priced_tokens = (
        claude_tokens * float(claude_meta.get("pricingCoverage") or 0)
        + codex_tokens * float(codex_meta.get("pricingCoverage") or 0)
    )
    sources = {claude_meta["pricingSource"], codex_meta["pricingSource"]} - {"none"}
    source = "mixed" if len(sources) > 1 else (next(iter(sources)) if sources else "none")
    return cast("StatusboardMeta", {
        "pricingSource": source,
        "pricingAsOf": codex_meta.get("pricingAsOf") if codex_meta["pricingSource"] != "none"
        else claude_meta.get("pricingAsOf"),
        # `None` distinguishes no available price source from a known 0%
        # model coverage figure.
        "pricingCoverage": round(priced_tokens / total_tokens, 4) if total_tokens and sources else None,
        "ccusageReconciledAt": claude_meta.get("ccusageReconciledAt"),
        "ccusageTotalTokens": claude_meta.get("ccusageTotalTokens"),
        "ccusageOtherAgentsTokens": claude_meta.get("ccusageOtherAgentsTokens"),
        "totalTokensDiffPct": claude_meta.get("totalTokensDiffPct"),
    })


def _build_payload(scans: List[jsonl_parser.FileScan],
                   usage: "Any") -> "StatusboardArtifact":
    """Build one artifact body from a single adapter's scans and rollups."""
    jsonl = jsonl_parser.summarize(scans, file_costs=usage["fileCosts"])
    _warn_injection_share(jsonl.get("filterStats"))
    advanced = build_advanced(scans, totals=usage["totals"], jsonl_summary=jsonl)
    return aggregator.aggregate(
        usage["totals"], usage["models"], usage["daily"], jsonl,
        advanced=advanced,
    )


def _mark_unpriced_codex_models(
    codex_models: List["ModelUsageRow"],
    payloads: List[Dict[str, Any]],
    exact_prices: Mapping[str, Any],
) -> None:
    """Mark model rows with Codex tokens but no exact published rate.

    This distinguishes unknown pricing from a legitimately free, explicitly
    zero-priced model. Apply after recovery merging so the combined model rows
    receive the same signal as the Codex-only breakdown.
    """
    unpriced_names = {
        str(row["modelName"])
        for row in codex_models
        if int(row.get("totalTokens", 0) or 0) > 0
        and row.get("modelName") not in exact_prices
    }
    if not unpriced_names:
        return
    for payload in payloads:
        for row in payload.get("models", []):
            if isinstance(row, dict) and row.get("modelName") in unpriced_names:
                row["hasUnpricedUsage"] = True


def _agent_catalog() -> List["AgentDescriptor"]:
    """The UI rail's source-of-truth, including intentionally inert cards."""
    return [
        {
            "id": "claude-code", "label": "Claude Code",
            "state": "connected", "source": "Claude session JSONL",
        },
        {
            "id": "codex", "label": "Codex",
            "state": "connected", "source": "Codex session JSONL",
        },
        {
            "id": "gemini-cli", "label": "Gemini CLI",
            "state": "placeholder", "source": "Adapter not connected",
        },
        {
            "id": "aider", "label": "Aider",
            "state": "placeholder", "source": "Adapter not connected",
        },
    ]


def build_statusboard(jsonl_root: Optional[Path] = None,
                      cache_path: Optional[Path] = None) -> "StatusboardArtifact":
    """Run Claude Code and Codex collectors and return their unified artifact.

    ``jsonl_root`` remains the Claude test/CLI override.  Supplying it makes
    the build deliberately hermetic (no unrelated local Codex history leaks
    into a fixture/custom-root build); the normal launcher passes no override
    and reads both well-known directories.
    """
    t0 = time.monotonic()
    print("[1/4] jsonl: scanning Claude Code + Codex sessions ...", file=sys.stderr)
    explicit_cache_path = cache_path is not None
    cache_path = cache_path or CCUSAGE_CACHE_PATH
    codex_pricing_cache_path = cache_path.with_name(".openai_pricing_cache.json")
    # In the normal launcher, ccusage and session scan caches share the
    # persistent user data directory. Explicit fixture roots stay hermetic
    # unless the caller also supplied a cache path.
    scan_cache_path = (
        cache_path.with_name(".session_scan_cache.sqlite3")
        if jsonl_root is None or explicit_cache_path else None
    )
    if scan_cache_path is None:
        claude_scans = jsonl_parser.scan_all(jsonl_root)
    else:
        claude_scans = jsonl_parser.scan_all(jsonl_root, cache_path=scan_cache_path)
    if jsonl_root is not None:
        codex_scans = []
    elif scan_cache_path is None:
        codex_scans = codex_parser.scan_all()
    else:
        codex_scans = codex_parser.scan_all(cache_path=scan_cache_path)
    t1 = time.monotonic()

    print("[2/4] native usage rollups (Claude ccusage + Codex OpenAI price caches) ...",
          file=sys.stderr)
    pricing_info = reconcile.load_pricing(cache_path)
    codex_pricing_info = codex_pricing.load_pricing(codex_pricing_cache_path)
    claude_usage = native_usage.native_usage(
        claude_scans, pricing=pricing_info.get("prices") if pricing_info else None)
    # Codex sessions do not include invoices.  Use published OpenAI API rates
    # by token type as an explicitly labelled API-equivalent estimate; unknown
    # internal aliases remain unpriced rather than inheriting Claude rates.
    codex_usage = native_usage.native_usage(
        codex_scans, pricing=codex_pricing_info["prices"], fallback_missing=False)
    usage = native_usage.merge_usage_rollups([claude_usage, codex_usage])

    print("[3/4] advanced analytics ...", file=sys.stderr)
    print("[4/4] aggregating ...", file=sys.stderr)
    payload = _build_payload(claude_scans + codex_scans, usage)
    claude_payload = _build_payload(claude_scans, claude_usage)
    claude_payload["meta"] = _build_meta(pricing_info, claude_usage["models"])
    codex_payload = _build_payload(codex_scans, codex_usage)
    codex_payload["meta"] = _build_codex_meta(
        codex_usage["models"], codex_pricing_info
    )

    recovered_claude = None
    if jsonl_root is None:
        from collector.recovered_history import (
            load_recovered_claude,
            merge_payloads,
        )

        recovered_claude = load_recovered_claude(
            cache_path, DEFAULT_OUT, claude_payload, current_all=payload
        )
        if recovered_claude is not None:
            claude_payload = merge_payloads(recovered_claude, claude_payload)
            payload = merge_payloads(recovered_claude, payload)
            print(
                f"[recovery] restored "
                f"{len(recovered_claude['sessions'])} historical Claude sessions, "
                f"{recovered_claude['summary']['totalTokens']:,} tokens from "
                f"{DEFAULT_OUT.name}",
                file=sys.stderr,
            )

    payload["meta"] = _build_combined_meta(
        claude_payload["meta"], codex_payload["meta"],
        claude_usage["totals"]["totalTokens"], codex_usage["totals"]["totalTokens"],
    )
    if recovered_claude is not None:
        # The archive has no per-model-per-day breakdown for a fresh ccusage
        # comparison; avoid displaying the current-only delta as a total delta.
        payload["meta"]["pricingAsOf"] = "mixed"

    # Recovery may add historical Claude model rows to the combined payload;
    # mark unknown Codex pricing only after that merge, in both model lists.
    _mark_unpriced_codex_models(
        codex_usage["models"], [codex_payload, payload],
        codex_pricing_info["prices"],
    )
    payload["agents"] = _agent_catalog()
    payload["agentData"] = {
        "claude-code": claude_payload,
        "codex": codex_payload,
    }
    t2 = time.monotonic()

    print(
        f"[timing] scan={t1 - t0:.2f}s aggregate={t2 - t1:.2f}s "
        f"total={t2 - t0:.2f}s pricing={payload['meta']['pricingSource']}",
        file=sys.stderr,
    )
    return payload


def write_statusboard(out_path: Path, payload: Mapping[str, Any],
                      pretty: bool = False) -> None:
    """Atomically write statusboard.json.

    Writes go through a `*.tmp` sibling and are renamed with os.replace so
    concurrent readers (the dashboard polling every 5 s) never see a partial
    file.  The artifact is a machine product — compact by default, `--pretty`
    for human inspection.
    """
    import os
    import tempfile
    out_path.parent.mkdir(parents=True, exist_ok=True)
    if pretty:
        text = json.dumps(payload, indent=2, ensure_ascii=False)
    else:
        text = json.dumps(payload, separators=(",", ":"), ensure_ascii=False)

    # Each writer needs its own temporary file: the watcher and the pricing
    # reconciler can publish concurrently. Keep it beside the artifact so the
    # final rename remains atomic on the same filesystem.
    with tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", dir=out_path.parent,
        prefix=out_path.name + ".", suffix=".tmp", delete=False,
    ) as handle:
        tmp = Path(handle.name)
        handle.write(text)
    try:
        # Windows can reject simultaneous replacements of the same target,
        # even when each writer owns a different temporary file.
        with _publish_lock:
            os.replace(tmp, out_path)
    finally:
        tmp.unlink(missing_ok=True)

    s = payload.get("summary", {})
    meta = payload.get("meta", {})
    top = s.get("mostUsedModel") or {}
    diff = meta.get("totalTokensDiffPct")
    diff_label = f"{diff:+.2f}%" if isinstance(diff, (int, float)) else "n/a"
    print(
        f"\n  -> wrote {out_path}\n"
        f"     totalTokens = {s.get('totalTokens'):,}"
        f" (vs ccusage {diff_label})\n"
        f"     totalTasks  = {s.get('totalTasks')}\n"
        f"     totalTime   = {s.get('totalTimeHuman')}\n"
        f"     avgTask     = {s.get('averageTaskHuman')}\n"
        f"     topModel    = {top.get('modelName')}\n"
        f"     pricing     = {meta.get('pricingSource')}"
        f" as of {meta.get('pricingAsOf') or 'never'}"
    )


def main() -> int:
    p = argparse.ArgumentParser(description="Build coding-agent statusboard.json")
    p.add_argument("--out", type=Path, default=DEFAULT_OUT, help="Output path")
    p.add_argument(
        "--watch",
        action="store_true",
        help="Re-run on Claude Code or Codex JSONL changes",
    )
    p.add_argument(
        "--once",
        action="store_true",
        help="Run once and exit (default if --watch not given)",
    )
    p.add_argument(
        "--pretty",
        action="store_true",
        help="Write statusboard.json indented (for human inspection)",
    )
    p.add_argument(
        "--reconcile",
        action="store_true",
        help="Refresh ccusage (serial) and OpenAI rates (in parallel) before building",
    )
    args = p.parse_args()
    out_path = args.out.expanduser()
    cache_path = out_path.resolve().parent / ".ccusage_cache.json"
    codex_pricing_cache_path = cache_path.with_name(".openai_pricing_cache.json")

    if args.reconcile:
        # Start the bounded OpenAI docs fetch independently so it can finish
        # while ccusage spends up to five minutes reconciling. The fetch lives
        # in a daemon worker and has its own short network timeout.
        pricing_refresh = threading.Thread(
            target=codex_pricing.refresh_catalog,
            args=(codex_pricing_cache_path,),
            kwargs={"force": True},
            name="openai-pricing-manual-refresh",
            daemon=True,
        )
        pricing_refresh.start()
        reconcile.refresh(cache_path)
        pricing_refresh.join(timeout=codex_pricing.NETWORK_TIMEOUT_SECONDS + 2)

    payload = build_statusboard(cache_path=cache_path)
    write_statusboard(out_path, payload, pretty=args.pretty)

    if not args.watch:
        return 0

    # Shared polling watcher (see collector/watcher.py).  Rebuild failures
    # are swallowed inside the loop so one bad cycle can't kill it.
    print("[watch] watching Claude Code + Codex session logs ...", file=sys.stderr)

    rebuild_lock = threading.Lock()

    def rebuild() -> None:
        # The file watcher and both background pricing refreshers may wake at
        # once. Serialize each complete snapshot so an older scan cannot
        # publish after a newer one.
        with rebuild_lock:
            payload = build_statusboard(cache_path=cache_path)
            write_statusboard(out_path, payload, pretty=args.pretty)

    # Independent background workers: ccusage for Claude reconciliation and
    # OpenAI's official model pricing catalog for Codex API-equivalent rates.
    reconcile.spawn_reconciler(cache_path, on_refresh=rebuild)
    codex_pricing.spawn_catalog_refresher(
        codex_pricing_cache_path, out_path, on_refresh=rebuild,
    )

    try:
        watch_loop(rebuild, interval=3.0, cooldown=10.0)
    except KeyboardInterrupt:
        print("\n[watch] stopped.", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
