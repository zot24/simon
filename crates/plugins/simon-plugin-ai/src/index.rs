//! The incremental usage index. Each refresh reads only the bytes appended
//! to each log since the last one, de-duplicates responses, and folds them
//! into hourly buckets (tool × project × model × subscription) plus
//! per-session stats for the live view.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::config::AiConfig;
use crate::pricing;
use crate::project::Resolver;
use crate::report::{
    AiReport, Cost, GroupBy, IndexStats, Period, PeriodTotals, Subscription, Tool, TotalsRow, Usage,
};
use crate::sources::{self, DirCache, FileCtx, Record, Roots};

/// Seconds of history kept per session for the tokens-per-minute gauge.
const RECENT_WINDOW: i64 = 300;
/// Rows kept per totals table; the rest fold into one "N more" row.
const MAX_ROWS: usize = 40;

struct FileState {
    tool: Tool,
    offset: u64,
    ctx: FileCtx,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct BucketKey {
    hour: i64,
    tool: Tool,
    project: u32,
    model: u32,
    sub: u32,
}

/// What the live view needs about one session.
#[derive(Debug, Clone, Default)]
pub struct SessionStats {
    pub project: u32,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub usage: Usage,
    pub cost: Cost,
    pub last_ts: i64,
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    /// Main-thread log file (for matching processes by open file).
    pub log: Option<PathBuf>,
    recent: VecDeque<(i64, u64)>,
    main_ts: i64,
}

impl SessionStats {
    /// All tokens per minute over the last [`RECENT_WINDOW`] seconds.
    pub fn tokens_per_min(&self, now: i64) -> u64 {
        let since = now - RECENT_WINDOW;
        let sum: u64 = self.recent.iter().filter(|(t, _)| *t >= since).map(|(_, n)| n).sum();
        sum * 60 / RECENT_WINDOW as u64
    }
}

#[derive(Default)]
struct Interner {
    ids: HashMap<String, u32>,
    keys: Vec<String>,
}

impl Interner {
    fn id(&mut self, key: &str) -> u32 {
        if let Some(id) = self.ids.get(key) {
            return *id;
        }
        let id = self.keys.len() as u32;
        self.ids.insert(key.to_string(), id);
        self.keys.push(key.to_string());
        id
    }

    fn key(&self, id: u32) -> &str {
        &self.keys[id as usize]
    }
}

pub struct Index {
    roots: Roots,
    dirs: DirCache,
    skip: Vec<PathBuf>,
    files: HashMap<PathBuf, FileState>,
    resolver: Resolver,
    /// Dedupe key → the usage and cost already counted for it.
    seen: HashMap<u64, (Usage, Cost)>,
    /// Project key (display path) → label.
    projects: Interner,
    project_names: Vec<String>,
    models: Interner,
    subs: Interner,
    sub_tool: Vec<Tool>,
    sub_first_ts: Vec<i64>,
    buckets: HashMap<BucketKey, (Usage, Cost)>,
    sessions: HashMap<(Tool, String), SessionStats>,
    stats: IndexStats,
}

fn dedupe_hash(tool: Tool, key: &str) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    tool.hash(&mut h);
    key.hash(&mut h);
    h.finish()
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

impl Index {
    pub fn new(roots: Roots, config: &AiConfig) -> Self {
        let skip = config.skip_paths(&roots.home);
        Self {
            resolver: Resolver::new(Some(roots.home.clone())),
            roots,
            dirs: DirCache::default(),
            skip,
            files: HashMap::new(),
            seen: HashMap::new(),
            projects: Interner::default(),
            project_names: Vec::new(),
            models: Interner::default(),
            subs: Interner::default(),
            sub_tool: Vec::new(),
            sub_first_ts: Vec::new(),
            buckets: HashMap::new(),
            sessions: HashMap::new(),
            stats: IndexStats::default(),
        }
    }

    pub fn roots(&self) -> &Roots {
        &self.roots
    }

    pub fn stats(&self) -> &IndexStats {
        &self.stats
    }

