# Changelog

All notable changes to Statusboard will be documented in this file.

## [1.0.0] - 2027-01-02

### Added

- **Native Rust Desktop Application**: Rebuilt Statusboard as a self-contained pure-Rust Windows desktop application (`eframe` / `egui` with OpenGL and Direct3D 12 fallback) shipping as a single portable `statusboard.exe` with bundled SQLite, Windows UI Automation accessibility, high-DPI geometry persistence, system font selection with CJK and monospace fallbacks, light/dark themes, and English/Chinese UI localization.
- **Seven Read-Only Coding Agent Providers**: Added local read-only telemetry ingestion across Claude Code, Codex (JSONL and multi-frame Zstd rollouts), Cursor, Gemini CLI, OpenCode, DeepSeek Harness (multi-frame Zstd), and Antigravity, with isolated temporary WAL snapshot copies for SQLite databases and non-overlapping legacy archive import.
- **Multi-Layout Workspace & Companion Windows**: Added three switchable layouts (Sidebar, Control Center, Workbench), Today (UTC) and 7/30/90-day/all-time/custom dual-month date ranges, six-metric period comparisons with per-agent deltas, a tray Quick Peek flyout (`Alt+Shift+S`), and a draggable always-on-top pinned session monitor window.
- **Continuous Virtualized Session Reader & Cross-Agent Search**: Added a virtualized conversation reader with navigable outline, GFM Markdown and structured question rendering, expandable process and tool-call disclosures, in-conversation search (`Ctrl+F`) preserving scroll position, global command palette (`Ctrl+K`), and zero-persistence cross-agent local full-text search (`Ctrl+Shift+F`).
- **Exact Pricing Engine & Cost Insights**: Replaced external `ccusage` CLI dependency with a native `PicoUsd` integer pricing engine, bundled model catalog (`pricing_catalog.json`), exact-first identity resolution with `ExplicitZero` vs `Unpriced` semantics, request-level long-context tiering, local pricing overrides, optional OpenRouter daily sync, and Deep Cost & Efficiency Insights (`Alt+I`, covering cache economics, long-context saturation, and cross-agent efficiency).
- **Live Session Radar, Notifications & Local Actions**: Added real-time `Running` / `Waiting` / `Idle` detection, native WinRT desktop notifications for task completion, budget thresholds, burn spikes, and context saturation, one-click actions to open workspaces/logs/terminals/editors or resume sessions, privacy-safe Markdown/CSV report exports, redacted diagnostics export, and an optional `%LOCALAPPDATA%\cc-statusboard\live_status.json` feed.

### Changed

- Removed the legacy Python collector, local HTTP server, and web frontend in favor of a seven-crate Rust workspace (`domain`, `pricing`, `providers`, `storage`, `scanner`, `application`, `desktop`).
- Standardized UTC-day attribution across projects, sessions, charts, insights, and reports, grouping Workbench projects by normalized folder path and merging resumed multi-file sessions.
- Replaced full-blob snapshot rewrites with per-session incremental SQLite snapshot updates (schema v4, backward-compatible with v2/v3), scoped parse caches to application data paths, shared a bounded four-thread Rayon pool for scanning and search, and used cooperative cancellation with standard-library channel scheduling.
- Configured Windows CI across MSVC and MinGW-w64 targets (formatting, Clippy with `-D warnings`, and workspace tests) and automated portable ZIP + SHA-256 GitHub Releases packaging including `LICENSE` and `Agent-marks.md`.

## [0.7.1] - 2026-10-15

### Added

- Project and session lists show their first 10 rows by default, with sticky
  controls to show all rows or return to the top 10.
- Codex API-equivalent estimates use bundled rates for explicitly listed
  GPT-6/6.1 model IDs and a locally cached copy of OpenAI's official Standard
  short-context catalog. Unknown IDs and internal aliases remain unpriced;
  these estimates are not subscription billing.
- An independent background worker refreshes the catalog every six hours and
  retries failed refreshes or observed unknown IDs on a bounded 15-minute
  cadence. Failed refreshes retain last-known-good rates, bundled rates remain
  available offline without a valid cache, and published rate changes reprice
  existing cached token history.
- Model costs with no published rate are marked with a dash and a "No published
  rate" tooltip; partial estimates are labeled, while ordinary zero-cost rows
  retain their formatted value.

### Changed

