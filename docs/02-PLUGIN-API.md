# 02 — Plugin API specification (`simon-plugin-api`)

The contract crate. Everything in the ecosystem depends on it, so it follows strict rules:

- **Dependencies**: `serde` (derive) only; `postcard` behind `wire` feature; `serde_json` behind `json` feature. No tokio, no sysinfo, nothing heavy.
- **Stability**: semver-honest. Post-1.0, breaking a trait = major bump. Traits get `#[non_exhaustive]` structs and default-implemented methods to allow additive evolution.
- **v1 plugins are compiled-in** (static registration, trait objects). Dynamic loading is a designed-for future (see migration path below), which is exactly why this crate must stay dependency-light and stable.

## Core data types

See [01-ARCHITECTURE.md](01-ARCHITECTURE.md#data-model) for `Snapshot`, `AppGroup`, `Pressure`. Additionally:

```rust
pub struct Metric {
    pub key: String,                  // namespaced: "proc.list", "mem.used", "cron.jobs"
    pub value: MetricValue,           // enum: Bytes(u64) | Pct(f32) | Count(u64) |
                                      //       Procs(Vec<ProcRecord>) | Json(serde_json::Value)
}

pub struct ProcRecord {               // raw process row, pre-grouping
    pub pid: Pid,
    pub parent: Option<Pid>,
    pub name: String,
    pub exe: Option<PathBuf>,
    pub cpu_pct: f32,
    pub rss_bytes: u64,
}

pub struct CollectCtx {               // handed to collectors each tick
    pub seq: u64,
    pub since_last: Duration,         // real elapsed time (for rate calculations)
}
```

## The three traits

### `Collector` — produces raw data

```rust
pub trait Collector: Send + Sync {
    fn id(&self) -> &'static str;                          // unique: "proc", "mem", "cron"
    fn interval_hint(&self) -> Duration { Duration::from_secs(1) }
    fn collect(&mut self, ctx: &CollectCtx) -> Result<Vec<Metric>, PluginError>;
}
```

- `&mut self`: collectors keep state between ticks (sysinfo needs previous CPU times for deltas; a cron collector caches parsed crontabs).
- A failing collector logs and skips its metrics for that tick — **never poisons the snapshot** (other collectors' data still publishes).

### `Enricher` — transforms the snapshot (grouping, classification, humanization)

```rust
pub trait Enricher: Send + Sync {
    fn id(&self) -> &'static str;
    fn stage(&self) -> EnrichStage;    // Group | Classify | Humanize — fixed run order
    fn enrich(&self, snapshot: &mut Snapshot) -> Result<(), PluginError>;
}
```

- Staged ordering instead of numeric priorities: enrichers within a stage must be order-independent; stages run Group → Classify → Humanize.
- Third-party example: an enricher that adds company-internal app names, or translates `HumanText` to Spanish.

### `Actor` — performs actions

```rust
pub trait Actor: Send + Sync {
    fn id(&self) -> &'static str;                          // "quit-app"
    fn actions(&self) -> Vec<ActionSpec>;                  // discoverable by UIs
    fn execute(&self, req: &ActionRequest, snap: &Snapshot) -> Result<ActionOutcome, PluginError>;
}

pub struct ActionSpec {
    pub action: String,               // "quit-app"
    pub label: String,                // "Quit app"
    pub destructive: bool,            // UIs must confirm when true
    pub params: Vec<ParamSpec>,       // { name: "group_id", ty: GroupId }, { name: "force", ty: bool }
}

pub struct ActionRequest { pub action: String, pub params: BTreeMap<String, ParamValue> }

pub enum ActionOutcome {
    Done { message: String },                       // "Slack quit — freed about 640 MB"
    Refused { reason: String },                     // "That's part of macOS — quitting it could crash your Mac"
    Pending { hint: String },                       // graceful quit sent; UI may offer force next
}
```

- `execute` receives the current `Snapshot` so actors validate against fresh classification (a `quit-app` actor MUST refuse `GroupKind::System`, enforced in the actor, not just the UI).
- `ActionSpec` discovery means future UIs render actions generically — a new plugin action appears in the dashboard without dashboard changes.

## Registration (v1: compiled-in)

```rust
let engine = Engine::builder()
    .collector(ProcCollector::new())          // built-ins from simon-core
    .collector(MemCollector::new())
    .enricher(GroupEnricher::default())
    .enricher(ClassifyEnricher::default())
    .enricher(HumanizeEnricher::default())
    .actor(QuitAppActor::new())
    .collector(CronCollector::new())          // external plugin crate — same trait, just another dep
    .build()?;
```

External plugins are ordinary crates depending only on `simon-plugin-api`; a consumer adds them to `Cargo.toml` and registers them. This gives the full plugin experience with zero dynamic-loading machinery.

## Migration path to dynamic plugins (future, documented now so the API survives it)

1. **Stage A (v1)**: compiled-in trait objects — now.
2. **Stage B**: `libloading` cdylib plugins with a versioned C ABI shim (`extern "C" fn simon_plugin_register(api_version: u32, registrar: *mut Registrar)`). Requires: `#[repr(C)]` boundary types or serialize-across-boundary (postcard — already our wire format, reuse it).
3. **Stage C (preferred long-term)**: WASM components (wasmtime) — sandboxed third-party plugins, capability-scoped (a plugin gets `collect` but must request `act`). Snapshot/Metric already being serde types makes the WIT boundary straightforward.

Design consequence today: **no trait may leak non-serializable types** (no `sysinfo` types, no raw handles) — everything crossing a trait boundary is already plain data. That's the whole trick; follow it and Stages B/C are additive.

## Error type

```rust
#[derive(thiserror::Error, Debug)]
pub enum PluginError {
    #[error("collection failed: {0}")] Collect(String),
    #[error("action failed: {0}")]     Action(String),
    #[error("unsupported on this platform")] Unsupported,
}
```
