//! Package views through the [`vett_view::View`] seam: rendering, keys, effects, list
//! behaviour and containment.

mod common;

use std::sync::Arc;

use common::*;
use serde_json::json;
use vett_engine::PrimError;
use vett_protocol::{RowOp, Surface};
use vett_view::{Effect, KeyMap, TabView, ViewError, ViewHost, Window};

fn rich() -> Fake {
    let mut f = Fake::new(|i| {
        Ok(text_node(format!(
            "{}:{}:{}",
            i.state["title"].as_str().unwrap_or_default(),
            i.state["count"],
            i.model.shown
        )))
    })
    .keys(
        &[
            ("n", "count"),
            ("d", "delete"),
            ("m", ""),
            ("q", ""),
            ("o", ""),
            ("t", ""),
            ("c", ""),
            ("u", ""),
            ("x", ""),
            ("j", "custom down"),
            ("e", ""),
            ("z", ""),
            ("h", ""),
            ("i", ""),
        ],
        |key, i| {
            Ok(match key {
                "n" => json!({ "state": {
                    "count": i.state["count"].as_u64().unwrap_or(0) + 1,
                    "title": i.state["title"],
                } }),
                "d" => json!({ "action": "delete" }),
                "m" => json!({
                    "action": "merge", "args": { "squash": true }, "rows": ["b"], "dry_run": true,
                }),
                "q" => json!({ "query": "state:closed" }),
                "o" => json!({ "open_tab": "prs" }),
                "t" => json!({ "notify": "hi" }),
                "c" => json!({ "copy": i.model.focused.map(|r| r.id.0.clone()) }),
                "u" => json!({ "open_url": "https://example.com" }),
                "x" => json!({ "acton": "delete" }),
                "j" => json!({ "notify": "custom j" }),
                "h" => json!({ "highlight": "c" }),
                "i" => json!({ "highlight": "gone" }),
                "e" => return Err(PrimError::internal("boom")),
                _ => serde_json::Value::Null,
            })
        },
    );
    f.init = |info| Ok(json!({ "count": 0, "title": info.title }));
    f
}

fn flow() -> Fake {
    let mut f = Fake::new(|i| Ok(text_node(i.state["mode"].as_str().unwrap_or("none")))).keys(
        &[
            ("n", ""),
            ("j", "down and note"),
            ("1", "page 1 (detail only)"),
        ],
        |key, i| {
            Ok(match key {
                "n" => json!({ "state": { "mode": "new" } }),
                "j" => json!({ "notify": "j", "pass": true }),
                _ if i.state["mode"] == "new" => json!({ "state": { "mode": "page1" } }),
                _ => json!({ "pass": true }),
            })
        },
    );
    f.on_result = |_, result| {
        Ok(if result["ok"] == true && result["action"] == "create" {
            json!({ "state": { "mode": "closed" }, "refresh": true })
        } else {
            let error = result["error"].as_str().unwrap_or_default();
            json!({ "notify": format!("failed: {error}") })
        })
    };
    f
}

