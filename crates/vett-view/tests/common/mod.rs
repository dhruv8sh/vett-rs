//! Toy widgets, package writers and model builders shared by the integration tests.
#![allow(dead_code, reason = "each test binary uses a subset")]

use std::path::Path;

use serde::Deserialize;
use vett_engine::LuauType;
use vett_lua::Limits;
use vett_protocol::{
    Column, Field, FieldKind, ModelDelta, ModelSnapshot, Row, RowOp, Schema, Surface, TabInfo,
    ValueKind,
};
use vett_view::{DefaultView, TabView, ViewHost, ViewModel};

/// A toy widget set.
#[derive(Debug, Clone, PartialEq, Deserialize, LuauType)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Toy {
    Text {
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

/// Writes `<root>/<name>/<file>` for each file.
pub fn write_pkg(root: &Path, name: &str, files: &[(&str, &str)]) {
    for (file, src) in files {
        let p = root.join(name).join(file);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, src).unwrap();
    }
}

/// A package `items` exporting `view_src` (a Luau expression evaluating to the view table)
/// as `items.<surface>`.
pub fn view_pkg(root: &Path, surface: &str, view_src: &str) {
    write_pkg(
        root,
        "items",
        &[
            ("view.luau", &format!("return {view_src}")),
            (
                "init.luau",
                &format!(
                    "local v = require(\"./view\")\nreturn vett.package{{ name = \"items\", version = \"1.0.0\", views = {{ [\"items.{surface}\"] = v }} }}"
                ),
            ),
        ],
    );
}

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
        schema: schema(with_project),
        initial_query: String::new(),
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

pub async fn host_with(dir: &Path, surface: Surface, limits: Limits) -> ViewHost {
    ViewHost::builder(surface)
        .limits(limits)
        .user_dir(&vett_lua::rooted(dir))
        .build()
        .await
}

/// A host over `dir` for the TUI, asserting the packages loaded cleanly.
pub async fn host(dir: &Path) -> ViewHost {
    let h = host_with(dir, Surface::Tui, Limits::default()).await;
    let d = h.host().diagnostics();
    assert!(d.is_empty(), "unexpected diagnostics: {d:#?}");
    h
}

/// An instance over `ids` with the TUI view in `view_src`.
pub async fn open(dir: &Path, view_src: &str, ids: &[&str]) -> TabView<Toy> {
    view_pkg(dir, "tui", view_src);
    let h = host(dir).await;
    let mut v: TabView<Toy> = h.open(info(true)).await;
    v.apply_snapshot(snap(1, ids));
    v
}

/// Renders rows as `text` widgets with their ids.
pub const LIST_VIEW: &str = r#"{
  render = function(model)
    local out = {}
    for _, r in model.rows do table.insert(out, { type = "text", text = r.id }) end
    return { type = "list", children = out }
  end,
}"#;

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
        Toy::Text { text } => vec![text.clone()],
    }
}
