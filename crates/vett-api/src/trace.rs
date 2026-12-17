//! Shared telemetry and capture bundle types for UI, client, network, and script traces.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod steps;

/// Bundle format version. 2 added `action`/`text` events, `steps` and per-tab state; version 1
/// bundles (plain `input` events) still load everywhere.
pub const CAPTURE_VERSION: u32 = 2;

/// Which subsystem emitted a [`TraceEvent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceSource {
    Client,
    Sse,
    Tui,
    Gui,
    Script,
    Daemon,
    Custom(String),
}

/// What happened in a [`TraceEvent`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TraceKind {
    Http {
        method: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<u16>,
        duration_ms: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    },
    Sse {
        event: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Input {
        surface: String,
        input: String,
    },
    /// A key that ran an action: the resolved action name and where it ran.
    Action {
        key: String,
        action: String,
        view: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tab: Option<String>,
    },
    /// Consecutive keystrokes into one named field. `shape` is a redacted query skeleton
    /// (closed values kept, free text `<text>`); never the typed text.
    Text {
        field: String,
        len: usize,
        shape: String,
    },
    Msg {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Effect {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Navigation {
        from: String,
        to: String,
        /// The base view of the tab navigated to (`prs`, `worktrees`, ...).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        to_view: Option<String>,
    },
    ScriptStep {
        index: usize,
        step: String,
        ok: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    Error {
        area: String,
        message: String,
    },
    Custom {
        category: String,
        data: Value,
    },
}

/// One bounded, timestamped event in the shared ring buffer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TraceEvent {
    pub seq: u64,
    pub at_ms: u64,
    pub source: TraceSource,
    #[serde(flatten)]
    pub kind: TraceKind,
}

/// A self-contained diagnostic bundle captured from TUI, GUI, or a script for human
/// inspection or LLM bug-fixing and verification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CaptureBundle {
    pub version: u32,
    pub created_at_ms: u64,
    pub surface: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tab: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub focused_projects: Vec<String>,
    #[serde(default)]
    pub events: Vec<TraceEvent>,
    /// Human-readable minimal-ish reproduction steps derived from `events`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub steps: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screenshot_path: Option<String>,
    #[serde(default)]
    pub state_summary: Value,
}

const NAMED_KEYS: &[&str] = &[
    "Enter",
    "Esc",
    "Tab",
    "BackTab",
    "Backspace",
    "Delete",
    "Insert",
    "Up",
    "Down",
    "Left",
    "Right",
    "Home",
    "End",
    "PageUp",
    "PageDown",
    "Space",
];

/// Redacts a recorded key/input description so typed text never lands in a trace.
///
/// A printable single character (or anything that is not a recognised key name) becomes
/// `"<text>"`; named keys (`Enter`, `Esc`, `Up`, `F5`) and modifier chords (`Ctrl+C`) pass through.
#[must_use]
pub fn redact_input(s: &str) -> String {
    let mut rest = s;
    let mut chord = false;
    for prefix in ["Ctrl+", "Alt+", "Shift+"] {
        while let Some(r) = rest.strip_prefix(prefix) {
            rest = r;
            chord = true;
        }
    }
    let named = NAMED_KEYS.contains(&rest)
        || rest.strip_prefix('F').is_some_and(|n| {
            !n.is_empty() && n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit())
        });
    let single = {
        let mut it = rest.chars();
        matches!((it.next(), it.next()), (Some(c), None) if !c.is_control())
    };
    if named || (chord && single) {
        s.to_string()
    } else {
        "<text>".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_typed_text_but_keeps_named_keys() {
        assert_eq!(redact_input("a"), "<text>");
        assert_eq!(redact_input("é"), "<text>");
        assert_eq!(redact_input("hunter2"), "<text>");
        for k in ["Enter", "Esc", "Up", "Ctrl+C", "Alt+x", "F5", "PageDown"] {
            assert_eq!(redact_input(k), k);
        }
    }
}
