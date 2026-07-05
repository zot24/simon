# 00 — Vision

## The problem

System monitors are built by engineers for engineers. When a non-technical person's Mac slows down, their options are:

- **Activity Monitor**: 400+ rows of processes, "Brave Browser Helper (Renderer)" × 41, columns like "Real Mem" and "Kind". No guidance on what's safe to quit.
- **htop / btop / mactop / glances**: terminal tools. Beautiful for us; unusable for them (installing via brew, reading braille-graph CPU meters, understanding load average).
- **Commercial "cleaners"** (CleanMyMac, Wise Memory Optimizer): friendly but bloated, pushy upsells, and often snake-oil ("RAM optimization").

A concrete motivating example (from the session that spawned this project): a 16 GB Mac with 177 MB free RAM. The real answer was "Brave has 41 processes using 3.8 GB — close some tabs; Slack idles at 640 MB — quit it". No existing tool says that sentence. Producing that sentence is the product.

## Audience

1. **Primary**: non-technical users who ask "why is my computer slow?" — they need app-level grouping, plain language, and safe one-click actions.
2. **Secondary**: developers/power users who want a scriptable, embeddable, fast monitoring engine (JSON output, daemon mode, plugins, integrations) — they are also the ecosystem builders.

The core serves both; frontends pick their audience.

## Differentiators

1. **App grouping** — fold helper/renderer/GPU processes into the parent app users recognize. Nobody in the surveyed field does this as the primary view.
2. **Plain language everywhere** — "using about 3 full cores", "memory is nearly full", never "load avg 5.42" or "RSS". All strings centralized (i18n-ready).
3. **Safety labels** — every group classified: 🟢 your app (safe to quit) / 🔒 system (don't touch — UI physically prevents it) / ⚙️ background helper / 🛠 dev tool.
4. **Actions, not just dashboards** — quit an app (graceful → force) from any frontend, guarded by classification.
5. **Reusable core + plugin system** — the engine is a library first; every UI is a thin consumer. Competitors are monolithic apps.

## Prior art (surveyed 2026-07)

| Tool | Stack | What to learn from it | Why it isn't this project |
|---|---|---|---|
| [Xtop](https://github.com/xscriptor/xtop) | Rust, sysinfo, ratatui | Exact metric-collection stack; read its sysinfo usage patterns | TUI-only, engineer-facing, raw process list |
| [NeoHtop](https://github.com/Abdenasser/neohtop) | Tauri, Rust backend | Reference for our future Tauri frontend (Phase 4) | Modern skin on the same raw-process paradigm |
| [Stats (exelban)](https://github.com/exelban/stats) | Swift | Gold-standard menu bar UX; widget/settings patterns | Swift monolith, metrics-only, no actions/grouping |
| [mac-stats](https://github.com/raro42/mac-stats) | Rust + Tauri | Closest architectural cousin; uses libproc/SMC/IOReport for macOS deep metrics | Menu-bar-first, no reusable core, no humanization |
| glances | Python | Its server/API mode validates our daemon concept | Heavy (~35 MB Python baseline), expert-facing |
| btop++ | C++ | Perf bar to beat | Raw process paradigm |

**Study during build**: clone Xtop (sysinfo patterns) and mac-stats (macOS-specific metric sources) as references.

## Naming

`simon` = **si**mple **mon**itor. Pros: short, human name fits the friendly persona ("ask Simon what's slow"). Cons: crates.io/brew collision risk — check availability before publishing; alternatives brainstormed: `whatsup`, `tidy`, `pulse`. Not a blocker for development (workspace rename is cheap before first publish).

## Success criteria

- **v1 (Phase 1)**: `simon` in a terminal shows a grouped, colored, plain-language table that a developer trusts (numbers match `ps`) and a non-dev can read aloud. Snapshot tick < 50 ms; idle engine < 1% CPU.
- **Ecosystem proof (Phase 3)**: a non-technical user opens the dashboard in a browser, understands memory state in 10 seconds, and successfully quits a hungry app without being able to hurt the system.
- **Platform proof (Phase 4+)**: at least two more consumers (menu bar, Claude/MCP) ship *without modifying simon-core* — validating the plugin/embed architecture.
