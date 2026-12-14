"""Published OpenAI API-equivalent rates for locally observed Codex models.

Codex desktop sessions may be covered by a ChatGPT plan, so these figures are
not invoices. They estimate the observed token mix using Standard, short-
context, published text-token rates. Exact model IDs are required; internal
aliases and models without a complete published token-type price stay
unpriced.

The checked-in table is the offline fallback. A small background worker
refreshes a JSON copy of OpenAI's official Standard pricing table; its cache
overrides the bundled rates only for exact catalog IDs. This worker is
independent of ccusage and never runs on the rebuild path.

Sources (checked 2026-10-15):
https://developers.openai.com/api/docs/pricing
https://developers.openai.com/api/docs/models/gpt-6-luna
https://developers.openai.com/api/docs/models/gpt-5.6-sol
https://developers.openai.com/api/docs/models/gpt-5.6-terra
https://developers.openai.com/api/docs/models/gpt-5.6-luna
https://developers.openai.com/api/docs/models/gpt-5-codex
"""

from __future__ import annotations

import json
import math
import os
import re
import sys
import tempfile
import threading
import time
from datetime import datetime, timezone
from pathlib import Path
from typing import Any, Callable, Dict, Mapping, Optional, Sequence
from urllib.parse import urlparse
from urllib.request import Request, urlopen

from .native_usage import Price

PRICING_AS_OF = "2026-10-15"
PRICING_SOURCE = "OpenAI published API text-token rates"
PRICING_URL = "https://developers.openai.com/api/docs/pricing.md"
CATALOG_TTL_SECONDS = 6 * 60 * 60
UNKNOWN_MODEL_RETRY_SECONDS = 15 * 60
NETWORK_TIMEOUT_SECONDS = 8
NETWORK_MAX_BYTES = 2_000_000
CATALOG_SCHEMA_VERSION = 1
_POLL_SECONDS = 60
_CACHE_WRITE_LOCK = threading.Lock()


def _rates(input_per_million: float, cached_per_million: float,
           output_per_million: float,
           cache_write_per_million: Optional[float] = None) -> Dict[str, float]:
    input_rate = input_per_million / 1_000_000
    return {
        "input": input_rate,
        "cacheRead": cached_per_million / 1_000_000,
        "cacheCreation": (
            (cache_write_per_million / 1_000_000)
            if cache_write_per_million is not None else input_rate * 1.25
        ),
        "output": output_per_million / 1_000_000,
    }


# Do not infer prices for internal aliases. These rates are the explicit
# Standard, short-context rates from the linked official model/pricing pages.
CODEX_PRICES: Dict[str, Price] = {
    "gpt-6-astra": _rates(10.00, 1.00, 50.00, 12.50),
    "gpt-6.1-sol": _rates(2.00, 0.10, 10.00, 2.50),
    "gpt-6-luna": _rates(0.10, 0.01, 0.50, 0.125),
    "gpt-6-sol": _rates(2.00, 0.20, 10.00, 2.50),
    "gpt-5.6-sol": _rates(4.00, 0.40, 20.00, 5.00),
    "gpt-5.6-terra": _rates(2.00, 0.20, 12.00, 2.50),
    "gpt-5.6-luna": _rates(0.20, 0.02, 1.20, 0.25),
    "gpt-5-codex": _rates(1.25, 0.125, 10.00),
    # Older local rollout files name this pre-0.6 family only as `Codex`.
    # The historical model is not recoverable from those logs; it stays
    # unpriced rather than pretending it was GPT-5-Codex.
}

_REQUIRED_COLUMNS = (
    "Model",
    "Short context input",
    "Short context cached input",
    "Short context cache writes",
    "Short context output",
)
_MODEL_ID = re.compile(r"^[a-z0-9][a-z0-9._-]*$")
_DOLLAR_RATE = re.compile(r"^\$([0-9]+(?:\.[0-9]+)?)$")


