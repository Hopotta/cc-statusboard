"""Persistent per-session cache for the JSONL collectors.

Session JSONL files are append-only in normal use.  We cache the completed
scan result for each file and reuse it while the file's size and mtime are
unchanged.  A changed session is rescanned and replaces its previous result;
new files are scanned and deleted files are evicted.  This keeps global
rollups derived from session facts instead of accumulating an error-prone
second copy of totals.

Raw prompt text is deliberately not written to the cache.  Only its current
classifier buckets are stored, alongside the content-free FileScan facts.
"""

from __future__ import annotations

import json
import sqlite3
import sys
import time
from collections import Counter
from datetime import datetime
from pathlib import Path
from typing import Callable, Dict, Iterable, List, Optional, Set, Tuple

from .jsonl_parser import FileScan

CACHE_SCHEMA_VERSION = 1
_TABLE = "file_scans"


def _classifier_version() -> int:
    # Import lazily: advanced imports FileScan and must not form an import
    # cycle while the collectors themselves are initializing.
    from .advanced import PROMPT_CLASSIFIER_VERSION

    return PROMPT_CLASSIFIER_VERSION


def _connect(path: Path) -> sqlite3.Connection:
    path.parent.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(path, timeout=10)
    try:
        db.execute("PRAGMA busy_timeout=10000")
        db.execute(
            f"CREATE TABLE IF NOT EXISTS {_TABLE} ("
            "source TEXT NOT NULL, path TEXT NOT NULL, size INTEGER NOT NULL, "
            "mtime_ns INTEGER NOT NULL, schema_version INTEGER NOT NULL, "
            "parser_version INTEGER NOT NULL, classifier_version INTEGER NOT NULL, "
            "payload TEXT NOT NULL, PRIMARY KEY(source, path))"
        )
        check = db.execute("PRAGMA quick_check").fetchone()
        if not check or check[0] != "ok":
            raise sqlite3.DatabaseError("scan cache integrity check failed")
    except sqlite3.DatabaseError:
        db.close()
        raise
    return db


def _quarantine_corrupt_cache(path: Path) -> None:
    """Keep a broken generated cache for inspection, then allow a clean one."""
    stamp = time.time_ns()
    for suffix in ("-wal", "-shm", ""):
        source = Path(f"{path}{suffix}")
        if source.exists():
            source.replace(Path(f"{path}.corrupt-{stamp}{suffix}"))


def _read_rows(path: Path, source: str) -> Dict[str, sqlite3.Row]:
    try:
        db = _connect(path)
    except sqlite3.DatabaseError:
        _quarantine_corrupt_cache(path)
        db = _connect(path)
    try:
        db.row_factory = sqlite3.Row
        rows = db.execute(
            f"SELECT path, size, mtime_ns, schema_version, parser_version, "
            f"classifier_version, payload FROM {_TABLE} WHERE source=?",
            (source,),
        ).fetchall()
        return {row["path"]: row for row in rows}
    finally:
        db.close()


def _serialize(scan: FileScan) -> str:
    if scan.prompt_category_counts:
        categories = scan.prompt_category_counts
    else:
        from .advanced import _classify_prompt

        categories = Counter(_classify_prompt(text) for text in scan.user_texts)
    payload = {
        "path": str(scan.path),
        "is_subagent": scan.is_subagent,
        "cwd": scan.cwd,
        "session_id": scan.session_id,
        "tokens": scan.tokens,
        "model_usage": scan.model_usage,
        "usage_daily": scan.usage_daily,
        "filter_counts": dict(scan.filter_counts),
        "task_isos": scan.task_isos,
        "task_dts": [value.isoformat() for value in scan.task_dts],
        "tool_counts": dict(scan.tool_counts),
        "prompt_category_counts": dict(categories),
        "timeline_events": scan.timeline_events,
        "first_ts": scan.first_ts,
        "last_ts": scan.last_ts,
    }
    return json.dumps(payload, separators=(",", ":"), ensure_ascii=False)


def _deserialize(payload: str, path: Path, mtime: float) -> FileScan:
    raw = json.loads(payload)
    task_dts = [datetime.fromisoformat(value) for value in raw["task_dts"]]
    return FileScan(
        path=path,
        is_subagent=bool(raw["is_subagent"]),
        mtime=mtime,
        cwd=raw.get("cwd"),
        session_id=raw.get("session_id"),
        tokens=int(raw["tokens"]),
        model_usage=raw["model_usage"],
        usage_daily=raw["usage_daily"],
        filter_counts=Counter(raw["filter_counts"]),
        task_isos=list(raw["task_isos"]),
        task_dts=task_dts,
        tool_counts=Counter(raw["tool_counts"]),
        user_texts=[],
        prompt_category_counts=Counter(raw["prompt_category_counts"]),
        timeline_events=raw.get("timeline_events"),
        first_ts=raw.get("first_ts"),
        last_ts=raw.get("last_ts"),
    )