- Expand and collapse controls use a minimal inline SVG chevron with a short
  reduced-motion-aware flip. Their sticky footer spans the full panel, stays
  available for the panel's full height, uses equal vertical insets, and waits
  until the panel heading clears the footer before appearing.

### Fixed

- Token throughput's rolling 1M, 3M, 6M and 1Y presets now start from the
  corresponding date before today's UTC date, clamping at month ends and across
  leap years. The all-time and custom date ranges remain available.

## [0.7.0] - 2026-10-15

### Changed

- Claude Code and Codex session scans are now cached in a local SQLite database.
  Rebuilds reuse unchanged sessions, rescan only new or changed files, and
  replace changed-session snapshots so tokens are never added twice. Raw prompt
  text is not copied into the cache.
- When source logs are missing, an older local statusboard can restore Claude
  session, project, daily and model summaries. The archive is kept separately
  and imported only when its session IDs and dates do not overlap live data.

## [0.6.0] - 2026-09-26

### Changed

- Minimum supported Python version is now 3.11, matching the collector's use
  of `typing.NotRequired`.
- Claude Code and Codex JSONL rows are streamed instead of loading each file
  into a parsed list. Codex still reads each file once: it retains only usage
  counters needed to resolve model context that arrives later in the log.
- The UI production build now checks TypeScript before running Vite.
  A selected collector regression suite is versioned and runs in CI on
  Windows and Linux; CI also checks the committed UI bundle and builds
  the Python wheel.

### Fixed

- Concurrent watcher and pricing refresh rebuilds are serialized. Artifact
  writers use separate temporary files and serialize replacement of the
  shared JSON file, avoiding publish failures on Windows and older snapshots
  overwriting newer ones.
- The native-vs-ccusage cross-check compares the same model set on both sides.
  A native-only model no longer inflates `meta.totalTokensDiffPct`.
- Project and session estimates now retain each file's input, output, and
  cache token mix. Codex costs no longer use a global model-wide blended rate
  when allocating cost to projects and sessions.
- An unchanged JSONL fingerprint skips ccusage only while its pricing cache is
  younger than six hours; an expired cache is refreshed even without new logs.

## [0.5.1] - 2026-09-13

### Added

- `bin/install` and `bin\\install.cmd`: one-time macOS/Linux and Windows
  installers. They install this local checkout in editable mode and configure
  the current user's command path, so subsequent terminals can run
  `cc-statusboard` from any directory without manual `pip` or `set` commands.

### Fixed

- A first global launch now rebuilds the served artifact after the background
  ccusage pricing refresh completes. Claude Code no longer remains at
  `no pricing data yet` / `~$0.000` merely because its new user data
  directory started without a cache.
- The displayed UI build version and both package manifests now agree
  on `0.5.1`.

### Changed

- Local-checkout setup documentation now recommends editable installation, so
  routine Git updates do not require another `pip install --upgrade`.

## [0.5.0] - 2026-09-13

### Added

- Installable Python package with a global `cc-statusboard` console command.
  After `pipx install .` or `python -m pip install .`, it can be called from
  any directory and supported terminal without locating the checkout.
- Conventional CLI aliases: `-w` / `--watch`, `-p` / `--port`, `-n` /
  `--no-open`, and `-V` / `--version`; `--data-dir` and
  `CC_STATUSBOARD_DATA_DIR` explicitly control generated local state.
- The production UI is bundled as package data, so starting the
  installed command needs no Node.js or source checkout.

### Changed

- Global launches write generated `statusboard.json` and the ccusage cache to
  a user-writable platform data directory instead of site-packages. Existing
  project-local wrappers preserve their original checkout-root output.
- Windows setup instructions now use Python's built-in `pip` path and explain
  the one-time user `Scripts` PATH entry; `pipx` remains an optional installer.

## [0.4.2] - 2026-09-13

### Added

- Multi-agent source rail below the hero readout. It supports All and
  multi-selecting Claude Code, Codex, and future placeholder adapters; the
  initial view selects every source.
- Codex session collection for active and archived local rollout JSONL files.
  Its data drives the same tokens, models, activity, projects, sessions and
  advanced-analysis panels as Claude Code.
- Local copies of the real Anthropic mark (Simple Icons, CC0) and the official
  OpenAI Blossom are used for the connected-agent controls.
- Codex API-equivalent cost estimates for locally identified GPT-5.6 Sol,
  Terra and Luna models, using published OpenAI input, cached-input, cache
  write and output rates. The UI distinguishes this estimate from an invoice.

