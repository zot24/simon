# 06 — Phase 4: ecosystem apps (menu bar + Claude Code integration)

Two independent consumers proving the platform. Order between them is flexible; both consume Phase 1/2 APIs without modifying `simon-core` (that's the acceptance test of the architecture itself).

## 6A — `simon-menubar` (Tauri v2)

**Goal**: Stats-like always-visible glanceability with simon's humanization. Menu bar icon + dropdown panel; no dock icon.

- **Architecture**: Tauri v2 tray app. Rust backend embeds `Engine` directly (boundary 1 — no daemon needed) or attaches to `simond` if running (auto-detect socket). Frontend = same vanilla JS/CSS philosophy as the web dashboard — **reuse the dashboard's card/gauge components** (share `web/` assets between simon-server and simon-menubar via a workspace `web-ui/` folder; this is the reason Phase 3's dashboard avoids frameworks)
- **Tray title**: compact live text, user-selectable template: `▲73%` memory or `3.8G Brave` (top consumer). Update ≤ 1/s; render via Tauri tray API
- **Panel** (click tray): mini-dashboard ~360×480 — the two gauges + top-5 app cards + quit buttons + "Open full dashboard" link (launches simon-server if not running)
- **Alerts**: subscribe to `PressureChanged` → native notification via tauri-plugin-notification, same rate-limit rules as Telegram notifier (extract rules into a small shared `simon-alerts` module in simon-server or api if reuse demands)
- Study references: [Stats](https://github.com/exelban/stats) for UX conventions (what info earns menu bar pixels), [mac-stats](https://github.com/raro42/mac-stats) for Rust+Tauri tray specifics, [NeoHtop](https://github.com/Abdenasser/neohtop) for Tauri monitor plumbing
- Distribution: `.dmg` via tauri-bundler; signing/notarization documented but optional until public release

**Verification**: tray updates live; quit flow works from panel; app survives daemon restart (reconnect); memory of the menubar app itself < 80 MB (Tauri, not Electron — hold that line).

## 6B — `simon-mcp` (Claude Code integration)

**Goal**: Claude can answer "what's eating my RAM?" with real data and (with confirmation) act on it — replacing the ad-hoc `ps | awk` dance that inspired this project.

- **Form**: MCP server binary (stdio transport) using the official Rust MCP SDK (`rmcp`); embeds engine or attaches to daemon (prefer daemon: Claude sessions are ephemeral, collection state benefits from continuity)
- **Tools exposed**:
  - `system_overview()` → humanized summary (memory, cpu, pressure, top 5 groups) — small tokens, pre-digested
  - `list_apps(sort, include_system: bool)` → group table
  - `app_detail(name)` → one group incl. pids
  - `quit_app(name, force)` → maps to the quit-app actor; MCP tool description marks it destructive so the harness prompts the user; `Refused` outcomes surface as tool errors with the friendly reason
- Key design: return **humanized strings + compact numbers**, not raw process dumps — the MCP consumer is a language model; pre-digested data = fewer tokens, better answers
- Registration: `claude mcp add simon -- simon-mcp` documented in README; also a `/simon` skill idea (optional): skill instructs Claude to call `system_overview` first

**Verification**: in a live Claude Code session — "what's using my memory?" produces a correct grouped answer via one tool call; "quit slack" triggers permission prompt then actually quits Slack; System-group kill attempts get refused with the friendly message.

## Out of scope

Windows/Linux tray parity, widget/watch complications, Claude proactively monitoring (that's a hooks/cron composition users can build themselves — document the recipe).
