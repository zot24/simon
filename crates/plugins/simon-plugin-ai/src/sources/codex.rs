//! Codex: `~/.codex/sessions/YYYY/MM/DD/rollout-*.jsonl` and
//! `~/.codex/archived_sessions/`.
//!
//! Newer logs write one `token_usage_record` per response. Older logs only
//! have cumulative `token_count` events; there we count the growth between
//! totals and ignore repeats. Model and effort come from the latest
//! `turn_context`, the plan from `rate_limits.plan_type`.
//!
//! OpenAI's `input_tokens` includes cached input; we split it so `input`
//! is fresh input only.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{DirCache, FileCtx, Record, contains, is_jsonl, rfc3339, walk};
use crate::report::{Tool, Usage};

pub fn discover(root: &Path, cache: &mut DirCache) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let rollout = |p: &Path| {
        is_jsonl(p) && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("rollout-"))
    };
    walk(cache, &root.join("sessions"), &rollout, &mut out);
    walk(cache, &root.join("archived_sessions"), &rollout, &mut out);
    out
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    timestamp: Option<String>,
    payload: Option<serde_json::Value>,
}

#[derive(Deserialize, Default, Clone, Copy)]
struct RawUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    cached_input_tokens: u64,
    #[serde(default)]
    cache_write_input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
}

impl RawUsage {
    fn normalize(self) -> Usage {
        Usage {
            input: self
                .input_tokens
                .saturating_sub(self.cached_input_tokens)
                .saturating_sub(self.cache_write_input_tokens),
            output: self.output_tokens,
            cache_write: self.cache_write_input_tokens,
            cache_read: self.cached_input_tokens,
            cache_write_1h: 0,
        }
    }
}

fn str_field(v: &serde_json::Value, key: &str) -> Option<String> {
    v.get(key).and_then(|x| x.as_str()).filter(|s| !s.is_empty()).map(str::to_string)
}

fn usage_field(v: &serde_json::Value, key: &str) -> Option<RawUsage> {
    v.get(key).and_then(|u| serde_json::from_value(u.clone()).ok())
}

pub fn parse_line(line: &[u8], ctx: &mut FileCtx) -> Option<Record> {
    // Only four line types matter; skip everything else unparsed.
    let interesting = contains(line, b"\"session_meta\"")
        || contains(line, b"\"turn_context\"")
        || contains(line, b"\"token_usage_record\"")
        || contains(line, b"\"token_count\"");
    if !interesting {
        return None;
    }
    let l: Line = serde_json::from_slice(line).ok()?;
    let payload = l.payload?;
    let ts = l.timestamp.as_deref().and_then(rfc3339).unwrap_or(0);
    match l.kind.as_deref()? {
        "session_meta" => {
            // Forked sessions repeat their parent's meta later: first wins.
            if ctx.session.is_none() {
                ctx.session = str_field(&payload, "id");
                ctx.cwd = str_field(&payload, "cwd");
            }
            None
        }
        "turn_context" => {
            ctx.model = str_field(&payload, "model").or(ctx.model.take());
            ctx.effort = str_field(&payload, "effort").or(ctx.effort.take());
            if ctx.cwd.is_none() {
                ctx.cwd = str_field(&payload, "cwd");
            }
            None
        }
        "token_usage_record" => {
            ctx.has_records = true;
            let usage = usage_field(&payload, "usage")?.normalize();
            Some(record(ctx, ts, usage, str_field(&payload, "response_id"), None))
        }
        "event_msg" if payload.get("type").and_then(|t| t.as_str()) == Some("token_count") => {
            if let Some(plan) = payload
                .get("rate_limits")
                .and_then(|r| r.get("plan_type"))
                .and_then(|p| p.as_str())
            {
                ctx.plan = Some(plan.to_string());
            }
            let info = payload.get("info").filter(|i| !i.is_null())?;
            if let Some(w) = info.get("model_context_window").and_then(|w| w.as_u64()) {
                ctx.context_window = Some(w);
            }
            let last = usage_field(info, "last_token_usage");
            let context_used = last.map(|u| u.input_tokens + u.output_tokens);
            if ctx.has_records {
                // Usage already counted per response; this line only
                // refreshes the live context gauge.
                return Some(Record {
                    usage: Usage::default(),
                    ..record(ctx, ts, Usage::default(), None, context_used)
                });
            }
            let total = usage_field(info, "total_token_usage")?.normalize();
            let grown = match ctx.last_cumulative {
                Some(prev) if total == prev => return None, // repeat
                Some(prev) if total.total() < prev.total() => total, // counter restarted
                Some(prev) => total.minus(&prev),
                None => total,
            };
            ctx.last_cumulative = Some(total);
            Some(record(ctx, ts, grown, None, context_used))
        }
        _ => None,
    }
}

