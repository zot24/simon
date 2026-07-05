# Implement simon Phase 1 MVP: plugin API + core engine + CLI

## Context

simon (repo `/Users/anon/Desktop/code/simon`) is docs-only. The MVP is Phase 1 as specified in `docs/03-PHASE-1-CORE.md`: a working `simon` binary proving the whole architecture — grouped/classified/humanized snapshots, event subscription, the quit-app action, benches meeting the perf budgets. Contracts come from `docs/01-ARCHITECTURE.md` (data model) and `docs/02-PLUGIN-API.md` (traits). This plan concretizes those docs with verified 2026-07 crate versions and API realities; it does not redesign anything.

## Toolchain & pinned dependencies (verified on crates.io 2026-07-04)

Rust stable, **edition 2024**, `rust-version = "1.86"`. Workspace deps: serde 1 (derive), serde_json 1, thiserror 2.0, postcard 1.1 (`use-std`), **sysinfo 0.39**, clap 4.6 (derive), owo-colors 4.3, **criterion 0.8** (dev, `default-features = false, features = ["cargo_bench_support"]`), arc-swap 1.9, libc 0.2 (macOS only).

Decisions within doc latitude:
- **GroupId hashing**: inline FNV-1a 64 `const fn` in `simon-plugin-api` — zero extra deps (doc 02 hard rule: api crate stays serde-only).
- **Signals + sysctl**: `libc` only (no nix) in `simon-core`, behind safe wrappers with `// SAFETY:` comments.
- **No tokio / no `async` feature yet** — std threads + mpsc + `ArcSwap<Snapshot>`; the async feature would be dead code until Phase 3 (doc 01 rule: no dead code).
- Release profile: `strip = true, lto = "thin"` (binary < 5 MB budget).

### Key API facts to honor (sysinfo 0.39)
- `refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_memory().with_cpu().with_exe(UpdateKind::OnlyIfNotSet))` — 2nd arg prunes dead procs.
- `Process`: `pid().as_u32()`, `parent()`, `name(): &OsStr` (lossy-convert), `exe(): Option<&Path>` (**None for SIP/system procs — first-class case**), `cpu_usage(): f32` (can exceed 100), `memory(): u64` **bytes** (RSS).
- CPU% needs two refreshes ≥ 200 ms apart (`MINIMUM_CPU_UPDATE_INTERVAL`); first tick reads 0.
- macOS memory pressure: `sysctlbyname("kern.memorystatus_vm_pressure_level")` → 1=Ok, 2=Warn, 4=Critical; fallback thresholds used/total > 0.85 / > 0.95.

## File tree (end state)

```
Cargo.toml                          # workspace, resolver 3, [workspace.dependencies], [workspace.package] edition 2024
crates/simon-plugin-api/src/
  lib.rs snapshot.rs metric.rs traits.rs action.rs error.rs wire.rs   # wire behind feature "wire"; serde_json behind "json"
crates/simon-core/src/
  lib.rs engine.rs
  collect/{mod,proc,mem,cpu,macos}.rs      # macos.rs = the only unsafe (sysctlbyname), cfg(target_os="macos")
  enrich/{mod,group,classify,humanize}.rs
  act/{mod,quit}.rs
crates/simon-core/benches/tick.rs
crates/simon-cli/src/{main,render}.rs
```

Workspace lints: `unsafe_code = "deny"` inherited; `allow` only in simon-core (justified `SAFETY` comments).

## Tasks (doc 03 order T1–T9; each compiles + tests green before the next)

### T1 — Scaffold
`cargo new` the three crates per doc 03; root workspace Cargo.toml with pinned deps. Gate: `cargo build --workspace`.

### T2 — simon-plugin-api
All types verbatim from docs 01+02: `Snapshot`, `MemoryInfo`, `CpuInfo`, `AppGroup`, `GroupKind`, `HumanText`, `Pressure`, `Metric`/`MetricValue`, `ProcRecord`, `CollectCtx`, three traits, `ActionSpec/Request/Outcome`, `PluginError` (thiserror 2). Concretizations: `Pid(u32)` newtype (nothing sysinfo leaks); `GroupId(u64)` with `from_bundle_path`/`from_exe_path`/`from_name` → fnv1a64; `wire.rs` `encode_frame`/`decode_frame` (u32-LE prefix).
Tests: JSON + postcard round-trips of a 2-group Snapshot; GroupId determinism incl. literal expected u64s (locks cross-run stability). Gate: `cargo test -p simon-plugin-api --all-features`.

### T3 — Collectors
- `ProcCollector` (`id="proc"`, 1 s): owns `System`; map to `ProcRecord`; emit `Metric{"proc.list", Procs(vec)}`.
- `MemCollector` (`id="mem"`, 2 s): totals + swap + pressure (macos sysctl else thresholds); pressure as `MetricValue::Json`.
- `CpuCollector` (`id="cpu"`, 1 s): aggregate + per-core.
Tests: live smoke (>10 procs, mem total sane ≈ machine RAM — also guards the bytes-vs-KB regression), second refresh after 250 ms yields nonzero cpu.

