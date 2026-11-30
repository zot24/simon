# 08 — AI agent usage (`simon ai`)

A `cctop` for every AI coding agent: what each running agent is doing now, and
what it has used, with token and cost totals per project, model and
subscription. ✅ Implemented 2026-11-30 as `crates/plugins/simon-plugin-ai`
(issue #1).

Agent spend is becoming a resource like CPU and memory, and it has the same
problem simon already solves for those: the raw data exists, but each tool
writes it in its own format. simon reads those logs once, de-duplicates them,
prices them, and serves the result to every frontend.

## Commands

```bash
simon ai                                   # running agents + today's spend
simon ai watch                             # live, every 2 s
simon ai totals --period 7d --by project   # today | 7d | 30d | all × project | model | subscription | tool
simon ai json [--pretty]                   # the full report (schema below)
simon --daemon ai …                        # same, from simond's warm index
```

Without `--daemon` every command reads all logs first. On a laptop with about
4 GB of logs that takes about 4 s. `simond` and `simon serve` keep the index
warm, and each refresh reads only new bytes: about 60 ms for 2,300 files and
3.9 GB.

```
AI agents — 8 running, 1 working   (≈ costs at API list prices as of 2026-11-30)

TOOL         PROJECT     MODEL             EFFORT  STATE    TOK/MIN         CONTEXT  SESSION    ≈ COST
Claude Code  simon       claude-opus-5-5   high    working   393.4k   256.2k/1M  26%     8.5M     $5.88
Grok         code        grok-4.7-build    —       idle           —               —   122.4M    $26.18
```

## Where the data comes from

| Tool | Logs | Per-response usage | Notes |
|---|---|---|---|
| Claude Code | `~/.claude/projects/**/*.jsonl` (incl. `subagents/`) | `message.usage` (input, output, cache write incl. 1-hour, cache read), `message.model`, `effort` | A response streams over several lines with the same `message.id` and growing output. We count each id once, at its largest, across all files (subagent logs repeat parent responses). |
| Codex | `~/.codex/sessions/**`, `~/.codex/archived_sessions/**` (`rollout-*.jsonl`) | `token_usage_record` per response, de-duplicated by `response_id` | Older logs only have cumulative `token_count`: we count growth between totals and ignore repeats. Model and effort come from `turn_context`, the plan from `rate_limits.plan_type`. `input_tokens` includes cached input, so we split that out. |
| Grok | `~/.grok/sessions/<url-encoded cwd>/<id>/updates.jsonl` | `turn_completed.usage.modelUsage{model:{…}}`, **per turn** | Cost comes from xAI's own `costUsdTicks` (1 USD = 10¹⁰ ticks), because Grok Build models have no published API price. |
| Kimi | `~/.kimi/sessions/<md5(work dir)>/<id>/wire.jsonl` (incl. `subagents/`) | `StatusUpdate.token_usage` per call, de-duplicated by `message_id` | The format comes from the kimi-cli sources and hasn't yet been checked against real logs. The logs name no model, so we use `default_model` from `~/.kimi/config.toml`. The work dir comes from `~/.kimi/kimi.json`. `SubagentEvent` echoes are skipped and counted from the subagent's own file. |

**Projects**: the git repo of the agent's working folder. Worktrees fold into
their main repo, either through the `.git` file's `gitdir:` or, for deleted
worktrees, through the `.worktrees/`, `.claude/worktrees/` and
`.codex/worktrees/` path layouts. Two repos with the same folder name are
shown by path.

**Running agents → sessions** are matched through what each tool records,
never by folder alone, because several agents often share a folder:
- Claude Code: `~/.claude/sessions/<pid>.json`, plus a check that the pid
  still is Claude (stale files outlive their process).
- Grok: `~/.grok/active_sessions.json`.
- Codex and Kimi: the session log the process holds open (`lsof`, cached
  15 s). A `codex app-server` hosting several sessions shows one row per
  session.

**State**: *working* means the log was written in the last 20 s (or Claude
says `busy`). *waiting* means a turn finished in the last 15 min, so the
agent is probably waiting for you. *idle* means anything older.
**Tok/min** counts every token kind over the last 5 min. **Context** is the
last main-thread prompt size over the model's window (Claude: from the price
table; Codex/Kimi: from the log).

## Prices

`pricing.rs` holds one dated, versioned table (`PRICES_AS_OF`,
`PRICES_VERSION`), in USD per million tokens:
- **Anthropic**: cache writes cost 1.25× input (5 min) and 2× input (1 h).
  Haiku 5.5's long-prompt tier above 100K is included.
