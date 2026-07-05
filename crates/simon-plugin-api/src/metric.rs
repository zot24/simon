//! Raw metrics as produced by collectors, before enrichment.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::snapshot::Pid;

/// A raw process row, pre-grouping.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProcRecord {
    pub pid: Pid,
    pub parent: Option<Pid>,
    pub name: String,
    /// `None` for SIP-protected/system processes — a first-class case, not an error.
    pub exe: Option<PathBuf>,
    pub cpu_pct: f32,
    pub rss_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum MetricValue {
    Bytes(u64),
    Pct(f32),
    Count(u64),
    Procs(Vec<ProcRecord>),
    Json(serde_json::Value),
}

/// A single collected metric, namespaced by key ("proc.list", "mem.used", …).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Metric {
    pub key: String,
    pub value: MetricValue,
}

impl Metric {
    pub fn new(key: impl Into<String>, value: MetricValue) -> Self {
        Self { key: key.into(), value }
    }
}

/// Context handed to collectors each tick.
#[derive(Debug, Clone, Copy)]
pub struct CollectCtx {
    pub seq: u64,
    /// Real elapsed time since this collector last ran (for rate calculations).
    pub since_last: Duration,
}
