//! simon-plugin-ai: a `cctop` for every AI coding agent.
//!
//! Reads the session logs Claude Code, Codex, Grok and Kimi already write,
//! and answers two questions in plain numbers:
//! - **right now**: which agents are running, on what project and model,
//!   doing what, and how many tokens they are burning;
//! - **over time**: tokens and ≈ cost per project, model and subscription.
//!
//! Local and read-only: only the usage fields are read, nothing leaves the
//! machine, no agent file is ever written. The first scan reads every log
//! once; after that each refresh reads only the bytes appended since.
//!
//! Data lands in `Snapshot.extra["ai.usage"]` (see [`AiReport`]). Graduation
//! to a typed field is an open ADR, as for the extensions plugin.

pub mod config;
pub mod index;
pub mod live;
pub mod pricing;
pub mod project;
pub mod report;
pub mod sources;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use simon_plugin_api::{CollectCtx, Collector, Metric, MetricValue, PluginError};

pub use config::AiConfig;
pub use report::{
    AgentRow, AgentState, AiReport, Cost, GroupBy, Period, PeriodTotals, Tool, TotalsRow, Usage,
};

/// Key under `Snapshot.extra`.
pub const EXTRA_KEY: &str = "ai.usage";

/// How often the collector's background thread re-reads the logs.
const REFRESH_EVERY: Duration = Duration::from_secs(5);

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

/// The index plus the live process view. Use directly for one-shot reads
/// (`simon ai`), or through [`AiCollector`] inside an engine.
pub struct AiUsage {
    config: AiConfig,
    index: index::Index,
    live: live::LiveScanner,
}

impl AiUsage {
    /// Reads `~/.simon/config.toml` and points at the usual log folders.
    pub fn new() -> Self {
        let home = home();
        let config = AiConfig::load(&home);
        Self::with(sources::Roots::from_home(&home), config)
    }

    pub fn with(roots: sources::Roots, config: AiConfig) -> Self {
        Self { index: index::Index::new(roots, &config), config, live: live::LiveScanner::new() }
    }

    /// Reads new log bytes. The first call reads everything.
    pub fn refresh(&mut self) {
        self.index.refresh();
    }

    /// Live agents + totals as of the last refresh.
    pub fn report(&mut self) -> AiReport {
        let agents = self.live.scan(&mut self.index);
        self.index.report(&self.config, agents)
    }
}

impl Default for AiUsage {
    fn default() -> Self {
        Self::new()
    }
}

/// Engine collector. Indexing runs on its own thread so a multi-second
/// first scan never stalls the engine's tick; `collect` only hands over the
/// latest finished report.
pub struct AiCollector {
    latest: Arc<Mutex<Option<serde_json::Value>>>,
    started: bool,
}

impl AiCollector {
    pub fn new() -> Self {
        Self { latest: Arc::new(Mutex::new(None)), started: false }
    }

    fn start(&mut self) {
        self.started = true;
        let latest = self.latest.clone();
        let spawned = std::thread::Builder::new().name("simon-ai-index".into()).spawn(move || {
            let mut usage = AiUsage::new();
            loop {
                usage.refresh();
                if let Ok(json) = serde_json::to_value(usage.report()) {
                    *latest.lock().expect("ai report lock") = Some(json);
                }
                std::thread::sleep(REFRESH_EVERY);
            }
        });
        if let Err(e) = spawned {
            eprintln!("simon: could not start the AI usage indexer: {e}");
        }
    }
}

impl Default for AiCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl Collector for AiCollector {
    fn id(&self) -> &'static str {
        "ai"
    }

    fn interval_hint(&self) -> Duration {
        REFRESH_EVERY
    }

    fn collect(&mut self, _ctx: &CollectCtx) -> Result<Vec<Metric>, PluginError> {
        if !self.started {
            self.start();
        }
        let latest = self.latest.lock().expect("ai report lock").clone();
        // Until the first scan finishes: no key at all, so frontends can
        // tell "still indexing" from "no agents".
        Ok(latest.map(|v| Metric::new(EXTRA_KEY, MetricValue::Json(v))).into_iter().collect())
    }
}

/// Reads the report back out of a snapshot (daemon / server clients).
pub fn from_snapshot(snap: &simon_plugin_api::Snapshot) -> Option<AiReport> {
    snap.extra.get(EXTRA_KEY).and_then(|v| serde_json::from_value((**v).clone()).ok())
}
