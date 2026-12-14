"""Tests for checked and refreshed OpenAI API-equivalent model prices."""

import json
import sys
import threading
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

from collector import codex_pricing, generate_statusboard


STANDARD_TABLE = """
Prices per 1M tokens.

### Standard pricing data

| Model | Short context input | Short context cached input | Short context cache writes | Short context output | Long context input | Long context cached input | Long context cache writes | Long context output |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| gpt-6-luna | $0.10 | $0.01 | $0.125 | $0.50 | $0.20 | $0.02 | $0.25 | $0.75 |
| gpt-6-sol | $2.00 | $0.20 | $2.50 | $10.00 | $4.00 | $0.40 | $5.00 | $15.00 |
| gpt-5.5 | $5.00 | $0.50 | - | $30.00 | $10.00 | $1.00 | - | $45.00 |

### Batch pricing data

| Model | Input | Cached input | Cache writes | Output |
| --- | --- | --- | --- | --- |
| gpt-6-luna | $0.05 | $0.005 | $0.0625 | $0.25 |
"""


def test_bundled_catalog_has_exact_gpt6_rates_and_keeps_internal_aliases_unknown():
    luna = codex_pricing.CODEX_PRICES["gpt-6-luna"]

    assert luna == {
        "input": 0.10 / 1_000_000,
        "cacheRead": 0.01 / 1_000_000,
        "cacheCreation": 0.125 / 1_000_000,
        "output": 0.50 / 1_000_000,
    }
    assert "codex-auto-review" not in codex_pricing.CODEX_PRICES


def test_parser_uses_only_standard_short_context_rates():
    prices = codex_pricing.parse_standard_pricing_catalog(STANDARD_TABLE)

    assert prices["gpt-6-luna"] == {
        "input": 0.10 / 1_000_000,
        "cacheRead": 0.01 / 1_000_000,
        "cacheCreation": 0.125 / 1_000_000,
        "output": 0.50 / 1_000_000,
    }
    assert prices["gpt-6-sol"]["input"] == 2.00 / 1_000_000
    # Missing published cache-write prices are not inferred from input rates.
    assert "gpt-5.5" not in prices


def test_catalog_cache_refresh_is_atomic_and_skips_a_fresh_catalog(tmp_path, monkeypatch):
    calls = []
    monkeypatch.setattr(
        codex_pricing, "fetch_pricing_markdown",
        lambda timeout: calls.append(timeout) or STANDARD_TABLE,
    )
    cache = tmp_path / "openai-prices.json"

    assert codex_pricing.refresh_catalog(cache, timeout=7) is True
    original = cache.read_bytes()
    assert calls == [7]
    assert not list(tmp_path.glob("*.tmp"))

    loaded = codex_pricing.load_pricing(cache)
    assert loaded["prices"]["gpt-6-luna"] == codex_pricing.CODEX_PRICES["gpt-6-luna"]
    assert loaded["asOf"]
    assert codex_pricing.refresh_catalog(cache) is False
    assert cache.read_bytes() == original
    assert calls == [7]


def test_unknown_model_forces_catalog_retry_but_is_never_given_another_rate(
    tmp_path, monkeypatch,
):
    calls = []
    monkeypatch.setattr(
        codex_pricing, "fetch_pricing_markdown",
        lambda timeout: calls.append(timeout) or STANDARD_TABLE,
    )
    cache = tmp_path / "openai-prices.json"
    assert codex_pricing.refresh_catalog(cache)

    assert codex_pricing.refresh_catalog(
        cache, observed_models={"gpt-9-internal"}
    ) is True
    loaded = codex_pricing.load_pricing(cache)
    assert "gpt-9-internal" not in loaded["prices"]
    assert calls == [codex_pricing.NETWORK_TIMEOUT_SECONDS] * 2


