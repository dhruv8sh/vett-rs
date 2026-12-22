//! Luau views in real packages: rendering, keys, effects, list behaviour and containment.

mod common;

use std::time::Duration;

use common::*;
use serde_json::json;
use vett_lua::Limits;
use vett_protocol::{RowOp, Surface};
use vett_view::{Effect, KeyMap, TabView, ViewError, Window};

const RICH: &str = r#"{
  init = function(info) return { count = 0, title = info.title } end,
  render = function(model)
    return { type = "text", text = model.state.title .. ":" .. model.state.count .. ":" .. model.shown }
  end,
  keys = {
    n = { help = "count", run = function(model)
      return { state = { count = model.state.count + 1, title = model.state.title } }
    end },
    d = { help = "delete", run = function() return { action = "delete" } end },
    m = { run = function() return { action = "merge", args = { squash = true }, rows = { "b" }, dry_run = true } end },
    q = { run = function() return { query = "state:closed" } end },
    o = { run = function() return { open_tab = "prs" } end },
    t = { run = function() return { notify = "hi" } end },
    c = { run = function(model) return { copy = model.focused.id } end },
    u = { run = function() return { open_url = "https://example.com" } end },
    x = { run = function() return { acton = "delete" } end },
    j = { help = "custom down", run = function() return { notify = "custom j" } end },
    e = { run = function() error("boom") end },
    z = { run = function() return nil end },
  },
}"#;

