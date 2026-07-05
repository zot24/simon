# 98 — Archived research: the generalized metrics-hub concept

> **Status: explored 2026-07-04, NOT adopted.** simon continues per docs 00–07 unchanged. This document preserves the research so it can inform future decisions (especially the open persistence ADR) or a later revival of the idea. Nothing here is current design — a fresh session executing Phase 1 should ignore this file.

## The idea that was explored

Level simon up from a system monitor into a **general local-first metrics platform**: a core hub ingesting time-series metrics/events from *any* source via plugins — system CPU/GPU/RAM collection becomes just one plugin; external producer apps (e.g. **Codec Bar**, a Mac toolbar tracking AI model usage) push their data in over a local endpoint; the hub stores, aggregates, and exposes everything; apps on top (web dashboard, mobile app, menu bar) consume the hub's API.

## Why it was shelved

Focus. The original monitor-first vision stands on its own, and the research itself showed the differentiated layer is humanization/interpretation — which docs 00–07 already center. The hub concept is *additive*, not prerequisite: thanks to the serializable-boundary rule (ADR-007) and the daemon architecture (doc 04), it can be revisited after Phase 2 without rework. Building the generic platform first risked the classic over-generalization trap with zero code written.

---

## Prior-art survey: plugin-based metrics agents/hubs

