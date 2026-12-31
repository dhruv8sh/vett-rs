//! Golden wire shapes. A failure here means the wire format changed: if intended, bump
//! `PROTOCOL_VERSION` (for incompatible changes) and update the expectation.

use std::collections::BTreeMap;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value as J, json};
use vett_protocol::*;

#[track_caller]
fn golden<T: Serialize + DeserializeOwned + PartialEq + std::fmt::Debug>(v: &T, expect: &J) {
    assert_eq!(&serde_json::to_value(v).unwrap(), expect);
    assert_eq!(&serde_json::from_value::<T>(expect.clone()).unwrap(), v);
}

#[test]
fn protocol_version_is_pinned() {
    assert_eq!(PROTOCOL_VERSION, 1);
    assert_eq!(MIN_SUPPORTED_VERSION, 1);
}

#[test]
fn hello() {
    golden(
        &ClientMsg::Hello(Hello::new(ClientInfo {
            surface: Surface::Tui,
            version: "0.4.1".into(),
        })),
        &json!({"type": "hello", "version": 1, "client": {"surface": "tui", "version": "0.4.1"}}),
    );
    golden(
        &ClientMsg::Hello(Hello {
            version: 1,
            client: ClientInfo {
                surface: Surface::Other("watch".into()),
                version: "x".into(),
            },
        }),
        &json!({"type": "hello", "version": 1, "client": {"surface": "watch", "version": "x"}}),
    );
}

#[test]
fn subscriptions_and_ping() {
    golden(
        &ClientMsg::Subscribe { tab: "prs".into() },
        &json!({"type": "subscribe", "tab": "prs"}),
    );
    golden(
        &ClientMsg::Unsubscribe { tab: "prs".into() },
        &json!({"type": "unsubscribe", "tab": "prs"}),
    );
    golden(
        &ClientMsg::Resync { tab: "prs".into() },
        &json!({"type": "resync", "tab": "prs"}),
    );
    golden(
        &ClientMsg::Ping { nonce: 7 },
        &json!({"type": "ping", "nonce": 7}),
    );
    golden(
        &ServerMsg::Pong { nonce: 7 },
        &json!({"type": "pong", "nonce": 7}),
    );
}

#[test]
fn action_and_confirm() {
    golden(
        &ClientMsg::Action(ActionRequest {
            id: RequestId(3),
            tab: "worktrees".into(),
            action: "remove".into(),
            rows: vec!["wt:a".into()],
            args: json!({"force": true}),
            dry_run: true,
        }),
        &json!({"type": "action", "id": 3, "tab": "worktrees", "action": "remove",
                "rows": ["wt:a"], "args": {"force": true}, "dry_run": true}),
    );
    golden(
        &ClientMsg::Confirm(Confirm {
            id: RequestId(4),
            token: ConfirmToken("tok".into()),
        }),
        &json!({"type": "confirm", "id": 4, "token": "tok"}),
    );
}

#[test]
fn action_responses() {
    let resp = |outcome| {
        ServerMsg::ActionResponse(ActionResponse {
            id: RequestId(3),
            outcome,
        })
    };
    golden(
        &resp(ActionOutcome::Done {
            result: json!({"ok": 1}),
        }),
        &json!({"type": "action_response", "id": 3, "outcome": "done", "result": {"ok": 1}}),
    );
    golden(
        &resp(ActionOutcome::Preview {
            preview: json!(["rm a"]),
        }),
        &json!({"type": "action_response", "id": 3, "outcome": "preview", "preview": ["rm a"]}),
    );
    golden(
        &resp(ActionOutcome::NeedsConfirmation {
            preview: json!("rm a"),
            token: ConfirmToken("t1".into()),
        }),
        &json!({"type": "action_response", "id": 3, "outcome": "needs_confirmation",
                "preview": "rm a", "token": "t1"}),
    );
    let mut err = PrimError::new(ErrKind::Denied, "no");
    err.missing = Caps::VCS_WRITE;
    golden(
        &resp(ActionOutcome::Failed { error: err }),
        &json!({"type": "action_response", "id": 3, "outcome": "failed",
                "error": {"kind": "denied", "message": "no", "retryable": false,
                          "missing": ["vcs_write"]}}),
    );
}

#[test]
fn welcome_and_catalogue() {
    golden(
        &ServerMsg::Welcome(Welcome {
            version: 1,
            session: SessionId("s1".into()),
            capabilities: vec!["diagnostics".into()],
        }),
        &json!({"type": "welcome", "version": 1, "session": "s1", "capabilities": ["diagnostics"]}),
    );
    golden(
        &ServerMsg::Catalogue(Catalogue {
            rev: 2,
            tabs: vec![TabInfo {
                id: "prs".into(),
                title: "Pull requests".into(),
                package: "vett.prs".into(),
                surfaces: vec![Surface::Tui, Surface::Gui],
                icon: Some("pr".into()),
                shortcut: None,
                position: 10,
                parent: None,
                tab_title: None,
                page_title: None,
                schema: vett_protocol::Schema::default(),
                initial_query: String::new(),
                action_labels: std::collections::BTreeMap::new(),
            }],
        }),
        &json!({"type": "catalogue", "rev": 2, "tabs": [{
            "id": "prs", "title": "Pull requests", "package": "vett.prs",
            "surfaces": ["tui", "gui"], "icon": "pr", "position": 10}]}),
    );
}