    /// Reads whatever was appended since the last refresh.
    pub fn refresh(&mut self) {
        let started = Instant::now();
        let first = self.files.is_empty();
        let now = now_secs();
        let mut records = Vec::new();
        for (tool, path) in self.roots.discover(&mut self.dirs) {
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            let len = meta.len();
            let state = self.files.entry(path.clone()).or_insert_with(|| FileState {
                tool,
                offset: 0,
                ctx: sources::file_ctx(tool, &path, &self.roots),
            });
            if len < state.offset {
                // Replaced or truncated: start over. Dedupe keys keep
                // re-read responses from counting twice.
                state.offset = 0;
                state.ctx = sources::file_ctx(tool, &path, &self.roots);
            }
            if len > state.offset {
                read_new(&path, state, &mut records);
            }
            for r in records.drain(..) {
                ingest(self, r, &path, now);
            }
        }
        self.stats.files = self.files.len();
        self.stats.bytes = self.files.values().map(|f| f.offset).sum();
        let ms = started.elapsed().as_millis() as u64;
        if first {
            self.stats.first_scan_ms = ms;
        }
        self.stats.last_refresh_ms = ms;
    }

    pub fn session(&self, tool: Tool, id: &str) -> Option<&SessionStats> {
        self.sessions.get(&(tool, id.to_string()))
    }

    /// The session a log file belongs to (Codex/Kimi: matched by open file).
    pub fn session_for_file(&self, path: &Path) -> Option<(Tool, String)> {
        let f = self.files.get(path)?;
        Some((f.tool, f.ctx.session.clone()?))
    }

    pub fn project_label(&self, id: u32) -> (String, String) {
        (self.project_names[id as usize].clone(), self.projects.key(id).to_string())
    }

    pub fn project_for_cwd(&mut self, cwd: &str) -> (String, String) {
        let p = self.resolver.resolve(cwd);
        (p.name, self.resolver.display_path(&p.root))
    }

    fn project_id(&mut self, cwd: Option<&str>) -> u32 {
        let (name, key) = match cwd {
            Some(c) if !c.is_empty() => self.project_for_cwd(c),
            _ => ("(unknown folder)".to_string(), "(unknown folder)".to_string()),
        };
        let id = self.projects.id(&key);
        if id as usize == self.project_names.len() {
            self.project_names.push(name);
        }
        id
    }

    fn sub_id(&mut self, tool: Tool, plan: Option<&str>) -> u32 {
        let key = match plan {
            Some(p) => format!("{}:{p}", tool.key()),
            None => tool.key().to_string(),
        };
        let id = self.subs.id(&key);
        if id as usize == self.sub_tool.len() {
            self.sub_tool.push(tool);
            self.sub_first_ts.push(i64::MAX);
        }
        id
    }

    fn skipped(&self, cwd: Option<&str>) -> bool {
        cwd.is_some_and(|c| self.skip.iter().any(|s| Path::new(c).starts_with(s)))
    }

    /// Totals for every period and grouping, plus subscriptions.
    pub fn report(&self, config: &AiConfig, agents: Vec<crate::report::AgentRow>) -> AiReport {
        let now = now_secs();
        let mut totals = BTreeMap::new();
        for period in Period::ALL {
            totals.insert(period.key().to_string(), self.period_totals(period, now, config));
        }
        let subscriptions = (0..self.subs.keys.len() as u32)
            .filter_map(|id| {
                let key = self.subs.key(id);
                let tool = self.sub_tool[id as usize];
                let cfg = config.subscription(key, tool)?;
                Some(Subscription {
                    key: key.to_string(),
                    tool,
                    name: cfg.name.clone().unwrap_or_else(|| sub_label(key, tool)),
                    monthly_usd: cfg.monthly_usd,
                })
            })
            .collect();
        AiReport {
            generated_at: now,
            prices: pricing::info(),
            index: self.stats.clone(),
            agents,
            totals,
            subscriptions,
        }
    }

