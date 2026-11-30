//! Running agents → their sessions. Matched through what each tool itself
//! records about the process, never by folder alone (several agents often
//! share one folder):
//! - Claude Code: `~/.claude/sessions/<pid>.json` (pid, sessionId, status)
//! - Grok: `~/.grok/active_sessions.json` (pid, session_id)
//! - Codex, Kimi: the session log the process holds open (`lsof`)

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::Deserialize;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::index::{Index, SessionStats};
use crate::report::{AgentRow, AgentState, Cost, Tool, Usage};

/// A log written this recently means the agent is working.
const WORKING_SECS: i64 = 20;
/// A turn finished this recently means it is probably waiting for you.
const WAITING_SECS: i64 = 15 * 60;
/// Open-file lists change rarely; `lsof` is ~50 ms per call.
const LSOF_TTL: Duration = Duration::from_secs(15);

pub struct LiveScanner {
    sys: System,
    lsof: HashMap<u32, (Instant, Vec<PathBuf>)>,
}

impl Default for LiveScanner {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Deserialize)]
struct ClaudeSession {
    pid: u32,
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    cwd: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
struct GrokSession {
    pid: u32,
    session_id: Option<String>,
    cwd: Option<String>,
}

/// One running process matched to (maybe) a session.
struct Found {
    tool: Tool,
    pid: u32,
    session: Option<String>,
    cwd: Option<String>,
    busy: bool,
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn mtime_secs(p: &Path) -> Option<i64> {
    let m = std::fs::metadata(p).ok()?.modified().ok()?;
    Some(m.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs() as i64)
}

impl LiveScanner {
    pub fn new() -> Self {
        Self { sys: System::new(), lsof: HashMap::new() }
    }

    pub fn scan(&mut self, ix: &mut Index) -> Vec<AgentRow> {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_exe(UpdateKind::OnlyIfNotSet)
                .with_cmd(UpdateKind::OnlyIfNotSet)
                .with_cwd(UpdateKind::OnlyIfNotSet),
        );
        let alive: std::collections::HashSet<u32> =
            self.sys.processes().keys().map(|p| p.as_u32()).collect();
        self.lsof.retain(|pid, _| alive.contains(pid));

        let roots = ix.roots().clone();
        let mut found = Vec::new();
        found.extend(self.claude(&roots.claude));
        found.extend(self.grok(&roots.grok));
        found.extend(self.by_open_log(ix, Tool::Codex));
        found.extend(self.by_open_log(ix, Tool::Kimi));

        let now = now_secs();
        let mut rows: Vec<AgentRow> = found.into_iter().map(|f| row(ix, f, now)).collect();
        rows.sort_by(|a, b| {
            let rank = |s: AgentState| match s {
                AgentState::Working => 0,
                AgentState::Waiting => 1,
                AgentState::Idle => 2,
            };
            rank(a.state)
                .cmp(&rank(b.state))
                .then(b.last_activity.cmp(&a.last_activity))
                .then(a.pid.cmp(&b.pid))
        });
        rows
    }

    fn proc_mentions(&self, pid: u32, word: &str) -> bool {
        let Some(p) = self.sys.process(Pid::from_u32(pid)) else { return false };
        let word = word.to_ascii_lowercase();
        p.name().to_string_lossy().to_ascii_lowercase().contains(&word)
            || p.exe().is_some_and(|e| e.to_string_lossy().to_ascii_lowercase().contains(&word))
            || p.cmd().iter().take(2).any(|a| a.to_string_lossy().to_ascii_lowercase().contains(&word))
    }

    fn claude(&self, root: &Path) -> Vec<Found> {
        let Ok(entries) = std::fs::read_dir(root.join("sessions")) else { return Vec::new() };
        let mut out = Vec::new();
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().is_none_or(|x| x != "json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let Ok(s) = serde_json::from_str::<ClaudeSession>(&text) else { continue };
            // Stale files outlive their process; a reused pid must still be Claude.
            if !self.proc_mentions(s.pid, "claude") {
                continue;
            }
            out.push(Found {
                tool: Tool::Claude,
                pid: s.pid,
                session: s.session_id,
                cwd: s.cwd,
                busy: s.status.as_deref() == Some("busy"),
            });
        }
        out
    }

    fn grok(&self, root: &Path) -> Vec<Found> {
        let Ok(text) = std::fs::read_to_string(root.join("active_sessions.json")) else {
            return Vec::new();
        };
        let Ok(list) = serde_json::from_str::<Vec<GrokSession>>(&text) else { return Vec::new() };
        list.into_iter()
            .filter(|s| self.sys.process(Pid::from_u32(s.pid)).is_some())
            .map(|s| Found { tool: Tool::Grok, pid: s.pid, session: s.session_id, cwd: s.cwd, busy: false })
            .collect()
    }

