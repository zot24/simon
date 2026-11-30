//! Grok: `~/.grok/sessions/<url-encoded cwd>/<session>/updates.jsonl`.
//!
//! Usage is logged per turn (not per model call) in `turn_completed`, split
//! by model under `usage.modelUsage`. Each entry carries `costUsdTicks`, the
//! cost xAI billed (1 USD = 10^10 ticks) — used instead of a price lookup,
//! since Grok Build models have no published API price.
//!
//! Like OpenAI, `inputTokens` includes cached input; we split it out.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{DirCache, FileCtx, Record, contains, walk};
use crate::report::{Tool, Usage};

const TICKS_PER_USD: f64 = 1e10;

pub fn discover(root: &Path, cache: &mut DirCache) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(cache, &root.join("sessions"),
        &|p: &Path| p.file_name().is_some_and(|n| n == "updates.jsonl"),
        &mut out,
    );
    out
}

pub fn file_ctx(path: &Path) -> FileCtx {
    let session_dir = path.parent();
    let session = session_dir
        .and_then(|d| d.file_name())
        .map(|n| n.to_string_lossy().into_owned());
    let cwd = session_dir
        .and_then(|d| d.parent())
        .and_then(|d| d.file_name())
        .map(|n| percent_decode(&n.to_string_lossy()));
    FileCtx { session, cwd, ..FileCtx::default() }
}

pub(crate) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(v) = std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Deserialize)]
struct Line {
    timestamp: Option<i64>,
    params: Option<Params>,
}

#[derive(Deserialize)]
struct Params {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    update: Option<Update>,
}

#[derive(Deserialize)]
struct Update {
    #[serde(rename = "sessionUpdate")]
    kind: Option<String>,
    prompt_id: Option<String>,
    usage: Option<TurnUsage>,
}

#[derive(Deserialize)]
struct TurnUsage {
    #[serde(rename = "modelUsage", default)]
    model_usage: std::collections::BTreeMap<String, ModelUsage>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ModelUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cached_read_tokens: u64,
    #[serde(default)]
    cache_creation_tokens: u64,
    cost_usd_ticks: Option<u64>,
}

pub fn parse_line(line: &[u8], ctx: &mut FileCtx, out: &mut Vec<Record>) {
    if !contains(line, b"\"turn_completed\"") {
        return;
    }
    let Ok(l) = serde_json::from_slice::<Line>(line) else { return };
    let Some(params) = l.params else { return };
    let Some(update) = params.update else { return };
    if update.kind.as_deref() != Some("turn_completed") {
        return;
    }
    let Some(usage) = update.usage else { return };
    let session = params.session_id.or_else(|| ctx.session.clone()).unwrap_or_default();
    for (model, u) in usage.model_usage {
        let usage = Usage {
            input: u
                .input_tokens
                .saturating_sub(u.cached_read_tokens)
                .saturating_sub(u.cache_creation_tokens),
            output: u.output_tokens,
            cache_write: u.cache_creation_tokens,
            cache_read: u.cached_read_tokens,
            cache_write_1h: 0,
        };
        out.push(Record {
            tool: Tool::Grok,
            ts: l.timestamp.unwrap_or(0),
            dedupe: update.prompt_id.as_ref().map(|p| format!("{session}/{p}/{model}")),
            session: session.clone(),
            cwd: ctx.cwd.clone(),
            model,
            effort: None,
            plan: None,
            usage,
            reported_usd: u.cost_usd_ticks.map(|t| t as f64 / TICKS_PER_USD),
            context_used: None,
            context_window: None,
            main_thread: true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TURN: &str = r#"{"timestamp":1787544962,"method":"_x.ai/session/update","params":{"sessionId":"g1","update":{"sessionUpdate":"turn_completed","prompt_id":"p1","stop_reason":"end_turn","usage":{"inputTokens":1254556,"outputTokens":29534,"cachedReadTokens":1077120,"cacheCreationTokens":0,"modelUsage":{"grok-4.6-build":{"inputTokens":1254556,"outputTokens":29534,"totalTokens":1284090,"cachedReadTokens":1077120,"cacheCreationTokens":0,"costUsdTicks":1820081200}}}}}}"#;

    #[test]
    fn parses_turn_per_model() {
        let mut ctx = file_ctx(Path::new("/h/.grok/sessions/%2FUsers%2Fme%2Fcode/g1/updates.jsonl"));
        assert_eq!(ctx.cwd.as_deref(), Some("/Users/me/code"));
        let mut out = Vec::new();
        parse_line(TURN.as_bytes(), &mut ctx, &mut out);
        assert_eq!(out.len(), 1);
        let r = &out[0];
        assert_eq!(r.model, "grok-4.6-build");
        assert_eq!(r.usage.input, 1254556 - 1077120);
        assert_eq!(r.usage.cache_read, 1077120);
        assert!((r.reported_usd.unwrap() - 0.18200812).abs() < 1e-12);
        assert_eq!(r.dedupe.as_deref(), Some("g1/p1/grok-4.6-build"));
    }
}
