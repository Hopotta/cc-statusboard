"""Focused tests for JSONL watch-cycle change detection."""

import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector import watcher


class _OneCycleStop:
    """Let the watcher run one polling cycle, then stop it."""

    def __init__(self):
        self.waits = 0

    def wait(self, _interval):
        self.waits += 1
        return self.waits > 1


def test_watch_loop_rebuilds_when_jsonl_file_is_removed(monkeypatch):
    snapshots = iter([
        ({"removed.jsonl"}, {"removed.jsonl": 42}),
        (set(), {}),
    ])
    changes = []
    monkeypatch.setattr(watcher, "_snapshot", lambda: next(snapshots))

    watcher.watch_loop(
        lambda: changes.append("rebuilt"),
        interval=0,
        cooldown=0,
        stop=_OneCycleStop(),
    )

    assert changes == ["rebuilt"]
