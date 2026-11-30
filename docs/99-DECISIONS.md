# 99 — Decision log (ADRs)

Format: one entry per decision. Status: Accepted / Superseded / Proposed. New decisions append here and get referenced from phase docs as ADR-NNN.

---

## ADR-001 — Monorepo, core-first ecosystem
**Status**: Accepted (2026-07-04)
**Decision**: Single Cargo workspace housing an ecosystem: a slim engine (`simon-core`) + stable contract crate (`simon-plugin-api`) built first; all products (CLI, daemon, server/web, menu bar, MCP, notifiers, plugins) are thin consumers built on top, in phases. Future crates are documented, never stubbed.
**Why**: The user's explicit vision — reuse one precise, blazing-fast core for "all possible combinations of apps"; avoids the monolith trap every surveyed competitor fell into.
**Consequence**: `simon-plugin-api` must stay tiny/stable; architecture is validated when Phase 4 apps ship without core changes.

## ADR-002 — Two-boundary communication: embed-first; UDS+postcard daemon; JSON only at the edge
**Status**: Accepted (2026-07-04)
**Decision**: (1) In-process consumers embed the core as a library and share `Arc<Snapshot>` — no serialization. (2) Optional daemon uses Unix domain socket + length-prefixed postcard (binary serde) frames. (3) JSON/WebSocket exist only in `simon-server` as browser/API edge adapters.
**Why**: Serialization framework ≠ wire format; the fastest IPC is no IPC. For the real out-of-process case, postcard gives µs encode and tiny frames with zero codegen since both ends are our Rust.
**Rejected**: gRPC/Cap'n Proto (codegen + cross-language schemas unneeded between our own crates), rkyv (zero-copy premature at ~30 KB per 1–2 s; revisit if profiling shows encode cost), TCP in core (remote is the server's edge job), shared memory (unjustified complexity).

## ADR-003 — Differentiator: group → classify → humanize pipeline
**Status**: Accepted (2026-07-04)
**Decision**: Enrichment pipeline with fixed stages. Grouping: outermost `.app` bundle path (macOS) → parent-chain adoption (stop at pid 1) → executable-name fallback. Classification: `UserApp` / `System` (untouchable) / `Background` / `Dev`. Humanization: every user-facing string generated in one module (i18n point); frontends never invent copy.
**Why**: This pipeline IS the product (see 00-VISION). Centralizing strings keeps all frontends consistent and translatable.

## ADR-004 — Actions guarded by classification, enforced in the actor
**Status**: Accepted (2026-07-04)
**Decision**: v1 ships one action, quit-app: graceful (osascript → SIGTERM) then force (SIGKILL group). Actors receive the current `Snapshot` and MUST refuse `System` groups (and self). UI hiding of buttons is defense-in-depth, not the security boundary. `ActionSpec.destructive` forces confirmation in every UI.
**Why**: "For dummies" means the tool must be incapable of letting them break their machine.

## ADR-005 — macOS first, portable internals
**Status**: Accepted (2026-07-04)
**Decision**: `sysinfo` crate for all portable collection; macOS-specific code (`memory pressure`, bundle resolution, osascript, later SMC/IOReport) isolated behind `#[cfg(target_os = "macos")]`. Non-macOS must always compile (CI `cargo check` for Linux target) with graceful degradation; polish deferred.
**Why**: User is on macOS; cross-platform paid for almost free by crate choice + discipline, not by testing burden now.