fn record(
    ctx: &FileCtx,
    ts: i64,
    usage: Usage,
    dedupe: Option<String>,
    context_used: Option<u64>,
) -> Record {
    Record {
        tool: Tool::Codex,
        ts,
        session: ctx.session.clone().unwrap_or_default(),
        cwd: ctx.cwd.clone(),
        model: ctx.model.clone().unwrap_or_default(),
        effort: ctx.effort.clone(),
        plan: ctx.plan.clone(),
        usage,
        reported_usd: None,
        dedupe,
        context_used,
        context_window: ctx.context_window,
        main_thread: true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const META: &str = r#"{"timestamp":"2026-09-20T13:44:28.355Z","type":"session_meta","payload":{"id":"sess-1","cwd":"/w/tower"}}"#;
    const TURN: &str = r#"{"timestamp":"2026-09-20T13:44:32.950Z","type":"turn_context","payload":{"cwd":"/w/tower","model":"gpt-6-astra","effort":"low"}}"#;
    const REC: &str = r#"{"timestamp":"2026-09-20T13:44:40.646Z","type":"token_usage_record","payload":{"response_id":"resp_2","usage":{"input_tokens":27948,"cached_input_tokens":17792,"cache_write_input_tokens":0,"output_tokens":41,"reasoning_output_tokens":0,"total_tokens":27989}}}"#;

    fn count(total_in: u64, cached: u64, out: u64) -> String {
        format!(
            r#"{{"timestamp":"2025-11-24T04:10:58.621Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"input_tokens":{total_in},"cached_input_tokens":{cached},"output_tokens":{out}}},"last_token_usage":{{"input_tokens":10,"output_tokens":1}},"model_context_window":258400}},"rate_limits":{{"plan_type":"plus"}}}}}}"#
        )
    }

    #[test]
    fn per_response_records() {
        let mut ctx = FileCtx::default();
        assert!(parse_line(META.as_bytes(), &mut ctx).is_none());
        assert!(parse_line(TURN.as_bytes(), &mut ctx).is_none());
        let r = parse_line(REC.as_bytes(), &mut ctx).unwrap();
        assert_eq!(r.session, "sess-1");
        assert_eq!(r.model, "gpt-6-astra");
        assert_eq!(r.effort.as_deref(), Some("low"));
        assert_eq!(r.usage.input, 27948 - 17792);
        assert_eq!(r.usage.cache_read, 17792);
        assert_eq!(r.usage.output, 41);
        // Cumulative counters after records only refresh context, no tokens.
        let c = parse_line(count(99_999, 0, 9).as_bytes(), &mut ctx).unwrap();
        assert!(c.usage.is_empty());
        assert_eq!(c.context_window, Some(258_400));
        assert_eq!(c.plan.as_deref(), Some("plus"));
    }

    #[test]
    fn cumulative_counts_growth_and_ignores_repeats() {
        let mut ctx = FileCtx::default();
        parse_line(META.as_bytes(), &mut ctx);
        let a = parse_line(count(1000, 400, 50).as_bytes(), &mut ctx).unwrap();
        assert_eq!(a.usage, Usage { input: 600, output: 50, cache_read: 400, ..Default::default() });
        assert!(parse_line(count(1000, 400, 50).as_bytes(), &mut ctx).is_none());
        let b = parse_line(count(1500, 800, 70).as_bytes(), &mut ctx).unwrap();
        assert_eq!(b.usage, Usage { input: 100, output: 20, cache_read: 400, ..Default::default() });
    }
}
