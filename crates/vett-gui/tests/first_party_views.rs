//! Every first-party `gui` view rendered into the GUI's widget set: through `TabView` (on
//! open, after each of its keys, after clicking each of its buttons) and through the real
//! shell state machine (`vett_gui::scripted::shell::Shell`).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use vett_gui::scripted::launch::Launcher;
use vett_gui::scripted::shell::{Body, Command, HostFactory, Level, Shell};
use vett_gui::scripted::widget::GuiWidget;
use vett_protocol::{
    Catalogue, Column, ModelSnapshot, Row, RuleTag, Schema, ServerMsg, Surface, TabInfo, Tone,
    Value, ValueKind,
};
use vett_view::{Launch, TabView, ViewHost};

/// `(tab, package)` of every first-party tab.
const TABS: &[(&str, &str)] = &[
    ("builds", "builds"),
    ("dashboard", "dashboard"),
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
        parent: None,
        schema: Schema::new(vec![]),
        initial_query: String::new(),
    }
}

async fn host() -> ViewHost {
    let dir = tempfile::tempdir().unwrap();
    let h = ViewHost::builder(Surface::Gui)
        .embedded(vett_packages::first_party())
        .user_dir(&vett_lua::rooted(dir.path()))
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
    v.render().await.unwrap_or_else(|e| panic!("{what}: {e}"))
}

/// Every button in the tree, inside any container: `(label, effect)`.
fn buttons(w: &GuiWidget, out: &mut Vec<(String, Json)>) {
    w.walk(&mut |w| {
        if let GuiWidget::Button { label, effect, .. } = w {
            out.push((label.clone(), effect.clone()));
        }
    });
}