fn text(t: &Toy) -> &str {
    match t {
        Toy::Text { text } => text,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn renders_the_toy_tree() {
    let v = open(list_view(), &["a", "b", "c"]).await;
    assert_eq!(v.view_name(), Some("items.tui"));
    assert_eq!(ids(&v.render().await.unwrap()), ["a", "b", "c"]);
}

#[tokio::test]
async fn init_sets_state_from_tab_info() {
    let v = open(rich(), &["a", "b"]).await;
    assert_eq!(v.state(), &json!({ "count": 0, "title": "Items" }));
    assert_eq!(text(&v.render().await.unwrap()), "Items:0:2");
}

#[tokio::test]
async fn invalid_trees_name_the_view_and_path() {
    let v = open(
        Fake::new(|_| {
            Ok(json!({ "type": "list", "children": [
                { "type": "text", "text": "ok" },
                { "type": "text", "text": 5 },
            ] }))
        }),
        &["a"],
    )
    .await;
    let e = v.render().await.unwrap_err();
    match &e {
        ViewError::Tree { view, path, .. } => {
            assert_eq!(view, "items.tui");
            assert_eq!(path, "children[1]");
        }
        other => panic!("{other:?}"),
    }
    assert!(
        e.to_text().contains("invalid widget tree"),
        "{}",
        e.to_text()
    );
    assert!(e.to_text().contains("children[1]"));
}

#[tokio::test]
async fn unknown_widget_types_are_tree_errors() {
    let v = open(Fake::new(|_| Ok(json!({ "type": "gauge" }))), &[]).await;
    let e = v.render().await.unwrap_err();
    assert!(matches!(e, ViewError::Tree { .. }), "{e:?}");
    assert!(e.to_string().contains("gauge"), "{e}");
}

#[tokio::test]
async fn state_effects_persist_across_keys_and_renders() {
    let mut v = open(rich(), &["a", "b"]).await;
    assert_eq!(v.key("n").await.unwrap(), Some(vec![]));
    assert_eq!(v.key("n").await.unwrap(), Some(vec![]));
    assert_eq!(v.state()["count"], 2);
    assert_eq!(text(&v.render().await.unwrap()), "Items:2:2");
}

#[tokio::test]
async fn every_effect_kind_reaches_the_frontend() {
    let mut v = open(rich(), &["a", "b"]).await;
    v.apply_snapshot({
        let mut s = snap(2, &["a", "b", "c"]);
        s.rows[2] = row("c", "closed");
        s
    });
    assert_eq!(
        v.key("d").await.unwrap().unwrap(),
        [Effect::Action {
            action: "delete".into(),
            rows: vec!["a".into()],
            args: serde_json::Value::Null,
            dry_run: false
        }]
    );
    assert_eq!(
        v.key("m").await.unwrap().unwrap(),
        [Effect::Action {
            action: "merge".into(),
            rows: vec!["b".into()],
            args: json!({ "squash": true }),
            dry_run: true
        }]
    );
    assert_eq!(
        v.key("o").await.unwrap().unwrap(),
        [Effect::OpenTab("prs".into())]
    );
    assert_eq!(
        v.key("t").await.unwrap().unwrap(),
        [Effect::Notify("hi".into())]
    );
    assert_eq!(
        v.key("c").await.unwrap().unwrap(),
        [Effect::Copy("a".into())]
    );
    assert_eq!(
        v.key("u").await.unwrap().unwrap(),
        [Effect::OpenUrl("https://example.com".into())]
    );
    assert_eq!(v.key("z").await.unwrap().unwrap(), []);
    // The query effect is applied here and also surfaces.
    assert_eq!(
        v.key("q").await.unwrap().unwrap(),
        [Effect::Query("state:closed".into())]
    );
    assert_eq!(v.query(), "state:closed");
    assert_eq!(v.rows().len(), 1);
}

#[tokio::test]
async fn a_view_moves_the_highlight_to_a_row_that_shows() {
    let mut v = open(rich(), &["a", "b", "c"]).await;
    let focused = |v: &TabView<Toy>| v.focused().map(|r| r.id.0.clone());
    assert_eq!(v.key("h").await.unwrap().unwrap(), []);
    assert_eq!(focused(&v).as_deref(), Some("c"));
    // A row that went leaves it where it was.
    assert_eq!(v.key("i").await.unwrap().unwrap(), []);
    assert_eq!(focused(&v).as_deref(), Some("c"));
}

#[tokio::test]
async fn action_rows_default_to_the_selection() {
    let mut v = open(rich(), &["a", "b", "c"]).await;
    v.key("down").await.unwrap();
    v.key("space").await.unwrap();
    v.key("G").await.unwrap();
    v.key("space").await.unwrap();
    let Some(effects) = v.key("d").await.unwrap() else {
        panic!()
    };
    assert!(
        matches!(&effects[0], Effect::Action { rows, .. } if rows == &["b".into(), "c".into()]),
        "{effects:?}"
    );
}

#[tokio::test]
async fn unknown_effects_suggest_the_right_one() {
    let mut v = open(rich(), &["a"]).await;
    let e = v.key("x").await.unwrap_err();
    match &e {
        ViewError::Effects { view, key, message } => {
            assert_eq!((view.as_str(), key.as_str()), ("items.tui", "x"));
            assert!(message.contains("did you mean `action`?"), "{message}");
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn views_override_builtin_keys() {
    let mut v = open(rich(), &["a", "b"]).await;
    assert_eq!(
        v.key("j").await.unwrap().unwrap(),
        [Effect::Notify("custom j".into())]
    );
    assert_eq!(v.cursor(), Some(0));
    v.key("down").await.unwrap();
    assert_eq!(v.cursor(), Some(1));
    let help = v.key_help();
    let j = help.iter().find(|h| h.key == "j").unwrap();
    assert!(j.from_view() && j.help == "custom down");
    assert!(help.iter().any(|h| h.key == "down" && !h.from_view()));
    assert!(help.iter().any(|h| h.key == "d" && h.help == "delete"));
}

#[tokio::test]
async fn what_others_add_comes_after_the_tabs_own_keys() {
    let mut fake = rich();
    let keys = &mut fake.keys;
    let first = keys.keys().next().unwrap().clone();
    keys.get_mut(&first).unwrap().from = Some("build_farm".into());
    let own = keys.len() - 1;
    let help = open(fake, &["a"]).await.key_help();
    assert_eq!(help[own].key, first);
    assert_eq!(help[own].added_by().as_deref(), Some("Build farm"));
    assert!(help[..own].iter().all(|k| k.from.is_none()));
    assert!(!help[own + 1].from_view());
}

#[tokio::test]
async fn builtin_navigation_and_selection() {
    let mut v = open(list_view(), &["a", "b", "c", "d"]).await;
    assert_eq!(v.cursor(), Some(0));
    v.key("j").await.unwrap();
    v.key("j").await.unwrap();
    assert_eq!(v.focused().unwrap().id.0, "c");
    v.key("k").await.unwrap();
    assert_eq!(v.cursor(), Some(1));
    v.key("G").await.unwrap();
    assert_eq!(v.cursor(), Some(3));
    v.key("j").await.unwrap();
    assert_eq!(v.cursor(), Some(3), "stays at the bottom");
    v.key("g").await.unwrap();
    assert_eq!(v.cursor(), Some(0));
    v.key("k").await.unwrap();
    assert_eq!(v.cursor(), Some(0), "stays at the top");
    v.key("pagedown").await.unwrap();
    assert_eq!(v.cursor(), Some(3));
    v.key("pageup").await.unwrap();
    assert_eq!(v.cursor(), Some(0));

    v.key("space").await.unwrap();
    assert!(v.selected().contains(&"a".into()));
    v.key("space").await.unwrap();
    assert!(v.selected().is_empty());
    v.key("ctrl+a").await.unwrap();
    assert_eq!(v.selected().len(), 4);
    v.key("esc").await.unwrap();
    assert!(v.selected().is_empty());
    assert_eq!(v.key("/").await.unwrap(), Some(vec![Effect::FocusQuery]));
    assert_eq!(
        v.key("F12").await.unwrap(),
        None,
        "unbound keys are not handled"
    );
}

#[tokio::test]
async fn keymaps_are_configurable() {
    let mut v = open(list_view(), &["a", "b"]).await;
    v.set_keymap(KeyMap {
        down: vec!["n".into()],
        ..KeyMap::default()
    });
    assert_eq!(v.key("j").await.unwrap(), None);
    v.key("n").await.unwrap();
    assert_eq!(v.cursor(), Some(1));
}

#[tokio::test]
async fn cursor_stays_on_its_row_when_a_row_is_inserted_above() {
    let mut v = open(list_view(), &["a", "b", "c"]).await;
    v.key("j").await.unwrap();
    assert_eq!(v.focused().unwrap().id.0, "b");
    v.apply_delta(&delta(
        1,
        vec![
            RowOp::Upsert {
                row: row("z", "open"),
            },
            RowOp::Move {
                id: "z".into(),
                index: 0,
            },
        ],
    ))
    .unwrap();
    assert_eq!(ids(&v.render().await.unwrap()), ["z", "a", "b", "c"]);
    assert_eq!(v.focused().unwrap().id.0, "b");
    assert_eq!(v.cursor(), Some(2));
}

#[tokio::test]
async fn cursor_keeps_its_index_when_the_focused_row_goes() {
    let mut v = open(list_view(), &["a", "b", "c"]).await;
    v.key("j").await.unwrap();
    v.key("space").await.unwrap();
    v.apply_delta(&delta(1, vec![RowOp::Remove { id: "b".into() }]))
        .unwrap();
    assert_eq!(v.focused().unwrap().id.0, "c");
    assert!(v.selected().is_empty(), "removed rows leave the selection");
    // Removing the last row moves the cursor up.
    v.apply_delta(&delta(2, vec![RowOp::Remove { id: "c".into() }]))
        .unwrap();
    assert_eq!(v.focused().unwrap().id.0, "a");
    v.apply_delta(&delta(3, vec![RowOp::Remove { id: "a".into() }]))
        .unwrap();
    assert_eq!(v.cursor(), None);
    assert!(v.focused().is_none());
}

#[tokio::test]
async fn queries_filter_and_report_problems() {
    let mut v = open(
        Fake::new(|i| {
            let m = &i.model;
            let head = format!(
                "{}|{}|{}/{}",
                m.query,
                m.query_problems.len(),
                m.shown,
                m.total
            );
            Ok(rows_list(Some(head), i))
        }),
        &[],
    )
    .await;
    let mut s = snap(1, &["alpha", "beta", "gamma"]);
    s.rows[1] = row("beta", "closed");
    v.apply_snapshot(s);
    v.set_query("state:closed");
    assert_eq!(v.query_problems().len(), 0);
    assert_eq!(
        ids(&v.render().await.unwrap()),
        ["state:closed|0|1/3", "beta"]
    );
    v.set_query("alp");
    assert_eq!(ids(&v.render().await.unwrap()), ["alp|0|1/3", "alpha"]);
    v.set_query("bogus:1");
    assert_eq!(v.query_problems().len(), 1);
    assert!(
        v.query_problems()[0].message.contains("bogus"),
        "{:?}",
        v.query_problems()
    );
    let r = ids(&v.render().await.unwrap());
    assert!(r[0].starts_with("bogus:1|1|"), "{r:?}");
}

#[tokio::test]
async fn windows_send_only_visible_rows() {
    let mut v = open(
        Fake::new(|i| {
            let m = &i.model;
            let head = format!(
                "{},{},{},{},{}",
                m.window.map_or(0, |w| w.first),
                m.rows.len(),
                m.shown,
                m.cursor.unwrap_or(0),
                m.cursor_in_rows().unwrap_or(0)
            );
            Ok(rows_list(Some(head), i))
        }),
        &["a", "b", "c", "d", "e", "f"],
    )
    .await;
    v.set_window_height(Some(3));
    assert_eq!(
        ids(&v.render().await.unwrap()),
        ["0,3,6,0,0", "a", "b", "c"]
    );
    for _ in 0..4 {
        v.key("j").await.unwrap();
    }
    assert_eq!(v.window(), Some(Window { first: 2, count: 3 }));
    assert_eq!(
        ids(&v.render().await.unwrap()),
        ["2,3,6,4,2", "c", "d", "e"]
    );
    v.key("pagedown").await.unwrap();
    assert_eq!(v.cursor(), Some(5), "pages by the window height");
    v.key("g").await.unwrap();
    assert_eq!(
        ids(&v.render().await.unwrap()),
        ["0,3,6,0,0", "a", "b", "c"]
    );
    // Shrinking the list keeps the window inside it.
    v.key("G").await.unwrap();
    v.apply_snapshot(snap(5, &["a", "b"]));
    assert_eq!(v.window(), Some(Window { first: 0, count: 3 }));
    v.set_window_height(None);
    assert_eq!(v.window(), None);
}

#[tokio::test]
async fn instances_of_a_tab_share_nothing() {
    let h = host(rich());
    let mut a: TabView<Toy> = h.open(info(true)).await;
    let mut b: TabView<Toy> = h.open(info(true)).await;
    a.apply_snapshot(snap(1, &["x", "y"]));
    b.apply_snapshot(snap(1, &["x", "y"]));
    a.key("n").await.unwrap();
    a.key("down").await.unwrap();
    a.key("space").await.unwrap();
    a.set_query("y");
    assert_eq!(a.state()["count"], 1);
    assert_eq!(b.state()["count"], 0);
    assert_eq!(b.cursor(), Some(0));
    assert!(b.selected().is_empty());
    assert_eq!(b.query(), "");
    assert_eq!(text(&a.render().await.unwrap()), "Items:1:1");
    assert_eq!(text(&b.render().await.unwrap()), "Items:0:2");
}

#[tokio::test]
async fn a_gap_asks_for_a_resync() {
    let mut v = open(list_view(), &["a"]).await;
    let e = v
        .apply_delta(&delta(5, vec![RowOp::Remove { id: "a".into() }]))
        .unwrap_err();
    assert!(
        matches!(e, vett_protocol::DeltaError::Gap { have: 1, base: 5 }),
        "{e:?}"
    );
    assert!(v.needs_resync());
    assert_eq!(v.rows().len(), 1, "the model is unchanged");
    // Further deltas are refused until a snapshot arrives.
    assert!(v.apply_delta(&delta(1, vec![])).is_err());
    v.apply_snapshot(snap(6, &["a", "b"]));
    assert!(!v.needs_resync());
    v.apply_delta(&delta(6, vec![RowOp::Remove { id: "a".into() }]))
        .unwrap();
    assert_eq!(ids(&v.render().await.unwrap()), ["b"]);
}

#[tokio::test]
async fn a_surface_without_a_view_gets_the_default_table() {
    let source = Arc::new(Views::new(Surface::Tui).with("items", list_view()));
    let h = ViewHost::with_source(Surface::Gui, source);
    let mut v: TabView<Toy> = h.open(info(true)).await;
    v.apply_snapshot(snap(1, &["a", "b"]));
    assert_eq!(v.view_name(), None);
    assert_eq!(
        v.render().await.unwrap(),
        Toy::Table {
            columns: vec!["name".into()],
            rows: vec!["a".into(), "b".into()]
        }
    );
    // Built-in keys still work.
    v.key("j").await.unwrap();
    assert_eq!(v.cursor(), Some(1));
    assert!(v.key_help().iter().all(|k| !k.from_view()));
}

#[tokio::test]
async fn render_errors_are_contained() {
    let mut v = open(rich(), &["a"]).await;
    let e = v.key("e").await.unwrap_err();
    assert!(
        matches!(&e, ViewError::Call { phase, .. } if phase == "key `e`"),
        "{e:?}"
    );
    assert!(e.to_text().contains("boom"), "{}", e.to_text());
    // The instance still works.
    assert_eq!(text(&v.render().await.unwrap()), "Items:0:1");
}

#[tokio::test]
async fn init_failures_show_on_render() {
    let mut f = Fake::new(|_| Ok(text_node("x")));
    f.init = |_| Err(PrimError::internal("no init"));
    let v = open(f, &[]).await;
    let e = v.render().await.unwrap_err();
    assert!(
        matches!(&e, ViewError::Call { phase, .. } if phase == "init"),
        "{e:?}"
    );
    assert!(e.to_text().contains("no init"));
}

#[tokio::test]
async fn any_key_name_binds_and_sees_the_state() {
    let mut f = Fake::new(|i| Ok(text_node(i.state["n"].to_string()))).keys(
        &[(".", "repeat"), ("ctrl+.", "")],
        |key, i| {
            Ok(match key {
                "." => json!({ "state": { "n": i.state["n"].as_u64().unwrap_or(0) + 1 } }),
                _ => json!({ "notify": format!("dot {}", i.state["n"]) }),
            })
        },
    );
    f.init = |_| Ok(json!({ "n": 1 }));
    let mut v = open(f, &["a"]).await;
    assert_eq!(text(&v.render().await.unwrap()), "1");
    assert_eq!(v.key(".").await.unwrap(), Some(vec![]));
    assert_eq!(text(&v.render().await.unwrap()), "2");
    assert_eq!(
        v.key("ctrl+.").await.unwrap().unwrap(),
        [Effect::Notify("dot 2".into())]
    );
    assert!(
        v.key_help()
            .iter()
            .any(|h| h.key == "." && h.help == "repeat")
    );
}

#[tokio::test]
async fn pass_runs_the_builtin_too_and_on_result_reacts() {
    let mut v = open(flow(), &["a", "b"]).await;
    let before = v.cursor();
    let fx = v.key("j").await.unwrap().unwrap();
    assert_eq!(fx, vec![Effect::Notify("j".into())]);
    assert_ne!(v.cursor(), before, "pass = true also moved the cursor");
    // Passing a key with no built-in and no effects leaves it to the frontend.
    assert_eq!(v.key("1").await.unwrap(), None);
    v.key("n").await.unwrap();
    assert_eq!(text(&v.render().await.unwrap()), "new");
    assert_eq!(v.key("1").await.unwrap(), Some(Vec::new()));
    assert_eq!(text(&v.render().await.unwrap()), "page1");
    v.key("n").await.unwrap();
    let fx = v
        .on_result(json!({"action": "create", "ok": true, "value": 1}))
        .await
        .unwrap();
    assert_eq!(fx, vec![Effect::Refresh]);
    assert_eq!(text(&v.render().await.unwrap()), "closed");
    let fx = v
        .on_result(json!({"action": "create", "ok": false, "error": "nope"}))
        .await
        .unwrap();
    assert_eq!(fx, vec![Effect::Notify("failed: nope".into())]);
}

#[tokio::test]
async fn views_without_on_result_ignore_results() {
    let mut v = open(rich(), &["a"]).await;
    assert_eq!(
        v.on_result(json!({"action": "x", "ok": true}))
            .await
            .unwrap(),
        vec![]
    );
}
