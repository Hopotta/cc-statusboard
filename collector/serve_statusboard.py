"""
serve_statusboard.py
====================

Single-file launcher for cc-statusboard:

  1. Generates statusboard.json (one-shot or --watch)
  2. Serves the frontend build output on http://localhost:<port>
  3. Optionally opens the browser

Usage:
    python collector/serve_statusboard.py                  # one-shot gen + serve
    python collector/serve_statusboard.py --watch          # regen on JSONL change
    python collector/serve_statusboard.py --port 3456
    python collector/serve_statusboard.py --no-open        # don't open browser
    python collector/serve_statusboard.py --source <dir>   # serve dist from a custom dir
"""

from __future__ import annotations

import argparse
import http.server
import os
import socket
import socketserver
import sys
import threading
import time
import tomllib
import webbrowser
from importlib.metadata import PackageNotFoundError, version
from pathlib import Path
from typing import Dict, Optional, Sequence

# Allow `python collector/serve_statusboard.py` from project root.
sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector import generate_statusboard  # noqa: E402

PROJECT_ROOT = Path(__file__).resolve().parent.parent
PACKAGE_ROOT = Path(__file__).resolve().parent
# The built UI is package data, so a `pip install` command can run without a
# checkout or a Node runtime. In a source checkout this is also Vite's output.
DEFAULT_DIST = PACKAGE_ROOT / "web-ui"
FRONTEND_ROOT = PROJECT_ROOT / "frontend"


def _default_data_dir() -> Path:
    """Return a user-writable home for generated dashboard state."""
    override = os.environ.get("CC_STATUSBOARD_DATA_DIR")
    if override:
        return Path(override).expanduser()
    if sys.platform == "win32":
        base = Path(os.environ.get("LOCALAPPDATA", Path.home() / "AppData" / "Local"))
        return base / "cc-statusboard"
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "cc-statusboard"
    state_home = os.environ.get("XDG_STATE_HOME")
    base = Path(state_home).expanduser() if state_home else Path.home() / ".local" / "state"
    return base / "cc-statusboard"


def _package_version() -> str:
    # Editable installs keep pointing at this checkout, but their installed
    # dist-info can retain the version from the last `pip install`. Prefer the
    # source metadata so normal code updates don't need a reinstall just to
    # refresh the displayed CLI version.
    try:
        project = tomllib.loads(
            (PROJECT_ROOT / "pyproject.toml").read_text(encoding="utf-8")
        )
        local_version = project.get("project", {}).get("version")
        if isinstance(local_version, str) and local_version:
            return local_version
    except (OSError, tomllib.TOMLDecodeError):
        pass

    try:
        return version("cc-statusboard")
    except PackageNotFoundError:
        # Source checkouts remain runnable before the package is installed.
        return "0.7.1"


