//! Form state: typed values per form id, seen by views, submitted as actions.

mod common;

use common::*;
use serde_json::json;
use vett_protocol::RowOp;
use vett_view::{Effect, FormError, FormField, TabView, ViewError};

fn form_view() -> Fake {
    Fake::new(|i| {
        let show = |v: &serde_json::Value| match v {
            serde_json::Value::Null => "none".to_owned(),
            serde_json::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let f = &i.forms["new"];
        Ok(text_node(format!(
            "{}|{}",
            show(&f["title"]),
            show(&f["draft"])
        )))
    })
    .keys(&[("p", ""), ("b", ""), ("s", "")], |key, _| {
        Ok(match key {
            "p" => json!({ "form": { "id": "new", "values": { "title": "prefilled", "draft": true } } }),
            "b" => json!({ "form": { "id": "new", "values": { "labels": 3 } } }),
            _ => json!({ "state": { "n": 1 } }),
        })
    })
}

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

async fn opened() -> TabView<Toy> {
    let mut v = open(form_view(), &["a", "b"]).await;
    v.form_declare("new", fields());
    v
}

#[tokio::test]
async fn views_see_form_values() {
    let mut v = opened().await;
    assert_eq!(text(&v.render().await.unwrap()), "none|none");
    v.form_set("new", "title", json!("hello")).unwrap();
    v.form_set("new", "draft", json!(false)).unwrap();
    assert_eq!(text(&v.render().await.unwrap()), "hello|false");
    assert_eq!(v.form_values("new")["title"], "hello");
}

#[tokio::test]
async fn form_effects_set_values() {
    let mut v = opened().await;
    assert_eq!(v.key("p").await.unwrap(), Some(vec![]));
    assert_eq!(text(&v.render().await.unwrap()), "prefilled|true");
    // Wrongly typed values are refused as a whole.
    let e = v.key("b").await.unwrap_err();
    assert!(
        matches!(&e, ViewError::Effects { message, .. } if message.contains("expected a list of strings")),
        "{e:?}"
    );
    assert!(!v.form_values("new").contains_key("labels"));
}

#[tokio::test]
async fn a_state_effect_leaves_form_values_alone() {
    let mut v = opened().await;
    v.form_set("new", "title", json!("kept")).unwrap();
    v.key("s").await.unwrap();
    assert_eq!(v.state(), &json!({ "n": 1 }));
    assert_eq!(text(&v.render().await.unwrap()), "kept|none");
}

#[tokio::test]
async fn submit_merges_values_under_explicit_args() {
    let mut v = opened().await;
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
    let mut v = opened().await;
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
    let mut v = opened().await;
    assert!(matches!(
        v.form_set("new", "draft", json!("yes")),
        Err(FormError::Type { .. })
    ));
    assert!(v.form_set("new", "title", json!(1)).is_err());
    assert!(v.form_set("new", "labels", json!(["ui"])).is_ok());
}

#[tokio::test]
async fn forms_survive_deltas_and_snapshots() {
    let mut v = opened().await;
    v.form_set("new", "title", json!("t")).unwrap();
    v.apply_delta(&delta(1, vec![RowOp::Remove { id: "a".into() }]))
        .unwrap();
    v.apply_snapshot(snap(9, &["x"]));
    assert_eq!(v.form_values("new")["title"], "t");
}

#[tokio::test]
async fn forms_are_per_instance() {
    let h = host(form_view());
    let mut a: TabView<Toy> = h.open(info(true)).await;
    let b: TabView<Toy> = h.open(info(true)).await;
    a.form_set("new", "title", json!("mine")).unwrap();
    assert!(b.form_values("new").is_empty());
    assert_eq!(text(&b.render().await.unwrap()), "none|none");
}