def fetch_pricing_markdown(timeout: int = NETWORK_TIMEOUT_SECONDS) -> str:
    """Fetch the official pricing page with a strict host and size bound."""
    request = Request(
        PRICING_URL,
        headers={"User-Agent": "cc-statusboard pricing catalog updater"},
    )
    with urlopen(request, timeout=timeout) as response:
        final_url = urlparse(response.geturl())
        if final_url.scheme != "https" or final_url.hostname != "developers.openai.com":
            raise ValueError("official pricing page redirected to an unexpected host")
        body = response.read(NETWORK_MAX_BYTES + 1)
        if len(body) > NETWORK_MAX_BYTES:
            raise ValueError("official pricing page exceeded the size limit")
        charset = response.headers.get_content_charset() or "utf-8"
        return body.decode(charset)


def _markdown_cells(line: str) -> list[str]:
    return [cell.strip() for cell in line.strip().strip("|").split("|")]


def _parse_rate(cell: str) -> Optional[float]:
    match = _DOLLAR_RATE.fullmatch(cell.strip())
    if not match:
        return None
    value = float(match.group(1))
    if not math.isfinite(value) or value <= 0:
        return None
    return value / 1_000_000


def parse_standard_pricing_catalog(markdown: str) -> Dict[str, Price]:
    """Parse only the official ``Standard pricing data`` short-context table.

    Batch, Flex, Fast, and other tables are intentionally ignored. Rows that
    omit any of the four token-type rates are skipped rather than having a
    missing cache price guessed from another rate.
    """
    marker = "### Standard pricing data"
    marker_at = markdown.find(marker)
    if marker_at < 0:
        raise ValueError("Standard pricing data table was not found")

    lines = markdown[marker_at + len(marker):].splitlines()
    header: Optional[list[str]] = None
    header_indexes: Dict[str, int] = {}
    rows: Dict[str, Price] = {}
    in_table = False
    for raw_line in lines:
        line = raw_line.strip()
        if not line:
            if in_table:
                break
            continue
        if line.startswith("#"):
            if in_table:
                break
            continue
        if not line.startswith("|"):
            if in_table:
                break
            continue

        cells = _markdown_cells(line)
        if header is None:
            if not cells or cells[0].casefold() != "model":
                continue
            header = cells
            missing = [column for column in _REQUIRED_COLUMNS if column not in header]
            if missing:
                raise ValueError("Standard pricing table is missing required columns")
            header_indexes = {column: header.index(column) for column in _REQUIRED_COLUMNS}
            in_table = True
            continue

        if all(re.fullmatch(r":?-{2,}:?", cell) for cell in cells):
            continue
        if len(cells) != len(header):
            raise ValueError("Standard pricing table row has an unexpected column count")
        model_name = cells[header_indexes["Model"]]
        if not _MODEL_ID.fullmatch(model_name):
            # Descriptive entries such as "gpt-x (<272K context length)" are
            # not exact request IDs and are never normalized into aliases.
            continue
        values = {
            "input": _parse_rate(cells[header_indexes["Short context input"]]),
            "cacheRead": _parse_rate(cells[header_indexes["Short context cached input"]]),
            "cacheCreation": _parse_rate(cells[header_indexes["Short context cache writes"]]),
            "output": _parse_rate(cells[header_indexes["Short context output"]]),
        }
        if any(value is None for value in values.values()):
            continue
        price = {key: float(value) for key, value in values.items()}
        if model_name in rows and rows[model_name] != price:
            raise ValueError(f"conflicting Standard prices for {model_name}")
        rows[model_name] = price

    if header is None or not rows:
        raise ValueError("Standard pricing table contained no complete model rates")
    return rows


def _valid_price(value: Any) -> bool:
    if not isinstance(value, dict) or set(value) != {
        "input", "cacheRead", "cacheCreation", "output",
    }:
        return False
    return all(
        isinstance(rate, (int, float)) and math.isfinite(rate) and rate > 0
        for rate in value.values()
    )


