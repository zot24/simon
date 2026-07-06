# 05 — Phase 3: `simon-server` — web dashboard, JSON/WS API, notifiers

**Goal**: the first artifact a non-technical user touches. `simon serve` (or `simon-server` attached to `simond`) opens a friendly localhost dashboard. Also: the JSON/WebSocket edge API for any external integration, and the first push notifier (Telegram).

**Prerequisites**: Phase 1 (embed mode works alone); Phase 2 optional (server can embed an engine OR attach via simon-client — support both, embed is default).

## HTTP/WS API (axum, bind `127.0.0.1:9090` by default)

| Route | Description |
|---|---|
| `GET /` | embedded dashboard (rust-embed assets) |
| `GET /api/snapshot` | latest `Snapshot` as JSON |
| `GET /api/actions` | `Vec<ActionSpec>` — dashboard renders actions generically |
| `POST /api/action` | body = `ActionRequest` JSON → `ActionOutcome` (403 on `Refused`) |
| `GET /api/ws` | WebSocket: server pushes `{type:"snapshot"|"event", data:...}` per tick, coalesced keep-latest |

Security v1: localhost bind only, no auth. `--bind` for LAN exposure requires `--token <t>` (bearer) — refuse non-loopback bind without a token. CORS: same-origin only.

## Implementation status (2026-07-06)

Shipped and iterated well past this spec. The live dashboard additionally has:
sort control (Memory/CPU), type-to-filter with empty states, click-to-expand
rows (per-app memory sparkline + inline extensions breakdown), gauge
sparklines (~3 min in-page history), per-app trend arrows (▲/▼), FLIP
reorder animation with order-freeze during quit confirmation, keyboard
navigation (/ ↑↓ ⏎ q Esc), staggered first load, light mode
(prefers-color-scheme), prefers-reduced-motion support, themed scrollbar,
favicon, live timestamp, and a 420px narrow layout for the menu bar panel.
GroupIds serialize as strings in JSON (u64 exceeds JS 2^53). The section
below is the original design intent, kept for rationale.

## Dashboard UX spec (vanilla HTML/CSS/JS — no framework, no npm, no build step; assets embedded)

Design principles: zero jargon on the surface (hover tooltips explain), one screen, nothing to configure.

```
┌──────────────────────────────────────────────────────┐
│  Your Mac right now                        ● Live    │
│  ┌────────────────────┐  ┌────────────────────┐      │
│  │ MEMORY   ▓▓▓▓▓▓▓▓░ │  │ PROCESSOR ▓▓░░░░░░ │      │
│  │ 15 of 16 GB        │  │ 25% busy           │      │
│  │ "Memory is nearly  │  │ "Plenty of         │      │
│  │  full…"            │  │  headroom"         │      │
│  └────────────────────┘  └────────────────────┘      │
│                                                      │
│  What's using it                    sort: [Memory ▾] │
│  ┌──────────────────────────────────────────────┐    │
│  │ 🟢 Brave        3.8 GB  ▍2%   41 processes   │    │
│  │    biggest memory user            [Quit…]    │    │
│  ├──────────────────────────────────────────────┤    │
│  │ 🛠 claude       1.6 GB  ▍12%  12 processes   │    │
│  │ 🟢 Slack        640 MB  idle      [Quit…]    │    │
│  │ …                                            │    │
│  │ ▸ System & background (safe to ignore)       │    │  ← collapsed by default
│  └──────────────────────────────────────────────┘    │
└──────────────────────────────────────────────────────┘
```

- **Gauges**: color by pressure (green/amber/red), sentence from `HumanText` — the server never invents copy; all strings come from the core's humanizer (single source of truth)
- **App cards**: sorted by memory; classification badge; System groups collapsed under an expander and render **no** Quit button (actor refuses anyway — defense in depth)
- **Quit flow**: click Quit → inline confirm ("Quit Slack? It's using 640 MB.") → `Pending` state ("asked Slack to quit…") → group disappears on next snapshot → toast "freed about 640 MB"; if still present after 10 s, offer "Force quit" with stronger warning
- **Live updates** via WS; reconnect with backoff; stale (>5 s) → "reconnecting…" banner
- Group identity via `GroupId` for stable DOM/animation (FLIP on reorder)

## Notifier subsystem (first: Telegram)

`Notifier` trait inside simon-server (not the core plugin API — notifiers are edge consumers):

```rust
trait Notifier { fn notify(&self, event: &Event, snap: &Snapshot) -> Result<()>; }
```

- Subscribes to engine events with a rule filter (config: `notify_on = ["pressure_critical", "app_over_gb:4"]`), rate-limited (max 1 msg / 15 min per rule)
- `TelegramNotifier`: bot token + chat id from config file `~/.simon/config.toml`; message = humanized text ("⚠️ Your Mac's memory is nearly full. Brave is the biggest user at 4.1 GB.") with inline button → deep-link to dashboard
- Config-driven so a webhook/ntfy/email notifier is each ~50 lines later

## Tasks

1. axum skeleton + `/api/snapshot` + embed-or-client engine source abstraction
2. WS push with coalescing
3. Dashboard: static layout → live data render → quit flow → polish (tooltips, collapse, reconnect)
4. `/api/action` + generic action rendering from `/api/actions`
5. Token gate for non-loopback binds
6. Notifier trait + rules + rate limiting + Telegram impl
7. `simon serve` subcommand in CLI (embeds server crate)

## Verification

- Playwright-style manual script: open dashboard, watch 3 refreshes, quit TextEdit via UI, confirm toast + disappearance; confirm Finder/System rows show no quit affordance and direct `POST /api/action` against a System group returns 403
- `curl localhost:9090/api/snapshot | jq '.apps[0]'` sane
- Telegram: set pressure threshold artificially low, confirm one message arrives and rate limiting suppresses repeats
- Non-loopback bind without token refuses to start

## Out of scope

History/trends (needs persistence ADR first), multi-machine aggregation, HTTPS (localhost), user accounts.
