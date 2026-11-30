# 07 — Plugins roadmap

Future plugin crates under `crates/plugins/`. Each depends only on `simon-plugin-api`, registers via `EngineBuilder`, and can land any time after Phase 1. Data flows into `Snapshot.extra` first; fields graduate to typed `Snapshot` members via ADR when a second consumer needs them.

## simon-plugin-cron — "what's scheduled on this machine?"

Answers a question no friendly tool answers: *what runs automatically on my computer?*

- **Collector** (`interval_hint: 60 s`): parse `crontab -l` per user; on macOS enumerate launchd jobs (`launchctl list` + parse `~/Library/LaunchAgents`, `/Library/LaunchAgents`, `/Library/LaunchDaemons` plists — label, program, schedule, last exit code); Linux later: systemd timers
- **Metrics**: `cron.jobs` → list of `{ source: Crontab|LaunchAgent|LaunchDaemon, label, program, schedule_human ("every day at 3 AM"), last_exit, next_run? }`
- **Enricher**: classify jobs (Apple-signed/system vs third-party vs user-created) — same safety-label philosophy
- **Actor** (careful, destructive): `disable-job` / `enable-job` via `launchctl bootout/bootstrap` — refuses system-domain jobs
- UI story: dashboard "Scheduled" tab — "12 things run automatically; 3 are from apps you installed"

## simon-plugin-bgwatch — background-process watcher

Watches for *changes* rather than state: new login items, a process that appeared and eats CPU while you're away, an app that respawns after being quit (updater daemons).

- **Collector**: consumes the engine's own `AppAppeared/AppGone` history + login items (`osascript`/ServiceManagement) + processes with no window/TTY running > N hours at > X% CPU
- **Metrics**: `bgwatch.findings` → `{ kind: NewLoginItem|Respawner|SilentCpuBurner, group_id, human }`
- Pairs naturally with notifiers: "Something new ('XyzUpdater') now starts automatically with your Mac"
- No actor v1 (report-only); later: remove-login-item

## simon-plugin-extensions — "which extension is eating my RAM?"

