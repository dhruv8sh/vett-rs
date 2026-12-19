//! The frontend's project focus, applied together with each instance's query.

mod common;

use common::*;
use vett_protocol::{ModelSnapshot, Row, Value};
use vett_view::TabView;

const FOCUS_VIEW: &str = r#"{ render = function(m)
  local out = { { type = "text", text = table.concat(m.focus, ",") } }
  for _, r in m.rows do table.insert(out, { type = "text", text = r.id }) end
  return { type = "list", children = out } end }"#;

fn projects() -> ModelSnapshot {
    let mut s = snap(1, &[]);
    s.rows = vec![
        row("a1", "open").cell("project", "Alpha"),
        row("b1", "closed").cell("project", "beta"),
        row("a2", "closed").cell("project", "alpha"),
        row("none", "open"),
        Row::new("null")
            .cell("name", "null")
            .cell("state", "open")
            .cell("project", Value::Null),
    ];
    s
}

async fn opened(with_project: bool) -> (tempfile::TempDir, TabView<Toy>) {
    let d = tempfile::tempdir().unwrap();
    view_pkg(d.path(), "tui", FOCUS_VIEW);
    let h = host(d.path()).await;
    let mut v: TabView<Toy> = h.open(info(with_project)).await;
    v.apply_snapshot(projects());
    (d, v)
}

#[tokio::test]
async fn empty_focus_shows_every_project() {
    let (_d, v) = opened(true).await;
    assert_eq!(
        ids(&v.render().await.unwrap()),
        ["", "a1", "b1", "a2", "none", "null"]
    );
}

#[tokio::test]
async fn focus_matches_case_insensitively_and_keeps_projectless_rows() {
    let (_d, mut v) = opened(true).await;
    v.set_focus(vec!["ALPHA".into()]);
    assert_eq!(
        ids(&v.render().await.unwrap()),
        ["ALPHA", "a1", "a2", "none", "null"]
    );
    v.set_focus(vec!["alpha".into(), "Beta".into()]);
    assert_eq!(v.rows().len(), 5);
    v.set_focus(vec!["gamma".into()]);
    assert_eq!(ids(&v.render().await.unwrap()), ["gamma", "none", "null"]);
}

#[tokio::test]
async fn focus_combines_with_the_query() {
    let (_d, mut v) = opened(true).await;
    v.set_focus(vec!["alpha".into()]);
    v.set_query("state:closed");
    assert_eq!(ids(&v.render().await.unwrap()), ["alpha", "a2"]);
    v.set_focus(vec![]);
    assert_eq!(ids(&v.render().await.unwrap()), ["", "b1", "a2"]);
}

#[tokio::test]
async fn focus_is_ignored_without_a_project_field() {
    let (_d, mut v) = opened(false).await;
    v.set_focus(vec!["gamma".into()]);
    assert_eq!(v.rows().len(), 5);
    assert_eq!(v.focus(), ["gamma"]);
    // Still passed to the view.
    assert_eq!(ids(&v.render().await.unwrap())[0], "gamma");
}

#[tokio::test]
async fn focus_keeps_the_cursor_on_its_row() {
    let (_d, mut v) = opened(true).await;
    v.key("G").await.unwrap();
    v.key("k").await.unwrap();
    v.key("k").await.unwrap();
    assert_eq!(v.focused().unwrap().id.0, "a2");
    v.set_focus(vec!["alpha".into()]);
    assert_eq!(v.focused().unwrap().id.0, "a2");
    assert_eq!(v.cursor(), Some(1));
}

#[tokio::test]
async fn select_all_respects_focus() {
    let (_d, mut v) = opened(true).await;
    v.set_focus(vec!["beta".into()]);
    v.key("ctrl+a").await.unwrap();
    assert_eq!(v.selected().len(), 3);
    assert!(!v.selected().contains(&"a1".into()));
}
