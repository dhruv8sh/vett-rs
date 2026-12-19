//! Random key sequences, queries and model changes never panic, and the cursor stays in
//! bounds.

mod common;

use common::*;
use proptest::prelude::*;
use vett_protocol::{RowOp, Surface};
use vett_view::{Builtin, TabView, ViewHost};

#[derive(Debug, Clone)]
enum Step {
    Key(Builtin),
    Query(String),
    Focus(Vec<String>),
    Height(Option<usize>),
    Remove(usize),
    Insert(String, usize),
    Snapshot(Vec<String>),
}

fn step() -> impl Strategy<Value = Step> {
    prop_oneof![
        4 => (0..Builtin::ALL.len()).prop_map(|i| Step::Key(Builtin::ALL[i])),
        1 => prop_oneof![Just(""), Just("state:open"), Just("r1"), Just("bad:"), Just("sort:name")]
            .prop_map(|s| Step::Query(s.to_owned())),
        1 => prop::collection::vec(prop_oneof![Just("p0"), Just("P1")], 0..2)
            .prop_map(|v| Step::Focus(v.into_iter().map(str::to_owned).collect())),
        1 => prop::option::of(1usize..6).prop_map(Step::Height),
        1 => (0usize..20).prop_map(Step::Remove),
        1 => ("r[0-9]{1,2}", 0usize..20).prop_map(|(id, at)| Step::Insert(id, at)),
        1 => prop::collection::vec("r[0-9]{1,2}", 0..12).prop_map(Step::Snapshot),
    ]
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

fn check(v: &TabView<Toy>) {
    let n = v.rows().len();
    match v.cursor() {
        None => assert_eq!(n, 0),
        Some(c) => assert!(c < n, "cursor {c} of {n}"),
    }
    let m = v.model();
    if let Some(w) = m.window {
        assert!(m.rows.len() <= w.count);
        if let Some(c) = m.cursor {
            assert!(
                c >= w.first && c < w.first + w.count,
                "cursor {c} outside {w:?}"
            );
        }
    }
    assert!(v.selected().iter().all(|id| v.snapshot().row(id).is_some()));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn random_sequences_keep_the_cursor_in_bounds(steps in prop::collection::vec(step(), 0..60)) {
        let rt = runtime();
        let h = rt.block_on(ViewHost::builder(Surface::Tui).build());
        let mut v: TabView<Toy> = rt.block_on(h.open(info(true)));
        let mut s = snap(1, &["r1", "r2", "r3"]);
        for (i, r) in s.rows.iter_mut().enumerate() {
            r.cells.insert("project".into(), format!("p{}", i % 2).as_str().into());
        }
        v.apply_snapshot(s);
        check(&v);
        for st in steps {
            match st {
                Step::Key(b) => { v.builtin(b); }
                Step::Query(q) => v.set_query(q),
                Step::Focus(f) => v.set_focus(f),
                Step::Height(h) => v.set_window_height(h),
                Step::Remove(i) => {
                    let snap = v.snapshot().clone();
                    if let Some(r) = snap.rows.get(i) {
                        v.apply_delta(&delta(snap.rev, vec![RowOp::Remove { id: r.id.clone() }])).unwrap();
                    }
                }
                Step::Insert(id, at) => {
                    let snap = v.snapshot().clone();
                    if snap.row(&id.as_str().into()).is_none() {
                        let at = at.min(snap.rows.len());
                        v.apply_delta(&delta(snap.rev, vec![
                            RowOp::Upsert { row: row(&id, "open") },
                            RowOp::Move { id: id.as_str().into(), index: at },
                        ])).unwrap();
                    }
                }
                Step::Snapshot(ids) => {
                    let mut ids: Vec<&str> = ids.iter().map(String::as_str).collect();
                    ids.sort_unstable();
                    ids.dedup();
                    let rev = v.snapshot().rev + 1;
                    v.apply_snapshot(snap(rev, &ids));
                }
            }
            check(&v);
            let _ = rt.block_on(v.render());
        }
    }
}
