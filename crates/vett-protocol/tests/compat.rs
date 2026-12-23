//! Forward compatibility and version negotiation.

use serde_json::json;
use vett_protocol::*;

#[test]
fn unknown_fields_are_ignored() {
    let m: ClientMsg = serde_json::from_value(json!({
        "type": "hello", "version": 1, "future": [1],
        "client": {"surface": "gui", "version": "1", "extra": true}
    }))
    .unwrap();
    assert!(matches!(m, ClientMsg::Hello(h) if h.client.surface == Surface::Gui));

    let m: ServerMsg = serde_json::from_value(json!({
        "type": "snapshot", "tab": "t", "rev": 1, "new_field": {},
        "rows": [{"id": "a", "cells": {}, "glow": 1}]
    }))
    .unwrap();
    let ServerMsg::Snapshot(s) = m else { panic!() };
    assert_eq!(s.rows[0].id, RowId::from("a"));

    let m: ServerMsg = serde_json::from_value(json!({
        "type": "action_response", "id": 1, "outcome": "done", "result": null, "ms": 4
    }))
    .unwrap();
    assert!(matches!(m, ServerMsg::ActionResponse(_)));
}

#[test]
fn optional_fields_default() {
    let s: ModelSnapshot = serde_json::from_value(json!({"tab": "t", "rev": 0})).unwrap();
    assert_eq!(s, ModelSnapshot::empty("t"));
    let a: ActionRequest =
        serde_json::from_value(json!({"id": 1, "tab": "t", "action": "go"})).unwrap();
    assert!(a.rows.is_empty() && a.args.is_null() && !a.dry_run);
    let w: Welcome = serde_json::from_value(json!({"version": 1, "session": "s"})).unwrap();
    assert_eq!(w.capabilities.len(), 0);
}

#[test]
fn unknown_message_types_decode_as_unknown() {
    let m: ServerMsg = serde_json::from_value(json!({"type": "hologram", "x": 1})).unwrap();
    assert_eq!(m, ServerMsg::Unknown);
    let m: ClientMsg = serde_json::from_value(json!({"type": "teleport"})).unwrap();
    assert_eq!(m, ClientMsg::Unknown);
}

#[test]
fn unknown_enum_values_fall_back() {
    let v: Value = serde_json::from_value(json!({"type": "sparkline", "value": [1, 2]})).unwrap();
    assert_eq!(v, Value::Unsupported);
    let v: Value =
        serde_json::from_value(json!({"type": "badge", "value": {"text": "x", "tone": "plaid"}}))
            .unwrap();
    assert_eq!(
        v,
        Value::Badge {
            text: "x".into(),
            tone: Tone::Neutral
        }
    );
    let v: Value =
        serde_json::from_value(json!({"type": "badge", "value": {"text": "x"}})).unwrap();
    assert_eq!(
        v,
        Value::Badge {
            text: "x".into(),
            tone: Tone::Neutral
        }
    );
    let k: ValueKind = serde_json::from_value(json!("sparkline")).unwrap();
    assert_eq!(k, ValueKind::Other);
    let s: Severity = serde_json::from_value(json!("hint")).unwrap();
    assert_eq!(s, Severity::Info);
    let c: ErrorCode = serde_json::from_value(json!("rate_limited")).unwrap();
    assert_eq!(c, ErrorCode::Other);
}

#[test]
fn strict_enums_reject_unknown_variants() {
    assert!(serde_json::from_value::<RowOp>(json!({"op": "splice", "at": 1})).is_err());
    assert!(serde_json::from_value::<ActionOutcome>(json!({"outcome": "queued"})).is_err());
}

#[test]
fn version_negotiation() {
    let ok = Hello::new(ClientInfo {
        surface: Surface::Mobile,
        version: "1".into(),
    });
    assert!(ok.check().is_ok());

    let newer = Hello {
        version: PROTOCOL_VERSION + 1,
        ..ok.clone()
    };
    let e = newer.check().unwrap_err();
    assert_eq!(e.theirs, PROTOCOL_VERSION + 1);
    assert_eq!(e.ours, PROTOCOL_VERSION);
    let pe = ProtocolError::from(e);
    assert_eq!(pe.code, ErrorCode::IncompatibleVersion);
    assert!(pe.message.contains("upgrade this side"), "{}", pe.message);

    let older = Hello {
        version: MIN_SUPPORTED_VERSION - 1,
        ..ok
    };
    assert!(
        older
            .check()
            .unwrap_err()
            .to_string()
            .contains("upgrade the peer")
    );

    let w = Welcome {
        version: PROTOCOL_VERSION + 5,
        session: SessionId("s".into()),
        capabilities: vec![],
    };
    assert!(w.check().is_err());
}

#[test]
fn surfaces_parse_and_filter() {
    assert_eq!(Surface::from("tui"), Surface::Tui);
    assert_eq!(Surface::from("watch").to_string(), "watch");
    let tab = |id: &str, pos, s: Vec<Surface>| TabInfo {
        id: id.into(),
        title: id.into(),
        package: "p".into(),
        surfaces: s,
        icon: None,
        shortcut: None,
        position: pos,
        parent: None,
        tab_title: None,
        page_title: None,
        schema: vett_protocol::Schema::default(),
        initial_query: String::new(),
        action_labels: std::collections::BTreeMap::new(),
    };
    let c = Catalogue {
        rev: 1,
        tabs: vec![
            tab("b", 1, vec![Surface::Tui]),
            tab("a", 1, vec![Surface::Tui, Surface::Gui]),
            tab("z", 0, vec![Surface::Tui]),
            tab("g", 0, vec![Surface::Gui]),
        ],
    };
    let ids: Vec<_> = c
        .for_surface(&Surface::Tui)
        .iter()
        .map(|t| t.id.0.clone())
        .collect();
    assert_eq!(ids, ["z", "a", "b"]);
}

#[test]
fn value_decoding_edge_cases() {
    // `value` before `type`.
    let v: Value = serde_json::from_str(r#"{"value": 3, "type": "int"}"#).unwrap();
    assert_eq!(v, Value::Int(3));
    let v: Value = serde_json::from_str(r#"{"value": [1], "type": "sparkline"}"#).unwrap();
    assert_eq!(v, Value::Unsupported);
    // Known type with a bad payload is an error, not silently unsupported.
    assert!(serde_json::from_str::<Value>(r#"{"type": "int", "value": "x"}"#).is_err());
    assert!(serde_json::from_str::<Value>(r#"{"type": "int"}"#).is_err());
    assert!(serde_json::from_str::<Value>(r#"{"value": 1}"#).is_err());
    assert!(
        serde_json::from_str::<Value>(r#"{"type": "int", "type": "int", "value": 1}"#).is_err()
    );
    assert!(
        serde_json::from_str::<Value>(r#"{"type": "timestamp", "value": "yesterday"}"#).is_err()
    );
    // Unknown sibling keys are ignored.
    let v: Value = serde_json::from_str(r#"{"type": "bool", "value": true, "meta": 1}"#).unwrap();
    assert_eq!(v, Value::Bool(true));
}
