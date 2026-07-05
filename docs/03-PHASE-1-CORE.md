# 03 — Phase 1: core engine + plugin API + reference CLI (EXECUTABLE PLAN)

**Goal**: a working `simon` binary proving the whole architecture: grouped, classified, humanized snapshots; event subscription; the quit-app action; benches showing we meet the perf budgets. After this phase, every other crate in the ecosystem is a consumer.

**Prerequisites**: Rust stable toolchain (2021+ edition), macOS dev machine. Read [01-ARCHITECTURE.md](01-ARCHITECTURE.md) and [02-PLUGIN-API.md](02-PLUGIN-API.md) first — this doc assumes their contracts.

## Deliverables

1. `crates/simon-plugin-api` — full contract from doc 02
2. `crates/simon-core` — engine, 3 collectors, 3 enrichers, 1 actor
3. `crates/simon-cli` — `simon`, `simon watch`, `simon quit`, `simon json`
4. Tests + criterion benches + README quickstart

## Task breakdown (ordered; each task compiles and its tests pass before moving on)

### T1 — Workspace scaffold

```bash
mkdir -p crates && cargo new --lib crates/simon-plugin-api && cargo new --lib crates/simon-core && cargo new crates/simon-cli
```

Root `Cargo.toml`: `[workspace] members = ["crates/*"]`, `resolver = "2"`, shared `[workspace.dependencies]` (serde 1, thiserror 2, sysinfo 0.3x latest, postcard 1, clap 4, owo-colors 4, criterion 0.5). Workspace lints: `unsafe_code = "deny"` in api/cli (core may need cfg'd unsafe for macOS syscalls — allow locally with justification comments).

### T2 — `simon-plugin-api`: types

Files: `src/lib.rs`, `src/snapshot.rs`, `src/metric.rs`, `src/traits.rs`, `src/action.rs`, `src/error.rs`.
Implement every type from docs 01+02 (`Snapshot`, `AppGroup`, `GroupKind`, `GroupId`, `HumanText`, `Pressure`, `Metric`, `ProcRecord`, `CollectCtx`, the three traits, `ActionSpec/Request/Outcome`, `PluginError`).

- `GroupId`: `u64` newtype = FNV/xxhash of bundle path (UserApp) or root exe path (others). Deterministic across ticks and runs.
- Features: `wire` (postcard helpers: `encode_frame`/`decode_frame` with u32-LE length prefix — needed by Phase 2 but defined here), `json` (serde_json).

**Tests**: serde round-trip JSON + postcard for `Snapshot` with 2 fake groups; `GroupId` determinism.

### T3 — `simon-core`: collectors

Files: `src/collect/proc.rs`, `src/collect/mem.rs`, `src/collect/cpu.rs`, `src/collect/macos.rs` (cfg-gated).

- `ProcCollector`: owns a `sysinfo::System`; per tick `refresh_processes()`, emit `Metric{ key: "proc.list", value: Procs(vec) }` mapping to `ProcRecord` (pid, parent, name, exe path, cpu%, RSS). Note: sysinfo cpu% needs two refreshes to be meaningful — collector holds state (that's why `&mut self`).
- `MemCollector`: totals + swap; on macOS also pressure level via `sysctl kern.memorystatus_vm_pressure_level` (fallback thresholds: used/total > 0.85 → Warn, > 0.95 or swapping hard → Critical).
- `CpuCollector`: aggregate + per-core.

**Tests**: live smoke test (snapshot has >10 processes, mem total > 0) — marked `#[ignore]` in CI-less contexts is fine; run locally.

### T4 — engine + tick loop

File: `src/engine.rs`. `EngineBuilder` (per doc 02 registration), `Engine::tick()` (synchronous single tick — the testable unit), `Engine::run()` (loop honoring `interval_hint` per collector; collectors not due reuse last metrics), `Engine::snapshot() -> Arc<Snapshot>` (latest via `arc-swap` or `RwLock<Arc<_>>`), `Engine::subscribe() -> Receiver<Event>` (std mpsc-based broadcast for v1; tokio broadcast behind `async` feature).

Events v1: `SnapshotReady(Arc<Snapshot>)`, `PressureChanged(Pressure)`, `AppAppeared(GroupId, String)`, `AppGone(GroupId, String)` (computed by diffing consecutive snapshots' group id sets).

**Tests**: fake collector (returns canned `ProcRecord`s) → tick → snapshot contains expected groups; failing collector doesn't poison tick; event emitted on group disappearance.

### T5 — `GroupEnricher` (THE core feature — most test effort here)

File: `src/enrich/group.rs`. Algorithm, per raw `ProcRecord`:

1. **macOS bundle rule**: if `exe` path contains `.app/`, take the *outermost* `*.app` component → group key = that bundle path; display name from bundle folder name (strip `.app`; later: `Info.plist` CFBundleDisplayName). Handles nesting: `Slack.app/Contents/Frameworks/Slack Helper.app/...` → outermost = `Slack.app`.
2. **Parent-chain rule**: else, walk parents; if any ancestor is already in a group, join it — BUT stop the walk at session leaders/launchd (pid 1) to avoid everything collapsing into one group. Cap walk depth at 20.
3. **Name rule**: else, group by executable name (all bare `node` procs → "node", all `claude` → "claude").
4. Sum `cpu_pct`/`rss_bytes` per group; `root_pid` = the group member whose parent is outside the group (or lowest pid on ties).

Oracle from the originating session (2026-07-04, this machine): Brave ≈ 41 procs → 1 group ≈ 3.6-3.8 GB; Slack = 7 procs → 1 group ≈ 640 MB; multiple terminal `claude` procs → 1 "claude" group; `Claude.app` desktop → separate "Claude" group (bundle rule beats name rule — verify these don't merge!).

**Tests** (synthetic `ProcRecord` trees, no live system needed):
- nested bundle → outermost app
- helper `.app` inside main `.app` → one group
- bare children adopted via parent chain; chain stops at pid 1
- name fallback for orphan `node`s
- `claude` (bare, terminal) vs `Claude.app` (bundle) stay separate groups
- sums correct; root_pid correct

### T6 — `ClassifyEnricher` + `HumanizeEnricher`

`src/enrich/classify.rs` — rules, first match wins:
1. exe under `/System`, `/usr/libexec`, `/usr/sbin`, `/sbin`, or names like `launchd`/`kernel_task` → `System`
2. bundle under `/Applications` or `~/Applications` → `UserApp`
3. exe basename in dev-tool set (`node`, `python*`, `ruby`, `java`, `docker*`, `cargo`, `rustc`, `claude`, `code`…) or under `~/.cargo`, `/opt/homebrew` → `Dev`
4. else → `Background`

`src/enrich/humanize.rs` — ALL user-facing strings live here (single file = future i18n point):
- bytes: `1.5 GB`, `640 MB` (decimal, 1 dp ≥ 1 GB)
- cpu: `< 5%` → "barely using the processor"; `≈ n×100%` → "using about n full core(s)"
- pressure: Ok → "Memory is fine", Warn → "Memory is getting full — closing an app would help", Critical → "Memory is nearly full — your Mac is slowing down because of it"
- per-group advice hook (v1 keeps it factual: "3.8 GB across 41 processes"; insight engine is future scope)

**Tests**: table-driven string cases; classification of representative real paths (hardcoded fixtures from this machine: Brave, Slack, `/System/.../Finder.app`, `/opt/homebrew/bin/zellij`, `~/.hermes/.../python`).

### T7 — `QuitAppActor`

File: `src/act/quit.rs`. `execute` for action `"quit-app"`, params `group_id`, `force: bool`:

1. Look up group in the passed snapshot; missing → `Refused("that app seems to have closed already")`
2. `GroupKind::System` → `Refused` with plain-language reason. **Hard rule, tested.** Also refuse our own pid's group.
3. Graceful: macOS UserApp → `osascript -e 'tell application id/path ... to quit'`; else SIGTERM to `root_pid` (via `nix` crate or `libc::kill`)
4. Force: SIGKILL every pid in group (collect errors; ESRCH = already gone = fine)
5. Return `Pending`/`Done` with freed-memory message from group's `mem_bytes`

**Tests**: refusal on System group (synthetic snapshot); live test: spawn `sleep 1000`, snapshot, quit its group with force, assert process gone (this test is safe — it only kills what it spawned).

### T8 — `simon-cli`

Files: `src/main.rs`, `src/render.rs`. clap subcommands:

- `simon` (default): one tick (two, 500 ms apart, for meaningful cpu%), render:
  ```
  Memory: ████████████████░ 15.0 of 16 GB — memory is nearly full
  CPU:    ████░░░░░░░░░░░░░ 25% busy — plenty of headroom

  APP                      MEMORY   CPU     WHAT IS IT?
  Brave                    3.8 GB   2%      🟢 your app · 41 processes
  claude                   1.6 GB   12%     🛠 dev tool · 12 processes
  Slack                    640 MB   0%      🟢 your app · idle
  ...                                       (--all to show system items, hidden by default)
  ```
- `simon watch`: subscribe loop, re-render in place (ANSI clear; plain loop, no ratatui in this phase)
- `simon quit <name> [--force]`: fuzzy-match display name (ambiguous → list candidates), confirm (y/N) since `destructive`, print `ActionOutcome` message
- `simon json [--pretty]`: latest `Snapshot` as JSON to stdout — scripting seed
- Colors via `owo-colors`, auto-disabled when not a TTY

### T9 — benches + docs polish

`crates/simon-core/benches/tick.rs` (criterion): full tick on live system; `GroupEnricher` on synthetic 1000-proc list; postcard encode of full snapshot. Assert against budgets in [01-ARCHITECTURE.md](01-ARCHITECTURE.md#performance-budgets). Add quickstart to root README.

## Verification (acceptance)

1. `cargo test --workspace` green; `cargo clippy --workspace -- -D warnings` clean
2. **Oracle check**: `simon json` group totals vs `ps` aggregation:
   ```bash
   ps -Ao pcpu,rss,comm | tail -n +2 | awk '{cpu+=$1; mem+=$2} END {print cpu, mem/1024 "MB"}'
   ```
   Totals within ~10% (timing skew); Brave/Slack group memberships match `pgrep -fl Brave | wc -l`
3. Live UX: `simon` output readable by a non-dev; `simon watch` updates ~1 s without flicker
4. Action: `simon quit TextEdit` (open it first) quits gracefully; spawned `sleep 1000` force-killed; `simon quit Finder` → refused with friendly message
5. `cargo bench`: tick < 50 ms, encode < 1 ms on this machine
6. Cross-compile check compiles: `cargo check --workspace --target x86_64-unknown-linux-gnu` (grouping degrades to name/parent rules, quit degrades to signals)

## Out of scope for Phase 1

Daemon/UDS (Phase 2 — but `wire` feature helpers land now), any HTTP/web, TUI (ratatui), menu bar, history/persistence, insight engine, i18n (just centralized strings), dynamic plugin loading, Linux/Windows *polish*.
