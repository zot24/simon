# 04 — Phase 2: daemon mode (`simond` + `simon-client`)

**Goal**: one collector process, many cheap clients. Enables: menu bar + CLI + server running simultaneously without triple collection cost; long-lived subscribers (Telegram notifier) surviving CLI sessions.

**Prerequisites**: Phase 1 complete. The `wire` feature of `simon-plugin-api` (postcard framing) already exists.

## Crates

- `crates/simon-daemon` → binary `simond`: embeds an `Engine`, serves it over UDS
- `crates/simon-client` → library: typed client for the protocol; used by `simon --daemon`, simon-server, simon-menubar. Depends only on `simon-plugin-api` (+ tokio behind feature)

## Protocol spec (v1)

**Socket**: `$XDG_RUNTIME_DIR/simon.sock`, fallback `~/.simon/simon.sock`. File mode 0600 (owner-only — this is the auth model; the socket can quit apps). Stale-socket handling: on bind failure, try connecting — if refused, unlink and rebind.

**Framing**: `[u32 LE length][postcard bytes]`, max frame 16 MB (defensive).

**Handshake**: client sends `Hello { proto_version: u16 }` → server replies `Welcome { proto_version, server_version, engine_caps: Vec<ActionSpec> }` or `Incompatible { min, max }`. Version bumps only on breaking wire changes.

```rust
// simon-plugin-api::wire (additive to Phase 1)
pub enum Request {
    Hello { proto_version: u16 },
    GetSnapshot,                          // one-shot pull
    Subscribe { events: EventFilter },    // start streaming; filter: All | SnapshotsOnly | AlertsOnly
    Unsubscribe,
    Action(ActionRequest),
    ListActions,
}

pub enum Frame {
    Welcome { .. } / Incompatible { .. },
    Snapshot(Snapshot),                   // response to GetSnapshot AND stream items
    Event(Event),                         // pressure changes, app appeared/gone
    ActionResult { id: u64, outcome: ActionOutcome },
    Error { message: String },
}
```

Concurrency: each client connection = one task; snapshot stream is the engine's broadcast fanned out per connection; slow clients get `Snapshot` frames coalesced (keep-latest, drop intermediate — snapshots are absolute state, safe to skip) so one stuck reader never backpressures the engine.

## `simond` binary

- `simond` (foreground, logs to stderr) / `simond --detach` later if wanted — prefer launchd for production auto-start
- launchd plist template documented in the crate README (`~/Library/LaunchAgents/dev.simon.daemon.plist`, `RunAtLoad`, `KeepAlive`)
- Signals: SIGTERM → close socket, notify clients with a final `Error{"daemon shutting down"}`, exit
- `--socket <path>` override for tests

## `simon-client` API

```rust
pub struct Client { .. }
impl Client {
    pub fn connect_default() -> Result<Self>;        // resolves socket path
    pub fn snapshot(&mut self) -> Result<Snapshot>;
    pub fn subscribe(&mut self, f: EventFilter) -> Result<impl Iterator<Item = Frame>>; // sync v1
    pub fn action(&mut self, req: ActionRequest) -> Result<ActionOutcome>;
}
// + async variants behind "async" feature (tokio UnixStream) — the server will use these
```

## CLI integration

`simon --daemon <subcommand>`: use daemon if socket exists, else error with hint ("start it with `simond`"). `simon` without flag keeps embedding the engine (zero-config path stays default; ADR-002 boundary 1).

## Tasks

1. Wire types (`Request`/`Frame`/handshake) + framing property tests (round-trip, truncated-frame rejection, oversize rejection)
2. `simon-client` sync implementation
3. `simond`: accept loop, per-connection task, subscribe fan-out with coalescing
4. CLI `--daemon` flag
5. Integration test: spawn `simond --socket /tmp/test.sock` as child process → client Get/Subscribe/Action against it → SIGTERM cleanup
6. launchd docs + `simond` section in README

## Verification

- Integration test green (two simultaneous clients: one subscribed, one issuing GetSnapshot + a quit action on a spawned `sleep`)
- Manual: `simond` in one terminal; `simon --daemon watch` in two more; kill one client — daemon unaffected; `lsof -U | grep simon` shows expected sockets
- Perf: client `snapshot()` round-trip < 5 ms; daemon idle CPU still < 1%
- Security: socket file mode is 0600; connecting as another user fails

## Out of scope

TCP/remote access (simon-server's edge handles remote via HTTP later), multi-user daemons, privilege escalation (daemon runs as the user; system-wide monitoring is a future ADR).
