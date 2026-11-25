use serde::{Deserialize, Serialize};

use crate::Timestamp;
use crate::ids::ProjectId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    #[serde(rename = "daemon.started")]
    DaemonStarted,
    #[serde(rename = "project.registered")]
    ProjectRegistered,
    #[serde(rename = "project.removed")]
    ProjectRemoved,
}

impl EventKind {
    pub const ALL: [EventKind; 3] = [
        Self::DaemonStarted,
        Self::ProjectRegistered,
        Self::ProjectRemoved,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::DaemonStarted => "daemon.started",
            Self::ProjectRegistered => "project.registered",
            Self::ProjectRemoved => "project.removed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// An event before the store has assigned its sequence number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewEvent {
    pub kind: EventKind,
    pub project: Option<ProjectId>,
    pub payload: serde_json::Value,
}

/// A persisted event. `seq` increases strictly in append order.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub at: Timestamp,
    pub kind: EventKind,
    pub project: Option<ProjectId>,
    pub payload: serde_json::Value,
}
