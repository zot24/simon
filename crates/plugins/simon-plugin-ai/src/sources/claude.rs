//! Claude Code: `~/.claude/projects/<folder>/<session>.jsonl`, plus subagent
//! logs in `<session>/subagents/*.jsonl` (same `sessionId` as the parent).
//!
//! One response is logged on several lines while it streams; every line
//! carries the same `message.id` and the output count grows. The index
//! counts each id once, at its largest.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{DirCache, FileCtx, Record, contains, is_jsonl, rfc3339, walk};
use crate::report::{Tool, Usage};

pub fn discover(root: &Path, cache: &mut DirCache) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(cache, &root.join("projects"), &is_jsonl, &mut out);
    out
}

pub fn file_ctx(path: &Path) -> FileCtx {
    let subagent = path.components().any(|c| c.as_os_str() == "subagents");
    FileCtx { subagent, ..FileCtx::default() }
}

#[derive(Deserialize)]
struct Line {
    #[serde(rename = "type")]
    kind: Option<String>,
    message: Option<Message>,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    timestamp: Option<String>,
    #[serde(rename = "isSidechain", default)]
    is_sidechain: bool,
    effort: Option<String>,
}

#[derive(Deserialize)]
struct Message {
    id: Option<String>,
    model: Option<String>,
    usage: Option<RawUsage>,
}

#[derive(Deserialize, Default)]
struct RawUsage {
    #[serde(default)]
    input_tokens: u64,
    #[serde(default)]
    output_tokens: u64,
    #[serde(default)]
    cache_creation_input_tokens: u64,
    #[serde(default)]
    cache_read_input_tokens: u64,
    cache_creation: Option<CacheCreation>,
}

#[derive(Deserialize, Default)]
struct CacheCreation {
    #[serde(default)]
    ephemeral_1h_input_tokens: u64,
}

pub fn parse_line(line: &[u8], ctx: &mut FileCtx) -> Option<Record> {
    if !contains(line, b"\"assistant\"") || !contains(line, b"\"usage\"") {
        return None;
    }
    let l: Line = serde_json::from_slice(line).ok()?;
    if l.kind.as_deref() != Some("assistant") {
        return None;
    }
    let msg = l.message?;
    let raw = msg.usage?;
    let model = msg.model.unwrap_or_default();
    if model.starts_with('<') {
        return None; // "<synthetic>": local placeholder, never billed
    }
    if let Some(cwd) = &l.cwd {
        ctx.cwd = Some(cwd.clone());
    }
    let usage = Usage {
        input: raw.input_tokens,
        output: raw.output_tokens,
        cache_write: raw.cache_creation_input_tokens,
        cache_read: raw.cache_read_input_tokens,
        cache_write_1h: raw.cache_creation.map_or(0, |c| c.ephemeral_1h_input_tokens),
    };
    let main_thread = !l.is_sidechain && !ctx.subagent;
    Some(Record {
        tool: Tool::Claude,
        ts: l.timestamp.as_deref().and_then(rfc3339).unwrap_or(0),
        session: l.session_id.or_else(|| ctx.session.clone()).unwrap_or_default(),
        cwd: l.cwd.or_else(|| ctx.cwd.clone()),
        context_used: Some(usage.input + usage.cache_write + usage.cache_read),
        context_window: crate::pricing::context_window(&model),
        model,
        effort: l.effort,
        plan: None,
        usage,
        reported_usd: None,
        dedupe: msg.id,
        main_thread,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = r#"{"type":"assistant","sessionId":"s1","cwd":"/tmp/x","timestamp":"2026-11-24T01:11:40.157Z","isSidechain":false,"effort":"high","message":{"id":"msg_1","model":"claude-opus-5-5","content":[{"type":"text","text":"hi"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":377,"cache_read_input_tokens":66693,"output_tokens":22,"cache_creation":{"ephemeral_1h_input_tokens":377,"ephemeral_5m_input_tokens":0}}}}"#;

    #[test]
    fn parses_assistant_usage() {
        let mut ctx = FileCtx::default();
        let r = parse_line(LINE.as_bytes(), &mut ctx).unwrap();
        assert_eq!(r.session, "s1");
        assert_eq!(r.model, "claude-opus-5-5");
        assert_eq!(r.effort.as_deref(), Some("high"));
        assert_eq!(r.dedupe.as_deref(), Some("msg_1"));
        assert_eq!(
            r.usage,
            Usage { input: 2, output: 22, cache_write: 377, cache_read: 66693, cache_write_1h: 377 }
        );
        assert_eq!(r.ts, 1_795_482_700);
        assert_eq!(r.context_used, Some(2 + 377 + 66693));
    }

    #[test]
    fn skips_other_lines() {
        let mut ctx = FileCtx::default();
        assert!(parse_line(br#"{"type":"user","message":{"content":"usage"}}"#, &mut ctx).is_none());
        let synthetic = LINE.replace("claude-opus-5-5", "<synthetic>");
        assert!(parse_line(synthetic.as_bytes(), &mut ctx).is_none());
    }
}