/// The first widget `f` picks.
fn find<'a, T>(w: &'a GuiWidget, f: impl Fn(&'a GuiWidget) -> Option<T>) -> Option<T> {
    let mut found = None;
    w.walk(&mut |x| {
        if found.is_none() {
            found = f(x);
        }
    });
    found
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
            .filter(|k| k.scope != vett_view::Scope::Global)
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

/// Records launches; never starts anything.
#[derive(Default)]
struct NoLaunch(Mutex<Vec<Launch>>);

impl Launcher for NoLaunch {
    fn launch(
        &self,
        l: Launch,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
        self.0.lock().unwrap().push(l);
        Box::pin(async { Ok("launched".to_owned()) })
    }
}

/// The first-party host, built once and shared (it is cheap to clone).
async fn first_party() -> HostFactory {
    let h = host().await;
    Arc::new(move || {
        let h = h.clone();
        Box::pin(async move { h })
    })
}

async fn shell_on(factory: &HostFactory, tab: &str, launcher: Arc<NoLaunch>) -> Shell {
    let tabs = TABS
        .iter()
        .enumerate()
        .map(|(i, (t, p))| TabInfo {
            position: i32::try_from(i).unwrap(),
            parent: None,
            ..info(t, p)
        })
        .collect();
    let mut s = Shell::new(factory.clone(), launcher);
    s.connected(Catalogue { tabs, rev: 1 }, Vec::new()).await;
    s.command(Command::SelectTab(tab.into())).await;
    s.server(ServerMsg::Snapshot(snapshot(tab))).await;
    s
}

/// The frame's body is a tree and no error was toasted.
async fn frame_ok(s: &mut Shell, what: &str) -> GuiWidget {
    let f = s.frame().await;
    let errors: Vec<_> = f
        .toasts
        .iter()
        .filter(|t| t.level == Level::Error)
        .map(|t| t.text.clone())
        .collect();
    assert!(errors.is_empty(), "{what}: {errors:?}");
    match f.body {
        Body::Tree(t) => t,
        other => panic!("{what}: {other:?}"),
    }
}

#[tokio::test]
async fn every_gui_view_runs_in_the_shell() {
    let launcher = Arc::new(NoLaunch::default());
    let f = first_party().await;
    for (tab, _) in TABS {
        let mut s = shell_on(&f, tab, launcher.clone()).await;
        let tree = frame_ok(&mut s, tab).await;
        let keys: Vec<String> = s
            .view(tab)
            .unwrap()
            .key_help()
            .into_iter()
            .filter(|k| k.scope != vett_view::Scope::Global)
            .map(|k| k.key)
            .collect();
        for k in &keys {
            let mut s = shell_on(&f, tab, launcher.clone()).await;
            s.command(Command::Key(k.clone())).await;
            let after = frame_ok(&mut s, &format!("{tab} `{k}`")).await;
            let mut bs = Vec::new();
            buttons(&after, &mut bs);
            for (label, effect) in bs {
                let mut s = shell_on(&f, tab, launcher.clone()).await;
                s.command(Command::Key(k.clone())).await;
                s.frame().await;
                s.command(Command::Button(effect)).await;
                frame_ok(&mut s, &format!("{tab} `{k}` button {label}")).await;
            }
        }
        let mut bs = Vec::new();
        buttons(&tree, &mut bs);
        for (label, effect) in bs {
            let mut s = shell_on(&f, tab, launcher.clone()).await;
            s.frame().await;
            s.command(Command::Button(effect)).await;
            frame_ok(&mut s, &format!("{tab} button {label}")).await;
        }
    }
    assert!(
        !launcher.0.lock().unwrap().is_empty(),
        "some first-party button launches something"
    );
}

#[tokio::test]
async fn prs_detail_pages_switch_by_clicking_their_titles() {
    let launcher = Arc::new(NoLaunch::default());
    let f = first_party().await;
    let mut s = shell_on(&f, "prs", launcher).await;
    let tree = frame_ok(&mut s, "prs").await;
    let (titles, selected, key) = find(&tree, |w| match w {
        GuiWidget::Tabs {
            pages,
            selected,
            select,
        } => Some((
            pages.iter().map(|p| p.title.clone()).collect::<Vec<_>>(),
            *selected,
            select.as_ref().map(|s| s.state_key.clone()),
        )),
        _ => None,
    })
    .expect("the detail has pages");
    assert_eq!(titles, ["Overview", "Checks", "Labels"]);
    assert_eq!((selected, key.as_deref()), (1, Some("page")));
    // The GUI binds no page keys: its titles are clickable.
    let keys = s.view("prs").unwrap().key_help();
    assert!(!keys.iter().any(|k| k.from_view() && k.key == "2"));
    s.command(Command::SelectPage {
        state_key: "page".into(),
        index: 3,
    })
    .await;
    let tree = frame_ok(&mut s, "prs after a click").await;
    let shown = find(&tree, |w| match w {
        GuiWidget::Tabs { selected, .. } => Some(*selected),
        _ => None,
    });
    assert_eq!(shown, Some(3));
    let labels = find(&tree, |w| match w {
        GuiWidget::Kv { pairs } => Some(pairs.iter().map(|p| p.key.clone()).collect::<Vec<_>>()),
        _ => None,
    });
    assert_eq!(labels.unwrap(), ["labels", "milestone"]);
}

#[tokio::test]
async fn milestone_detail_has_a_card_grid() {
    let h = host().await;
    let mut v = open(&h, "milestones", "milestones").await;
    if v.state().get("detail") != Some(&json!(true)) {
        v.key("enter").await.unwrap();
    }
    let tree = render(&v, "milestones").await;
    let cards = find(&tree, |w| match w {
        GuiWidget::Grid {
            children, columns, ..
        } => Some((
            *columns,
            children
                .iter()
                .filter_map(|c| match &*c.0 {
                    GuiWidget::Card { title, .. } => Some(title.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>(),
        )),
        _ => None,
    });
    assert_eq!(
        cards,
        Some((
            4,
            vec![
                "open".into(),
                "closed".into(),
                "overdue".into(),
                "progress".into()
            ]
        ))
    );
}