fn text(t: &Toy) -> &str {
    match t {
        Toy::Text { text } => text,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn renders_the_toy_tree() {
    let d = tempfile::tempdir().unwrap();
    let v = open(d.path(), LIST_VIEW, &["a", "b", "c"]).await;
    assert_eq!(v.view_name(), Some("items.tui"));
    assert_eq!(ids(&v.render().await.unwrap()), ["a", "b", "c"]);
}

#[tokio::test]
async fn init_sets_state_from_tab_info() {
    let d = tempfile::tempdir().unwrap();
    let v = open(d.path(), RICH, &["a", "b"]).await;
    assert_eq!(v.state(), &json!({ "count": 0, "title": "Items" }));
    assert_eq!(text(&v.render().await.unwrap()), "Items:0:2");
}

#[tokio::test]
async fn invalid_trees_name_the_view_and_path() {
    let d = tempfile::tempdir().unwrap();
    let v = open(
        d.path(),
        r#"{ render = function() return { type = "list", children = { { type = "text", text = "ok" }, { type = "text", text = 5 } } } end }"#,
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
    let d = tempfile::tempdir().unwrap();
    let v = open(
        d.path(),
        r#"{ render = function() return { type = "gauge" } end }"#,
        &[],
    )
    .await;
    let e = v.render().await.unwrap_err();
    assert!(matches!(e, ViewError::Tree { .. }), "{e:?}");
    assert!(e.to_string().contains("gauge"), "{e}");
}

#[tokio::test]
async fn state_effects_persist_across_keys_and_renders() {
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), RICH, &["a", "b"]).await;
    assert_eq!(v.key("n").await.unwrap(), Some(vec![]));
    assert_eq!(v.key("n").await.unwrap(), Some(vec![]));
    assert_eq!(v.state()["count"], 2);
    assert_eq!(text(&v.render().await.unwrap()), "Items:2:2");
}

#[tokio::test]
async fn every_effect_kind_reaches_the_frontend() {
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), RICH, &["a", "b"]).await;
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
async fn action_rows_default_to_the_selection() {
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), RICH, &["a", "b", "c"]).await;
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), RICH, &["a"]).await;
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), RICH, &["a", "b"]).await;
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
async fn builtin_navigation_and_selection() {
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), LIST_VIEW, &["a", "b", "c", "d"]).await;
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), LIST_VIEW, &["a", "b"]).await;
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), LIST_VIEW, &["a", "b", "c"]).await;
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), LIST_VIEW, &["a", "b", "c"]).await;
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(
        d.path(),
        r#"{ render = function(m)
            local out = { { type = "text", text = m.query .. "|" .. #m.query_problems .. "|" .. m.shown .. "/" .. m.total } }
            for _, r in m.rows do table.insert(out, { type = "text", text = r.id }) end
            return { type = "list", children = out } end }"#,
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(
        d.path(),
        r#"{ render = function(m)
            local out = { { type = "text", text = m.window.first .. "," .. m.window.count .. "," .. m.shown .. "," .. m.cursor .. "," .. m.cursor_row } }
            for _, r in m.rows do table.insert(out, { type = "text", text = r.id }) end
            return { type = "list", children = out } end }"#,
        &["a", "b", "c", "d", "e", "f"],
    )
    .await;
    v.set_window_height(Some(3));
    assert_eq!(
        ids(&v.render().await.unwrap()),
        ["1,3,6,1,1", "a", "b", "c"]
    );
    for _ in 0..4 {
        v.key("j").await.unwrap();
    }
    assert_eq!(v.window(), Some(Window { first: 2, count: 3 }));
    assert_eq!(
        ids(&v.render().await.unwrap()),
        ["3,3,6,5,3", "c", "d", "e"]
    );
    v.key("pagedown").await.unwrap();
    assert_eq!(v.cursor(), Some(5), "pages by the window height");
    v.key("g").await.unwrap();
    assert_eq!(
        ids(&v.render().await.unwrap()),
        ["1,3,6,1,1", "a", "b", "c"]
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
    let d = tempfile::tempdir().unwrap();
    view_pkg(d.path(), "tui", RICH);
    let h = host(d.path()).await;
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), LIST_VIEW, &["a"]).await;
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
    let d = tempfile::tempdir().unwrap();
    view_pkg(d.path(), "tui", LIST_VIEW);
    let h = host_with(d.path(), Surface::Gui, Limits::default()).await;
    assert_eq!(h.view_name("items"), None);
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), RICH, &["a"]).await;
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
async fn runaway_views_hit_the_budget_and_stay_contained() {
    let d = tempfile::tempdir().unwrap();
    view_pkg(
        d.path(),
        "tui",
        r#"{ render = function(m) if m.state.spin then while true do end end return { type = "text", text = "fine" } end,
             init = function() return { spin = true } end }"#,
    );
    let h = host_with(
        d.path(),
        Surface::Tui,
        Limits {
            instructions: 100_000,
            timeout: Duration::from_secs(5),
            ..Limits::default()
        },
    )
    .await;
    let v: TabView<Toy> = h.open(info(true)).await;
    let e = v.render().await.unwrap_err();
    match &e {
        ViewError::Call { error, phase, .. } => {
            assert_eq!(phase, "render");
            assert_eq!(error.kind, vett_engine::ErrKind::Budget, "{error}");
        }
        other => panic!("{other:?}"),
    }
    assert_ne!(e.to_text(), "");
}

#[tokio::test]
async fn init_failures_show_on_render() {
    let d = tempfile::tempdir().unwrap();
    let v = open(
        d.path(),
        r#"{ init = function() error("no init") end, render = function() return { type = "text", text = "x" } end }"#,
        &[],
    )
    .await;
    let e = v.render().await.unwrap_err();
    assert!(
        matches!(&e, ViewError::Call { phase, .. } if phase == "init"),
        "{e:?}"
    );
    assert!(e.to_text().contains("no init"));
}

#[tokio::test]
async fn views_cannot_reach_daemon_primitives() {
    let d = tempfile::tempdir().unwrap();
    let v = open(
        d.path(),
        r#"{ render = function() return { type = "text", text = tostring(vett.pr) } end,
             keys = { p = { run = function() return { notify = vett.pr.list() } end } } }"#,
        &["a"],
    )
    .await;
    assert_eq!(text(&v.render().await.unwrap()), "nil");
    let mut v = v;
    let e = v.key("p").await.unwrap_err();
    let msg = e.to_text();
    assert!(msg.contains("attempt to index nil"), "{msg}");
}

