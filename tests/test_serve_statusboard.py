"""Tests for collector/serve_statusboard.py."""

import json
import sys
import threading
import urllib.request
from pathlib import Path

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector.serve_statusboard import (
    _SilentHandler,
    _ThreadedServer,
    _dist_is_stale,
    _ensure_fresh_json,
    _parse_args,
)


def test_ensure_fresh_json_falls_back_to_last_known_good(tmp_path, monkeypatch):
    from collector import generate_statusboard

    out = tmp_path / "statusboard.json"
    out.write_text('{"old": true}', encoding="utf-8")

    def boom():
        raise RuntimeError("ccusage offline")

    monkeypatch.setattr(generate_statusboard, "build_statusboard", boom)
    _ensure_fresh_json(out)  # must not raise; artifact left untouched
    assert json.loads(out.read_text(encoding="utf-8")) == {"old": True}


def test_ensure_fresh_json_raises_without_existing_artifact(tmp_path, monkeypatch):
    from collector import generate_statusboard

    out = tmp_path / "statusboard.json"

    def boom():
        raise RuntimeError("ccusage offline")

    monkeypatch.setattr(generate_statusboard, "build_statusboard", boom)
    with pytest.raises(RuntimeError):
        _ensure_fresh_json(out)


def _touch(path: Path, mtime: float) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("x", encoding="utf-8")
    import os

    os.utime(path, (mtime, mtime))


def test_dist_is_stale_when_missing(tmp_path):
    assert _dist_is_stale(tmp_path / "dist") is True


def test_dist_is_stale_when_source_newer(tmp_path):
    frontend = tmp_path
    dist = frontend / "dist"
    _touch(dist / "index.html", mtime=1000)
    _touch(frontend / "src" / "App.tsx", mtime=2000)
    _touch(frontend / "index.html", mtime=500)

    assert _dist_is_stale(dist, frontend) is True


def test_dist_is_fresh_when_newer_than_all_sources(tmp_path):
    frontend = tmp_path
    dist = frontend / "dist"
    _touch(frontend / "src" / "App.tsx", mtime=1000)
    _touch(frontend / "index.html", mtime=500)
    _touch(dist / "index.html", mtime=2000)

    assert _dist_is_stale(dist, frontend) is False


def test_cli_accepts_short_watch_port_and_data_dir(tmp_path):
    args = _parse_args(["-w", "-p", "4000", "--data-dir", str(tmp_path)])

    assert args.watch is True
    assert args.port == 4000
    assert args.data_dir == tmp_path


def _start_server(dist: Path, fresh_json: Path) -> _ThreadedServer:
    httpd = _ThreadedServer(
        ("127.0.0.1", 0),
        lambda *a, **kw: _SilentHandler(*a, directory=str(dist), **kw),
    )
    httpd.fresh_json = fresh_json
    threading.Thread(target=httpd.serve_forever, daemon=True).start()
    return httpd


def test_serves_fresh_statusboard_json_over_stale_dist_copy(tmp_path):
    dist = tmp_path / "dist"
    dist.mkdir()
    (dist / "index.html").write_text("<html></html>", encoding="utf-8")
    (dist / "statusboard.json").write_text(json.dumps({"stale": True}), encoding="utf-8")
    fresh = tmp_path / "statusboard.json"
    fresh.write_text(json.dumps({"fresh": True}), encoding="utf-8")

    httpd = _start_server(dist, fresh)
    try:
        port = httpd.server_address[1]
        with urllib.request.urlopen(
            f"http://127.0.0.1:{port}/statusboard.json?ts=123"
        ) as resp:
            assert json.loads(resp.read()) == {"fresh": True}
    finally:
        httpd.shutdown()


def test_spa_fallback_still_works(tmp_path):
    dist = tmp_path / "dist"
    dist.mkdir()
    (dist / "index.html").write_text("<html>app</html>", encoding="utf-8")
    fresh = tmp_path / "statusboard.json"
    fresh.write_text("{}", encoding="utf-8")

    httpd = _start_server(dist, fresh)
    try:
        port = httpd.server_address[1]
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/some/route") as resp:
            assert b"app" in resp.read()
    finally:
        httpd.shutdown()


def test_head_statusboard_json_matches_get_headers(tmp_path):
    # HEAD-style health checks (uptime probes, curl -I) hit /statusboard.json;
    # they must get the same headers a GET would — 200, json content type,
    # correct length — with no body.  Without the fresh-json interception the
    # HEAD falls through to the static handler, which 404s (the dist dir no
    # longer carries a mirror copy of the artifact).
    dist = tmp_path / "dist"
    dist.mkdir()
    (dist / "index.html").write_text("<html></html>", encoding="utf-8")
    fresh = tmp_path / "statusboard.json"
    fresh.write_text(json.dumps({"fresh": True}), encoding="utf-8")

    httpd = _start_server(dist, fresh)
    try:
        port = httpd.server_address[1]
        req = urllib.request.Request(
            f"http://127.0.0.1:{port}/statusboard.json", method="HEAD"
        )
        with urllib.request.urlopen(req) as resp:
            assert resp.status == 200
            assert resp.headers["Content-Type"].startswith("application/json")
            assert int(resp.headers["Content-Length"]) == len(fresh.read_bytes())
            assert resp.read() == b""
    finally:
        httpd.shutdown()


def test_head_of_static_files_still_works(tmp_path):
    dist = tmp_path / "dist"
    dist.mkdir()
    (dist / "index.html").write_text("<html>app</html>", encoding="utf-8")
    fresh = tmp_path / "statusboard.json"
    fresh.write_text("{}", encoding="utf-8")

    httpd = _start_server(dist, fresh)
    try:
        port = httpd.server_address[1]
        req = urllib.request.Request(
            f"http://127.0.0.1:{port}/index.html", method="HEAD"
        )
        with urllib.request.urlopen(req) as resp:
            assert resp.status == 200
            assert resp.read() == b""
    finally:
        httpd.shutdown()