    fn period_totals(&self, period: Period, now: i64, config: &AiConfig) -> PeriodTotals {
        let since = period_start(period, now);
        let since_hour = since.div_euclid(3600);
        let mut total = Usage::default();
        let mut cost = Cost::default();
        // (group, row key) → usage/cost; (group, row key, sub) → weight.
        let mut rows: HashMap<(GroupBy, String), (Usage, Cost)> = HashMap::new();
        let mut row_sub: HashMap<(GroupBy, String, u32), (u64, f64)> = HashMap::new();
        let mut sub_weight: HashMap<u32, (u64, f64)> = HashMap::new();
        for (k, (u, c)) in &self.buckets {
            if k.hour < since_hour {
                continue;
            }
            total.add(u);
            cost.add(c);
            let w = sub_weight.entry(k.sub).or_default();
            w.0 += u.total();
            w.1 += c.usd;
            for group in GroupBy::ALL {
                let key = match group {
                    GroupBy::Project => self.projects.key(k.project).to_string(),
                    GroupBy::Model => self.models.key(k.model).to_string(),
                    GroupBy::Subscription => self.subs.key(k.sub).to_string(),
                    GroupBy::Tool => k.tool.key().to_string(),
                };
                let e = rows.entry((group, key.clone())).or_default();
                e.0.add(u);
                e.1.add(c);
                let s = row_sub.entry((group, key, k.sub)).or_default();
                s.0 += u.total();
                s.1 += c.usd;
            }
        }

        // What each configured subscription costs over this period.
        let mut sub_cost: HashMap<u32, f64> = HashMap::new();
        for id in 0..self.subs.keys.len() as u32 {
            let key = self.subs.key(id);
            let tool = self.sub_tool[id as usize];
            let Some(cfg) = config.subscription(key, tool) else { continue };
            let days = match period {
                Period::Today => 1.0,
                Period::Week => 7.0,
                Period::Month => 30.0,
                Period::All => {
                    let first = self.sub_first_ts[id as usize];
                    if first == i64::MAX { 0.0 } else { ((now - first) as f64 / 86_400.0).ceil().max(1.0) }
                }
            };
            sub_cost.insert(id, cfg.monthly_usd * days / 30.4375);
        }
        let any_sub = !sub_cost.is_empty();

        // A row's share of a subscription: its share of that subscription's
        // API-priced cost (tokens when nothing was priced).
        let share = |group: GroupBy, key: &str| -> Option<f64> {
            let mut usd = 0.0;
            let mut hit = false;
            for (sub, cost) in &sub_cost {
                let Some((tokens, priced)) = row_sub.get(&(group, key.to_string(), *sub)) else {
                    continue;
                };
                let (all_tokens, all_priced) = sub_weight.get(sub).copied().unwrap_or_default();
                let frac = if all_priced > 0.0 {
                    priced / all_priced
                } else if all_tokens > 0 {
                    *tokens as f64 / all_tokens as f64
                } else {
                    0.0
                };
                usd += cost * frac;
                hit = true;
            }
            hit.then_some(usd)
        };

        let mut by = BTreeMap::new();
        for group in GroupBy::ALL {
            let mut list: Vec<TotalsRow> = rows
                .iter()
                .filter(|((g, _), _)| *g == group)
                .map(|((_, key), (u, c))| TotalsRow {
                    key: key.clone(),
                    label: self.row_label(group, key),
                    usage: *u,
                    cost: *c,
                    subscription_usd: if any_sub { share(group, key) } else { None },
                })
                .collect();
            if group == GroupBy::Subscription {
                // Paid-for but unused subscriptions still show up.
                for (id, usd) in &sub_cost {
                    let key = self.subs.key(*id);
                    match list.iter_mut().find(|r| r.key == key) {
                        Some(row) => row.subscription_usd = Some(*usd),
                        None => list.push(TotalsRow {
                            key: key.to_string(),
                            label: self.row_label(group, key),
                            usage: Usage::default(),
                            cost: Cost::default(),
                            subscription_usd: Some(*usd),
                        }),
                    }
                }
            }
            disambiguate(&mut list, group);
            list.sort_by(|a, b| {
                b.cost
                    .usd
                    .total_cmp(&a.cost.usd)
                    .then(b.usage.total().cmp(&a.usage.total()))
                    .then(a.key.cmp(&b.key))
            });
            fold_tail(&mut list);
            by.insert(group.key().to_string(), list);
        }

        PeriodTotals {
            since,
            total,
            cost,
            subscription_usd: any_sub.then(|| sub_cost.values().sum()),
            by,
        }
    }

