# Statusboard

Statusboard is a local-first Windows companion for people running multiple coding agents. The UI, telemetry pipeline, pricing and desktop integrations are written in Rust. The portable release contains one executable. It uses the Windows graphics driver, system fonts and desktop services, with SQLite compiled in.

## Desktop workflow

Open **Settings** with **Ctrl+,** to choose a sidebar, control center or workbench, language, theme and refresh policy. In **Desktop → Main font**, search installed families by English or Chinese name. Select a family or **Reset**, then **Save**. The app keeps separate fallbacks for Chinese and monospaced text. Code uses Cascadia Mono when available, followed by Consolas and Courier New. The main window uses the Windows desktop frame for snapping and resizing. Closing to the tray keeps scheduled monitoring active. Use the tray menu to quit.

| Action | Shortcut or entry point |
| --- | --- |
| Peek at live tasks, context usage, budget and notifications | Alt+Shift+S or click the tray icon |
| Keep one session above the editor | Pin in Quick peek or session details. Drag the header, click the project to return, or close the monitor independently |
| Jump to a command or session | Ctrl+K, then ↑ / ↓ and Enter |
| Search original logs across providers | Ctrl+Shift+F |
| Filter sessions or find in an open conversation | Ctrl+F |
| Select, inspect, return | ↑ / ↓, Enter, Esc |
| Compare cost, cache reuse and agent efficiency | Alt+I |
| Refresh now | F5 |

In Workbench, click a session to preview its model, activity and tools. Double-click or press Enter to open the reader. Sidebar and Control center open sessions on a single click. In Insights, click a cache or context warning to inspect the affected session.

The session reader presents a continuous, virtualized transcript. User messages sit on the right and final agent replies on the left. The model comes from the turn when available and falls back to the session model. Expand a process summary to see progress updates and individual tool calls in sequence. Expand one call for its recorded input and output. Failures and interruptions remain visible when collapsed. Use the outline to navigate the conversation and Ctrl+F to find messages or commands.

The outline groups initial project instructions under **Instructions**. Use the arrow next to a request to see its follow-up exchanges. Codex questions and answers appear in pairs in the transcript. A search hit reveals the corresponding outline group. If an exchange is incomplete, use **Copy source text** to inspect the original record.

Both user and agent messages support aligned, horizontally scrollable tables, task lists, nested lists, quotes, strikethrough and fenced code. Copy a message to get its original Markdown or copy an individual code block. Embedded links and images never request remote content. For sources without readable text the reader falls back to recorded activity. Use the toolbar to open a workspace, reveal its log or resume a supported session. External editors and agent CLIs are optional and used only for their corresponding actions.

**Today** is the current UTC date. The 7/30/90-day ranges end on the latest recorded date. Trends compare six metrics against an immediately preceding period of equal length when history permits. Workbench groups projects by normalized folder path. Requests and tasks retain their UTC dates across midnight and model changes. Aggregate-only records use the last active UTC day. The heatmap, task categories and local-hour distribution cover source history. Reports use the selected sources and date range. Estimated costs depend on coverage in the model catalog.

## Supported Coding Agents

| Agent | Local Storage | Read Isolation | Capabilities |
| --- | --- | --- | --- |
| **Claude Code** | `~/.claude/projects/**/*.jsonl` | Streaming read-only + file cache | Exact tokens, cache breakdown, tools, tasks, workflow timeline |
| **Codex** | `~/.codex/{sessions,archived_sessions}/**/*.jsonl` | Streaming read-only + file cache | Exact tokens, cache/reasoning breakdown, tools, tasks, timeline |
| **Cursor** | `%APPDATA%/Cursor/User/globalStorage/state.vscdb` | Isolated temp WAL snapshot copy | Token usage & session metrics |
| **Gemini CLI** | `~/.gemini/tmp/**/chats/*.json` | Read-only JSON scan | Exact tokens, cache/reasoning breakdown, tasks |
| **OpenCode** | `~/.local/share/opencode/opencode.db` | Isolated temp WAL snapshot copy | Exact tokens, cache/reasoning breakdown, tools, tasks, timeline |
| **DeepSeek Harness** | `~/.dsh/sessions/**/*.zstd` | Streaming zstd read-only + file cache | Exact tokens, cache breakdown, tools, tasks |
| **Antigravity** | `~/.gemini/antigravity/` (DB + transcripts) | Isolated temp WAL snapshot copy + file cache | Exact tokens, cache/reasoning breakdown, tools, tasks, timeline |

## Workspace

| Crate | Responsibility |
| --- | --- |
| `domain` | Session types, settings, prompt classification, exact integer pico-USD arithmetic |
| `pricing` | Model normalization, bundled catalog, overrides, optional OpenRouter sync |
| `providers` | Seven read-only adapters, archive import, isolated SQLite copies, incremental parsing, transcript search |
| `storage` | SQLite snapshot cache and atomic configuration updates |
| `scanner` | Parallel scans, file watchers, schedule, watchdog, insights, reports and redacted diagnostics |
| `application` | Serialized worker, snapshot publication, period comparison, project accounting and indexed selection |
| `desktop` | `statusboard.exe`, native egui views, eframe with OpenGL and Direct3D 12 rendering and Windows integration |

## Development

Build on Windows 10 or 11 x64 with stable Rust, a C toolchain for bundled SQLite, and Windows resource tools. The MSVC toolchain uses Visual Studio Build Tools and the Windows SDK. MinGW-w64 uses GCC and windres. If OpenGL initialization fails, Statusboard retries with the Direct3D 12 backend. Install a Simplified Chinese font such as Microsoft YaHei for Chinese text.

```powershell
cargo run --locked -p statusboard
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --release --locked -p statusboard -j 4
```

Run `target/release/statusboard.exe` or copy it to a portable directory. The release workflow reads the application version from Cargo metadata. Change `workspace.package.version` in the root manifest and refresh the workspace lockfile together. The CI matrix tests formatting, Clippy and unit/integration tests on both MSVC and MinGW-w64. The release workflow packages `statusboard.exe`, `LICENSE`, agent artwork credits (`Agent-marks.md`) and a separate SHA-256 checksum file into a portable ZIP. A matching `v<version>` tag push publishes those assets to GitHub Releases. Manual runs create artifacts only.

The optional live scan test reads the current user's agent data and is excluded from routine CI.

## Data and privacy

- Settings, local pricing overrides and window geometry live under `%APPDATA%\cc-statusboard`. The SQLite cache, remote price cache, logs and optional `live_status.json` feed use `%LOCALAPPDATA%\cc-statusboard`. Existing installations reuse those paths.
- The application reads agent data locally. SQLite sources are copied with their WAL to a temporary directory, where SQLite rebuilds its shared-memory index. The reader retains up to two isolated copies, checks the database and WAL stamps before reuse, and releases them after 20 seconds of inactivity. Raw prompts are excluded from telemetry snapshots, diagnostics and reports.
- Pricing uses the [bundled catalog](pricing_catalog.json) and local overrides. Optional daily updates fetch [OpenRouter model rates](https://openrouter.ai/api/v1/models) without sending session data. Disable daily sync for offline operation. Explicit zero prices and missing rates have distinct semantics. Unknown models stay unpriced. A long-context multiplier applies only to a measured request above the rate threshold. The app stores numeric request counts for repricing. Aggregate-only sources use standard rates.

## License

MIT — see [LICENSE](LICENSE).
