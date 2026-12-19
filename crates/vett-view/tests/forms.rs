//! Form state: typed values per form id, seen by views, submitted as actions.

mod common;

use common::*;
use serde_json::json;
use vett_protocol::RowOp;
use vett_view::{Effect, FormError, FormField, TabView, ViewError};

const FORM_VIEW: &str = r#"{
  render = function(model, state)
    local f = state.forms.new or {}
    local g = model.forms.new or {}
    return { type = "text", text = tostring(f.title) .. "|" .. tostring(g.title) .. "|" .. tostring(f.draft) }
  end,
  keys = {
    p = { run = function() return { form = { id = "new", values = { title = "prefilled", draft = true } } } end },
    b = { run = function() return { form = { id = "new", values = { labels = 3 } } } end },
    s = { run = function(model, state) return { state = { forms = "ignored", n = 1 } } end },
  },
}"#;

fn text(t: &Toy) -> &str {
    match t {
        Toy::Text { text } => text,
        other => panic!("{other:?}"),
    }
}

fn fields() -> Vec<FormField> {
    serde_json::from_value(json!([
        { "key": "title", "label": "Title", "kind": "text", "required": true },
        { "key": "draft", "label": "Draft", "kind": "check" },
        { "key": "labels", "label": "Labels", "kind": "multi", "options": ["bug", "ui"] },
    ]))
    .unwrap()
}

async fn opened(d: &std::path::Path) -> TabView<Toy> {
    let mut v = open(d, FORM_VIEW, &["a", "b"]).await;
    v.form_declare("new", fields());
    v
}

#[tokio::test]
async fn views_see_form_values_in_state_and_model() {
    let d = tempfile::tempdir().unwrap();
    let mut v = opened(d.path()).await;
    assert_eq!(text(&v.render().await.unwrap()), "nil|nil|nil");
    v.form_set("new", "title", json!("hello")).unwrap();
    v.form_set("new", "draft", json!(false)).unwrap();
    assert_eq!(text(&v.render().await.unwrap()), "hello|hello|false");
    assert_eq!(v.form_values("new")["title"], "hello");
}

#[tokio::test]
async fn form_effects_set_values() {
    let d = tempfile::tempdir().unwrap();
    let mut v = opened(d.path()).await;
    assert_eq!(v.key("p").await.unwrap(), Some(vec![]));
    assert_eq!(text(&v.render().await.unwrap()), "prefilled|prefilled|true");
    // Wrongly typed values are refused as a whole.
    let e = v.key("b").await.unwrap_err();
    assert!(
        matches!(&e, ViewError::Effects { message, .. } if message.contains("expected a list of strings")),
        "{e:?}"
    );
    assert!(!v.form_values("new").contains_key("labels"));
}

#[tokio::test]
async fn views_cannot_overwrite_form_state() {
    let d = tempfile::tempdir().unwrap();
    let mut v = opened(d.path()).await;
    v.form_set("new", "title", json!("kept")).unwrap();
    v.key("s").await.unwrap();
    assert_eq!(v.state(), &json!({ "n": 1 }));
    assert_eq!(text(&v.render().await.unwrap()), "kept|kept|nil");
}

#[tokio::test]
async fn submit_merges_values_under_explicit_args() {
    let d = tempfile::tempdir().unwrap();
    let mut v = opened(d.path()).await;
    v.form_set("new", "title", json!("t")).unwrap();
    v.form_set("new", "labels", json!(["bug"])).unwrap();
    let e = v
        .form_submit(
            "new",
            "create",
            json!({ "title": "override", "kind": "issue" }),
        )
        .unwrap();
    assert_eq!(
        e,
        Effect::Action {
            action: "create".into(),
            rows: vec!["a".into()],
            args: json!({ "title": "override", "labels": ["bug"], "kind": "issue" }),
            dry_run: false,
        }
    );
    // Submitting keeps the values until the shell clears them.
    assert_eq!(v.form_values("new").len(), 2);
    v.form_clear("new");
    assert!(v.form_values("new").is_empty());
}

#[tokio::test]
async fn required_fields_are_refused_at_submit() {
    let d = tempfile::tempdir().unwrap();
    let mut v = opened(d.path()).await;
    let e = v.form_submit("new", "create", json!(null)).unwrap_err();
    assert_eq!(
        e,
        FormError::Required {
            form: "new".into(),
            keys: vec!["title".into()]
        }
    );
    assert_eq!(e.to_string(), "form `new`: required field `title` is empty");
    v.form_set("new", "title", json!("t")).unwrap();
    assert!(v.form_submit("new", "create", json!(null)).is_ok());
}

#[tokio::test]
async fn set_rejects_values_of_the_wrong_kind() {
    let d = tempfile::tempdir().unwrap();
    let mut v = opened(d.path()).await;
    assert!(matches!(
        v.form_set("new", "draft", json!("yes")),
        Err(FormError::Type { .. })
    ));
    assert!(v.form_set("new", "title", json!(1)).is_err());
    assert!(v.form_set("new", "labels", json!(["ui"])).is_ok());
}

#[tokio::test]
async fn forms_survive_deltas_and_snapshots() {
    let d = tempfile::tempdir().unwrap();
    let mut v = opened(d.path()).await;
    v.form_set("new", "title", json!("t")).unwrap();
    v.apply_delta(&delta(1, vec![RowOp::Remove { id: "a".into() }]))
        .unwrap();
    v.apply_snapshot(snap(9, &["x"]));
    assert_eq!(v.form_values("new")["title"], "t");
}

#[tokio::test]
async fn forms_are_per_instance() {
    let d = tempfile::tempdir().unwrap();
    view_pkg(d.path(), "tui", FORM_VIEW);
    let h = host(d.path()).await;
    let mut a: TabView<Toy> = h.open(info(true)).await;
    let b: TabView<Toy> = h.open(info(true)).await;
    a.form_set("new", "title", json!("mine")).unwrap();
    assert!(b.form_values("new").is_empty());
    assert_eq!(text(&b.render().await.unwrap()), "nil|nil|nil");
}
