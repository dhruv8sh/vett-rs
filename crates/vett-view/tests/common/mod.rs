//! Toy widgets, package views and model builders shared by the integration tests.
#![allow(dead_code, reason = "each test binary uses a subset")]

use serde::Deserialize;
use serde_json::{Value as Json, json};
use vett_protocol::{
    Column, Field, FieldKind, ModelDelta, ModelSnapshot, Row, RowOp, Schema, Surface, TabInfo,
    ValueKind,
};
use vett_view::{DefaultView, TabView, ViewHost, ViewInput, ViewModel};

/// A toy widget set.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Toy {
    Text {
        text: String,
    },
    Empty {
        text: String,
    },
    List {
        children: Vec<Toy>,
    },
    Table {
        columns: Vec<String>,
        rows: Vec<String>,
    },
}

impl DefaultView for Toy {
    fn table(m: &ViewModel<'_>) -> Self {
        Toy::Table {
            columns: m.columns.iter().map(|c| c.key.clone()).collect(),
            rows: m.rows.iter().map(|r| r.id.0.clone()).collect(),
        }
    }
}

pub use vett_view::testing::{Fake, Views};

pub fn schema(with_project: bool) -> Schema {
    let mut f = vec![
        Field::new("name", FieldKind::Text).text(),
        Field::new(
            "state",
            FieldKind::Enum {
                values: vec!["open".into(), "closed".into()],
                is: true,
            },
        ),
    ];
    if with_project {
        f.push(Field::new("project", FieldKind::Text));
    }
    Schema::new(f)
}

pub fn info(with_project: bool) -> TabInfo {
    TabInfo {
        id: "items".into(),
        title: "Items".into(),
        package: "items".into(),
        surfaces: vec![Surface::Tui],
        icon: None,
        shortcut: None,
        position: 0,
        parent: None,
        tab_title: None,
        page_title: None,
        schema: schema(with_project),
        initial_query: String::new(),
        action_labels: std::collections::BTreeMap::new(),
    }
}

pub fn row(id: &str, state: &str) -> Row {
    Row::new(id).cell("name", id).cell("state", state)
}

/// A snapshot of rows `ids`, all open.
pub fn snap(rev: u64, ids: &[&str]) -> ModelSnapshot {
    ModelSnapshot {
        rev,
        columns: vec![Column {
            key: "name".into(),
            title: "Name".into(),
            kind: ValueKind::String,
            sortable: true,
            width: None,
            cut_middle: false,
        }],
        rows: ids.iter().map(|i| row(i, "open")).collect(),
        total: ids.len() as u64,
        ..ModelSnapshot::empty("items")
    }
}

pub fn delta(base: u64, ops: Vec<RowOp>) -> ModelDelta {
    ModelDelta {
        tab: "items".into(),
        base_rev: base,
        rev: base + 1,
        ops,
    }
}

/// A TUI host whose `items` tab is drawn by `view`.
pub fn host(view: Fake) -> ViewHost {
    Views::new(Surface::Tui).with("items", view).host()
}

/// An instance over `ids` with the TUI view `view`.
pub async fn open(view: Fake, ids: &[&str]) -> TabView<Toy> {
    let mut v: TabView<Toy> = host(view).open(info(true)).await;
    v.apply_snapshot(snap(1, ids));
    v
}

pub fn text_node(text: impl Into<String>) -> Json {
    json!({ "type": "text", "text": text.into() })
}

/// A list of text widgets: `head`, then the ids of the rows shown.
pub fn rows_list(head: Option<String>, input: &ViewInput<'_>) -> Json {
    let children: Vec<Json> = head
        .into_iter()
        .chain(input.model.rows.iter().map(|r| r.id.0.clone()))
        .map(text_node)
        .collect();
    json!({ "type": "list", "children": children })
}

/// Renders rows as `text` widgets with their ids.
pub fn list_view() -> Fake {
    Fake::new(|i| Ok(rows_list(None, i)))
}

pub fn ids(t: &Toy) -> Vec<String> {
    match t {
        Toy::List { children } => children
            .iter()
            .map(|c| match c {
                Toy::Text { text } => text.clone(),
                other => panic!("{other:?}"),
            })
            .collect(),
        Toy::Table { rows, .. } => rows.clone(),
        Toy::Text { text } | Toy::Empty { text } => vec![text.clone()],
    }
}
