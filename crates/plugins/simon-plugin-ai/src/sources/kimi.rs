//! Kimi (kimi-cli): `~/.kimi/sessions/<md5(work dir)>/<session>/wire.jsonl`,
//! subagents in `<session>/subagents/<id>/wire.jsonl`.
//!
//! One `StatusUpdate` per model call carries `token_usage` (`input_other`
//! excludes cache). Subagent usage is also echoed into the parent wire as a
//! wrapped `SubagentEvent`; we count only the subagent's own file.
//!
//! The logs name no model: it comes from `default_model` in
//! `~/.kimi/config.toml`, so a mid-session model switch is not seen. The
//! work dir comes from `~/.kimi/kimi.json`, matched by md5 of its path.
//! Format read from the kimi-cli sources (wire/file.py, wire/types.py);
//! not yet seen on a real machine.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{DirCache, FileCtx, Record, contains, walk};
use crate::report::{Tool, Usage};

pub fn discover(root: &Path, cache: &mut DirCache) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(cache, &root.join("sessions"),
        &|p: &Path| p.file_name().is_some_and(|n| n == "wire.jsonl"),
        &mut out,
    );
    out
}

pub fn file_ctx(path: &Path, root: &Path) -> FileCtx {
    let sessions = root.join("sessions");
    let rel = path.strip_prefix(&sessions).ok();
    let mut parts = rel.into_iter().flat_map(|r| r.components()).map(|c| {
        c.as_os_str().to_string_lossy().into_owned()
    });
    let dir_hash = parts.next();
    let session = parts.next();
    let subagent = path.components().any(|c| c.as_os_str() == "subagents");
    let cwd = dir_hash.and_then(|h| work_dir_for(root, &h));
    FileCtx { session, cwd, subagent, model: default_model(root), ..FileCtx::default() }
}

/// `<md5>` or `<kaos>_<md5>` → the work dir whose path hashes to it.
fn work_dir_for(root: &Path, dir_name: &str) -> Option<String> {
    let hash = dir_name.rsplit('_').next()?;
    let text = std::fs::read_to_string(root.join("kimi.json")).ok()?;
    let json: serde_json::Value = serde_json::from_str(&text).ok()?;
    json.get("work_dirs")?
        .as_array()?
        .iter()
        .filter_map(|w| w.get("path")?.as_str())
        .find(|p| md5_hex(p.as_bytes()) == hash)
        .map(str::to_string)
}

fn default_model(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("config.toml")).ok()?;
    let config: toml::Value = toml::from_str(&text).ok()?;
    let name = config.get("default_model")?.as_str()?;
    // `[models.<name>] model = "<provider id>"` when present.
    let id = config
        .get("models")
        .and_then(|m| m.get(name))
        .and_then(|m| m.get("model"))
        .and_then(|m| m.as_str())
        .unwrap_or(name);
    Some(id.to_string())
}

#[derive(Deserialize)]
struct Line {
    timestamp: Option<f64>,
    message: Option<Message>,
}

#[derive(Deserialize)]
struct Message {
    #[serde(rename = "type")]
    kind: Option<String>,
    payload: Option<Status>,
}

#[derive(Deserialize)]
struct Status {
    token_usage: Option<TokenUsage>,
    message_id: Option<String>,
    context_tokens: Option<u64>,
    max_context_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct TokenUsage {
    #[serde(default)]
    input_other: u64,
    #[serde(default)]
    output: u64,
    #[serde(default)]
    input_cache_read: u64,
    #[serde(default)]
    input_cache_creation: u64,
}

pub fn parse_line(line: &[u8], ctx: &mut FileCtx) -> Option<Record> {
    if !contains(line, b"\"StatusUpdate\"") || !contains(line, b"\"token_usage\"") {
        return None;
    }
    let l: Line = serde_json::from_slice(line).ok()?;
    let msg = l.message?;
    if msg.kind.as_deref() != Some("StatusUpdate") {
        return None; // SubagentEvent wrappers: counted from the subagent's file
    }
    let status = msg.payload?;
    let t = status.token_usage?;
    if let Some(w) = status.max_context_tokens {
        ctx.context_window = Some(w);
    }
    Some(Record {
        tool: Tool::Kimi,
        ts: l.timestamp.map_or(0, |t| t as i64),
        session: ctx.session.clone().unwrap_or_default(),
        cwd: ctx.cwd.clone(),
        model: ctx.model.clone().unwrap_or_default(),
        effort: None,
        plan: None,
        usage: Usage {
            input: t.input_other,
            output: t.output,
            cache_write: t.input_cache_creation,
            cache_read: t.input_cache_read,
            cache_write_1h: 0,
        },
        reported_usd: None,
        dedupe: status.message_id,
        context_used: status.context_tokens,
        context_window: ctx.context_window,
        main_thread: !ctx.subagent,
    })
}

/// MD5 (RFC 1321), only to match kimi-cli's folder names. Not for security.
pub(crate) fn md5_hex(input: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> =
        (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32).collect();
    let mut msg = input.to_vec();
    let bit_len = (input.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x6745_2301u32, 0xefcd_ab89u32, 0x98ba_dcfeu32, 0x1032_5476u32);
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    [a0, b0, c0, d0]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_vectors() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(
            md5_hex(b"The quick brown fox jumps over the lazy dog"),
            "9e107d9d372bb6826bd81d3542a419d6"
        );
    }

    #[test]
    fn parses_status_update_and_skips_wrapped() {
        let mut ctx = FileCtx { session: Some("k1".into()), model: Some("kimi-k3".into()), ..Default::default() };
        let line = br#"{"timestamp":1764500000.123,"message":{"type":"StatusUpdate","payload":{"context_tokens":31000,"max_context_tokens":262144,"token_usage":{"input_other":1200,"output":350,"input_cache_read":29800,"input_cache_creation":0},"message_id":"chatcmpl-1"}}}"#;
        let r = parse_line(line, &mut ctx).unwrap();
        assert_eq!(r.usage, Usage { input: 1200, output: 350, cache_read: 29800, ..Default::default() });
        assert_eq!(r.context_window, Some(262_144));
        assert_eq!(r.ts, 1_764_500_000);
        let wrapped = br#"{"timestamp":1.0,"message":{"type":"SubagentEvent","payload":{"event":{"type":"StatusUpdate","payload":{"token_usage":{"output":1}}}}}}"#;
        assert!(parse_line(wrapped, &mut ctx).is_none());
        let empty = br#"{"timestamp":1.0,"message":{"type":"StatusUpdate","payload":{"token_usage":null,"plan_mode":true}}}"#;
        assert!(parse_line(empty, &mut ctx).is_none());
    }
}