def _read_catalog_cache(cache_path: Optional[Path]) -> Optional[Dict[str, Any]]:
    if cache_path is None:
        return None
    try:
        data = json.loads(cache_path.read_text(encoding="utf-8"))
    except (OSError, ValueError, TypeError):
        return None
    if not isinstance(data, dict) or data.get("schemaVersion") != CATALOG_SCHEMA_VERSION:
        return None
    fetched_at = data.get("fetchedAt")
    prices = data.get("prices")
    if not isinstance(fetched_at, str) or not isinstance(prices, dict):
        return None
    valid_prices = {
        name: value for name, value in prices.items()
        if isinstance(name, str) and _MODEL_ID.fullmatch(name) and _valid_price(value)
    }
    if not valid_prices:
        return None
    try:
        datetime.fromisoformat(fetched_at.replace("Z", "+00:00"))
    except ValueError:
        return None
    return {"fetchedAt": fetched_at, "prices": valid_prices}


def _cache_age_seconds(cache: Optional[Mapping[str, Any]]) -> Optional[float]:
    if cache is None:
        return None
    try:
        fetched_at = datetime.fromisoformat(
            str(cache["fetchedAt"]).replace("Z", "+00:00")
        )
        if fetched_at.tzinfo is None:
            return None
        return (datetime.now(timezone.utc) - fetched_at).total_seconds()
    except (KeyError, TypeError, ValueError):
        return None


def _write_catalog_cache(cache_path: Path, prices: Mapping[str, Price],
                         fetched_at: str) -> None:
    cache_path.parent.mkdir(parents=True, exist_ok=True)
    payload = {
        "schemaVersion": CATALOG_SCHEMA_VERSION,
        "source": PRICING_URL,
        "fetchedAt": fetched_at,
        "prices": prices,
    }
    temp_path: Optional[Path] = None
    try:
        with tempfile.NamedTemporaryFile(
            mode="w", encoding="utf-8", dir=cache_path.parent,
            prefix=cache_path.name + ".", suffix=".tmp", delete=False,
        ) as handle:
            temp_path = Path(handle.name)
            json.dump(payload, handle, separators=(",", ":"), sort_keys=True)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(temp_path, cache_path)
    finally:
        if temp_path is not None:
            temp_path.unlink(missing_ok=True)


def _unknown_models(observed_models: Sequence[str] | set[str],
                    cached: Optional[Mapping[str, Any]]) -> set[str]:
    known = set(CODEX_PRICES)
    if cached is not None:
        known.update(cached.get("prices", {}))
    return {name for name in observed_models if name not in known}


def refresh_catalog(cache_path: Path, *, force: bool = False,
                    observed_models: Sequence[str] | set[str] = (),
                    timeout: int = NETWORK_TIMEOUT_SECONDS,
                    log: Optional[Callable[[str], None]] = None) -> bool:
    """Refresh the official catalog; on any error, preserve the old cache.

    Unknown observed IDs bypass the normal six-hour TTL so new public models
    are retried promptly. Call this from a worker thread, never from a build.
    """
    emit = log or (lambda message: print(message, file=sys.stderr))
    cached = _read_catalog_cache(cache_path)
    age = _cache_age_seconds(cached)
    unknown = _unknown_models(observed_models, cached)
    if not force and not unknown and age is not None and 0 <= age < CATALOG_TTL_SECONDS:
        return False

    try:
        markdown = fetch_pricing_markdown(timeout=timeout)
        prices = parse_standard_pricing_catalog(markdown)
        fetched_at = datetime.now(timezone.utc).isoformat(timespec="seconds")
        with _CACHE_WRITE_LOCK:
            _write_catalog_cache(cache_path, prices, fetched_at)
    except Exception as exc:  # noqa: BLE001 - catalog refresh must not block service
        emit(f"[openai-pricing] refresh failed; retaining last known-good rates: {exc}")
        return False

    emit(f"[openai-pricing] refreshed {len(prices)} Standard model rates")
    return True


def load_pricing(cache_path: Optional[Path] = None) -> Dict[str, Any]:
    """Return exact dynamic rates overlaid on checked-in fallback rates."""
    cached = _read_catalog_cache(cache_path)
    prices: Dict[str, Price] = dict(CODEX_PRICES)
    as_of = PRICING_AS_OF
    if cached is not None:
        prices.update(cached["prices"])
        as_of = cached["fetchedAt"]
    return {"prices": prices, "asOf": as_of}


