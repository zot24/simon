//! The report: what `Snapshot.extra["ai.usage"]`, `simon ai json` and
//! `/api/ai` carry. Plain serde data so every frontend can deserialize it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Token counts, split the way providers bill them. `input` is fresh
/// (uncached) input only — cache reads and writes are counted separately,
/// whatever convention the source log uses.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    /// The part of `cache_write` written with a 1-hour lifetime (priced
    /// higher than the default 5 minutes). Claude only.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cache_write_1h: u64,
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

impl Usage {
    pub fn total(&self) -> u64 {
        self.input + self.output + self.cache_write + self.cache_read
    }

    pub fn add(&mut self, other: &Usage) {
        self.input += other.input;
        self.output += other.output;
        self.cache_write += other.cache_write;
        self.cache_read += other.cache_read;
        self.cache_write_1h += other.cache_write_1h;
    }

    /// Field-wise `self - earlier`, never below zero.
    pub fn minus(&self, earlier: &Usage) -> Usage {
        Usage {
            input: self.input.saturating_sub(earlier.input),
            output: self.output.saturating_sub(earlier.output),
            cache_write: self.cache_write.saturating_sub(earlier.cache_write),
            cache_read: self.cache_read.saturating_sub(earlier.cache_read),
            cache_write_1h: self.cache_write_1h.saturating_sub(earlier.cache_write_1h),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.total() == 0
    }
}

/// Approximate cost of some usage at API list prices.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Cost {
    /// USD for the tokens whose model is in the price table.
    pub usd: f64,
    /// Tokens whose model is not in the price table (not priced, not guessed).
    pub unpriced_tokens: u64,
}

impl Cost {
    pub fn add(&mut self, other: &Cost) {
        self.usd += other.usd;
        self.unpriced_tokens += other.unpriced_tokens;
    }

    /// `None` when nothing could be priced: show "—", never $0.
    pub fn known_usd(&self, total_tokens: u64) -> Option<f64> {
        if self.unpriced_tokens >= total_tokens && total_tokens > 0 { None } else { Some(self.usd) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    Claude,
    Codex,
    Grok,
    Kimi,
}

impl Tool {
    pub const ALL: [Tool; 4] = [Tool::Claude, Tool::Codex, Tool::Grok, Tool::Kimi];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Claude => "Claude Code",
            Tool::Codex => "Codex",
            Tool::Grok => "Grok",
            Tool::Kimi => "Kimi",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Tool::Claude => "claude",
            Tool::Codex => "codex",
            Tool::Grok => "grok",
            Tool::Kimi => "kimi",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentState {
    /// Wrote to its log in the last few seconds (or says it is busy).
    Working,
    /// Finished a turn recently; probably waiting for you.
    Waiting,
    /// Nothing for a while.
    Idle,
}

impl AgentState {
    pub fn label(self) -> &'static str {
        match self {
            AgentState::Working => "working",
            AgentState::Waiting => "waiting",
            AgentState::Idle => "idle",
        }
    }
}

/// One running agent process.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentRow {
    pub tool: Tool,
    pub pid: u32,
    pub session_id: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    /// Project name (folder name of the git repo; worktrees fold in).
    pub project: String,
    /// Full path of the project root, `~`-abbreviated.
    pub project_path: String,
    pub state: AgentState,
    /// All tokens (input, output, cache) per minute over the last 5 minutes.
    pub tokens_per_min: u64,
    pub context_used: Option<u64>,
    pub context_window: Option<u64>,
    /// This session's usage so far (subagents included).
    pub session: Usage,
    pub session_cost: Cost,
    /// Unix seconds of the last log entry, when known.
    pub last_activity: Option<i64>,
}

/// One row of a totals table.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TotalsRow {
    /// Stable grouping key (project path, model id, "codex:plus", …).
    pub key: String,
    /// What a person reads.
    pub label: String,
    pub usage: Usage,
    /// ≈ cost at API list prices.
    pub cost: Cost,
    /// Subscription cost for the period attributed to this row by its
    /// share of usage. `None` when no subscription price is configured.
    pub subscription_usd: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Period {
    Today,
    #[serde(rename = "7d")]
    Week,
    #[serde(rename = "30d")]
    Month,
    All,
}

impl Period {
    pub const ALL: [Period; 4] = [Period::Today, Period::Week, Period::Month, Period::All];

    pub fn key(self) -> &'static str {
        match self {
            Period::Today => "today",
            Period::Week => "7d",
            Period::Month => "30d",
            Period::All => "all",
        }
    }

    pub fn parse(s: &str) -> Option<Period> {
        Period::ALL.into_iter().find(|p| p.key().eq_ignore_ascii_case(s))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GroupBy {
    Project,
    Model,
    Subscription,
    Tool,
}

impl GroupBy {
    pub const ALL: [GroupBy; 4] =
        [GroupBy::Project, GroupBy::Model, GroupBy::Subscription, GroupBy::Tool];

    pub fn key(self) -> &'static str {
        match self {
            GroupBy::Project => "project",
            GroupBy::Model => "model",
            GroupBy::Subscription => "subscription",
            GroupBy::Tool => "tool",
        }
    }

    pub fn parse(s: &str) -> Option<GroupBy> {
        GroupBy::ALL.into_iter().find(|g| g.key().eq_ignore_ascii_case(s))
    }
}

/// One period, grouped every supported way.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PeriodTotals {
    /// Unix seconds the period starts at (0 for "all").
    pub since: i64,
    pub total: Usage,
    pub cost: Cost,
    pub subscription_usd: Option<f64>,
    /// Keyed by [`GroupBy::key`]; rows sorted by cost, then tokens.
    pub by: BTreeMap<String, Vec<TotalsRow>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceInfo {
    /// Date the price table was taken from its sources.
    pub as_of: String,
    pub version: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subscription {
    pub key: String,
    pub tool: Tool,
    pub name: String,
    pub monthly_usd: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct IndexStats {
    pub files: usize,
    pub bytes: u64,
    /// Usage records counted after de-duplication.
    pub records: u64,
    pub first_scan_ms: u64,
    pub last_refresh_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiReport {
    /// Unix seconds.
    pub generated_at: i64,
    pub prices: PriceInfo,
    pub index: IndexStats,
    pub agents: Vec<AgentRow>,
    /// Keyed by [`Period::key`].
    pub totals: BTreeMap<String, PeriodTotals>,
    pub subscriptions: Vec<Subscription>,
}

impl AiReport {
    pub fn period(&self, p: Period) -> Option<&PeriodTotals> {
        self.totals.get(p.key())
    }
}