| Tool | Ingestion | Plugin model | Storage | Consumption | Weight |
|---|---|---|---|---|---|
| **Telegraf** | Pull (interval) + push listeners (statsd, HTTP, MQTT) | ~300 in-process Go plugins; external plugins via `execd`: any-language child processes speaking line protocol over stdin/stdout ([docs](https://docs.influxdata.com/telegraf/v1/configure_plugins/external_plugins/)) | None (stateless agent) | Via backend (InfluxDB etc.) | Light-ish; all-plugin binary needed a [custom builder](https://www.influxdata.com/blog/how-reduce-telegraf-binary-size/) to slim down |
| **Netdata** | Pull per-second; child→parent streaming | Internal C collectors + external orchestrators (go.d/python.d) over pipes with a text protocol — a shell script can be a collector | Built-in dbengine, up to 5 tiers, ~0.5 B/sample ([docs](https://learn.netdata.cloud/docs/developer-and-contributor-corner/database-engine)) | Built-in dashboard, REST API, Prometheus endpoint, MCP server | ~150–200 MB RAM / <5% core for 5k metrics@1s ([docs](https://learn.netdata.cloud/docs/netdata-agent/resource-utilization)) |
| **collectd** | Pull (10 s); UDP push between instances | In-process C `.so` plugins; embedded perl/python as escape hatch from the painful C ABI | RRD/CSV files or forward | No query API — its fatal weakness | Very light; maintenance mode |
| **Vector** | Push listeners + pull scrapers | No plugin system — compiled-in Rust components wired by config + VRL DSL ([docs](https://vector.dev/docs/reference/vrl/)) | None (router; disk buffers) | Downstream sinks only | Light single Rust binary |
| **OTel Collector** | Push (OTLP) + pull (prometheus receiver) | Compile-time composition via `ocb` builder ([docs](https://opentelemetry.io/docs/collector/extend/ocb/)) | None | Via exporter backends | Moderate; contrib bloat drives custom builds |
| **Prometheus** | Canonically pull (scrape `/metrics`); Pushgateway discouraged ([docs](https://prometheus.io/docs/practices/pushing/)) | **No plugin API at all** — "exporters" are independent binaries serving a trivial text endpoint; ~1000 exist | Built-in TSDB (WAL + 2 h blocks), local-only | HTTP API + PromQL | Server moderate; node_exporter ~10–20 MB RSS |
| **Grafana Alloy** | Both (OTel + Prometheus pipelines) | Compiled-in components, programmable config language ([docs](https://grafana.com/docs/alloy/latest/introduction/)) | None (remote-write WAL) | Via backends (Mimir/Loki/Tempo) | Moderate-heavy Go binary |
| **Home Assistant** | Both, abstracted per integration | In-process Python integrations, ~3,000 core + HACS community; config-flow UI onboarding | Recorder → SQLite; raw purged after 10 days, 5-min/hourly statistics kept forever ([docs](https://www.home-assistant.io/integrations/recorder/)) | REST + WebSocket, built-in dashboard | Heavy (Python), accepted as an appliance |
| **Datadog Agent** | Pull checks + DogStatsD UDP push | Go core + Python checks via embedded CPython ([architecture](https://docs.datadoghq.com/agent/architecture/)) | None local; SaaS | Datadog cloud only | Heavyweight (hundreds of MB RSS) |

### Cross-cutting lessons

1. Three extension models exist: (a) compiled-in + config wiring (Vector/OTel/Alloy) — safe, fast, no third-party ecosystem; (b) **out-of-process over a dumb protocol** (Telegraf execd, Netdata pipes, Prometheus HTTP) — language-agnostic, crash-isolated, best community track record; (c) embedded interpreter (Datadog/HA) — best authoring UX, worst footprint.
2. **Prometheus's deepest lesson: a dumb wire format beat every clever plugin ABI.** Its "plugin API" is "serve text over HTTP" and it got ~1000 community exporters. collectd's C ABI is the cautionary opposite.
3. Only the two hub-like systems (Netdata, Home Assistant) have built-in storage + API + dashboard — and both independently converged on the same storage shape: short-retention raw + downsampled tiers kept ~forever.
4. Speaking Prometheus exposition on the way *out* buys instant Grafana compatibility without making it the hobbyist-facing API.

---

## Storage findings (directly relevant to simon's open persistence ADR)

Workload reality: hundreds–low-thousands of series at few-second cadence is tiny — tens of millions of rows/year, a few GB uncompressed. The decision is about crate quality and ops simplicity, not capacity.

- **SQLite (rusqlite, WAL) — the winner.** Battle-tested, excellent crate, used for exactly this by [ActivityWatch's Rust server](https://github.com/ActivityWatch/aw-server-rust) and [Home Assistant's recorder](https://www.home-assistant.io/integrations/recorder/). Inspectable (`sqlite3 hub.db` is itself a debugging feature), one file to back up. Row-per-sample ~30–100 B/sample; fine since raw gets purged; [sqlite-zstd](https://github.com/phiresky/sqlite-zstd) exists if disk ever matters.
- **Downsampling pattern: write-through tiering** (Netdata [tiered retention](https://www.netdata.cloud/features/dataplatform/tiered-retentions/) / HA statistics convergence): on each batch flush, write raw (keep ~30 d) and upsert 5-min rollups min/max/avg/sum/count (keep 1–2 y) and hourly rollups (keep forever — ~9k rows/series/year, effectively free). Writing tiers at ingest avoids fragile cron-style rollup jobs; storing min/max preserves spikes. An in-memory ring buffer is the hot write-path buffer, not the store.
- **Rejected:** DuckDB (superb analytics/compression via [duckdb-rs](https://github.com/duckdb/duckdb-rs) but not built for continuous streaming ingest or point lookups; revisit only if ad-hoc analytics over years becomes core); sled (perpetual pre-1.0, [de facto maintenance mode](https://github.com/spacejam/sled)) / [redb](https://github.com/cberner/redb) (solid but raw KV = hand-rolling a TSDB); InfluxDB 3 Core/IOx ([not embeddable as a library](https://github.com/influxdata/influxdb/discussions/26919); no historical compaction in Core ([docs](https://docs.influxdata.com/influxdb3/core/))); [GreptimeDB](https://github.com/GreptimeTeam/greptimedb) (sidecar-only in practice, infra-scale); Parquet files (great cold tier, but requires a separate hot store + merge layer); VictoriaMetrics single-node (superbly frugal [zero-code sidecar](https://docs.victoriametrics.com/victoriametrics/single-server-victoriametrics/) — back-pocket option, but a second process and downsampling is Enterprise-only).

---

## Ingestion-protocol findings

Judged by "how easy for a hobbyist Swift menu-bar app to push to localhost":

- **InfluxDB line protocol — the clear winner.** One text line in an HTTP POST: `codecbar,model=opus tokens=1234 <optional-ts>` ([tutorial](https://docs.influxdata.com/influxdb/v1/write_protocols/line_protocol_tutorial/)). Zero dependencies in Swift (`URLSession` + string interpolation), curl-able from shell, batching = newlines. De facto lingua franca — Telegraf, VictoriaMetrics, QuestDB, GreptimeDB all accept it, so adopting it makes the hub a drop-in target for hundreds of existing integrations. An external producer integrates in ~10 lines.
- **DogStatsD over UDP — great secondary.** Fire-and-forget `metric:42|g` datagrams, ~5 lines of Swift with `NWConnection`; tags/timestamps/events extensions ([datagram docs](https://docs.datadoghq.com/developers/dogstatsd/datagram_shell/)); ~50 lines to parse server-side; UDP loss irrelevant on loopback.
- **OTLP — defer.** One gauge point is 25–40 lines of nested JSON with stringified nanosecond ints ([spec](https://opentelemetry.io/docs/specs/otlp/)); [opentelemetry-swift](https://github.com/open-telemetry/opentelemetry-swift) is a heavy SwiftNIO/gRPC dependency. Add later only if OTel Collector interop becomes valuable.
- **Prometheus remote-write — never the hobbyist-facing API.** Spec mandates protobuf + snappy ([spec](https://prometheus.io/docs/specs/prw/remote_write_spec/)) — un-curl-able; pull/exposition would force every mini-app to run a web server.

---

## Market / strategic findings

**The world does not need another metrics platform — collection is commoditized. The whitespace is the interpretation layer**, which is simon's existing thesis:

- The hub-of-integrations model is validated at scale: Home Assistant, ~88k★, **2M+ active installations** ([State of the Open Home 2025](https://www.home-assistant.io/blog/2025/04/16/state-of-the-open-home-recap/)), framed by GitHub as ["the local-first rebellion"](https://github.blog/open-source/maintainers/the-local-first-rebellion-how-home-assistant-became-the-most-important-project-in-your-house/). No equivalent hub exists for machine/self metrics.
- Every recent hit in the space is a **thin, zero-config presentation layer** over data that already exists: uptime-kuma ~89k★, glance ~36k★, homepage ~31k★, beszel ~23k★ (grown explicitly as the anti-Grafana), **ccusage ~17k★ in about a year** — pure humanization of local Claude usage logs. exelban/stats ~40k★ shows the casual appetite for ambient Mac vitals.
- Incumbents fail non-experts in both directions: Grafana/Prometheus too hard to reach first value (PromQL, scrape configs); Netdata overwhelming once running (noisy alarms about uninterpretable metrics); ActivityWatch beloved for collection but "raw data, no insight" is its top persistent complaint ([#257](https://github.com/ActivityWatch/activitywatch/issues/257), [#144](https://github.com/ActivityWatch/activitywatch/issues/144)). The market has "too hard to set up" and "too much once running" — almost nothing that tells you *what it means*.
- [Exist.io](https://exist.io/) ($6.99/mo) sustains itself purely by aggregating existing trackers for humans; no dominant equivalent exists for devices (recurring ["Ask HN: life dashboard"](https://news.ycombinator.com/item?id=36824558) threads show unmet demand). AI-usage tracking (the ccusage explosion; Codec Bar's territory) is the strongest, most monetizable wedge.
- Sober risks: the genre is star-rich but revenue-poor (price ceiling ≈ iStat Menus $18 / Exist $7/mo); "humanization" collapses into just-another-dashboard unless the insights are genuinely good.

**Verdict that emerged:** simon's differentiation (recognizable apps, plain language, safety, MCP) is aimed at exactly the layer where no 20k+-star competitor exists. If the platform idea is ever revived, "leveling up" should mean *widening ingestion*, never deepening the platform — every hour on a novel TSDB or plugin ABI is an hour taken from the only layer with observed demand and no incumbent.

---

## Sketched architecture (condensed, if ever revived)

- **Contract generalization** (the only part worth doing *before* code exists, in `simon-plugin-api`): generic `SeriesKey { name, labels }`, `MetricKind { Gauge, Counter, Event }`, `SeriesDesc` (registered metadata: kind, unit, display name, source — the generic-humanization hook), `Sample { series, ts_ms, value: f64 }`, `EventRecord { name, ts_ms, attrs, human }`. Today's `Snapshot` becomes the *system plugin's view*, emitted by a `ViewBuilder` trait that projects each tick's sample batch into rich per-domain documents — existing frontends unchanged. Rule: series and views are two projections of the same tick batch (test: view totals == series sums).
- **`simond` promoted to hub**: engine + SQLite store (schema above) + line-protocol ingest listener on loopback (`POST /api/v2/write`-compatible), bearer token per source, per-source cardinality caps (~1000 series) + 429 quotas, `simon hub stats` for visibility. A `simon push` subcommand (line protocol on stdin) turns any cron/shell script into a producer. In-process Rust `Collector` plugins remain for first-party pull collection; the ingest adapter feeds the same channel — the engine can't tell pushed from collected. **Third-party extensibility = the wire protocol, not a Rust ABI.**
- **Query API**: parameter-based, no query language — `/api/v1/view/{id}`, `/latest`, `/series?prefix=` (discovery from `SeriesDesc`; generic UIs render from metadata), `/range?series=…&from=-24h&step=5m&agg=avg|min|max|sum|last|delta`, `/events`, plus the existing coalesced WebSocket. Mobile = just another consumer over LAN/Tailscale + token; no cloud component.
- **Positioning**: the monitor stays the flagship; the platform's own success criterion is "an external app integrates with < 50 lines and no hub code changes."
- **Top risks identified**: over-generalization stalling Phase 1 (mitigate: only the contract crate changes early; ingest/store land with the daemon phase); series/view drift (one collection pass, two projections, tested); unbounded producer cardinality (caps/quotas/retention as acceptance criteria, not afterthoughts); humanization dilution (cap the generic tier at formatting + thresholds; never build a generic insight engine).