def scan_files(
    files: Iterable[Path],
    *,
    cache_path: Optional[Path],
    source: str,
    parser_version: int,
    timeline_paths: Set[Path],
    scan_one: Callable[[Path, float, bool], FileScan],
) -> List[FileScan]:
    """Return current scans, loading unchanged sessions and rescanning deltas.

    The parser currently treats a changed JSONL file as the unit of work: a
    growing active session is rescanned and replaces its cached snapshot.  All
    unchanged sessions are reused, so total rollups remain exact without
    accumulating the same session twice.  Truncation, replacement, parser or
    classifier changes naturally invalidate that session's cached snapshot.
    """
    file_info: List[Tuple[Path, str, int, int, float]] = []
    for path in files:
        try:
            stat = path.stat()
            file_info.append((path, str(path.resolve()), stat.st_size,
                              stat.st_mtime_ns, stat.st_mtime))
        except OSError:
            continue

    recent_keys = {str(path.resolve()) for path in timeline_paths}
    if cache_path is None:
        return [scan_one(path, mtime, key in recent_keys)
                for path, key, _, _, mtime in file_info]

    classifier_version = _classifier_version()
    cache_available = True
    try:
        old_rows = _read_rows(cache_path, source)
    except (OSError, sqlite3.Error) as exc:
        print(f"[scan-cache] unavailable; scanning {source} sessions: {exc}",
              file=sys.stderr)
        old_rows = {}
        cache_available = False

    current_keys = {key for _, key, _, _, _ in file_info}
    scans: List[FileScan] = []
    updates: List[Tuple[str, int, int, str]] = []
    rescanned = 0

    for path, key, size, mtime_ns, mtime in file_info:
        row = old_rows.get(key)
        want_timeline = key in recent_keys
        scan: Optional[FileScan] = None
        if row is not None and (
            row["size"] == size
            and row["mtime_ns"] == mtime_ns
            and row["schema_version"] == CACHE_SCHEMA_VERSION
            and row["parser_version"] == parser_version
            and row["classifier_version"] == classifier_version
        ):
            try:
                cached = _deserialize(row["payload"], path, mtime)
                if not want_timeline or cached.timeline_events is not None:
                    scan = cached
            except (KeyError, TypeError, ValueError, json.JSONDecodeError):
                scan = None

        if scan is None:
            scan = scan_one(path, mtime, want_timeline)
            rescanned += 1
            try:
                after = path.stat()
                unchanged_while_scanning = (
                    after.st_size == size and after.st_mtime_ns == mtime_ns
                )
            except OSError:
                unchanged_while_scanning = False
            if unchanged_while_scanning:
                updates.append((key, size, mtime_ns, _serialize(scan)))
        elif not want_timeline:
            # Timeline analytics should contain just the current recent-session
            # window, even when a once-recent cached session remains unchanged.
            if scan.timeline_events is not None:
                scan.timeline_events = None
                updates.append((key, size, mtime_ns, _serialize(scan)))
        scans.append(scan)

    if cache_available:
        try:
            db = _connect(cache_path)
            try:
                db.execute("BEGIN IMMEDIATE")
                stale_keys = set(old_rows) - current_keys
                db.executemany(
                    f"DELETE FROM {_TABLE} WHERE source=? AND path=?",
                    [(source, key) for key in stale_keys],
                )
                db.executemany(
                    f"INSERT OR REPLACE INTO {_TABLE} "
                    "(source, path, size, mtime_ns, schema_version, "
                    "parser_version, classifier_version, payload) "
                    "VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
                    [(source, key, size, mtime_ns, CACHE_SCHEMA_VERSION,
                      parser_version, classifier_version, payload)
                     for key, size, mtime_ns, payload in updates],
                )
                db.commit()
            finally:
                db.close()
        except (OSError, sqlite3.Error) as exc:
            print(f"[scan-cache] couldn't save {source} sessions: {exc}",
                  file=sys.stderr)

    print(f"[scan-cache] {source}: scanned {rescanned}, reused "
          f"{len(scans) - rescanned} sessions", file=sys.stderr)
    return scans
