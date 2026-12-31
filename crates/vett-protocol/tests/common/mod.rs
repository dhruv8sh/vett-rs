//! Proptest strategies for every wire type.
#![allow(dead_code)]

use std::collections::BTreeMap;

use proptest::collection::{btree_map, vec};
use proptest::option;
use proptest::prelude::*;
use vett_protocol::*;

pub fn text() -> impl Strategy<Value = String> {
    prop_oneof![3 => "[a-z0-9 _.:-]{0,10}", 1 => "\\PC{0,6}"]
}

pub fn json() -> impl Strategy<Value = serde_json::Value> {
    let leaf = prop_oneof![
        Just(serde_json::Value::Null),
        any::<bool>().prop_map(serde_json::Value::from),
        any::<i64>().prop_map(serde_json::Value::from),
        text().prop_map(serde_json::Value::from),
    ];
    leaf.prop_recursive(3, 16, 4, |inner| {
        prop_oneof![
            vec(inner.clone(), 0..4).prop_map(serde_json::Value::Array),
            btree_map(text(), inner, 0..4)
                .prop_map(|m| serde_json::Value::Object(m.into_iter().collect())),
        ]
    })
}

pub fn tone() -> impl Strategy<Value = Tone> {
    prop_oneof![
        Just(Tone::Neutral),
        Just(Tone::Info),
        Just(Tone::Success),
        Just(Tone::Warning),
        Just(Tone::Danger),
    ]
}

pub fn value_kind() -> impl Strategy<Value = ValueKind> {
    prop_oneof![
        Just(ValueKind::Bool),
        Just(ValueKind::Int),
        Just(ValueKind::Float),
        Just(ValueKind::String),
        Just(ValueKind::Timestamp),
        Just(ValueKind::Duration),
        Just(ValueKind::List),
        Just(ValueKind::Map),
        Just(ValueKind::Link),
        Just(ValueKind::Badge),
        Just(ValueKind::Other),
    ]
}

pub fn timestamp() -> impl Strategy<Value = jiff::Timestamp> {
    (0i64..4_000_000_000, 0i32..1_000_000_000)
        .prop_map(|(s, ns)| jiff::Timestamp::new(s, ns).unwrap())
}

pub fn value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        Just(Value::Unsupported),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::Int),
        // Any finite float: `float_roundtrip` makes decoding exact.
        proptest::num::f64::NORMAL.prop_map(Value::Float),
        text().prop_map(Value::String),
        timestamp().prop_map(Value::Timestamp),
        any::<u64>().prop_map(Value::DurationMs),
        (text(), text()).prop_map(|(label, uri)| Value::Link { label, uri }),
        (text(), tone()).prop_map(|(text, tone)| Value::Badge { text, tone }),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        prop_oneof![
            vec(inner.clone(), 0..4).prop_map(Value::List),
            btree_map(text(), inner, 0..4).prop_map(Value::Map),
        ]
    })
}

pub fn column() -> impl Strategy<Value = Column> {
    (
        text(),
        text(),
        value_kind(),
        any::<bool>(),
        option::of(any::<u16>()),
        any::<bool>(),
    )
        .prop_map(|(key, title, kind, sortable, width, cut_middle)| Column {
            key,
            title,
            kind,
            sortable,
            width,
            cut_middle,
        })
}

pub fn rule_tag() -> impl Strategy<Value = RuleTag> {
    (text(), text(), tone()).prop_map(|(rule, label, tone)| RuleTag { rule, label, tone })
}

pub fn row_with_id(id: RowId) -> impl Strategy<Value = Row> {
    (
        btree_map("[a-c]", value(), 0..3),
        option::of(rule_tag()),
        option::of(text()),
    )
        .prop_map(move |(cells, tag, prompt)| Row {
            id: id.clone(),
            cells,
            tag,
            prompt,
            styles: BTreeMap::default(),
        })
}

pub fn row() -> impl Strategy<Value = Row> {
    text().prop_flat_map(|id| row_with_id(RowId(id)))
}