### Fixed

- Older Codex rollouts now read usage from legacy
  `event_msg/token_count.info.{total,last}_token_usage` records, instead of
  displaying projects and sessions with tasks but no tokens.
- Metadata-only/imported Codex transcript stubs are excluded from usage task,
  project and session rollups, eliminating all-zero telemetry rows and their
  artificial hour-of-day spike.
- Codex sessions use their native session ID from `session_meta` rather than
  the transport filename prefix (`rollout-…`).
- Cost provenance is now explicit in the combined view: Claude uses ccusage
  estimates; Codex uses published OpenAI API-equivalent rates; undocumented
  internal aliases remain visibly unpriced rather than borrowing another
  model's rate.

## [0.4.1] - 2026-09-01

Second external-review pass (maintainer-standard): semantics honesty, schema
contract, privacy.  No reachable-data number changes except where noted.

### Changed

- **Pricing fallback denominator** switched from `priced cost ÷ all tokens` to
  `priced cost ÷ priced tokens` — the standard weighted average of the priced
  universe, no longer diluted by unpriced volume.  Only affects models with no
  pricing-table entry at all (none exist in current data); explicit $0 prices
  (e.g. free/unknown-price models reported at cost 0 by ccusage) are honored
  as-is and never trigger the fallback.
- `statusboard.json` is now a declared contract: `collector/contracts.py`
  defines the full artifact shape (`StatusboardArtifact` + every block),
  mirroring the display types one-to-one.  Documentation-grade typing at
  the aggregation boundary — internals stay plain dicts.
- `activeSeconds` documented as **inferred interaction time** (bounded
  inter-task interval, cap 2 h) — not measured execution time.  Name kept for
  artifact compatibility.

### Added

- `meta.pricingCoverage`: share of native tokens covered by a model-level
  price (0–1), so dollar estimates can be read together with how much is
  table-priced vs fallback-estimated; the Spend tile tooltip reports it.
- `advanced.promptCategories.classifierVersion` ("v1"): the heuristic split is
  a product rule, and regex edits must now be versioned so category-share
  shifts are attributable; the panel shows the version.

### Fixed

- `tasks.longestSeconds` no longer falls back to the longest project average —
  two different statistics conflated.  When no task intervals were observed it
  stays 0 ("unknown"); `longestAverageSeconds` remains the honest project-level
  stat.  The removed fallback was provably value-identical for reachable data.
- Project/session `averageSeconds` divide by the real task count (zero tasks →
  0, not `activeSeconds / 1`); the old `max(1, tasks)` guard could never change
  a reachable value but obscured the semantics.
- Privacy: the workflow timeline no longer carries `"file"` — an absolute
  local path (`C:\Users\…\projects\…`) the UI never read.  The artifact
  now contains no machine paths beyond `projectPath`.
- README gained the project's core invariants as first-class docs: privacy
  boundary (aggregate-only artifact), native = authoritative / ccusage =
  eventually-consistent oracle, pricing semantics, `activeSeconds` semantics.
  The fingerprint's append-only assumption and `FileScan`'s "observed facts
  only" boundary are now stated invariants in the code.

## [0.4.0] - 2026-08-31

### Changed