    /// Codex (`codex` binary, incl. `codex app-server` hosting several
    /// sessions) and Kimi (`kimi`): one row per session log held open.
    fn by_open_log(&mut self, ix: &Index, tool: Tool) -> Vec<Found> {
        let (bin, is_log): (&str, fn(&Path) -> bool) = match tool {
            Tool::Codex => ("codex", |p| {
                p.file_name().is_some_and(|n| {
                    let n = n.to_string_lossy();
                    n.starts_with("rollout-") && n.ends_with(".jsonl")
                })
            }),
            Tool::Kimi => ("kimi", |p| p.file_name().is_some_and(|n| n == "wire.jsonl")),
            _ => return Vec::new(),
        };
        let pids: Vec<(u32, Option<String>)> = self
            .sys
            .processes()
            .values()
            .filter(|p| {
                let base = |s: &std::ffi::OsStr| {
                    Path::new(s).file_name().is_some_and(|n| n.to_string_lossy() == bin)
                };
                p.name().to_string_lossy() == bin
                    || p.exe().and_then(|e| e.file_name()).is_some_and(|n| n.to_string_lossy() == bin)
                    // Python entry point: `python …/bin/kimi`. (Not for
                    // Codex: its npm `node …/bin/codex` wrapper only
                    // spawns the real `codex` binary, matched above.)
                    || (tool == Tool::Kimi && p.cmd().iter().take(2).any(|a| base(a)))
            })
            .map(|p| (p.pid().as_u32(), p.cwd().map(|c| c.display().to_string())))
            .collect();
        let mut out = Vec::new();
        for (pid, cwd) in pids {
            let logs: Vec<PathBuf> =
                self.open_files(pid).into_iter().filter(|p| is_log(p)).collect();
            if logs.is_empty() {
                out.push(Found { tool, pid, session: None, cwd, busy: false });
                continue;
            }
            for log in logs {
                let session = ix.session_for_file(&log).map(|(_, s)| s);
                out.push(Found { tool, pid, session, cwd: cwd.clone(), busy: false });
            }
        }
        out
    }

    fn open_files(&mut self, pid: u32) -> Vec<PathBuf> {
        if let Some((at, files)) = self.lsof.get(&pid)
            && at.elapsed() < LSOF_TTL
        {
            return files.clone();
        }
        let files: Vec<PathBuf> = std::process::Command::new("lsof")
            .args(["-n", "-P", "-a", "-p", &pid.to_string(), "-Fn"])
            .stderr(std::process::Stdio::null())
            .output()
            .map(|o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .filter_map(|l| l.strip_prefix('n'))
                    .filter(|p| p.starts_with('/'))
                    .map(PathBuf::from)
                    .collect()
            })
            .unwrap_or_default();
        self.lsof.insert(pid, (Instant::now(), files.clone()));
        files
    }
}

fn row(ix: &mut Index, f: Found, now: i64) -> AgentRow {
    let stats: Option<SessionStats> =
        f.session.as_deref().and_then(|s| ix.session(f.tool, s)).cloned();
    let (project, project_path) = match (&stats, f.cwd.as_deref()) {
        (Some(s), _) if s.log.is_some() => ix.project_label(s.project),
        (_, Some(cwd)) => ix.project_for_cwd(cwd),
        _ => ("(unknown folder)".to_string(), String::new()),
    };
    let last_activity = stats.as_ref().and_then(|s| {
        let logged = (s.last_ts > 0).then_some(s.last_ts);
        let touched = s.log.as_deref().and_then(mtime_secs);
        logged.max(touched)
    });
    let quiet = last_activity.map_or(i64::MAX, |t| now - t);
    let state = if f.busy || quiet <= WORKING_SECS {
        AgentState::Working
    } else if quiet <= WAITING_SECS {
        AgentState::Waiting
    } else {
        AgentState::Idle
    };
    AgentRow {
        tool: f.tool,
        pid: f.pid,
        session_id: f.session,
        model: stats.as_ref().and_then(|s| s.model.clone()),
        effort: stats.as_ref().and_then(|s| s.effort.clone()),
        project,
        project_path,
        state,
        tokens_per_min: stats.as_ref().map_or(0, |s| s.tokens_per_min(now)),
        context_used: stats.as_ref().and_then(|s| s.context_used),
        context_window: stats.as_ref().and_then(|s| s.context_window),
        session: stats.as_ref().map_or(Usage::default(), |s| s.usage),
        session_cost: stats.as_ref().map_or(Cost::default(), |s| s.cost),
        last_activity,
    }
}