Looks *inside* the worst offenders — browsers and editors — and attributes RAM/CPU/**disk I/O** (and later GPU/network/energy) to the extensions/plugins running within them. Feasibility established 2026-07-04 by four research passes with **live verification on this machine** (including an end-to-end CDP proof against a throwaway Brave instance with two test extensions). Tiered by what the OS actually exposes; every claim below is verified, and the impossible cases are named so no UI ever fakes precision.

**Why this is a flagship plugin**: "Brave is using 3.8 GB" is good; "…and 400 MB of that is extensions, and Pylance inside VS Code is 550 MB by itself" is the sentence no consumer tool says today. Prior-art check found **no tool that does per-extension attribution externally** — Chrome's Task Manager, VS Code's Process Explorer, and Firefox's about:processes are all in-app only; vscode#54818 is an open request for exactly this.

### Attribution fidelity by target (verified)

| Target | Zero-config fidelity | With opt-in deep mode |
|---|---|---|
| VS Code + forks (Cursor/Windsurf/VSCodium) | **Per-extension** for spawned children (language servers, agent binaries — the heavy hitters); in-host JS = one honest "extension host" row | in-host per-extension heap/CPU via `--inspect-extensions` V8 attach |
| Safari | **Per-extension, best of all browsers**: App Extensions are separate `.appex` processes with the extension path as argv[0]; Web Extension background runs in a *dedicated per-extension* WebContent process (identify via LaunchServices name, `lsappinfo` — semi-private) | — |
| Chromium (Chrome/Brave/Edge) | **Per-extension process counts + aggregate**: one `--extension-process` renderer **per extension** (verified: 2 extensions → 2 processes) — argv lacks the extension ID, so processes are countable but not nameable | **Per-extension named** via CDP diagnostic session (proven live, see below) |
| Firefox | One "All extensions" bucket: the shared WebExtensions process is identifiable via LaunchServices name `FirefoxCP WebExtensions` (not argv) | per-extension JS memory only, via opt-in RDP debug server |
| Raycast | One "Raycast Extensions" bucket — all extensions share a single Node child (verified; per-extension impossible) | — |
| JetBrains | None per-plugin (in-JVM); report IDE total + named toolchain daemons (Gradle, Kotlin daemon, plugin-spawned LSP servers by path) | — |
| Obsidian / Slack / Discord | Nothing — plugins are in-renderer or server-side | — |

### Tier 0 — always on, zero config (libproc + argv/LS-name matching)

- **Metrics source**: `proc_pid_rusage(RUSAGE_INFO_V6)` per same-user pid — CPU time, `ri_phys_footprint`, `ri_diskio_bytesread/written`, and `ri_energy_nj` (energy!). All cumulative counters → exact deltas at any cadence. **Verified without root** (EPERM on root-owned pids — degrade gracefully). Rust: `libproc` crate. Graduating `disk_io` (and maybe `energy`) into `ProcRecord` is a natural follow-on.
- **Editor matching rules** (stress-tested live; encode in this order):
  1. Editor roots: exe `<X>.app/Contents/MacOS/<X>`, X ∈ {Code, Cursor, Windsurf, VSCodium, Code - Insiders}, argv lacks `--type=`.
  2. Extension host: child whose **binary path contains `Helper (Plugin).app`** AND argv has `--type=utility --utility-sub-type=node.mojom.NodeService`. ⚠️ The sub-type flag alone is NOT unique — ptyhost/file-watcher siblings carry it too; the `(Plugin)` binary is the discriminator (stable since ~2020, `utilityProcess` since early 2023).
  3. Walk the host's descendant tree via ppid each tick (cache ancestry — orphans reparent to launchd when intermediates die).
  4. Per descendant, scan **full argv (not just argv[0])** for: `~/.vscode|.cursor|.windsurf|.vscode-oss/extensions/<publisher>.<name>-<version>/` → marketplace extension; `<App>.app/Contents/Resources/app/extensions/<name>/` → built-in. `--clientProcessId=<hostpid>` corroborates membership (injected by vscode-languageclient; absent for raw spawns). Live result: 4/4 children attributable, including a native Rust binary (`pet server`) matched via argv[0] under the extension dir.
  5. Unmatched descendants inherit from the **nearest matched ancestor** (clangd→compiler, tsserver→typingsInstaller subtrees); unmatched direct children go to an explicit "unattributed" bucket — never silently into an extension.
  6. In-host cost = host RSS − Σ(attributed children), reported as "extensions running inside the editor (not individually splittable)".
- **Chromium**: count/aggregate `--extension-process` renderers per browser (flag present since ~2013, internal-but-stable; MV3 kept process-per-extension). "Your extensions: 2 processes, 400 MB."
- **Safari**: parse `.appex` executable paths from the process list (App Extensions = fully attributable with public APIs only); optionally resolve per-extension Web-Extension background processes via `lsappinfo info -only name <pid>` (semi-private — feature-flag it).
- **Firefox / Raycast / JetBrains**: honest buckets per the table.

### Tier 1 — opt-in "deep inspection" session (Chromium per-extension, **proven live end-to-end**)

The user explicitly launches a diagnostic session (since Chrome 136, `--remote-debugging-port` requires a non-default `--user-data-dir` — so this can never be always-on against the real profile). Corrected flow, validated against Brave 150 with two concurrent test extensions:

1. Probe `http://127.0.0.1:<port>/json/version` for readiness — **do not** rely on the `DevToolsActivePort` file (Brave doesn't write it).
2. `Target.setDiscoverTargets(true)` and track events — **MV3 extension service-worker targets are ephemeral** (idle teardown ≤ ~2 min); never assume they persist.
3. Filter targets by `chrome-extension://<id>` URL.
4. **Target→pid mapping**: CDP has no direct join (`TargetInfo` has no pid; `SystemInfo.getProcessInfo` returns anonymous renderers). Validated workaround: attach → run a ≤200 ms busy-loop via `Runtime.evaluate` → diff `SystemInfo.getProcessInfo` cpuTime → the extension's pid stands out ~80:1; cache until target/process death. Cross-check with argv `--extension-process` + matching `--user-data-dir`.
5. Per-extension metrics: `Runtime.getHeapUsage` on the SW session works; **`Performance.getMetrics` does NOT on worker targets** (page targets only). OS-level CPU/RSS/disk comes from the mapped pid via libproc — richer than CDP anyway.
6. Detect `RemoteDebuggingAllowed=false` enterprise policy as a hard, explained failure.

VS Code equivalent: `--inspect-extensions=<port>` attach for in-host heap/CPU profiles. Same relaunch friction, same "diagnostic session" framing.

### Follow-on primitives unlocked by this research (verified, non-root)

- **Per-process GPU time**: `ioreg -c AGXDeviceUserClient` → per-Metal-client `accumulatedGPUTime` with pid (no public API exists; schema may shift across macOS majors — feature-flag).
- **Per-process network bytes**: `nettop -P -J bytes_in,bytes_out` works unprivileged; programmatic = private `NetworkStatistics.framework` (unentitled, non-root today). Feeds a future `-net` upgrade: "this extension talks to the network constantly."
- **Distribution constraint (project-wide)**: App Sandbox denies `process-info*` for other pids with no entitlement escape — **a Mac App Store build of simon is not viable**; ship Developer ID + notarization (everything verified works there with zero TCC prompts).

### Out of scope (impossible externally, documented so UIs never fake it)

Per-extension split of Chromium content-script cost inside page renderers; Safari content-script cost (same reason); VS Code in-host JS without inspector attach; Firefox per-extension CPU (their own per-extension backend was removed in Firefox 116); Raycast per-extension; JetBrains per-plugin.

### Design notes

- **Data model**: introduces *sub-groups* — rows nested under an `AppGroup` ("Brave → Extensions", "VS Code → Pylance"). v1 ships in `Snapshot.extra` under `extensions.by_app`; graduate a `children: Vec<SubGroup>` field on `AppGroup` via ADR when a second frontend consumes it.
- **Humanization**: "Pylance (a Python helper inside VS Code) is using 550 MB — restarting VS Code frees it"; "Your browser extensions together use 400 MB across 2 processes"; "One Safari extension (AdGuard) is using 300 MB".
- **Actor potential**: none in v1 — killing a language server triggers a respawn; the honest action is "restart the editor/browser" via the existing quit-app actor.

References: Chromium process-model docs · CDP protocol (SystemInfo/Target domains) · Chrome 136 remote-debugging change · WWDC21 session 10027 (Safari Web Extension processes) · WebKit `WebProcessCocoa.mm` (LS display names) · Firefox `ProcessUtils_mac.mm` / bug 1836191 · VS Code sandboxing blog (utilityProcess migration) · Raycast extensions-architecture blog · `libproc` crate · vscode#54818.

## simon-plugin-battery / -temp / -net — hardware collectors

- **battery**: sysinfo/`pmset -g batt` — level, health, "apps using significant energy" (macOS `top -o power` or IOReport; see mac-stats for SMC/IOReport patterns)
- **temp**: macOS SMC sensors (reference: mac-stats, Stats) — humanized: "running hot — fans are working hard"
- **net**: per-interface throughput (sysinfo networks) first; **per-app** network via `nettop -P` parsing later — that's the humanly interesting one ("Slack is uploading something: 2 MB/s")
- Each graduates a typed field (`Snapshot.battery`, etc.) once the menu bar consumes it

## Plugin authoring guide (to write as `docs/PLUGIN-GUIDE.md` when the first external plugin lands)

Contents: crate template, the three traits with a worked example (a "top disk users" collector), testing with synthetic `CollectCtx`, registration, `extra`-vs-typed-field policy, and the compiled-in → dynamic (libloading/WASM) migration status from [02-PLUGIN-API.md](02-PLUGIN-API.md).

## Prioritization suggestion

1. **extensions** — ✅ **Tier 0 implemented 2026-07-05** (`crates/plugins/simon-plugin-extensions`): per-extension rows for VS Code-family editors (argv/exe path matching, `Helper (Plugin)` binary discriminator, nearest-ancestor inheritance, package.json display names), per-browser "All extensions" aggregate via `--extension-process`, Raycast single bucket, honest fidelity notes everywhere; surfaced in `simon ext` and the dashboard's "Inside your apps" section. Obsidian intentionally absent — its plugins are in-renderer JS, unattributable externally (see out-of-scope above). Tier 1 (CDP per-extension naming for Chromium) remains future work.
   **ai** — ✅ implemented 2026-11-30 (`crates/plugins/simon-plugin-ai`, issue #1): live agents and token/cost totals from local Claude Code, Codex, Grok and Kimi logs. See [08-AI-USAGE.md](08-AI-USAGE.md).
2. **cron** — most differentiated, high "for dummies" value, pure-parse (low risk)
3. **battery** — menu bar app wants it (Phase 4 synergy)
4. **bgwatch** — killer feature with notifiers, but needs history plumbing → after persistence ADR
5. **temp/net** — polish tier
