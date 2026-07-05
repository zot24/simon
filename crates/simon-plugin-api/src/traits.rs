//! The three plugin traits. Everything crossing these boundaries is plain
//! serde data — that is the one rule that keeps dynamic loading (libloading,
//! WASM) an additive future instead of a rewrite.

use std::time::Duration;

use crate::action::{ActionOutcome, ActionRequest, ActionSpec};
use crate::error::PluginError;
use crate::metric::{CollectCtx, Metric};
use crate::snapshot::Snapshot;

/// Produces raw data. `&mut self` because collectors keep state between
/// ticks (sysinfo needs previous CPU times for deltas).
pub trait Collector: Send + Sync {
    /// Unique id: "proc", "mem", "cron".
    fn id(&self) -> &'static str;

    fn interval_hint(&self) -> Duration {
        Duration::from_secs(1)
    }

    /// A failing collector logs and skips its metrics for the tick —
    /// it never poisons the snapshot.
    fn collect(&mut self, ctx: &CollectCtx) -> Result<Vec<Metric>, PluginError>;
}

/// Fixed enrichment stages, run in order. Enrichers within a stage must be
/// order-independent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EnrichStage {
    Group,
    Classify,
    Humanize,
}

/// Transforms the snapshot: grouping, classification, humanization.
pub trait Enricher: Send + Sync {
    fn id(&self) -> &'static str;
    fn stage(&self) -> EnrichStage;
    fn enrich(&self, snapshot: &mut Snapshot) -> Result<(), PluginError>;
}

/// Performs actions. Receives the current snapshot so it validates against
/// fresh classification — a quit actor MUST refuse `GroupKind::System`,
/// enforced here, not just in the UI.
pub trait Actor: Send + Sync {
    fn id(&self) -> &'static str;
    /// Discoverable by UIs; rendered generically.
    fn actions(&self) -> Vec<ActionSpec>;
    fn execute(&self, req: &ActionRequest, snap: &Snapshot) -> Result<ActionOutcome, PluginError>;
}
