//! The `Snapshot` data model — the single contract every frontend consumes.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

/// A process id. Plain data — never a live handle.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Pid(pub u32);

impl std::fmt::Display for Pid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

/// Stable identity of an [`AppGroup`] across ticks and runs.
///
/// Hash of the bundle path (`UserApp`), root exe path, or display name —
/// deterministic by construction so UIs can diff consecutive snapshots.
///
/// Serialization: a decimal **string** in human-readable formats (a raw u64
/// exceeds JavaScript's 2^53 safe-integer range — browsers would silently
/// corrupt it), the plain u64 in binary formats (postcard).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GroupId(pub u64);

impl Serialize for GroupId {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            s.serialize_str(&self.0.to_string())
        } else {
            s.serialize_u64(self.0)
        }
    }
}

impl<'de> Deserialize<'de> for GroupId {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            let text = String::deserialize(d)?;
            text.parse::<u64>().map(Self).map_err(serde::de::Error::custom)
        } else {
            u64::deserialize(d).map(Self)
        }
    }
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a 64-bit. Inlined so this crate stays serde-only (no hash deps).
const fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = FNV_OFFSET;
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
        i += 1;
    }
    hash
}

impl GroupId {
    pub fn from_bundle_path(path: &Path) -> Self {
        Self(fnv1a64(path.as_os_str().as_encoded_bytes()))
    }

    pub fn from_exe_path(path: &Path) -> Self {
        Self(fnv1a64(path.as_os_str().as_encoded_bytes()))
    }

    pub fn from_name(name: &str) -> Self {
        Self(fnv1a64(name.as_bytes()))
    }
}

/// How full memory is, in human terms. macOS: from the kernel's memory
/// pressure level; elsewhere: used/total thresholds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Pressure {
    #[default]
    Ok,
    Warn,
    Critical,
}

/// What kind of thing a group is — drives safety labels and action guards.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupKind {
    /// An app the user recognizes; safe to quit. Carries its `.app` bundle path.
    UserApp { bundle_path: std::path::PathBuf },
    /// Part of the OS. Actions MUST refuse these.
    System,
    /// A background helper (updaters, agents).
    Background,
    /// Developer tooling (node, cargo, docker, …).
    Dev,
}

/// Pre-rendered plain-language strings for a group. Frontends never invent copy.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumanText {
    /// e.g. "3.8 GB"
    pub mem: String,
    /// e.g. "barely using the processor"
    pub cpu: String,
    /// e.g. "3.8 GB across 41 processes"
    pub summary: String,
}

/// A group of processes folded into the app a human recognizes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AppGroup {
    pub id: GroupId,
    /// "Brave Browser", "node", "Claude Code"
    pub display_name: String,
    pub kind: GroupKind,
    pub pids: Vec<Pid>,
    /// Outermost ancestor inside the group — the signal target.
    pub root_pid: Pid,
    /// Summed across members.
    pub cpu_pct: f32,
    /// Summed RSS across members.
    pub mem_bytes: u64,
    pub human: HumanText,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct MemoryInfo {
    pub total: u64,
    pub used: u64,
    pub available: u64,
    pub swap_used: u64,
    pub pressure: Pressure,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CpuInfo {
    pub aggregate_pct: f32,
    pub per_core: Vec<f32>,
    pub core_count: usize,
}

/// A `serde_json::Value` that survives every wire format. JSON (and other
/// self-describing formats) see the value natively; binary formats like
/// postcard — which cannot deserialize `Value` — carry it as a JSON string.
/// Both sides pick the same representation via `is_human_readable()`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ExtraValue(pub serde_json::Value);

impl From<serde_json::Value> for ExtraValue {
    fn from(v: serde_json::Value) -> Self {
        Self(v)
    }
}

impl std::ops::Deref for ExtraValue {
    type Target = serde_json::Value;
    fn deref(&self) -> &serde_json::Value {
        &self.0
    }
}

impl Serialize for ExtraValue {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        if s.is_human_readable() {
            self.0.serialize(s)
        } else {
            s.serialize_str(&self.0.to_string())
        }
    }
}

