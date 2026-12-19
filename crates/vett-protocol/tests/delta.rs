//! `apply` and `diff`: properties and edge cases.

mod common;

use std::collections::BTreeSet;

use common::*;
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::subsequence;
use vett_protocol::*;

/// A snapshot whose ids come from a small shared pool, so two of them overlap.
fn pooled(rev: u64) -> impl Strategy<Value = ModelSnapshot> {
    let pool: Vec<String> = (0..10).map(|i| format!("r{i}")).collect();
    subsequence(pool, 0..=10)
        .prop_flat_map(|ids| {
            let n = ids.len();
            // Few cell variants per id so "unchanged" rows are common.
            (Just(ids), vec(0..3i64, n)).prop_flat_map(|(ids, variants)| {
                let rows: Vec<Row> = ids
                    .into_iter()
                    .zip(variants)
                    .map(|(id, v)| Row::new(id).cell("v", v))
                    .collect();
                Just(rows).prop_shuffle()
            })
        })
        .prop_flat_map(move |rows| {
            (
                Just(rows),
                prop_oneof![Just(vec![]), vec(column(), 1..2)],
                prop_oneof![Just(std::collections::BTreeMap::default()), counts()],
                0u64..3,
                proptest::option::of(model_error()),
            )
        })
        .prop_map(
            move |(rows, columns, rule_counts, total, error)| ModelSnapshot {
                tab: TabId::from("t"),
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

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn apply_diff_yields_new(old in pooled(5), new in pooled(9)) {
        let d = diff(&old, &new).unwrap();
        // The delta survives the wire too.
        let d: ModelDelta = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
        let mut got = old.clone();
        got.apply(&d).unwrap();
        prop_assert_eq!(&got, &new);

        // Minimal-ish bounds.
        let old_ids: BTreeSet<_> = old.rows.iter().map(|r| &r.id).collect();
        let new_ids: BTreeSet<_> = new.rows.iter().map(|r| &r.id).collect();
        let removes = d.ops.iter().filter(|o| matches!(o, RowOp::Remove { .. })).count();
        let upserts = d.ops.iter().filter(|o| matches!(o, RowOp::Upsert { .. })).count();
        let moves = d.ops.iter().filter(|o| matches!(o, RowOp::Move { .. })).count();
        prop_assert_eq!(removes, old_ids.difference(&new_ids).count());
        prop_assert!(upserts <= new.rows.len());
        prop_assert!(moves <= new.rows.len());
    }

    #[test]
    fn diff_of_self_is_empty(s in pooled(1)) {
        let mut next = s.clone();
        next.rev = 2;
        let d = diff(&s, &next).unwrap();
        prop_assert!(d.ops.is_empty());
    }

    #[test]
    fn failed_apply_leaves_snapshot_unchanged(s in pooled(3), ops in vec(row_op(), 1..5)) {
        let mut got = s.clone();
        let d = ModelDelta { tab: s.tab.clone(), base_rev: 3, rev: 4, ops };
        if got.apply(&d).is_err() {
            prop_assert_eq!(got, s);
        } else {
            prop_assert_eq!(got.rev, 4);
        }
    }
}

fn snap(ids: &[&str]) -> ModelSnapshot {
    let mut s = ModelSnapshot::empty("t");
    s.rows = ids.iter().map(|id| Row::new(*id)).collect();
    s
}

fn delta(base_rev: u64, rev: u64, ops: Vec<RowOp>) -> ModelDelta {
    ModelDelta {
        tab: "t".into(),
        base_rev,
        rev,
        ops,
    }
}

#[test]
fn gap_is_detected_and_atomic() {
    let mut s = snap(&["a"]);
    s.rev = 4;
    let before = s.clone();
    let d = delta(5, 6, vec![RowOp::Remove { id: "a".into() }]);
    assert_eq!(s.apply(&d), Err(DeltaError::Gap { have: 4, base: 5 }));
    assert_eq!(s, before);
    let d = delta(3, 6, vec![]);
    assert_eq!(s.apply(&d), Err(DeltaError::Gap { have: 4, base: 3 }));
}

#[test]
fn rev_must_advance() {
    let mut s = snap(&[]);
    assert_eq!(
        s.apply(&delta(0, 0, vec![])),
        Err(DeltaError::NotAdvancing { base: 0, rev: 0 })
    );
    assert!(diff(&s, &s).is_err());
}

#[test]
fn wrong_tab() {
    let mut s = snap(&[]);
    let mut d = delta(0, 1, vec![]);
    d.tab = "other".into();
    assert!(matches!(s.apply(&d), Err(DeltaError::WrongTab { .. })));
    let mut o = snap(&[]);
    o.tab = "other".into();
    o.rev = 1;
    assert!(matches!(diff(&s, &o), Err(DeltaError::WrongTab { .. })));
}

#[test]
fn bad_ops_rejected_atomically() {
    let mut s = snap(&["a", "b"]);
    let before = s.clone();
    let d = delta(
        0,
        1,
        vec![
            RowOp::Remove { id: "a".into() },
            RowOp::Remove { id: "zz".into() },
        ],
    );
    assert_eq!(s.apply(&d), Err(DeltaError::UnknownRow("zz".into())));
    assert_eq!(s, before);
    let d = delta(
        0,
        1,
        vec![RowOp::Move {
            id: "a".into(),
            index: 2,
        }],
    );
    assert_eq!(
        s.apply(&d),
        Err(DeltaError::IndexOutOfRange {
            id: "a".into(),
            index: 2,
            len: 2
        })
    );
    assert_eq!(s, before);
}

#[test]
fn upsert_replaces_in_place_or_appends() {
    let mut s = snap(&["a", "b"]);
    let d = delta(
        0,
        1,
        vec![
            RowOp::Upsert {
                row: Row::new("a").cell("x", 1),
            },
            RowOp::Upsert { row: Row::new("c") },
            RowOp::Move {
                id: "c".into(),
                index: 0,
            },
        ],
    );
    s.apply(&d).unwrap();
    let ids: Vec<_> = s.rows.iter().map(|r| r.id.0.as_str()).collect();
    assert_eq!(ids, ["c", "a", "b"]);
    assert_eq!(s.row(&"a".into()).unwrap().cells["x"], Value::Int(1));
    assert_eq!(s.rev, 1);
}

#[test]
fn duplicate_ids_rejected_by_diff() {
    let a = snap(&["a", "a"]);
    let mut b = snap(&[]);
    b.rev = 1;
    assert_eq!(diff(&a, &b), Err(DeltaError::DuplicateRow("a".into())));
}

#[test]
fn new_row_at_top_is_two_ops() {
    let a = snap(&["a", "b", "c"]);
    let mut b = snap(&["n", "a", "b", "c"]);
    b.rev = 1;
    let d = diff(&a, &b).unwrap();
    assert_eq!(
        d.ops,
        vec![
            RowOp::Upsert { row: Row::new("n") },
            RowOp::Move {
                id: "n".into(),
                index: 0
            }
        ]
    );
}

#[test]
fn moving_first_to_last_is_one_move() {
    let a = snap(&["a", "b", "c", "d", "e"]);
    let mut b = snap(&["b", "c", "d", "e", "a"]);
    b.rev = 1;
    let d = diff(&a, &b).unwrap();
    assert_eq!(
        d.ops,
        vec![RowOp::Move {
            id: "a".into(),
            index: 4
        }]
    );
}