def test_failed_refresh_retains_last_known_good_cache_and_bundled_fallback(
    tmp_path, monkeypatch,
):
    monkeypatch.setattr(
        codex_pricing, "fetch_pricing_markdown", lambda timeout: STANDARD_TABLE
    )
    cache = tmp_path / "openai-prices.json"
    assert codex_pricing.refresh_catalog(cache)
    original = cache.read_bytes()

    def fail(timeout):
        raise TimeoutError("mock official docs timeout")

    monkeypatch.setattr(codex_pricing, "fetch_pricing_markdown", fail)
    assert codex_pricing.refresh_catalog(cache, force=True) is False
    assert cache.read_bytes() == original
    assert codex_pricing.load_pricing(cache)["prices"]["gpt-6-luna"] == (
        codex_pricing.CODEX_PRICES["gpt-6-luna"]
    )


def test_background_startup_discovers_unknown_and_rebuilds_after_price_change(
    tmp_path, monkeypatch,
):
    cache = tmp_path / "openai-prices.json"
    artifact = tmp_path / "statusboard.json"

    # Begin with a valid, fresh catalog that doesn't yet know the observed ID.
    monkeypatch.setattr(
        codex_pricing, "fetch_pricing_markdown", lambda timeout: STANDARD_TABLE
    )
    assert codex_pricing.refresh_catalog(cache, force=True, log=lambda _message: None)
    artifact.write_text(
        json.dumps({"agentData": {"codex": {"models": [
            {"modelName": "gpt-6-new"},
        ]}}}),
        encoding="utf-8",
    )
    updated_table = STANDARD_TABLE.replace(
        "| gpt-6-luna |",
        "| gpt-6-new | $0.25 | $0.025 | $0.3125 | $1.25 | $0.50 | $0.05 | $0.625 | $1.875 |\n| gpt-6-luna |",
    )
    monkeypatch.setattr(
        codex_pricing, "fetch_pricing_markdown", lambda timeout: updated_table
    )

    class StopAfterOneCycle:
        stopped = False

        def is_set(self):
            return self.stopped

        def wait(self, _timeout):
            self.stopped = True
            return True

    rebuilt_with = []

    def rebuild():
        rebuilt_with.append(
            codex_pricing.load_pricing(cache)["prices"].get("gpt-6-new")
        )

    codex_pricing.refresh_catalog_loop(
        cache, artifact, interval=3600, retry_interval=60, poll_interval=0,
        stop=StopAfterOneCycle(), on_refresh=rebuild,
    )

    assert codex_pricing.load_pricing(cache)["prices"]["gpt-6-new"] == {
        "input": 0.25 / 1_000_000,
        "cacheRead": 0.025 / 1_000_000,
        "cacheCreation": 0.3125 / 1_000_000,
        "output": 1.25 / 1_000_000,
    }
    assert rebuilt_with == [codex_pricing.load_pricing(cache)["prices"]["gpt-6-new"]]


def test_background_worker_retries_unknown_models_on_bounded_cadence(
    tmp_path, monkeypatch,
):
    cache = tmp_path / "openai-prices.json"
    artifact = tmp_path / "statusboard.json"
    monkeypatch.setattr(
        codex_pricing, "fetch_pricing_markdown", lambda timeout: STANDARD_TABLE
    )
    assert codex_pricing.refresh_catalog(cache, force=True, log=lambda _message: None)
    artifact.write_text(
        json.dumps({"agentData": {"codex": {"models": [
            {"modelName": "gpt-9-new"},
        ]}}}),
        encoding="utf-8",
    )

    attempts = []
    monkeypatch.setattr(codex_pricing.time, "monotonic", iter((10.0, 14.0, 21.0)).__next__)
    monkeypatch.setattr(
        codex_pricing, "refresh_catalog",
        lambda path, **kwargs: attempts.append((path, kwargs)) or False,
    )

    class StopAfterThreeCycles:
        waits = 0

        def is_set(self):
            return False

        def wait(self, _timeout):
            self.waits += 1
            return self.waits >= 3

    codex_pricing.refresh_catalog_loop(
        cache, artifact, interval=3600, retry_interval=10, poll_interval=0,
        stop=StopAfterThreeCycles(),
    )

    assert len(attempts) == 2
    assert all(row[1]["force"] is True for row in attempts)
    assert all(row[1]["observed_models"] == {"gpt-9-new"} for row in attempts)