#[test]
fn snapshot_with_every_value_kind() {
    let ts: jiff::Timestamp = "2026-12-19T10:00:00Z".parse().unwrap();
    let row = Row {
        id: "pr:1".into(),
        cells: BTreeMap::from([
            ("a".into(), Value::Null),
            ("b".into(), Value::Bool(true)),
            ("c".into(), Value::Int(-3)),
            ("d".into(), Value::Float(1.5)),
            ("e".into(), Value::from("hi")),
            ("f".into(), Value::Timestamp(ts)),
            ("g".into(), Value::DurationMs(1500)),
            ("h".into(), Value::List(vec![Value::Int(1)])),
            (
                "i".into(),
                Value::Map(BTreeMap::from([("k".into(), Value::Bool(false))])),
            ),
            (
                "j".into(),
                Value::Link {
                    label: "#1".into(),
                    uri: "https://x/1".into(),
                },
            ),
            (
                "k".into(),
                Value::Badge {
                    text: "ci".into(),
                    tone: Tone::Danger,
                },
            ),
        ]),
        tag: Some(RuleTag {
            rule: "stale".into(),
            label: "Stale".into(),
            tone: Tone::Warning,
        }),
        prompt: Some("Rebase it".into()),
        styles: BTreeMap::default(),
    };
    let snap = ModelSnapshot {
        tab: "prs".into(),
        rev: 9,
        columns: vec![Column {
            key: "e".into(),
            title: "Title".into(),
            kind: ValueKind::String,
            sortable: true,
            width: Some(40),
            cut_middle: false,
        }],
        rows: vec![row],
        rule_counts: BTreeMap::from([("stale".into(), 1)]),
        total: 12,
        error: Some(ModelError {
            message: "gh down".into(),
            kind: Some(ErrKind::External),
        }),
        extras: serde_json::Value::Null,
    };
    golden(
        &ServerMsg::Snapshot(snap),
        &json!({
            "type": "snapshot", "tab": "prs", "rev": 9,
            "columns": [{"key": "e", "title": "Title", "kind": "string", "sortable": true, "width": 40}],
            "rows": [{
                "id": "pr:1",
                "cells": {
                    "a": {"type": "null"},
                    "b": {"type": "bool", "value": true},
                    "c": {"type": "int", "value": -3},
                    "d": {"type": "float", "value": 1.5},
                    "e": {"type": "string", "value": "hi"},
                    "f": {"type": "timestamp", "value": "2026-12-19T10:00:00Z"},
                    "g": {"type": "duration_ms", "value": 1500},
                    "h": {"type": "list", "value": [{"type": "int", "value": 1}]},
                    "i": {"type": "map", "value": {"k": {"type": "bool", "value": false}}},
                    "j": {"type": "link", "value": {"label": "#1", "uri": "https://x/1"}},
                    "k": {"type": "badge", "value": {"text": "ci", "tone": "danger"}}
                },
                "tag": {"rule": "stale", "label": "Stale", "tone": "warning"},
                "prompt": "Rebase it"
            }],
            "rule_counts": {"stale": 1},
            "total": 12,
            "error": {"message": "gh down", "kind": "external"}
        }),
    );
}

#[test]
fn delta_ops() {
    golden(
        &ServerMsg::Delta(ModelDelta {
            tab: "prs".into(),
            base_rev: 9,
            rev: 10,
            ops: vec![
                RowOp::Upsert {
                    row: Row::new("pr:2"),
                },
                RowOp::Remove { id: "pr:1".into() },
                RowOp::Move {
                    id: "pr:2".into(),
                    index: 0,
                },
                RowOp::Columns { columns: vec![] },
                RowOp::Counts {
                    rule_counts: BTreeMap::new(),
                    total: 1,
                },
                RowOp::Error { error: None },
            ],
        }),
        &json!({"type": "delta", "tab": "prs", "base_rev": 9, "rev": 10, "ops": [
            {"op": "upsert", "row": {"id": "pr:2", "cells": {}}},
            {"op": "remove", "id": "pr:1"},
            {"op": "move", "id": "pr:2", "index": 0},
            {"op": "columns", "columns": []},
            {"op": "counts", "rule_counts": {}, "total": 1},
            {"op": "error", "error": null}
        ]}),
    );
}

#[test]
fn event_diagnostics_error() {
    golden(
        &ServerMsg::Event {
            kind: "pr.updated".into(),
            payload: json!({"n": 1}),
        },
        &json!({"type": "event", "kind": "pr.updated", "payload": {"n": 1}}),
    );
    golden(
        &ServerMsg::Diagnostics {
            diagnostics: vec![Diagnostic {
                source: "loader".into(),
                package: Some("vett.prs".into()),
                file: Some("tabs.ron".into()),
                line: Some(12),
                message: "unknown field".into(),
                severity: Severity::Error,
            }],
        },
        &json!({"type": "diagnostics", "diagnostics": [{
            "source": "loader", "package": "vett.prs", "file": "tabs.ron", "line": 12,
            "message": "unknown field", "severity": "error"}]}),
    );
    golden(
        &ServerMsg::Error(ProtocolError::new(ErrorCode::UnknownTab, "no tab x")),
        &json!({"type": "error", "code": "unknown_tab", "message": "no tab x"}),
    );
}
