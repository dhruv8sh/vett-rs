//! Model data: what a tab model pushes to frontends.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::value::{Column, Tone, Value};

/// A tab instance id, e.g. `"prs"` or `"reviews:vett-rs"`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TabId(pub String);

/// A row id, stable across refreshes of the same object (e.g. `"pr:162"`). Ids are unique
/// within a snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RowId(pub String);

macro_rules! string_id {
    ($t:ty) => {
        impl From<&str> for $t {
            fn from(s: &str) -> Self {
                Self(s.to_owned())
            }
        }
        impl From<String> for $t {
            fn from(s: String) -> Self {
                Self(s)
            }
        }
        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
        impl AsRef<str> for $t {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }
    };
}
string_id!(TabId);
string_id!(RowId);

/// The tag the first matching model rule gave a row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleTag {
    /// The rule's name (key into [`ModelSnapshot::rule_counts`]).
    pub rule: String,
    /// Text to show.
    pub label: String,
    /// Colour intent.
    #[serde(default)]
    pub tone: Tone,
}

/// One row of model data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// Stable id.
    pub id: RowId,
    /// Cells by column key. Keys without a column are extra data views may use.
    #[serde(default)]
    pub cells: BTreeMap<String, Value>,
    /// The matching rule's tag, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<RuleTag>,
    /// A prompt the matching rule prefilled, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

impl Row {
    /// A row with no cells.
    pub fn new(id: impl Into<RowId>) -> Self {
        Row {
            id: id.into(),
            cells: BTreeMap::new(),
            tag: None,
            prompt: None,
        }
    }

    /// Builder: set a cell.
    #[must_use]
    pub fn cell(mut self, key: impl Into<String>, value: impl Into<Value>) -> Self {
        self.cells.insert(key.into(), value.into());
        self
    }
}

/// Why a model could not produce fresh data. The snapshot still carries the last good
/// rows (possibly none).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelError {
    /// Human-readable message.
    pub message: String,
    /// The primitive error kind behind it, if it came from a primitive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<vett_engine::ErrKind>,
}

/// A tab model's complete state at revision `rev`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSnapshot {
    /// The tab.
    pub tab: TabId,
    /// Revision, increasing with each change the server sends for this tab.
    pub rev: u64,
    /// Declared columns, in display order.
    #[serde(default)]
    pub columns: Vec<Column>,
    /// Rows, in model order (after the model's query sorts them).
    #[serde(default)]
    pub rows: Vec<Row>,
    /// Rows tagged per rule name.
    #[serde(default)]
    pub rule_counts: BTreeMap<String, u64>,
    /// Rows the source returned before any limit; `>= rows.len()`.
    #[serde(default)]
    pub total: u64,
    /// Set when the last refresh failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ModelError>,
    /// Data beside the rows the model's `summary` computed (totals, queues, series), for
    /// views; `null` when the model has none.
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub extras: serde_json::Value,
}

impl ModelSnapshot {
    /// An empty snapshot at revision 0.
    pub fn empty(tab: impl Into<TabId>) -> Self {
        ModelSnapshot {
            tab: tab.into(),
            rev: 0,
            columns: Vec::new(),
            rows: Vec::new(),
            rule_counts: BTreeMap::new(),
            total: 0,
            error: None,
            extras: serde_json::Value::Null,
        }
    }

    /// The row with this id.
    pub fn row(&self, id: &RowId) -> Option<&Row> {
        self.rows.iter().find(|r| &r.id == id)
    }
}