def refresh_catalog_loop(cache_path: Path, artifact_path: Path, *,
                         interval: float = CATALOG_TTL_SECONDS,
                         retry_interval: float = UNKNOWN_MODEL_RETRY_SECONDS,
                         poll_interval: float = _POLL_SECONDS,
                         stop: Optional[threading.Event] = None,
                         on_refresh: Optional[Callable[[], None]] = None) -> None:
    """Check at startup and expiry, retrying failed/unknown catalogs sooner."""
    stop = stop or threading.Event()
    last_unknown_attempt_at: Optional[float] = None
    last_expiry_attempt_at: Optional[float] = None
    publish_pending = False
    next_publish_attempt_at: Optional[float] = None

    while not stop.is_set():
        now = time.monotonic()
        observed = _artifact_model_names(artifact_path)
        cached = _read_catalog_cache(cache_path)
        unknown = _unknown_models(observed, cached)
        age = _cache_age_seconds(cached)
        expired = age is None or age < 0 or age >= interval

        due_unknown = bool(unknown) and (
            last_unknown_attempt_at is None
            or now - last_unknown_attempt_at >= retry_interval
        )
        due_expiry = expired and (
            last_expiry_attempt_at is None
            or now - last_expiry_attempt_at >= retry_interval
        )
        if due_unknown or due_expiry:
            refreshed = refresh_catalog(
                cache_path, force=True, observed_models=observed,
            )
            latest = _read_catalog_cache(cache_path)
            prices_changed = (
                latest is not None
                and (cached is None or latest["prices"] != cached["prices"])
            )
            if unknown:
                last_unknown_attempt_at = now
            if expired:
                last_expiry_attempt_at = now
            if refreshed and prices_changed and on_refresh is not None:
                publish_pending = True

        if publish_pending and on_refresh is not None and (
            next_publish_attempt_at is None or now >= next_publish_attempt_at
        ):
            try:
                on_refresh()
            except Exception as exc:  # noqa: BLE001
                # Keep the publish pending even though the catalog cache is
                # already current. Retry on the bounded cadence; otherwise a
                # later identical catalog fetch would lose this rebuild signal.
                print(f"[openai-pricing] artifact refresh failed; retrying: {exc}",
                      file=sys.stderr)
                next_publish_attempt_at = now + retry_interval
            else:
                publish_pending = False
                next_publish_attempt_at = None

        if stop.wait(poll_interval):
            break


def _artifact_model_names(artifact_path: Path) -> set[str]:
    try:
        data = json.loads(artifact_path.read_text(encoding="utf-8"))
    except (OSError, ValueError, TypeError):
        return set()
    agent_data = data.get("agentData", {}) if isinstance(data, dict) else {}
    codex_data = agent_data.get("codex", {}) if isinstance(agent_data, dict) else {}
    models = codex_data.get("models", []) if isinstance(codex_data, dict) else []
    if not isinstance(models, list):
        return set()
    return {
        row["modelName"] for row in models
        if isinstance(row, dict) and isinstance(row.get("modelName"), str)
    }


def spawn_catalog_refresher(cache_path: Path, artifact_path: Path, *,
                            interval: float = CATALOG_TTL_SECONDS,
                            on_refresh: Optional[Callable[[], None]] = None,
                            ) -> tuple[threading.Thread, threading.Event]:
    """Start the independent background OpenAI pricing updater."""
    stop = threading.Event()
    thread = threading.Thread(
        target=refresh_catalog_loop,
        args=(cache_path, artifact_path),
        kwargs={"interval": interval, "stop": stop, "on_refresh": on_refresh},
        name="openai-pricing-catalog",
        daemon=True,
    )
    thread.start()
    return thread, stop


def pricing_coverage(models: Sequence[Mapping[str, object]],
                     prices: Optional[Mapping[str, Price]] = None) -> float | None:
    """Return the share of observed tokens with an exact published rate."""
    active_prices = prices if prices is not None else CODEX_PRICES

    def tokens(row: Mapping[str, object]) -> int:
        value = row.get("totalTokens", 0)
        if isinstance(value, (int, float, str)):
            try:
                return int(value)
            except ValueError:
                return 0
        return 0

    total = sum(tokens(model) for model in models)
    if not total:
        return None
    priced = sum(
        tokens(model) for model in models
        if model.get("modelName") in active_prices
    )
    return round(priced / total, 4)