### T4 — Engine
`EngineBuilder` per doc 02 registration; `Engine::tick()` = run due collectors (stale reuse cache) → raw Snapshot (raw procs travel to the GroupEnricher via `snapshot.extra["proc.list"]`, removed by GroupEnricher after grouping) → enrichers Group→Classify→Humanize (failing collector/enricher logs + skips, never poisons) → sort apps by mem desc → `ArcSwap::store` + event broadcast. Events: `SnapshotReady`, `PressureChanged`, `AppAppeared/AppGone` (group-id set diff). `subscribe()` = mpsc receiver; `run()` = 250 ms granularity loop honoring per-collector `interval_hint`.
Tests: fake collector → expected groups; erroring collector doesn't poison; AppGone event on disappearance.

### T5 — GroupEnricher (largest test surface — the product)
Algorithm per doc 03: outermost-`.app` component (scan components left-to-right, first `.app` wins) → parent-chain adoption (HashMap pid→record, visited set, stop at pid 1, depth cap 20) → exe-name fallback; sums; root_pid = member whose parent is outside group (lowest pid tiebreak).
Synthetic test matrix (no live system): nested bundle → outermost; helper-`.app`-inside-`.app` → one group; bare child adopted via parents; chain stopping at pid 1 (launchd never absorbs); depth-cap; three unrelated `node` → one name group; **bare `claude` vs `Claude.app` stay separate**; sums + root_pid + tiebreak; `exe: None` adopted via parent / falls to name rule.
**Checkpoint A after T5+T8**: live oracle — `simon json` totals vs `ps -Ao pcpu,rss,comm` awk aggregate within ~10%; Brave group ≈ `pgrep -fl Brave | wc -l` pids; claude/Claude.app don't merge.

### T6 — Classify + Humanize
`classify.rs` first-match rules from doc 03 — **System rule checked first even for bundles** (Finder.app is under /System). `humanize.rs` = every user-facing string: byte fmt (decimal, 1 dp ≥ 1 GB), cpu phrases, three pressure sentences, factual group line.
Tests: table-driven strings + path-classification fixtures (Brave, Slack, Finder → System, `/opt/homebrew/bin/zellij` → Dev, `~/.hermes/.../python` → Dev, `/usr/local/bin/foo` → Background).

### T7 — QuitAppActor
Per doc 03: missing → Refused("seems to have closed already"); System or own-pid group → Refused (hard rule, tested); graceful = osascript for UserApp (name from bundle folder, **3 s timeout** — first run may hit a TCC prompt; timeout/non-zero → SIGTERM fallthrough, return `Pending`) else SIGTERM root_pid; force = SIGKILL all pids (ESRCH = fine); message uses humanize's byte formatter.
Tests: synthetic System-group refusal; own-group refusal; live: spawn `sleep 1000`, force-quit its group, assert gone.
**Checkpoint B after T7+T8**: open TextEdit → `simon quit TextEdit` graceful; `simon quit Finder` → friendly refusal.

### T8 — simon-cli
clap derive; default = two ticks 500 ms apart → doc 03's table layout (owo-colors, block-char bars, System hidden unless `--all`, color off when not a TTY via `std::io::IsTerminal`); `watch` = engine on thread + subscribe loop, ANSI clear-home re-render; `quit <name> [--force]` = case-insensitive substring match (0 → friendly error, >1 → list), always confirm y/N; `json [--pretty]`.

### T9 — Benches + polish
criterion: live full tick; GroupEnricher on synthetic 1000-proc list (20 bundles × 30 helpers + 400 bare); `encode_frame`. Budgets: tick < 50 ms, encode < 1 ms (plain `#[test]` variants with 2× headroom so they don't flake). README quickstart.

## Verification (acceptance, from doc 03)

1. `cargo test --workspace` green; `cargo clippy --workspace -- -D warnings` clean.
2. Checkpoint A (oracle vs ps) and Checkpoint B (quit flows) pass live on this machine.
3. `simon watch` updates ~1 s without flicker; output readable aloud.
4. `cargo bench` meets budgets; release binary < 5 MB stripped.
5. `rustup target add x86_64-unknown-linux-gnu && cargo check --workspace --target x86_64-unknown-linux-gnu` compiles (all macOS code cfg-gated with non-mac fallbacks at the same call sites).

## Pitfalls pre-empted

First-tick zero CPU (always two ticks, 500 ms apart) · `exe() == None` never unwrapped · pid reuse/mid-tick death (visited set, prune flag, ESRCH-is-ok) · RSS double-counts shared pages vs Activity Monitor (documented caveat; the ps oracle is also RSS so apples-to-apples) · osascript TCC hang (timeout + fallthrough, actor runs on caller's thread, never blocks the tick loop) · api crate weight (verify with `cargo tree -p simon-plugin-api`).

## Out of scope

Daemon/UDS (Phase 2), HTTP/web (Phase 3), menu bar/MCP (Phase 4), extensions plugin (doc 07), persistence, i18n beyond centralized strings.