impl<'de> Deserialize<'de> for ExtraValue {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        if d.is_human_readable() {
            Ok(Self(serde_json::Value::deserialize(d)?))
        } else {
            let text = String::deserialize(d)?;
            serde_json::from_str(&text).map(Self).map_err(serde::de::Error::custom)
        }
    }
}

/// One tick's view of the machine. Pull it, subscribe to it, wire it,
/// or JSON it — one struct, four representations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Monotonic tick counter.
    pub seq: u64,
    pub taken_at: SystemTime,
    pub memory: MemoryInfo,
    pub cpu: CpuInfo,
    /// THE product — sorted by memory, descending.
    pub apps: Vec<AppGroup>,
    /// Plugin-contributed metrics; fields graduate to typed members via ADR.
    pub extra: BTreeMap<String, ExtraValue>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            seq: 0,
            taken_at: SystemTime::UNIX_EPOCH,
            memory: MemoryInfo::default(),
            cpu: CpuInfo::default(),
            apps: Vec::new(),
            extra: BTreeMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) fn fake_snapshot() -> Snapshot {
        Snapshot {
            seq: 42,
            taken_at: SystemTime::UNIX_EPOCH,
            memory: MemoryInfo {
                total: 17_179_869_184,
                used: 15_000_000_000,
                available: 2_179_869_184,
                swap_used: 1_000_000,
                pressure: Pressure::Warn,
            },
            cpu: CpuInfo {
                aggregate_pct: 25.0,
                per_core: vec![50.0, 0.0],
                core_count: 2,
            },
            apps: vec![
                AppGroup {
                    id: GroupId::from_bundle_path(Path::new("/Applications/Brave Browser.app")),
                    display_name: "Brave Browser".into(),
                    kind: GroupKind::UserApp {
                        bundle_path: PathBuf::from("/Applications/Brave Browser.app"),
                    },
                    pids: vec![Pid(100), Pid(101)],
                    root_pid: Pid(100),
                    cpu_pct: 2.0,
                    mem_bytes: 3_800_000_000,
                    human: HumanText::default(),
                },
                AppGroup {
                    id: GroupId::from_name("node"),
                    display_name: "node".into(),
                    kind: GroupKind::Dev,
                    pids: vec![Pid(200)],
                    root_pid: Pid(200),
                    cpu_pct: 12.0,
                    mem_bytes: 640_000_000,
                    human: HumanText::default(),
                },
            ],
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn json_round_trip() {
        let snap = fake_snapshot();
        let json = serde_json::to_string(&snap).unwrap();
        let back: Snapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(snap, back);
    }

    #[test]
    fn group_id_deterministic() {
        let a = GroupId::from_bundle_path(Path::new("/Applications/Slack.app"));
        let b = GroupId::from_bundle_path(Path::new("/Applications/Slack.app"));
        assert_eq!(a, b);
        let c = GroupId::from_bundle_path(Path::new("/Applications/Brave Browser.app"));
        assert_ne!(a, c);
        // Bundle rule and name rule never collide for these inputs.
        assert_ne!(GroupId::from_name("Slack"), a);
    }

    #[test]
    fn group_id_json_is_a_string() {
        // Regression: raw u64 ids exceed JS's 2^53 — JSON must carry strings
        // so browsers can echo them back without precision loss.
        let id = GroupId(0x8e47_22bf_1ad4_b263); // > 2^63, far beyond 2^53
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{}\"", id.0));
        let back: GroupId = serde_json::from_str(&json).unwrap();
        assert_eq!(back, id);
    }

    #[test]
    fn group_id_stable_across_runs() {
        // Literal expected values lock the hash across builds and runs —
        // GroupId stability is a documented contract (UIs diff snapshots).
        assert_eq!(GroupId::from_name("node").0, 0x3c2f_1bba_d186_42ad);
        assert_eq!(
            GroupId::from_bundle_path(Path::new("/Applications/Slack.app")).0,
            0x8e47_22bf_1ad4_b263
        );
    }
}