pub fn err_kind() -> impl Strategy<Value = ErrKind> {
    prop_oneof![
        Just(ErrKind::InvalidArgs),
        Just(ErrKind::NotFound),
        Just(ErrKind::Denied),
        Just(ErrKind::NeedsConfirmation),
        Just(ErrKind::Timeout),
        Just(ErrKind::Budget),
        Just(ErrKind::Unavailable),
        Just(ErrKind::Conflict),
        Just(ErrKind::External),
        Just(ErrKind::Internal),
    ]
}

pub fn model_error() -> impl Strategy<Value = ModelError> {
    (text(), option::of(err_kind())).prop_map(|(message, kind)| ModelError { message, kind })
}

pub fn counts() -> impl Strategy<Value = BTreeMap<String, u64>> {
    btree_map("[a-d]", 0u64..50, 0..3)
}

pub fn tab() -> impl Strategy<Value = TabId> {
    "[a-z]{1,6}".prop_map(TabId)
}

pub fn snapshot() -> impl Strategy<Value = ModelSnapshot> {
    (
        tab(),
        any::<u64>(),
        vec(column(), 0..3),
        vec(row(), 0..4),
        counts(),
        any::<u64>(),
        option::of(model_error()),
    )
        .prop_map(
            |(tab, rev, columns, rows, rule_counts, total, error)| ModelSnapshot {
                tab,
                rev,
                columns,
                rows,
                rule_counts,
                extras: if total % 2 == 0 {
                    serde_json::Value::Null
                } else {
                    serde_json::json!({ "t": total % 5 })
                },
                total,
                error,
            },
        )
}

pub fn row_op() -> impl Strategy<Value = RowOp> {
    prop_oneof![
        row().prop_map(|row| RowOp::Upsert { row }),
        text().prop_map(|id| RowOp::Remove { id: RowId(id) }),
        (text(), any::<usize>()).prop_map(|(id, index)| RowOp::Move {
            id: RowId(id),
            index
        }),
        vec(column(), 0..3).prop_map(|columns| RowOp::Columns { columns }),
        (counts(), any::<u64>())
            .prop_map(|(rule_counts, total)| RowOp::Counts { rule_counts, total }),
        option::of(model_error()).prop_map(|error| RowOp::Error { error }),
    ]
}

pub fn delta() -> impl Strategy<Value = ModelDelta> {
    (tab(), any::<u64>(), any::<u64>(), vec(row_op(), 0..5)).prop_map(
        |(tab, base_rev, rev, ops)| ModelDelta {
            tab,
            base_rev,
            rev,
            ops,
        },
    )
}

pub fn surface() -> impl Strategy<Value = Surface> {
    prop_oneof![
        Just(Surface::Tui),
        Just(Surface::Gui),
        Just(Surface::Mobile),
        // Built through `from` so known names never land in `Other`.
        "[a-z]{1,8}".prop_map(|s| Surface::from(s.as_str())),
    ]
}

pub fn hello() -> impl Strategy<Value = Hello> {
    (any::<u32>(), surface(), text()).prop_map(|(version, surface, v)| Hello {
        version,
        client: ClientInfo {
            surface,
            version: v,
        },
    })
}

pub fn welcome() -> impl Strategy<Value = Welcome> {
    (any::<u32>(), text(), vec(text(), 0..3)).prop_map(|(version, s, capabilities)| Welcome {
        version,
        session: SessionId(s),
        capabilities,
    })
}

pub fn prim_error() -> impl Strategy<Value = PrimError> {
    (
        err_kind(),
        text(),
        any::<bool>(),
        any::<u64>(),
        option::of(json()),
    )
        .prop_map(|(kind, message, retryable, bits, preview)| {
            let mut e = PrimError::new(kind, message);
            e.retryable = retryable;
            e.missing = Caps::from_bits_truncate(bits);
            // A null preview is no preview (engine contract).
            e.preview = preview
                .filter(|p: &serde_json::Value| !p.is_null())
                .map(Box::new);
            e
        })
}

pub fn outcome() -> impl Strategy<Value = ActionOutcome> {
    prop_oneof![
        json().prop_map(|result| ActionOutcome::Done { result }),
        json().prop_map(|preview| ActionOutcome::Preview { preview }),
        (json(), text()).prop_map(|(preview, t)| ActionOutcome::NeedsConfirmation {
            preview,
            token: ConfirmToken(t)
        }),
        prim_error().prop_map(|error| ActionOutcome::Failed { error }),
    ]
}