class _SilentHandler(http.server.SimpleHTTPRequestHandler):
    """SimpleHTTPRequestHandler that:

    - logs to stderr at debug level only
    - falls back to index.html for SPA-style routes (paths without an extension)
    """

    def __init__(self, *args, directory=None, **kwargs):
        super().__init__(*args, directory=directory, **kwargs)

    def log_message(self, format: str, *args) -> None:  # noqa: A002
        # Quiet default; we keep errors at least.
        if " 5" in format or " 4" in format:
            sys.stderr.write("%s - %s\n" % (self.address_string(), format % args))

    def _serve_fresh_json(self, include_body: bool) -> bool:
        """Intercept /statusboard.json and serve the freshly generated root
        artifact (the dist dir may hold a stale copy from a previous build).

        Handles GET and HEAD identically at the header level — HEAD-style
        health checks must not fall through to the static handler, which
        would 404 now that dist no longer carries a mirror copy.
        Returns True when the request was handled.
        """
        url_path = self.path.split("?", 1)[0].split("#", 1)[0].lstrip("/")
        fresh_json = getattr(self.server, "fresh_json", None)
        if url_path != "statusboard.json" or fresh_json is None or not fresh_json.exists():
            return False
        body = fresh_json.read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", "application/json; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        # Tell the UI when the artifact is no longer being refreshed
        # (build failures fall back to last-known-good silently).
        stale_since = getattr(self.server, "stale_since", None)
        if stale_since is not None:
            self.send_header("X-Statusboard-Stale", str(int(stale_since)))
        self.end_headers()
        if include_body:
            self.wfile.write(body)
        return True

    def do_GET(self):  # noqa: N802
        if self._serve_fresh_json(include_body=True):
            return

        url_path = self.path.split("?", 1)[0].split("#", 1)[0].lstrip("/")
        # Translate / to serve index.html for app routes.
        # If the requested path maps to a file, serve it; else fall back to index.html.
        root = Path(self.directory) if self.directory else Path.cwd()
        target = (root / url_path.lstrip("/")).resolve()
        # Prevent path traversal.
        try:
            target.relative_to(root.resolve())
        except ValueError:
            self.send_error(403)
            return
        if not target.exists() or target.is_dir():
            # SPA fallback for routes without a file extension.
            if "." not in url_path.rsplit("/", 1)[-1]:
                target = root / "index.html"
        if not target.exists():
            self.send_error(404, "not found")
            return
        # Delegate to SimpleHTTPRequestHandler's translation by temporarily
        # rewriting self.path to the relative file path.
        original = self.path
        self.path = str(target.relative_to(root)).replace("\\", "/")
        try:
            return super().do_GET()
        finally:
            self.path = original

    def do_HEAD(self):  # noqa: N802
        if self._serve_fresh_json(include_body=False):
            return
        return super().do_HEAD()


class _ThreadedServer(socketserver.ThreadingMixIn, http.server.HTTPServer):
    allow_reuse_address = True
    daemon_threads = True
    fresh_json: Path | None = None
    stale_since: float | None = None  # unix ts of the last failed rebuild


def _pick_free_port(preferred: int) -> int:
    """Try `preferred` first; fall back to any free port."""
    try:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            s.bind(("127.0.0.1", preferred))
            return preferred
    except OSError:
        with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
            s.bind(("127.0.0.1", 0))
            return s.getsockname()[1]


def _dist_is_stale(dist: Path, frontend_root: Path = FRONTEND_ROOT) -> bool:
    """True when the dist bundle is missing or older than any frontend source."""
    index = dist / "index.html"
    if not index.exists():
        return True
    candidates: list[float] = []
    for sub in ("src", "public"):
        d = frontend_root / sub
        if d.exists():
            candidates.extend(
                p.stat().st_mtime for p in d.rglob("*") if p.is_file()
            )
    for name in ("index.html", "vite.config.ts", "tailwind.config.js",
                 "postcss.config.js", "package.json"):
        f = frontend_root / name
        if f.exists():
            candidates.append(f.stat().st_mtime)
    if not candidates:
        return False
    return max(candidates) > index.stat().st_mtime


def _ensure_dist(dist: Path = DEFAULT_DIST) -> Path:
    """Build the frontend when dist is missing or older than the sources."""
    if dist.exists() and (dist / "index.html").exists() and not _dist_is_stale(dist):
        return dist
    if not FRONTEND_ROOT.exists():
        raise RuntimeError(
            "the installed package has no bundled frontend; reinstall cc-statusboard"
        )
    reason = "missing" if not (dist / "index.html").exists() else "older than sources"
    print(f"[serve] frontend {reason}; building …", file=sys.stderr)
    import subprocess

    proc = subprocess.run(
        ["npm", "run", "build"],
        cwd=str(FRONTEND_ROOT),
        capture_output=True,
        text=True,
        timeout=300,
        check=False,
        shell=(sys.platform == "win32"),
    )
    if proc.returncode != 0:
        print(proc.stderr, file=sys.stderr)
        raise RuntimeError("frontend build failed; run `npm run build` manually")
    return dist


def _ensure_fresh_json(out: Path, cache_path: Optional[Path] = None) -> bool:
    """Regenerate statusboard.json, falling back to the last known-good file.

    A ccusage failure (binary missing, offline, upstream hiccup) must not take
    the whole dashboard down — if a previous statusboard.json exists, keep
    serving it.  Only a first-ever run with no artifact at all re-raises.
    Returns True when the artifact is fresh, False when serving last-known-good.
    """
    try:
        kwargs = {"cache_path": cache_path} if cache_path is not None else {}
        payload = generate_statusboard.build_statusboard(**kwargs)
        generate_statusboard.write_statusboard(out, payload)
        return True
    except Exception as exc:  # noqa: BLE001
        if out.exists():
            print(
                f"[serve] WARNING: data build failed ({exc});\n"
                f"[serve] serving the last known-good {out.name}",
                file=sys.stderr,
            )
            return False
        raise