    fn row_label(&self, group: GroupBy, key: &str) -> String {
        match group {
            GroupBy::Project => self
                .projects
                .ids
                .get(key)
                .map(|id| self.project_names[*id as usize].clone())
                .unwrap_or_else(|| key.to_string()),
            GroupBy::Model if key.is_empty() => "unknown model".to_string(),
            GroupBy::Model => key.to_string(),
            GroupBy::Subscription => {
                let tool = self
                    .subs
                    .ids
                    .get(key)
                    .map(|id| self.sub_tool[*id as usize])
                    .unwrap_or(Tool::Claude);
                sub_label(key, tool)
            }
            GroupBy::Tool => Tool::ALL
                .into_iter()
                .find(|t| t.key() == key)
                .map_or_else(|| key.to_string(), |t| t.label().to_string()),
        }
    }
}

/// "codex:plus" → "Codex (plus plan)"; "claude" → "Claude Code".
fn sub_label(key: &str, tool: Tool) -> String {
    match key.split_once(':') {
        Some((_, plan)) => format!("{} ({plan} plan)", tool.label()),
        None => tool.label().to_string(),
    }
}

/// Two projects with the same folder name: show their paths instead.
fn disambiguate(list: &mut [TotalsRow], group: GroupBy) {
    if group != GroupBy::Project {
        return;
    }
    let mut counts: HashMap<String, usize> = HashMap::new();
    for r in list.iter() {
        *counts.entry(r.label.clone()).or_default() += 1;
    }
    for r in list.iter_mut() {
        if counts.get(&r.label).copied().unwrap_or(0) > 1 {
            r.label = r.key.clone();
        }
    }
}

fn fold_tail(list: &mut Vec<TotalsRow>) {
    if list.len() <= MAX_ROWS {
        return;
    }
    let tail = list.split_off(MAX_ROWS - 1);
    let mut other = TotalsRow {
        key: "(other)".to_string(),
        label: format!("{} more", tail.len()),
        usage: Usage::default(),
        cost: Cost::default(),
        subscription_usd: None,
    };
    for r in &tail {
        other.usage.add(&r.usage);
        other.cost.add(&r.cost);
        if let Some(s) = r.subscription_usd {
            *other.subscription_usd.get_or_insert(0.0) += s;
        }
    }
    list.push(other);
}

/// Unix seconds a period starts at: local midnight for today.
pub fn period_start(period: Period, now: i64) -> i64 {
    match period {
        Period::Today => {
            use chrono::TimeZone;
            let local = chrono::Local.timestamp_opt(now, 0).single();
            local
                .and_then(|t| t.date_naive().and_hms_opt(0, 0, 0))
                .and_then(|m| m.and_local_timezone(chrono::Local).earliest())
                .map_or(now - 86_400, |t| t.timestamp())
        }
        Period::Week => now - 7 * 86_400,
        Period::Month => now - 30 * 86_400,
        Period::All => 0,
    }
}

/// Read size per syscall. Logs are streamed, never loaded whole: a 200 MB
/// session log must not become 200 MB of resident memory.
const CHUNK: usize = 1 << 20;

/// Reads complete lines appended since `state.offset` and parses them.
fn read_new(path: &Path, state: &mut FileState, out: &mut Vec<Record>) {
    let Ok(mut file) = std::fs::File::open(path) else { return };
    if file.seek(SeekFrom::Start(state.offset)).is_err() {
        return;
    }
    let mut buf: Vec<u8> = Vec::with_capacity(CHUNK);
    let mut chunk = vec![0u8; CHUNK];
    loop {
        let n = match file.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        // Only up to the last newline: a line still being written waits.
        let Some(end) = memchr::memrchr(b'\n', &buf) else { continue };
        for line in buf[..end].split(|b| *b == b'\n') {
            if !line.is_empty() {
                sources::parse_line(state.tool, line, &mut state.ctx, out);
            }
        }
        state.offset += end as u64 + 1;
        buf.drain(..=end);
        if buf.capacity() > 4 * CHUNK && buf.len() < CHUNK {
            buf.shrink_to(CHUNK); // let one huge line's buffer go
        }
    }
    // Codex logs the plan just after the first response: give that first
    // response the plan too, rather than a plan-less subscription row.
    if let Some(plan) = &state.ctx.plan {
        for r in out.iter_mut().filter(|r| r.plan.is_none()) {
            r.plan = Some(plan.clone());
        }
    }
}

fn record_cost(r: &Record) -> Cost {
    match r.reported_usd {
        Some(usd) => Cost { usd, unpriced_tokens: 0 },
        None => pricing::cost(&r.model, &r.usage),
    }
}

fn ingest(ix: &mut Index, r: Record, path: &Path, now: i64) {
    if ix.skipped(r.cwd.as_deref()) {
        return;
    }
    // De-duplicate: count only what grew since this id was last seen.
    let full_cost = record_cost(&r);
    let (usage, cost) = match &r.dedupe {
        Some(key) => {
            let h = dedupe_hash(r.tool, key);
            match ix.seen.get(&h) {
                Some((prev_u, prev_c)) => {
                    let du = r.usage.minus(prev_u);
                    let dc = Cost {
                        usd: (full_cost.usd - prev_c.usd).max(0.0),
                        unpriced_tokens: full_cost.unpriced_tokens.saturating_sub(prev_c.unpriced_tokens),
                    };
                    // Keep the largest seen, field-wise.
                    let mut best = *prev_u;
                    best.add(&du);
                    let mut best_c = *prev_c;
                    best_c.add(&dc);
                    ix.seen.insert(h, (best, best_c));
                    (du, dc)
                }
                None => {
                    ix.seen.insert(h, (r.usage, full_cost));
                    (r.usage, full_cost)
                }
            }
        }
        None => (r.usage, full_cost),
    };

    let project = ix.project_id(r.cwd.as_deref());
    if !usage.is_empty() {
        ix.stats.records += 1;
        let model = ix.models.id(&r.model);
        let sub = ix.sub_id(r.tool, r.plan.as_deref());
        let first = &mut ix.sub_first_ts[sub as usize];
        *first = (*first).min(r.ts);
        let key = BucketKey { hour: r.ts.div_euclid(3600), tool: r.tool, project, model, sub };
        let b = ix.buckets.entry(key).or_default();
        b.0.add(&usage);
        b.1.add(&cost);
    }

    if r.session.is_empty() {
        return;
    }
    let s = ix.sessions.entry((r.tool, r.session.clone())).or_default();
    s.usage.add(&usage);
    s.cost.add(&cost);
    s.last_ts = s.last_ts.max(r.ts);
    if r.ts >= now - RECENT_WINDOW && !usage.is_empty() {
        s.recent.push_back((r.ts, usage.total()));
        while s.recent.front().is_some_and(|(t, _)| *t < now - RECENT_WINDOW) {
            s.recent.pop_front();
        }
    }
    if r.main_thread && r.ts >= s.main_ts {
        s.main_ts = r.ts;
        s.project = project;
        if !r.model.is_empty() {
            s.model = Some(r.model.clone());
        }
        if r.effort.is_some() {
            s.effort = r.effort.clone();
        }
        if r.context_used.is_some() {
            s.context_used = r.context_used;
        }
        if r.context_window.is_some() {
            s.context_window = r.context_window;
        }
        s.log = Some(path.to_path_buf());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AiConfig, SubscriptionConfig};

    fn temp_home(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("simon-ai-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn claude_line(id: &str, out: u64, ts: &str, sidechain: bool) -> String {
        format!(
            r#"{{"type":"assistant","sessionId":"S","cwd":"/nonexistent/proj","timestamp":"{ts}","isSidechain":{sidechain},"message":{{"id":"{id}","model":"claude-opus-5-5","usage":{{"input_tokens":10,"cache_creation_input_tokens":100,"cache_read_input_tokens":1000,"output_tokens":{out}}}}}}}"#
        )
    }

    #[test]
    fn dedupes_streamed_lines_and_subagent_copies_exactly() {
        let home = temp_home("dedupe");
        let dir = home.join(".claude/projects/-nonexistent-proj");
        std::fs::create_dir_all(dir.join("S/subagents")).unwrap();
        let ts = "2026-11-20T10:00:00Z";
        // msg_a streams 1 → 3 → 200 output tokens; msg_b once; msg_a is
        // also copied into a subagent log.
        let main = [
            claude_line("msg_a", 1, ts, false),
            claude_line("msg_a", 3, ts, false),
            claude_line("msg_a", 200, ts, false),
            claude_line("msg_b", 50, ts, false),
        ]
        .join("\n");
        std::fs::write(dir.join("S.jsonl"), main + "\n").unwrap();
        std::fs::write(
            dir.join("S/subagents/agent-1.jsonl"),
            claude_line("msg_a", 200, ts, true) + "\n" + &claude_line("msg_c", 7, ts, true) + "\n",
        )
        .unwrap();

        let mut ix = Index::new(Roots::from_home(&home), &AiConfig::default());
        ix.refresh();
        let rep = ix.report(&AiConfig::default(), Vec::new());
        let all = rep.period(Period::All).unwrap();
        // Independent sum: 3 unique messages.
        assert_eq!(all.total, Usage { input: 30, output: 257, cache_write: 300, cache_read: 3000, cache_write_1h: 0 });
        let s = ix.session(Tool::Claude, "S").unwrap();
        assert_eq!(s.usage.output, 257);

        // Appending a line counts only the new bytes; a half-written line waits.
        let mut f = std::fs::OpenOptions::new().append(true).open(dir.join("S.jsonl")).unwrap();
        use std::io::Write;
        write!(f, "{}\n{{\"type\":\"assist", claude_line("msg_d", 5, ts, false)).unwrap();
        drop(f);
        ix.refresh();
        let all = ix.report(&AiConfig::default(), Vec::new()).totals["all"].total;
        assert_eq!(all.output, 262);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn splits_subscription_cost_by_usage() {
        let home = temp_home("subs");
        let a = home.join(".codex/sessions/2026/11/20");
        std::fs::create_dir_all(&a).unwrap();
        let now = now_secs();
        let ts = chrono::DateTime::from_timestamp(now - 60, 0).unwrap().to_rfc3339();
        let file = |proj: &str, input: u64| {
            format!(
                "{{\"timestamp\":\"{ts}\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"{proj}\",\"cwd\":\"/nonexistent/{proj}\"}}}}\n\
                 {{\"timestamp\":\"{ts}\",\"type\":\"turn_context\",\"payload\":{{\"model\":\"gpt-5.2\"}}}}\n\
                 {{\"timestamp\":\"{ts}\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"info\":null,\"rate_limits\":{{\"plan_type\":\"plus\"}}}}}}\n\
                 {{\"timestamp\":\"{ts}\",\"type\":\"token_usage_record\",\"payload\":{{\"response_id\":\"r-{proj}\",\"usage\":{{\"input_tokens\":{input},\"output_tokens\":0}}}}}}\n"
            )
        };
        std::fs::write(a.join("rollout-1.jsonl"), file("one", 3_000_000)).unwrap();
        std::fs::write(a.join("rollout-2.jsonl"), file("two", 1_000_000)).unwrap();

        let mut config = AiConfig::default();
        config.subscriptions.insert(
            "codex".into(),
            SubscriptionConfig { name: Some("ChatGPT Plus".into()), monthly_usd: 30.4375 },
        );
        let mut ix = Index::new(Roots::from_home(&home), &config);
        ix.refresh();
        let rep = ix.report(&config, Vec::new());
        let week = rep.period(Period::Week).unwrap();
        assert!((week.subscription_usd.unwrap() - 7.0).abs() < 1e-9);
        let projects = &week.by["project"];
        let one = projects.iter().find(|r| r.label == "one").unwrap();
        let two = projects.iter().find(|r| r.label == "two").unwrap();
        assert!((one.subscription_usd.unwrap() - 5.25).abs() < 1e-9);
        assert!((two.subscription_usd.unwrap() - 1.75).abs() < 1e-9);
        // 3M fresh input at $1.75/M.
        assert!((one.cost.usd - 5.25).abs() < 1e-9);
        assert_eq!(rep.subscriptions[0].name, "ChatGPT Plus");
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn skip_list_drops_folders() {
        let home = temp_home("skip");
        let dir = home.join(".claude/projects/x");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("S.jsonl"), claude_line("m", 9, "2026-11-20T10:00:00Z", false) + "\n").unwrap();
        let config = AiConfig { skip: vec!["/nonexistent".into()], ..AiConfig::default() };
        let mut ix = Index::new(Roots::from_home(&home), &config);
        ix.refresh();
        assert!(ix.report(&config, Vec::new()).totals["all"].total.is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }
}
