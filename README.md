# simon — system monitoring for humans

> **si**mple **mon**itor. Working name — rename freely (see naming notes in [docs/00-VISION.md](docs/00-VISION.md)).

**One-paragraph pitch:** Every system monitor — Activity Monitor, htop, btop, glances, mactop — shows raw process lists and jargon (RSS, wired memory, 41 separate "Brave Helper" rows). simon flips it: a blazing-fast Rust core groups processes into the *apps humans recognize* ("Brave — 3.8 GB, that's a lot"), explains everything in plain language, labels what's safe to touch, and offers one-click actions like "Quit Slack". The core is a reusable engine with a plugin system; on top of it we build an ecosystem: CLI, web dashboard, menu bar app, Telegram alerts, Claude Code integration, cron-job tracking, and more.

## Status

📐 **Planning phase.** This repo currently contains only design documents. No code yet.

## Document map

Read in order for full context; each phase doc is self-contained enough to execute independently.

| Doc | What it covers |
|---|---|
| [docs/00-VISION.md](docs/00-VISION.md) | Problem, audience, differentiators, prior-art analysis, success criteria |
| [docs/01-ARCHITECTURE.md](docs/01-ARCHITECTURE.md) | Monorepo layout, crate graph, communication model, data model, perf budgets |
| [docs/02-PLUGIN-API.md](docs/02-PLUGIN-API.md) | Plugin trait specifications (`Collector` / `Actor` / `Enricher`), stability rules |
| [docs/03-PHASE-1-CORE.md](docs/03-PHASE-1-CORE.md) | **Executable plan** for phase 1: core engine + plugin API + reference CLI |
| [docs/04-PHASE-2-DAEMON.md](docs/04-PHASE-2-DAEMON.md) | Daemon mode: Unix-socket server, binary frame protocol, multi-client subscribe |
| [docs/05-PHASE-3-SERVER-WEB.md](docs/05-PHASE-3-SERVER-WEB.md) | HTTP/WebSocket server, friendly web dashboard UX, Telegram notifier |
| [docs/06-PHASE-4-APPS.md](docs/06-PHASE-4-APPS.md) | Menu bar (Tauri) app, Claude Code / MCP integration |
| [docs/07-PLUGINS-ROADMAP.md](docs/07-PLUGINS-ROADMAP.md) | Future plugins: cron tracker, background-process watcher, battery/temp/network |
| [docs/98-RESEARCH-METRICS-HUB.md](docs/98-RESEARCH-METRICS-HUB.md) | Archived research: generalized metrics-hub concept (explored, not adopted) |
| [docs/99-DECISIONS.md](docs/99-DECISIONS.md) | ADR log — every decision made and why |

## Execution order

1. **Phase 1** (docs/03) — `simon-plugin-api` + `simon-core` + `simon-cli`. Everything else depends on this.
2. **Phase 2** (docs/04) — daemon mode. Unblocks multi-client scenarios.
3. **Phase 3** (docs/05) — server + web dashboard + Telegram. First non-technical-user-facing artifact.
4. **Phase 4** (docs/06) — menu bar app, Claude integration. Order between them is flexible.
5. Plugins (docs/07) can land any time after Phase 1.