def _parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    p = argparse.ArgumentParser(description="Serve the cc-statusboard frontend")
    p.add_argument("-V", "--version", action="version", version=f"%(prog)s {_package_version()}")
    p.add_argument("-p", "--port", type=int, default=3456,
                   help="Local port to listen on (default: 3456)")
    p.add_argument("-w", "--watch", action="store_true",
                   help="Regenerate statusboard.json on JSONL changes")
    p.add_argument("-n", "--no-open", action="store_true",
                   help="Don't open the browser automatically")
    p.add_argument("--no-build", action="store_true",
                   help="Serve dist as-is, skip the stale-frontend rebuild")
    p.add_argument("--source", type=Path, default=DEFAULT_DIST,
                   help="Static directory to serve (advanced; skips automatic builds)")
    p.add_argument(
        "--data-dir", type=Path, default=_default_data_dir(), metavar="DIR",
        help="Directory for statusboard.json and pricing cache "
             f"(default: {_default_data_dir()})",
    )
    return p.parse_args(argv)


def main(argv: Optional[Sequence[str]] = None) -> int:
    args = _parse_args(argv)

    data_dir = args.data_dir.expanduser()
    data_dir.mkdir(parents=True, exist_ok=True)

    # 1. Make sure statusboard.json is fresh before serving.
    out = data_dir / "statusboard.json"
    cache_path = data_dir / ".ccusage_cache.json"
    fresh = _ensure_fresh_json(out, cache_path)

    # 2. Ensure the frontend is up to date with its sources.
    source = args.source.expanduser()
    dist = source if args.no_build or source != DEFAULT_DIST else _ensure_dist(source)

    # 3. Bind a free port and serve the dist dir.
    port = _pick_free_port(args.port)
    handler = lambda *a, **kw: _SilentHandler(*a, directory=str(dist), **kw)
    httpd = _ThreadedServer(("127.0.0.1", port), handler)
    httpd.fresh_json = out
    httpd.stale_since = None if fresh else time.time()

    # 4. Rebuild after a background pricing refresh. The initial data scan
    # stays fast, while a new global data directory gains Claude pricing as
    # soon as ccusage has populated its cache.
    rebuild_lock = threading.Lock()

    def rebuild() -> None:
        # Watcher and reconciler callbacks run in different threads. Serialize
        # the full scan and publish so an older snapshot cannot finish last.
        with rebuild_lock:
            try:
                payload = generate_statusboard.build_statusboard(cache_path=cache_path)
                generate_statusboard.write_statusboard(out, payload)
                httpd.stale_since = None
            except Exception:
                if httpd.stale_since is None:
                    httpd.stale_since = time.time()
                raise

    from collector import codex_pricing, reconcile
    reconcile.spawn_reconciler(cache_path, on_refresh=rebuild)
    codex_pricing.spawn_catalog_refresher(
        cache_path.with_name(".openai_pricing_cache.json"), out,
        on_refresh=rebuild,
    )

    # 5. Optionally watch for JSONL changes using the same safe rebuild.
    if args.watch:
        from collector.watcher import start_watcher
        start_watcher(rebuild, interval=3.0, cooldown=10.0)

    url = f"http://127.0.0.1:{port}/"
    print(f"\n[serve] cc-statusboard ready at {url}", file=sys.stderr)
    print(f"        serving from: {dist}", file=sys.stderr)
    print(f"        data directory: {data_dir}", file=sys.stderr)
    if args.watch:
        print("        watching Claude Code + Codex logs for changes", file=sys.stderr)

    if not args.no_open:
        # Defer a moment so the server has fully accepted connections.
        threading.Timer(0.6, lambda: webbrowser.open(url)).start()

    try:
        httpd.serve_forever()
    except KeyboardInterrupt:
        print("\n[serve] stopped.", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