- **Architecture (A3): the rebuild critical path no longer runs `ccusage`.** Global totals, the model breakdown and the daily series are computed natively from the deduplicated JSONL `message.usage` records (`native_usage.py`), so a full rebuild costs the scan time alone (~4 s) and stays fresh during active use. Previously ccusage (28–32 s per call at ~283 MB, fatal in parallel) froze the token/model/daily panels for as long as the session stayed active.
- `ccusage` is demoted to a background reconciler and pricing source (`reconcile.py`): it runs serially with a 300 s timeout at server start and every 6 h, refreshing `.ccusage_cache.json` (now `{fingerprint, ranAt, daily}`; legacy caches with a `session` block still readable). It can never stall or fail a rebuild.
- Headline token/cost figures switched from the ccusage aggregation to the JSONL-native one — and the reconciliation uncovered a misreading in the old accounting: ccusage's daily rollup also covers other agents' session logs (`~/.codex`, the gpt-*/codex-* models ≈ 4.75% of its volume here). The cross-check now compares only models both sides see (`meta.ccusageTotalTokens`), reports the excluded volume as `meta.ccusageOtherAgentsTokens`, and on the same model universe the two totals agree to within ±0.05% on a fresh reconciliation (the diff drifts slightly positive while the ccusage cache ages — see `meta.ccusageReconciledAt`) — not the ~5% gap the old accounting suggested.
- Dollar figures are priced natively (tokens × blended per-model unit rates derived from ccusage's daily `modelBreakdowns`); the UI marks every cost with a "~" and a confidence tooltip (blended pricing, ±10% on router models).
- The P2-2 backlog trigger condition was rewritten: the per-file parse cache now targets the scan stage (watched via the new timing log), not the ccusage stage that actually hit the wall.

### Added

- `meta` block in `statusboard.json`: `pricingSource` / `pricingAsOf`, `ccusageReconciledAt`, `ccusageTotalTokens`, `ccusageOtherAgentsTokens`, `totalTokensDiffPct` — provenance for what is native (always fresh) vs. what leans on ccusage.
- `tasks.filterStats` sentinel: how user-shaped entries were classified (toolResult / isMeta / injected-prefix / task), so an upstream JSONL format change shifts a visible distribution instead of silently distorting task metrics; the build prints a warning when the injected share exceeds 55%.
- `[timing]` rebuild latency log (`scan / aggregate / total`) and ccusage duration logging in the reconciler — trigger conditions can now be data-driven.
- `python collector/generate_statusboard.py --reconcile` for an on-demand ccusage refresh.

### Fixed

- Active-use staleness: ccusage-side panels (tokens/cost/models/daily) no longer freeze while Claude Code is running, and the silent partial-staleness mode (fallback to a stale ccusage cache behind a fresh `generatedAt`) is structurally gone — the only numbers that can age are pricing, which is labeled with its as-of date.
- A failed ccusage run with no cache at all no longer aborts the build; costs price to 0 and `meta.pricingSource` flags it.
- Zero-usage synthetic assistant entries (model `<synthetic>`: error bubbles, interrupt notices) no longer appear as 0-token rows in the model breakdown.

## [0.3.1] - 2026-08-31

### Changed

- Activity heatmap: the plain CSS `:hover` cell scale is replaced by a subtle ripple across the hovered cell's 3×3 neighbourhood, written synchronously from a delegated `mouseover` listener so it tracks the cursor with no frame of lag on fast swipes; the highlight ring is gone and the grid JSX is memoized so tooltip re-renders never touch the ~340 cells
- Tasks: the hour-of-day distribution's hover target is now the full-height column (zero-count hours included, so every hour shows its tooltip) while the brighten/glow effect stays on the bar itself

### Fixed

- Token throughput: toggling total/stacked no longer shifts the x-axis and plot area (the legend is always mounted and merely hidden in total view)

## [0.3.0] - 2026-08-30

### Added

- Per-session analytics: every session gets a tokens/cost/tasks rollup (subagent sidechain logs fold into their parent session) with a sortable Sessions table answering "which session was the most expensive?"
- Token throughput: a stacked mode showing the daily input / output / cache-read / cache-creation composition, plus outlier markers on days beyond mean + 2σ
- "Today" metric tile: tokens used today with a ±% vs-yesterday indicator (replaces the Current Streak tile)
- ccusage outage resilience: when a data build fails, the server keeps serving the last known-good `statusboard.json` instead of refusing to start
- Task-duration stats are emitted as fixed-size summaries (`longest` / `count` / `p50` / `p90`)
- Stale-state signalling: while builds fail, responses carry an `X-Statusboard-Stale` header and the top bar shows "stale since HH:MM:SS — showing last known-good data"
- ccusage output cache keyed by the JSONL input fingerprint — unchanged data skips the ccusage subprocesses entirely (startup ~55 s → ~4 s), the two ccusage calls run in parallel, and a failed refresh falls back to the stale cache
- Prompt taxonomy expanded from 8 to 14 categories (`continue`, `git`, `run`, `ui`, `maintain`, `report` added) with colloquial synonym patterns mined from real "other" prompts — the "other" share drops from 59% to ~18%
- Prompt categories panel shows a hint bar when the "other" bucket exceeds 40%, flagging the heuristic split as a rough hint

### Changed

- Single-pass parsing pipeline: every JSONL file is read exactly once per rebuild (previously ~8 times); the JSONL change watcher is one shared implementation with a 10 s rebuild cooldown
- Task definition tightened: system-injected user messages (`isMeta` caveats, slash-command expansions, interrupt placeholders) no longer count as tasks — task totals dropped ~35% and all task metrics now share one consistent population
- "Cache hit" metric replaced by "Cache share" = `cache_read / (cache_read + cache_creation + input)`, computed once in the backend (the old read/(read+creation) ratio was systematically inflated)
- Tool-usage per-project breakdown uses the same normalized project labels as the project table; subagent tool calls fold into the parent project
- `statusboard.json` slimmed from 221 KB to ~72 KB: raw 6k-element task-duration array removed, compact serialization by default (`--pretty` to opt out), and no prompt text in the artifact (prompt-category examples and workflow-timeline prompt labels dropped)
- The UI skips re-rendering when a poll returns an unchanged `generatedAt`
- The aggregator no longer imports ccusage under the hood — normalization happens in the build entrypoint
- Advanced analytics reordered: Prompt categories and Tool usage (15 tools, always expanded) now sit above Model efficiency and Workflow timeline

### Fixed

- Token trend could render NaN when a custom range included a date that only had task data (daily slots lacked the token fields)
- `normalize_totals` tolerates null / string numbers in ccusage output
- The workflow timeline no longer lists subagent sidechain files as sessions
- Files under `memory/` directories are never treated as session logs
- Duplicate `TimelineEvent` / `TimelineSession` type definitions unified into `types.ts`
- Background task notifications and list-shaped interrupt placeholders leaked into the task population (now filtered alongside the string-shaped ones)
- Prompt-category bars could be squeezed to zero width in the third-width layout (rank column hidden below xl, label column resized)

## [0.2.0] - 2026-08-30

### Added

- Real per-project token accounting: tokens are measured from the JSONL `message.usage` records (deduplicated per API response via `message.id`) instead of being estimated from file-count share; per-project cost is priced per model using unit prices derived from ccusage daily `modelBreakdowns` (global-average fallback for unpriced models)
- Project entries now carry a per-model `modelUsage` breakdown
- Token throughput panel: selectable time range (all / 1M / 3M / 6M / 1Y) plus a custom range with a fully English calendar picker (year dropdown, one-click start/end switching, viewport-edge flipping)
- Models panel: rollup-by-provider mode with one aggregated bar per provider
- MIT license
- This changelog

### Changed

- All dates rendered in pinned en-US formatting regardless of OS/browser locale; CJK font fallbacks added for unavoidable Chinese folder names
- Activity heatmap redesigned as a fixed last-6-months, token-only grid that fills its card width with square cells, uniform gaps on both axes and month labels aligned to their columns; mouse-follow tooltip and cursor spotlight
- Layout: Token throughput, Models and Project statusboard are standalone panels; Tasks sits beside Activity at equal height; metric strip expanded to six tiles (adds Cache Hit)
- Tasks panel: the hour-of-day chart now renders the real task distribution (`tasks.hourlyTasks`, local-hour buckets) instead of a hardcoded placeholder shape, with a heatmap-style cursor-following tooltip showing the hour range and task count
- Activity heatmap: the viewport keeps its 6-month size but the grid now spans the full history with a six-month empty lead-in — drag or touchpad-scroll horizontally to pan back in time, pinned to the most recent weeks by default
- Server start now rebuilds the UI bundle whenever `dist` is older than the sources (`--no-build` to skip), so every launch path serves the latest UI instead of a stale build

### Fixed

- Server served the stale `statusboard.json` baked into the UI bundle instead of the freshly generated root file
- Vite dev server served a mirror copy (a public copy of `statusboard.json`) that could go stale; dev and production now read the root `statusboard.json` directly — a single data artefact
- Task-tool subagent logs were counted as standalone projects (25 fake `agent-*` worktree projects); they now fold into their parent project's tokens, and their prompts no longer count as user tasks
- Cache Hit stat tile showed 1% instead of 99.5% (percent-scale bug)
- Per-project tokens/cost were identical across all single-file projects (file-share estimation replaced by real measurement, see above)

## [0.1.0] - 2026-08-28

### Added

- Data collection layer: ccusage wrapper (session/daily/monthly) and JSONL parser (tasks, active time, projects) joined by an aggregator into a single `statusboard.json`
- Advanced analytics: tool usage, prompt categories, model efficiency, workflow timeline
- React + Vite + Tailwind mission-control dashboard: hero readout, metric strip, activity heatmap, token trend, model distribution, tasks panel, project table
- CLI: `generate_statusboard.py` (one-shot / watch), `serve_statusboard.py` (static server + auto-regeneration), cross-platform `bin/` launchers