- **OpenAI**: prompts over 272K use the long tier. gpt-5.6-sol was marked
  promotional until 2026-11-30, so re-check it.
- **Moonshot (Kimi)**.

Costs are computed per request, because tiers depend on that request's
prompt size. **A model missing from the table is never guessed.** Its
tokens count as `unpriced_tokens`, frontends show "—", and a mix of priced
and unpriced tokens shows "≥ $x". `codex-auto-review` and the Grok Build
models (which carry their own cost) are deliberately absent.

## Subscriptions

What you pay is user-set in `~/.simon/config.toml`. The key is a tool, or
`tool:plan` as Codex reports it:

```toml
[ai]
skip = ["~/clients/secret"]          # never read usage from these folders

[ai.subscriptions.claude]
name = "Claude Max"
monthly_usd = 200

[ai.subscriptions."codex:plus"]
monthly_usd = 20
```

- **Period cost** is monthly × days ÷ 30.44. "today" counts as 1 day, and
  "all" covers the days since that subscription's first logged use.
- Each project or model row gets a share of the subscription. The share is
  its fraction of that subscription's API-priced cost, or of its tokens when
  nothing was priced.
- Subscriptions with no usage in the period still appear under `--by
  subscription`.

## For other tools

The report is one serde struct (`simon_plugin_ai::AiReport`), carried as:
- `Snapshot.extra["ai.usage"]` on every snapshot from `simond` (UDS) and
  `simon serve` (`/api/snapshot`, `/api/ws`). The key is absent until the
  first scan finishes.
- `GET /api/ai`: the report alone. Returns 503 while the first scan runs.
- `GET /api/ai/ws`: a WebSocket that pushes `{"type":"ai","data":<report>}`
  each time the report is rebuilt (every 5 s).
- MCP tool `ai_usage {period?, by?}` in `simon-mcp`.
- `simon ai json` for scripts.

Same auth as the rest of `/api/*`: the bearer token when bound beyond
loopback.

```jsonc
{
  "generated_at": 1796007765,                 // unix seconds
  "prices": { "as_of": "2026-11-30", "version": 1 },
  "index": { "files": 2291, "bytes": 3905860448, "records": 50081,
             "first_scan_ms": 3785, "last_refresh_ms": 56 },
  "agents": [{
    "tool": "claude",                          // claude | codex | grok | kimi
    "pid": 78170, "session_id": "…",
    "model": "claude-opus-5-5", "effort": "high",
    "project": "simon", "project_path": "~/code/simon",
    "state": "working",                        // working | waiting | idle
    "tokens_per_min": 393400,
    "context_used": 256200, "context_window": 1000000,
    "session": { "input": 0, "output": 0, "cache_write": 0, "cache_read": 0, "cache_write_1h": 0 },
    "session_cost": { "usd": 5.88, "unpriced_tokens": 0 },
    "last_activity": 1796007760
  }],
  "totals": {                                  // today | 7d | 30d | all
    "7d": {
      "since": 1795402965, "total": { /* Usage */ }, "cost": { /* Cost */ },
      "subscription_usd": 46.0,                // null when none configured
      "by": {                                  // project | model | subscription | tool
        "project": [{ "key": "~/code/simon", "label": "simon",
                      "usage": { /* Usage */ }, "cost": { /* Cost */ },
                      "subscription_usd": 12.3 }]
      }
    }
  },
  "subscriptions": [{ "key": "claude", "tool": "claude", "name": "Claude Max", "monthly_usd": 200 }]
}
```

`Usage.input` is always fresh (uncached) input. Cache reads and writes are
separate fields, whatever the source's convention. Each table keeps its top
40 rows and folds the rest into one "N more" row.

## Constraints kept

- **Local and read-only.** Only the usage fields above are parsed, message
  text is skipped by the JSON parser and never kept, and no agent file or
  config is ever written.
- **Skip list** (`[ai] skip`): records whose working folder is under a
  listed path are dropped before indexing.
- The first scan runs on its own thread, so the engine tick never waits on it.
- Remote machines report numbers through their own `simond` (not built yet:
  same as every other metric).

## Known limits / next steps

- Totals are bucketed by UTC hour. "today" starts at local midnight to the
  hour: zones with a half-hour offset are off by 30 min.
- Grok logs per turn, not per call. Its context gauge is unknown ("—").
- The dashboard has no AI panel yet; `/api/ai` and `/api/ai/ws` are ready for one.
- The index lives in memory. A persisted index (open persistence ADR) would
  make one-shot `simon ai` instant without a daemon.