#[tokio::test]
async fn views_can_use_the_view_primitives() {
    let d = tempfile::tempdir().unwrap();
    let v = open(
        d.path(),
        r#"{ render = function()
            local now = vett.view.now()
            return { type = "list", children = {
              { type = "text", text = now },
              { type = "text", text = vett.view.format_age({ at = now }) },
              { type = "text", text = vett.view.format_age({ at = "2000-01-01T00:00:00Z" }) },
            } } end }"#,
        &[],
    )
    .await;
    let out = ids(&v.render().await.unwrap());
    assert!(out[0].parse::<jiff::Timestamp>().is_ok(), "{out:?}");
    assert_eq!(out[1], "just now");
    assert!(out[2].ends_with("y ago"), "{out:?}");
}

#[tokio::test]
async fn untrusted_project_views_do_not_load() {
    let root = tempfile::tempdir().unwrap();
    view_pkg(&root.path().join(".vett/lua"), "tui", LIST_VIEW);
    let cfg = tempfile::tempdir().unwrap();
    let mut trust = vett_lua::TrustStore::load(cfg.path().join("trust.json")).unwrap();
    let h = project_host(root.path(), &trust).await;
    assert_eq!(h.view_name("items"), None);
    let v: TabView<Toy> = h.open(info(true)).await;
    assert!(matches!(v.render().await.unwrap(), Toy::Table { .. }));

    trust
        .trust(root.path(), vett_engine::Caps::empty(), vec![])
        .unwrap();
    let h = project_host(root.path(), &trust).await;
    assert_eq!(h.view_name("items").as_deref(), Some("items.tui"));
}

async fn project_host(root: &std::path::Path, trust: &vett_lua::TrustStore) -> vett_view::ViewHost {
    vett_view::ViewHost::builder(Surface::Tui)
        .project(root, trust)
        .build()
        .await
}

#[tokio::test]
async fn render_and_keys_get_model_and_state_as_two_arguments() {
    let d = tempfile::tempdir().unwrap();
    let mut v = open(
        d.path(),
        r#"{
          init = function() return { n = 1 } end,
          render = function(model, state)
            return { type = "text", text = state.n .. "/" .. model.state.n }
          end,
          keys = {
            ["."] = { help = "repeat", run = function(model, state) return { state = { n = state.n + 1 } } end },
            ["ctrl+."] = { run = function(model, state) return { notify = "dot " .. model.state.n } end },
          },
        }"#,
        &["a"],
    )
    .await;
    assert_eq!(text(&v.render().await.unwrap()), "1/1");
    assert_eq!(v.key(".").await.unwrap(), Some(vec![]));
    assert_eq!(text(&v.render().await.unwrap()), "2/2");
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
async fn dashed_view_names_are_not_views() {
    let d = tempfile::tempdir().unwrap();
    write_pkg(
        d.path(),
        "items",
        &[(
            "init.luau",
            r#"return vett.package{ name = "items", version = "1.0.0", views = { ["items-tui"] = { render = function() return { type = "text", text = "x" } end } } }"#,
        )],
    );
    let h = host(d.path()).await;
    assert_eq!(h.view_name("items"), None);
}

const FLOW: &str = r#"{
  render = function(model, state) return { type = "text", text = tostring(state.mode) } end,
  keys = {
    n = { run = function() return { state = { mode = "new" } } end },
    j = { help = "down and note", run = function() return { notify = "j", pass = true } end },
    ["1"] = { help = "page 1 (detail only)", run = function(model, state)
      if state.mode == "new" then return { state = { mode = "page1" } } end
      return { pass = true }
    end },
  },
  on_result = function(model, state, result)
    if result.ok and result.action == "create" then return { state = { mode = "closed" }, refresh = true } end
    return { notify = "failed: " .. tostring(result.error) }
  end,
}"#;

#[tokio::test]
async fn pass_runs_the_builtin_too_and_on_result_reacts() {
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), FLOW, &["a", "b"]).await;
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
    let d = tempfile::tempdir().unwrap();
    let mut v = open(d.path(), RICH, &["a"]).await;
    assert_eq!(
        v.on_result(json!({"action": "x", "ok": true}))
            .await
            .unwrap(),
        vec![]
    );
}
