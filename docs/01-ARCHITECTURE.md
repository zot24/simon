# 01 — Architecture

## Monorepo layout (Cargo workspace)

```
simon/
├── Cargo.toml                     # [workspace] members = ["crates/*", "crates/plugins/*"]
├── crates/
│   ├── simon-plugin-api/          # Phase 1 — stable contract: traits + data types. Deps: serde only (+postcard behind feature)
│   ├── simon-core/                # Phase 1 — the engine: collectors, enrichers, actors, tick loop, event bus
│   ├── simon-cli/                 # Phase 1 — reference frontend binary `simon`
│   ├── simon-daemon/              # Phase 2 — `simond`: UDS server exposing an engine to many clients
│   ├── simon-client/              # Phase 2 — client lib for the UDS protocol (used by CLI --daemon, server, apps)
│   ├── simon-server/              # Phase 3 — axum HTTP/WS edge + embedded web dashboard + notifiers (Telegram)
│   ├── simon-menubar/             # Phase 4 — Tauri menu bar / desktop app
│   ├── simon-mcp/                 # Phase 4 — MCP server for Claude Code integration
│   └── plugins/
│       ├── simon-plugin-extensions/ # per-extension RAM inside editors/browsers — see 07
│       ├── simon-plugin-ai/       # AI agent usage from local agent logs — see 08
│       ├── simon-plugin-cron/     # future — see 07
│       └── simon-plugin-bgwatch/  # future — see 07
└── docs/
```

**Rule: future crates are documented, never stubbed.** Only Phase 1 crates exist after Phase 1. No dead code in the tree.

### Dependency graph (arrows = depends on)

```
simon-cli ──────────┐
simon-daemon ───────┤
simon-server ───────┼──► simon-core ──► simon-plugin-api
simon-menubar ──────┤         ▲
simon-mcp ──────────┘         │
plugins/* ────────────────────┴──────► simon-plugin-api
simon-client ────────────────────────► simon-plugin-api   (types only, no engine)
```

`simon-plugin-api` is the only crate everything shares → it must stay tiny and stable.

## The two-boundary communication model (ADR-002)

### Boundary 1: in-process (default — zero cost)

`simon-core` is a **library**. Frontends that can embed it (CLI, TUI, menu bar, MCP server) construct an `Engine`, call `engine.snapshot()` or `engine.subscribe()`, and share `Arc<Snapshot>` by reference. **No serialization exists on this path.** Compiled-in plugins are trait objects registered at startup. This is the fastest possible design; everything else is an edge adapter.

### Boundary 2: out-of-process (optional daemon)

When multiple clients need one collector (menu bar + CLI + server simultaneously), run `simond`:

- **Transport**: Unix domain socket, `$XDG_RUNTIME_DIR/simon.sock` fallback `~/.simon/simon.sock`, mode 0600
- **Wire format**: length-prefixed **postcard** frames (binary serde; ~µs encode, ~10-50× smaller than JSON, zero codegen, same Rust structs as in-process)
- **Rejected**: gRPC/Cap'n Proto (cross-language schemas + codegen we don't need between our own crates), rkyv (zero-copy wins only at payload sizes far beyond our ~30 KB per 1–2 s tick; revisit only if profiling shows encode cost), TCP (no remote use case in core; remote = simon-server's job), shared memory (complexity unjustified at this data rate)
- **JSON/WebSocket exist only at the browser/API edge** in `simon-server`, converting from the same `Snapshot` types. Never in the core protocol.

Protocol details: [04-PHASE-2-DAEMON.md](04-PHASE-2-DAEMON.md).

## Data model (defined in simon-plugin-api, all `serde` derive)

```rust
pub struct Snapshot {
    pub seq: u64,                    // monotonic tick counter
    pub taken_at: SystemTime,
    pub memory: MemoryInfo,          // total, used, available, swap_used, pressure: Pressure
    pub cpu: CpuInfo,                // aggregate_pct, per_core: Vec<f32>, core_count
    pub apps: Vec<AppGroup>,         // THE product — sorted by memory desc
    pub extra: BTreeMap<String, serde_json::Value>, // plugin-contributed metrics (cron, battery…)
}

pub struct AppGroup {
    pub id: GroupId,                 // stable across ticks: hash of bundle path or root exe path
    pub display_name: String,        // "Brave Browser", "node", "Claude Code"
    pub kind: GroupKind,             // UserApp { bundle_path } | System | Background | Dev
    pub pids: Vec<Pid>,
    pub root_pid: Pid,               // outermost ancestor inside the group (signal target)
    pub cpu_pct: f32,                // summed
    pub mem_bytes: u64,              // summed RSS
    pub human: HumanText,            // pre-rendered strings: "3.8 GB", "41 processes", advice
}

pub enum Pressure { Ok, Warn, Critical }   // macOS: from memory pressure; fallback: used/total thresholds
```

Design rules:
- `Snapshot` is the single contract every frontend consumes — pull (`snapshot()`), push (`subscribe()`), wire (postcard), edge (JSON). One struct, four representations.
- `GroupId` stability matters: UIs diff consecutive snapshots to animate/preserve selection.
- `extra` is the plugin escape hatch so new collectors don't force `Snapshot` schema changes; graduated fields get promoted to typed fields via ADR.

## Engine (simon-core)

```
┌────────────────────────── Engine ──────────────────────────┐
│ tick loop (own thread or tokio task):                      │
│   for each Collector due (per interval_hint) → collect()   │
│   merge Metrics → raw Snapshot                             │
│   for each Enricher in order → enrich(&mut snapshot)       │
│     [group → classify → humanize]  (order matters)         │
│   publish Arc<Snapshot> → watch channel + broadcast Events │
│ actions: execute(ActionRequest) → routed to Actor by id    │
└────────────────────────────────────────────────────────────┘
```

- Default cadence 1 s for proc/cpu, 2 s for memory; collectors declare their own `interval_hint`.
- **Events** (for push consumers: Telegram, menu bar badges): `SnapshotReady(Arc<Snapshot>)`, `PressureChanged(Pressure)`, `AppAppeared/AppGone(GroupId)`, threshold events later.
- Engine is sync-first with a feature-gated tokio adapter (`features = ["async"]`) so the CLI stays runtime-free and the server gets native async.

## Performance budgets (ADR-006 — enforced by criterion benches from day 1)

| Metric | Budget |
|---|---|
| Full snapshot tick (collect + enrich) on ~400 processes | < 50 ms |
| Idle engine CPU (1 s cadence) | < 1% of one core |
| Engine resident memory | < 30 MB |
| Postcard frame encode of full Snapshot | < 1 ms |
| Binary size of `simon` (release, stripped) | < 5 MB |

## Platform strategy (ADR-005)

- `sysinfo` crate for all portable collection (processes, CPU, memory, per-process stats) — Linux/Windows work is latent, not tested in v1.
- macOS-specific enhancements behind `#[cfg(target_os = "macos")]` in dedicated modules: memory pressure (`host_statistics64` / `sysctl kern.memorystatus_vm_pressure_level`), `.app` bundle resolution, `osascript` graceful quit. mac-stats repo is the reference for going deeper (SMC, IOReport) later.
- Non-macOS builds must still compile (CI check) with degraded features (name-based grouping only, SIGTERM-only quit).