## ADR-006 — Performance budgets enforced by benches from day 1
**Status**: Accepted (2026-07-04)
**Decision**: tick < 50 ms @ ~400 procs; idle engine < 1% core; engine RSS < 30 MB; postcard encode < 1 ms; CLI binary < 5 MB. Criterion benches land in Phase 1, not later.
**Why**: "Slim, blazing fast, precise" is a stated requirement; a monitor that burdens the system it monitors is self-defeating (glances' Python overhead is a cautionary tale).

## ADR-007 — Plugins: compiled-in traits now; serializable boundary preserves dynamic future
**Status**: Accepted (2026-07-04)
**Decision**: v1 plugins are ordinary crates implementing `Collector`/`Enricher`/`Actor`, registered at build time. No trait may leak non-serializable types (no sysinfo types, no handles) — everything crossing the boundary is plain serde data. Migration: libloading C-ABI (Stage B) → WASM components (Stage C, preferred).
**Why**: 90% of plugin value (clean extension points, third-party crates) with 0% of dynamic-loading pain; the serializable-boundary rule is the one-time cost that keeps Stages B/C additive.

## ADR-008 — Deliverable-first documentation; phase docs independently executable
**Status**: Accepted (2026-07-04)
**Decision**: Project starts as plan docs only (this repo state). Each phase doc carries enough context (contracts, tasks, oracles, acceptance criteria) to be executed by a fresh session/agent without re-deriving design.
**Why**: User's explicit request; also survives context loss between working sessions.

## ADR-009 — Vanilla web UI, no frontend framework or npm
**Status**: Accepted (2026-07-04)
**Decision**: Dashboard and menu bar panel are plain HTML/CSS/JS, embedded via rust-embed, shared between simon-server and simon-menubar.
**Why**: Keeps the repo single-toolchain (cargo), assets embeddable in one binary, and the UI reusable in the Tauri webview. Revisit only if UI complexity demonstrably outgrows vanilla.

## ADR-010 — Metrics-hub generalization considered and shelved
**Status**: Rejected (2026-07-04)
**Decision**: Continue with the system-monitor-focused design as documented in docs 00–07. The alternative — generalizing the core into a source-agnostic local metrics hub (generic series/event data model, push-ingestion endpoint for external producers like Codec Bar, SQLite persistence, generic query API) — was researched and archived in [98-RESEARCH-METRICS-HUB.md](98-RESEARCH-METRICS-HUB.md).
**Why**: Focus. The research itself concluded the differentiated layer is humanization/interpretation — already this project's thesis — while collection platforms are commoditized. The hub is additive, not prerequisite: the serializable-boundary rule (ADR-007) and the daemon architecture keep the door open to revisit after Phase 2 without rework.
**Consequence**: Doc 98 is reference material only; it must not be treated as current design. Its storage findings feed the open persistence ADR below.

## ADR-011 — AI usage: log-reading plugin with its own indexing thread
**Status**: Accepted (2026-11-30)
**Decision**: `simon-plugin-ai` reads the session logs agents already write (Claude Code, Codex, Grok, Kimi) instead of proxying API traffic. It keeps an in-memory incremental index (byte offset per file, global dedupe by response id, hourly buckets) on a dedicated thread. `collect()` only hands the latest report to the engine. The report travels in `Snapshot.extra["ai.usage"]` and is exposed again as `/api/ai`, `/api/ai/ws`, `simon ai json` and the `ai_usage` MCP tool. Prices are a dated, versioned table, and unknown models are never guessed.
**Why**: The logs exist for every tool with zero setup. The first scan of a few GB takes seconds and must never stall a 1 s tick. One report struct keeps every frontend's numbers identical, which is the whole point of the issue: tools re-deriving usage get slightly different answers.
**Consequence**: One-shot `simon ai` re-reads all logs (~4 s) unless `simond` is running. A persisted index waits on the persistence ADR. Registered in `simond` and `simon serve` (and the menu bar through its hub). The one-shot CLI and `simon-mcp` without a daemon embed `AiUsage` directly.

## Open questions (future ADRs)
- **Persistence/history**: SQLite vs in-memory ring buffer; needed by trends UI and bgwatch plugin — see doc 98 storage findings (SQLite + write-through rollup tiers is the researched recommendation)
- **Name**: `simon` availability on crates.io/homebrew; alternatives listed in 00-VISION
- **Insight engine**: rule-based advice ("you haven't used Slack in 2 h — quitting frees 640 MB") — deliberately out of v1
- **System-wide daemon** (root, all users) vs per-user — currently per-user only
- **Sub-groups in `AppGroup`**: the extensions plugin (doc 07) nests rows inside an app ("VS Code → Pylance"); starts in `Snapshot.extra`, graduate to `children: Vec<SubGroup>` when a second frontend consumes it
- **Per-process disk I/O**: `proc_pid_rusage` gives cumulative read/write bytes without root (verified) — candidate `ProcRecord` field when the extensions plugin lands
- **Distribution**: App Sandbox denies `process-info*` on other pids with no entitlement escape (verified 2026-07-04) — a Mac App Store build is structurally impossible for this product; plan Developer ID + notarization only. Worth promoting to an ADR before first release.
