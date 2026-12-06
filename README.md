# simon — system monitoring for humans

> **si**mple **mon**itor. Working name — rename freely (see naming notes in [docs/00-VISION.md](docs/00-VISION.md)).

**One-paragraph pitch:** Every system monitor — Activity Monitor, htop, btop, glances, mactop — shows raw process lists and jargon (RSS, wired memory, 41 separate "Brave Helper" rows). simon flips it: a blazing-fast Rust core groups processes into the *apps humans recognize* ("Brave — 3.8 GB, that's a lot"), explains everything in plain language, labels what's safe to touch, and offers one-click actions like "Quit Slack". The core is a reusable engine with a plugin system; on top of it we build an ecosystem: CLI, web dashboard, menu bar app, Telegram alerts, Claude Code integration, cron-job tracking, and more.

## Status

All four phases are implemented, plus the first plugin:

- ✅ **Phase 1** — core engine + plugin API + CLI (`simon`)
- ✅ **Phase 2** — `simond` daemon + `simon-client` + `simon --daemon`
- ✅ **Phase 3** — `simon serve`: web dashboard, JSON/WS API, Telegram notifier
- ✅ **Phase 4** — `simon-menubar` (Tauri tray app) + `simon-mcp` (Claude integration: `claude mcp add simon -- simon-mcp`)
- ✅ **Plugin: extensions** — per-extension RAM attribution inside editors/browsers (`simon ext`)
- ✅ **Plugin: ai** — a `cctop` for every AI coding agent: live Claude Code / Codex / Grok / Kimi agents plus tokens and ≈ cost per project, model and subscription (`simon ai`)

Quality gates: 80 tests, clippy-clean, criterion perf budgets, and a
[sentrux](https://github.com/sentrux/sentrux) structural gate
(`.sentrux/rules.toml` encodes the ADR boundaries; `sentrux gate` compares
against the saved baseline).

## Install

```bash
brew install zot24/tap/simon                 # simon, simond, simon-mcp
brew install --cask zot24/tap/simon-menubar  # menu bar app (Apple Silicon)
```

Website and docs: <https://zot24.github.io/simon/> (source in [`site/`](site/)).

## Quickstart

From a checkout:

```bash
cargo build --release
./target/release/simon            # one friendly snapshot
./target/release/simon watch      # live view, ~1 s updates
./target/release/simon quit Slack # graceful quit (asks first; --force to insist)
./target/release/simon json       # full snapshot for scripts
./target/release/simon --all      # include system items (read-only)
./target/release/simon ai         # running AI agents + today's token spend
./target/release/simon ai totals --period 7d --by model

./target/release/simond &         # share one engine across clients…
./target/release/simon --daemon   # …every command works against it
```

Numbers you can trust: group totals match `ps` aggregation within ~10%; a
group's process count matches `pgrep`. Memory figures are summed RSS —
shared pages count once per process, same as `ps`, slightly above what
Activity Monitor's "Memory" column shows.

Perf (Apple Silicon, ~550 live processes): full tick ≈ 5 ms (budget 50 ms),
snapshot encode ≈ 5 µs, `simon` release binary ≈ 4.7 MB (budget 5 MB). Budgets are enforced by
`cargo bench -p simon-core` and tripwire tests.

## Workspace

| Crate | What it is |
|---|---|
| `crates/simon-plugin-api` | Stable contract: `Snapshot` data model + `Collector`/`Enricher`/`Actor` traits |
| `crates/simon-core` | The engine: collectors, group→classify→humanize pipeline, quit actor, tick loop |
| `crates/simon-cli` | `simon` — the reference frontend |

## Document map

Read in order for full context; each phase doc is self-contained enough to execute independently.

| Doc | What it covers |
|---|---|
| [docs/00-VISION.md](docs/00-VISION.md) | Problem, audience, differentiators, prior-art analysis, success criteria |
| [docs/01-ARCHITECTURE.md](docs/01-ARCHITECTURE.md) | Monorepo layout, crate graph, communication model, data model, perf budgets |
| [docs/02-PLUGIN-API.md](docs/02-PLUGIN-API.md) | Plugin trait specifications (`Collector` / `Actor` / `Enricher`), stability rules |
| [docs/03-PHASE-1-CORE.md](docs/03-PHASE-1-CORE.md) | Phase 1 plan (✅ implemented): core engine + plugin API + reference CLI |
| [docs/04-PHASE-2-DAEMON.md](docs/04-PHASE-2-DAEMON.md) | Daemon mode: Unix-socket server, binary frame protocol, multi-client subscribe |
| [docs/05-PHASE-3-SERVER-WEB.md](docs/05-PHASE-3-SERVER-WEB.md) | HTTP/WebSocket server, friendly web dashboard UX, Telegram notifier |
| [docs/06-PHASE-4-APPS.md](docs/06-PHASE-4-APPS.md) | Menu bar (Tauri) app, Claude Code / MCP integration |
| [docs/07-PLUGINS-ROADMAP.md](docs/07-PLUGINS-ROADMAP.md) | Future plugins: extensions monitor, cron tracker, battery/temp/network |
| [docs/08-AI-USAGE.md](docs/08-AI-USAGE.md) | AI agent usage (`simon ai`): log sources, de-duplication, prices, subscriptions, `/api/ai` + JSON schema |
| [docs/98-RESEARCH-METRICS-HUB.md](docs/98-RESEARCH-METRICS-HUB.md) | Archived research: generalized metrics-hub concept (explored, not adopted) |
| [docs/99-DECISIONS.md](docs/99-DECISIONS.md) | ADR log — every decision made and why |

## Execution order

1. **Phase 1** (docs/03) — ✅ done: `simon-plugin-api` + `simon-core` + `simon-cli`.
2. **Phase 2** (docs/04) — daemon mode. Unblocks multi-client scenarios.
3. **Phase 3** (docs/05) — server + web dashboard + Telegram. First non-technical-user-facing artifact.
4. **Phase 4** (docs/06) — menu bar app, Claude integration. Order between them is flexible.
5. Plugins (docs/07) can land any time after Phase 1.