def test_failed_rebuild_stays_pending_until_retry_succeeds_without_refetch(
    tmp_path, monkeypatch,
):
    cache = tmp_path / "openai-prices.json"
    artifact = tmp_path / "statusboard.json"
    monkeypatch.setattr(
        codex_pricing, "fetch_pricing_markdown", lambda timeout: STANDARD_TABLE
    )
    assert codex_pricing.refresh_catalog(cache, force=True, log=lambda _message: None)
    artifact.write_text(
        json.dumps({"agentData": {"codex": {"models": [
            {"modelName": "gpt-6-new"},
        ]}}}),
        encoding="utf-8",
    )
    updated_table = STANDARD_TABLE.replace(
        "| gpt-6-luna |",
        "| gpt-6-new | $0.25 | $0.025 | $0.3125 | $1.25 | $0.50 | $0.05 | $0.625 | $1.875 |\n| gpt-6-luna |",
    )
    fetches = []
    monkeypatch.setattr(
        codex_pricing, "fetch_pricing_markdown",
        lambda timeout: fetches.append(timeout) or updated_table,
    )
    monkeypatch.setattr(
        codex_pricing.time, "monotonic", iter((10.0, 14.0, 20.0)).__next__,
    )

    rebuild_rates = []

    def rebuild():
        rebuild_rates.append(
            codex_pricing.load_pricing(cache)["prices"]["gpt-6-new"]
        )
        if len(rebuild_rates) == 1:
            raise OSError("mock artifact publish failure")

    class StopAfterThreeCycles:
        waits = 0

        def is_set(self):
            return False

        def wait(self, _timeout):
            self.waits += 1
            return self.waits >= 3

    codex_pricing.refresh_catalog_loop(
        cache, artifact, interval=3600, retry_interval=10, poll_interval=0,
        stop=StopAfterThreeCycles(), on_refresh=rebuild,
    )

    assert len(fetches) == 1
    assert len(rebuild_rates) == 2
    assert rebuild_rates[0] == rebuild_rates[1]


def test_background_worker_refreshes_missing_catalog_on_startup(
    tmp_path, monkeypatch,
):
    cache = tmp_path / "openai-prices.json"
    artifact = tmp_path / "statusboard.json"
    artifact.write_text(
        json.dumps({"agentData": {"codex": {"models": [
            {"modelName": "gpt-6-luna"},
        ]}}}),
        encoding="utf-8",
    )
    calls = []

    def refresh(path, **kwargs):
        calls.append((path, kwargs))
        codex_pricing._write_catalog_cache(
            path,
            codex_pricing.CODEX_PRICES,
            "2026-10-15T00:00:00+00:00",
        )
        return True

    monkeypatch.setattr(codex_pricing, "refresh_catalog", refresh)

    class StopAfterOneCycle:
        stopped = False

        def is_set(self):
            return self.stopped

        def wait(self, _timeout):
            self.stopped = True
            return True

    refreshed = []
    codex_pricing.refresh_catalog_loop(
        cache, artifact, poll_interval=0, stop=StopAfterOneCycle(),
        on_refresh=lambda: refreshed.append(True),
    )

    assert len(calls) == 1
    assert calls[0][1]["force"] is True
    assert refreshed == [True]


