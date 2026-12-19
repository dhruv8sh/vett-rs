//! Every first-party `gui` view rendered into the GUI's widget set through `TabView`: on
//! open, after each of its keys, and after clicking each of its buttons.
//!
//! vett-gui is a binary, so its widget module is compiled in here by path; the shell state
//! machine (`scripted::shell`) depends on the whole app and cannot be reached from a test.

#![allow(dead_code, reason = "the widget module is compiled in whole")]

#[path = "../src/scripted/widget.rs"]
mod widget;

use serde_json::{Value as Json, json};
use vett_protocol::{
    Column, ModelSnapshot, Row, RuleTag, Schema, Surface, TabInfo, Tone, Value, ValueKind,
};
use vett_view::{TabView, ViewHost};
use widget::GuiWidget;

/// `(tab, package)` of every first-party tab.
const TABS: &[(&str, &str)] = &[
    ("boards", "boards"),
    ("builds", "builds"),
    ("cargo", "cargo"),
    ("dashboard", "dashboard"),
    ("graph", "graph"),
    ("milestone_items", "milestones"),
    ("milestones", "milestones"),
    ("prs", "prs"),
    ("review_runs", "reviews"),
    ("reviews", "reviews"),
    ("settings", "settings"),
    ("tasks", "tasks"),
    ("worktrees", "worktrees"),
];

fn ts(s: &str) -> Value {
    Value::Timestamp(s.parse().unwrap())
}

/// A row carrying the fields the first-party models produce, broadly typed.
fn row(i: i64) -> Row {
    let mut r = Row::new(format!("o/demo#{i}"))
        .cell("slug", format!("task-{i}"))
        .cell("name", format!("task {i}"))
        .cell("title", format!("Title {i}"))
        .cell("project", "demo")
        .cell("repo", "o/demo")
        .cell("number", i)
        .cell("pr", i)
        .cell("issue", format!("o/demo#{i}"))
        .cell("status", "open")
        .cell("state", "open")
        .cell("kind", "issue")
        .cell("priority", "normal")
        .cell("branch", format!("b{i}"))
        .cell("base", "main")
        .cell("worktree", format!("/w/{i}"))
        .cell("path", format!("/w/{i}"))
        .cell("relative", "Cargo.toml")
        .cell("dir", ".")
        .cell("section", "review")
        .cell("key", "review.effort")
        .cell("value", "high")
        .cell("source", "global")
        .cell("scope", "global")
        .cell("author", "ann")
        .cell(
            "url",
            Value::Link {
                label: format!("#{i}"),
                uri: format!("https://github.com/o/demo/pull/{i}"),
            },
        )
        .cell("labels", Value::List(vec!["bug".into()]))
        .cell("updated", ts("2026-12-18T12:00:00Z"))
        .cell("created", ts("2026-12-01T12:00:00Z"));
    r.tag = Some(RuleTag {
        rule: "x".into(),
        label: "X".into(),
        tone: Tone::Warning,
    });
    r
}

fn snapshot(tab: &str) -> ModelSnapshot {
    let rows = vec![row(1), row(2)];
    ModelSnapshot {
        rev: 1,
        columns: vec![Column {
            key: "title".into(),
            title: "title".into(),
            kind: ValueKind::String,
            sortable: true,
            width: None,
        }],
        total: rows.len() as u64,
        rows,
        ..ModelSnapshot::empty(tab)
    }
}

fn info(tab: &str, package: &str) -> TabInfo {
    TabInfo {
        id: tab.into(),
        title: tab.to_owned(),
        package: package.into(),
        surfaces: vec![Surface::Gui],
        icon: None,
        shortcut: None,
        position: 0,
        schema: Schema::new(vec![]),
    }
}

async fn host() -> ViewHost {
    let dir = tempfile::tempdir().unwrap();
    let h = ViewHost::builder(Surface::Gui)
        .embedded(vett_packages::first_party())
        .user_dir(dir.path())
        .build()
        .await;
    let d = h.host().diagnostics();
    assert!(d.is_empty(), "{d:#?}");
    h
}

async fn open(h: &ViewHost, tab: &str, package: &str) -> TabView<GuiWidget> {
    assert_eq!(
        h.view_name(tab).as_deref(),
        Some(format!("{tab}.gui").as_str()),
        "{tab} has a gui view"
    );
    let mut v: TabView<GuiWidget> = h.open(info(tab, package)).await;
    v.apply_snapshot(snapshot(tab));
    v
}

async fn render(v: &TabView<GuiWidget>, what: &str) -> GuiWidget {
    v.render()
        .await
        .unwrap_or_else(|e| panic!("{what}: {e}"))
}

/// Every button in the tree: `(label, effect)`.
fn buttons(w: &GuiWidget, out: &mut Vec<(String, Json)>) {
    match w {
        GuiWidget::Button { label, effect } => out.push((label.clone(), effect.clone())),
        GuiWidget::Col { children, .. } | GuiWidget::Row { children, .. } => {
            for c in children {
                buttons(&c.0, out);
            }
        }
        GuiWidget::Block { child, .. } => buttons(&child.0, out),
        GuiWidget::Split { a, b, .. } => {
            buttons(&a.0, out);
            buttons(&b.0, out);
        }
        _ => {}
    }
}

#[tokio::test]
async fn every_gui_view_renders_and_its_keys_and_buttons_run() {
    let h = host().await;
    for (tab, package) in TABS {
        let v = open(&h, tab, package).await;
        let tree = render(&v, tab).await;
        let keys: Vec<String> = v
            .key_help()
            .into_iter()
            .filter(|k| k.from_view)
            .map(|k| k.key)
            .collect();
        for k in &keys {
            let mut v = open(&h, tab, package).await;
            v.key(k)
                .await
                .unwrap_or_else(|e| panic!("{tab} `{k}`: {e}"));
            // Buttons a key reveals (a wizard's, a detail pane's) run too.
            let after = render(&v, &format!("{tab} after `{k}`")).await;
            let mut bs = Vec::new();
            buttons(&after, &mut bs);
            for (label, effect) in bs {
                let mut v = open(&h, tab, package).await;
                v.key(k).await.unwrap();
                v.run_effects(&format!("button {label}"), &effect)
                    .unwrap_or_else(|e| panic!("{tab} `{k}` button {label}: {e}"));
                render(&v, &format!("{tab} `{k}` button {label}")).await;
            }
        }
        let mut bs = Vec::new();
        buttons(&tree, &mut bs);
        for (label, effect) in bs {
            let mut v = open(&h, tab, package).await;
            v.run_effects(&format!("button {label}"), &effect)
                .unwrap_or_else(|e| panic!("{tab} button {label}: {e}"));
            render(&v, &format!("{tab} after button {label}")).await;
        }
    }
}

#[tokio::test]
async fn gui_buttons_reach_the_model() {
    let h = host().await;
    let v = open(&h, "tasks", "tasks").await;
    let tree = render(&v, "tasks").await;
    let mut bs = Vec::new();
    buttons(&tree, &mut bs);
    let raise = bs
        .iter()
        .find(|(l, _)| l == "Raise")
        .expect("a Raise button");
    assert_eq!(raise.1, json!({ "action": "raise", "rows": ["o/demo#1"] }));
    let mut v = open(&h, "tasks", "tasks").await;
    let e = v.run_effects("button Raise", &raise.1).unwrap();
    assert!(
        matches!(&e[..], [vett_view::Effect::Action { action, .. }] if action == "raise"),
        "{e:?}"
    );
}
