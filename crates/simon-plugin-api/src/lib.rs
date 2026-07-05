//! The stable contract crate for the simon ecosystem.
//!
//! Everything in the ecosystem depends on this crate, so it stays tiny:
//! serde-only data types plus the three plugin traits. No trait may leak
//! non-serializable types — everything crossing a boundary is plain data.

pub mod action;
pub mod error;
pub mod metric;
pub mod snapshot;
pub mod traits;

#[cfg(feature = "wire")]
pub mod wire;

pub use action::{ActionOutcome, ActionRequest, ActionSpec, ParamSpec, ParamType, ParamValue};
pub use error::PluginError;
pub use metric::{CollectCtx, Metric, MetricValue, ProcRecord};
pub use snapshot::{
    AppGroup, CpuInfo, GroupId, GroupKind, HumanText, MemoryInfo, Pid, Pressure, Snapshot,
};
pub use traits::{Actor, Collector, EnrichStage, Enricher};