def test_background_refresh_without_rate_changes_does_not_rescan(
    tmp_path, monkeypatch,
):
    cache = tmp_path / "openai-prices.json"
    artifact = tmp_path / "statusboard.json"
    monkeypatch.setattr(
        codex_pricing, "fetch_pricing_markdown", lambda timeout: STANDARD_TABLE
    )
    assert codex_pricing.refresh_catalog(cache, force=True, log=lambda _message: None)
    artifact.write_text(
        json.dumps({"agentData": {"codex": {"models": [
            {"modelName": "gpt-6-luna"},
        ]}}}),
        encoding="utf-8",
    )

    class StopAfterOneCycle:
        stopped = False

        def is_set(self):
            return self.stopped

        def wait(self, _timeout):
            self.stopped = True
            return True

    rebuilt = []
    codex_pricing.refresh_catalog_loop(
        cache, artifact, interval=0, poll_interval=0,
        stop=StopAfterOneCycle(), on_refresh=lambda: rebuilt.append(True),
    )

    assert rebuilt == []


def test_manual_reconcile_refreshes_openai_catalog_in_parallel(
    tmp_path, monkeypatch,
):
    openai_done = threading.Event()
    calls = {}

    def refresh_openai(path, *, force=False):
        calls["openai"] = (path, force)
        openai_done.set()
        return True

    def refresh_ccusage(path):
        calls["ccusage"] = path
        assert openai_done.wait(timeout=1)

    output = tmp_path / "statusboard.json"
    expected_cache = tmp_path / ".ccusage_cache.json"
    monkeypatch.setattr(codex_pricing, "refresh_catalog", refresh_openai)
    monkeypatch.setattr(generate_statusboard.reconcile, "refresh", refresh_ccusage)
    monkeypatch.setattr(generate_statusboard, "build_statusboard", lambda **_kwargs: {})
    monkeypatch.setattr(generate_statusboard, "write_statusboard", lambda *_args, **_kwargs: None)
    monkeypatch.setattr(
        sys, "argv", ["generate_statusboard.py", "--reconcile", "--out", str(output)]
    )

    assert generate_statusboard.main() == 0
    assert calls["openai"] == (
        tmp_path / ".openai_pricing_cache.json", True,
    )
    assert calls["ccusage"] == expected_cache


def test_coverage_uses_dynamic_catalog_and_leaves_unknown_models_unpriced():
    models = [
        {"modelName": "gpt-6-luna", "totalTokens": 80},
        {"modelName": "codex-auto-review", "totalTokens": 20},
    ]

    assert codex_pricing.pricing_coverage(models, codex_pricing.CODEX_PRICES) == 0.8


def test_unpriced_codex_usage_flag_marks_both_rollups_not_explicit_zero_claude():
    codex_payload = {"models": [
        {"modelName": "codex-auto-review", "totalTokens": 20, "cost": 0.0},
        {"modelName": "gpt-6-luna", "totalTokens": 10, "cost": 0.25},
        {"modelName": "not-observed", "totalTokens": 0, "cost": 0.0},
    ]}
    combined_payload = {"models": [
        {"modelName": "codex-auto-review", "totalTokens": 20, "cost": 0.0},
        {"modelName": "dots3-note-prev", "totalTokens": 30, "cost": 0.0},
    ]}
    claude_payload = {"models": [
        {"modelName": "dots3-note-prev", "totalTokens": 30, "cost": 0.0},
    ]}

    generate_statusboard._mark_unpriced_codex_models(
        [
            {"modelName": "codex-auto-review", "totalTokens": 20},
            {"modelName": "gpt-6-luna", "totalTokens": 10},
            {"modelName": "not-observed", "totalTokens": 0},
        ],
        [codex_payload, combined_payload],
        codex_pricing.CODEX_PRICES,
    )

    assert codex_payload["models"][0]["hasUnpricedUsage"] is True
    assert combined_payload["models"][0]["hasUnpricedUsage"] is True
    assert "hasUnpricedUsage" not in codex_payload["models"][1]
    assert "hasUnpricedUsage" not in codex_payload["models"][2]
    # Claude's known, explicit $0 must not be mistaken for missing pricing.
    assert "hasUnpricedUsage" not in combined_payload["models"][1]
    assert "hasUnpricedUsage" not in claude_payload["models"][0]

