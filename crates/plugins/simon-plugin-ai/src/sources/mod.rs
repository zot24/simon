//! Per-tool log readers. Each turns one log line into at most one usage
//! [`Record`]. Only the usage fields named in docs/08 are read; message text
//! is skipped by the JSON parser and never kept.

pub mod claude;
pub mod codex;
pub mod grok;
pub mod kimi;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::report::{Tool, Usage};

/// One billed model response (or one turn, for tools that only log turns).
#[derive(Debug, Clone, PartialEq)]
pub struct Record {
    pub tool: Tool,
    /// Unix seconds.
    pub ts: i64,
    pub session: String,
    pub cwd: Option<String>,
    pub model: String,
    pub effort: Option<String>,
    /// Subscription plan, when the log says (Codex: "plus", "prolite", …).
    pub plan: Option<String>,
    pub usage: Usage,
    /// Cost the tool itself reported (Grok), used instead of the table.
    pub reported_usd: Option<f64>,
    /// Unique id of the response. A repeated id counts only what grew.
    pub dedupe: Option<String>,
    /// Prompt size of this request and the window, for the live view.
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    /// False for subagent/sidechain traffic: it counts toward the session's
    /// tokens but not its model, effort or context.
    pub main_thread: bool,
}

/// State carried across the lines of one file.
#[derive(Debug, Clone, Default)]
pub struct FileCtx {
    pub session: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub plan: Option<String>,
    pub context_window: Option<u64>,
    /// Codex: file has per-response records, so cumulative counters are ignored.
    pub has_records: bool,
    /// Codex (older logs): the last cumulative total seen.
    pub last_cumulative: Option<Usage>,
    /// The file is a subagent's log (Claude `subagents/`, Kimi `subagents/`).
    pub subagent: bool,
}

/// Where each tool keeps its logs, rooted at the user's home.
#[derive(Debug, Clone)]
pub struct Roots {
    pub home: PathBuf,
    pub claude: PathBuf,
    pub codex: PathBuf,
    pub grok: PathBuf,
    pub kimi: PathBuf,
}

impl Roots {
    pub fn from_home(home: &Path) -> Self {
        let env_dir = |var: &str, default: PathBuf| {
            std::env::var_os(var).map(PathBuf::from).unwrap_or(default)
        };
        Self {
            home: home.to_path_buf(),
            claude: env_dir("CLAUDE_CONFIG_DIR", home.join(".claude")),
            codex: env_dir("CODEX_HOME", home.join(".codex")),
            grok: home.join(".grok"),
            kimi: env_dir("KIMI_SHARE_DIR", home.join(".kimi")),
        }
    }

    /// Every log file, tagged with its tool. Directory listings are cached
    /// and re-read only when a directory's mtime changes.
    pub fn discover(&self, cache: &mut DirCache) -> Vec<(Tool, PathBuf)> {
        let mut out = Vec::new();
        for f in claude::discover(&self.claude, cache) {
            out.push((Tool::Claude, f));
        }
        for f in codex::discover(&self.codex, cache) {
            out.push((Tool::Codex, f));
        }
        for f in grok::discover(&self.grok, cache) {
            out.push((Tool::Grok, f));
        }
        for f in kimi::discover(&self.kimi, cache) {
            out.push((Tool::Kimi, f));
        }
        out
    }
}

/// Initial per-file context derived from the path alone.
pub fn file_ctx(tool: Tool, path: &Path, roots: &Roots) -> FileCtx {
    match tool {
        Tool::Claude => claude::file_ctx(path),
        Tool::Codex => FileCtx::default(),
        Tool::Grok => grok::file_ctx(path),
        Tool::Kimi => kimi::file_ctx(path, &roots.kimi),
    }
}

/// Parses one line, pushing any records it yields (a Grok turn yields one
/// per model it used).
pub fn parse_line(tool: Tool, line: &[u8], ctx: &mut FileCtx, out: &mut Vec<Record>) {
    match tool {
        Tool::Claude => out.extend(claude::parse_line(line, ctx)),
        Tool::Codex => out.extend(codex::parse_line(line, ctx)),
        Tool::Grok => grok::parse_line(line, ctx, out),
        Tool::Kimi => out.extend(kimi::parse_line(line, ctx)),
    }
}

struct Listing {
    mtime: SystemTime,
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
}

/// Cached directory listings. Adding or removing an entry bumps a
/// directory's mtime, so an unchanged mtime means an unchanged listing:
/// one `stat` per directory instead of a `readdir`.
#[derive(Default)]
pub struct DirCache {
    listings: HashMap<PathBuf, Listing>,
}

/// Recursive walk collecting files that pass `accept`; unreadable dirs are
/// skipped.
pub(crate) fn walk(
    cache: &mut DirCache,
    dir: &Path,
    accept: &dyn Fn(&Path) -> bool,
    out: &mut Vec<PathBuf>,
) {
    let Ok(mtime) = std::fs::metadata(dir).and_then(|m| m.modified()) else {
        cache.listings.remove(dir);
        return;
    };
    let fresh = cache.listings.get(dir).is_some_and(|l| l.mtime == mtime);
    if !fresh {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        let mut listing = Listing { mtime, files: Vec::new(), dirs: Vec::new() };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_dir() {
                listing.dirs.push(entry.path());
            } else if ft.is_file() {
                listing.files.push(entry.path());
            }
        }
        cache.listings.insert(dir.to_path_buf(), listing);
    }
    let listing = &cache.listings[dir];
    out.extend(listing.files.iter().filter(|p| accept(p)).cloned());
    let dirs = listing.dirs.clone();
    for d in dirs {
        walk(cache, &d, accept, out);
    }
}

pub(crate) fn is_jsonl(p: &Path) -> bool {
    p.extension().is_some_and(|e| e == "jsonl")
}

/// RFC 3339 → unix seconds.
pub(crate) fn rfc3339(ts: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(ts).ok().map(|t| t.timestamp())
}

/// Cheap byte-level prefilter before parsing JSON.
pub(crate) fn contains(line: &[u8], needle: &[u8]) -> bool {
    memchr::memmem::find(line, needle).is_some()
}