pub fn action_request() -> impl Strategy<Value = ActionRequest> {
    (
        any::<u64>(),
        tab(),
        text(),
        vec(text(), 0..3),
        json(),
        any::<bool>(),
    )
        .prop_map(|(id, tab, action, rows, args, dry_run)| ActionRequest {
            id: RequestId(id),
            tab,
            action,
            rows: rows.into_iter().map(RowId).collect(),
            args,
            dry_run,
        })
}

pub fn tab_info() -> impl Strategy<Value = TabInfo> {
    (
        tab(),
        text(),
        text(),
        vec(surface(), 0..3),
        option::of(text()),
        option::of(text()),
        any::<i32>(),
    )
        .prop_map(
            |(id, title, package, surfaces, icon, shortcut, position)| TabInfo {
                id,
                title,
                package,
                surfaces,
                icon,
                shortcut,
                position,
                parent: None,
                tab_title: None,
                page_title: None,
                schema: vett_protocol::Schema::default(),
                initial_query: String::new(),
                action_labels: std::collections::BTreeMap::new(),
            },
        )
}

pub fn severity() -> impl Strategy<Value = Severity> {
    prop_oneof![
        Just(Severity::Info),
        Just(Severity::Warning),
        Just(Severity::Error)
    ]
}

pub fn diagnostic() -> impl Strategy<Value = Diagnostic> {
    (
        text(),
        option::of(text()),
        option::of(text()),
        option::of(any::<u32>()),
        text(),
        severity(),
    )
        .prop_map(
            |(source, package, file, line, message, severity)| Diagnostic {
                source,
                package,
                file,
                line,
                message,
                severity,
            },
        )
}

pub fn error_code() -> impl Strategy<Value = ErrorCode> {
    prop_oneof![
        Just(ErrorCode::IncompatibleVersion),
        Just(ErrorCode::HandshakeRequired),
        Just(ErrorCode::BadRequest),
        Just(ErrorCode::UnknownMessage),
        Just(ErrorCode::UnknownTab),
        Just(ErrorCode::UnsupportedSurface),
        Just(ErrorCode::Internal),
        Just(ErrorCode::Other),
    ]
}

pub fn client_msg() -> impl Strategy<Value = ClientMsg> {
    prop_oneof![
        hello().prop_map(ClientMsg::Hello),
        tab().prop_map(|tab| ClientMsg::Subscribe { tab }),
        tab().prop_map(|tab| ClientMsg::Unsubscribe { tab }),
        tab().prop_map(|tab| ClientMsg::Resync { tab }),
        action_request().prop_map(ClientMsg::Action),
        (any::<u64>(), text()).prop_map(|(id, t)| ClientMsg::Confirm(Confirm {
            id: RequestId(id),
            token: ConfirmToken(t)
        })),
        any::<u64>().prop_map(|nonce| ClientMsg::Ping { nonce }),
        Just(ClientMsg::Unknown),
    ]
}

pub fn server_msg() -> impl Strategy<Value = ServerMsg> {
    prop_oneof![
        welcome().prop_map(ServerMsg::Welcome),
        (vec(tab_info(), 0..3), any::<u64>())
            .prop_map(|(tabs, rev)| ServerMsg::Catalogue(Catalogue { tabs, rev })),
        snapshot().prop_map(ServerMsg::Snapshot),
        delta().prop_map(ServerMsg::Delta),
        (any::<u64>(), outcome()).prop_map(|(id, outcome)| ServerMsg::ActionResponse(
            ActionResponse {
                id: RequestId(id),
                outcome
            }
        )),
        (text(), json()).prop_map(|(kind, payload)| ServerMsg::Event { kind, payload }),
        vec(diagnostic(), 0..3).prop_map(|diagnostics| ServerMsg::Diagnostics { diagnostics }),
        any::<u64>().prop_map(|nonce| ServerMsg::Pong { nonce }),
        (error_code(), text(), option::of(tab())).prop_map(|(code, message, tab)| {
            ServerMsg::Error(ProtocolError { code, message, tab })
        }),
        Just(ServerMsg::Unknown),
    ]
}
