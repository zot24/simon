//! Action discovery and execution types.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::snapshot::GroupId;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ParamValue {
    GroupId(GroupId),
    Bool(bool),
    String(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParamType {
    GroupId,
    Bool,
    String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamSpec {
    pub name: String,
    pub ty: ParamType,
    pub required: bool,
}

/// A discoverable action. UIs render these generically: a new plugin action
/// appears in every frontend without frontend changes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ActionSpec {
    /// e.g. "quit-app"
    pub action: String,
    /// e.g. "Quit app"
    pub label: String,
    /// UIs must confirm before executing when true.
    pub destructive: bool,
    pub params: Vec<ParamSpec>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionRequest {
    pub action: String,
    pub params: BTreeMap<String, ParamValue>,
}

impl ActionRequest {
    pub fn group_id(&self, key: &str) -> Option<GroupId> {
        match self.params.get(key) {
            Some(ParamValue::GroupId(id)) => Some(*id),
            _ => None,
        }
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        match self.params.get(key) {
            Some(ParamValue::Bool(b)) => Some(*b),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionOutcome {
    /// e.g. "Slack quit — freed about 640 MB"
    Done { message: String },
    /// e.g. "That's part of macOS — quitting it could crash your Mac"
    Refused { reason: String },
    /// Graceful quit sent; the UI may offer force next.
    Pending { hint: String },
}
