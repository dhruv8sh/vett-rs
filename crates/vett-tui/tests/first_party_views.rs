//! The first-party tab views (`crates/vett-packages/lua/*/tui.luau` and `gui.luau`): each
//! tab opened over a realistic snapshot, rendered to a terminal buffer, every key run, and
//! every wizard driven from its open key through its form to the model action it submits.
//!
//! The GUI views are checked as JSON trees against the spec vocabulary: vett-gui is a binary
//! and exports no widget type to deserialize into.

#![allow(clippy::too_many_lines, reason = "one test per tab, tables of cases")]

use std::borrow::Cow;
use std::collections::BTreeMap;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use serde::Deserialize;
use serde_json::{Map, Value as Json, json};
use vett_engine::LuauType;
use vett_protocol::{
    Column, ModelSnapshot, Row, RuleTag, Schema, Surface, TabInfo, Tone as WireTone, Value,
    ValueKind,
};
use vett_tui::scripted::form::FormUi;
use vett_tui::scripted::render::{self, Ctx, Drawn};
use vett_tui::scripted::widget::TuiWidget;
use vett_view::{DefaultView, Effect, FormField, Launch, TabView, ViewHost, ViewModel};

// ------------------------------------------------------------------ harness

const W: u16 = 160;
const H: u16 = 48;

fn now() -> jiff::Timestamp {
    "2026-12-19T12:00:00Z".parse().unwrap()
}

fn ts(s: &str) -> Value {
    Value::Timestamp(s.parse().unwrap())
}

fn list(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::from(*s)).collect())
}

fn tag(rule: &str, label: &str, tone: WireTone) -> RuleTag {
    RuleTag {
        rule: rule.into(),
        label: label.into(),
        tone,
    }
}

fn col(key: &str, title: &str, kind: ValueKind) -> Column {
    Column {
        key: key.into(),
        title: title.into(),
        kind,
        sortable: true,
        width: None,
    }
}

/// Columns of `(key, title)`, all strings (the renderer formats cells by their value).
fn cols(c: &[(&str, &str)]) -> Vec<Column> {
    c.iter()
        .map(|(k, t)| col(k, t, ValueKind::String))
        .collect()
}

fn snapshot(
    tab: &str,
    columns: Vec<Column>,
    rows: Vec<Row>,
    counts: &[(&str, u64)],
) -> ModelSnapshot {
    ModelSnapshot {
        rev: 1,
        columns,
        total: rows.len() as u64,
        rows,
        rule_counts: counts.iter().map(|(k, n)| ((*k).to_owned(), *n)).collect(),
        ..ModelSnapshot::empty(tab)
    }
}

fn info(tab: &str, package: &str, surface: Surface) -> TabInfo {
    TabInfo {
        id: tab.into(),
        title: tab.to_owned(),
        package: package.into(),
        surfaces: vec![surface],
        icon: None,
        shortcut: None,
        position: 0,
        schema: Schema::new(vec![]),
    }
}

async fn host(surface: Surface) -> ViewHost {
    let dir = tempfile::tempdir().unwrap();
    let host = ViewHost::builder(surface)
        .embedded(vett_packages::first_party())
        .user_dir(&vett_lua::rooted(dir.path()))
        .build()
        .await;
    let diags = host.host().diagnostics();
    assert!(
        diags.is_empty(),
        "first-party packages load cleanly: {diags:#?}"
    );
    host
}

/// A TUI instance of `tab` (from `package`) over `snap`.
async fn open(tab: &str, package: &str, snap: &ModelSnapshot) -> TabView<TuiWidget> {
    let host = host(Surface::Tui).await;
    assert_eq!(
        host.view_name(tab).as_deref(),
        Some(format!("{tab}.tui").as_str()),
        "{tab} has a tui view"
    );
    let mut v: TabView<TuiWidget> = host.open(info(tab, package, Surface::Tui)).await;
    v.apply_snapshot(snap.clone());
    v
}

/// Renders the view and draws it; returns the tree and the screen text.
async fn screen(v: &TabView<TuiWidget>) -> (TuiWidget, String) {
    let tree = match v.render().await {
        Ok(t) => t,
        Err(e) => panic!("render: {e}"),
    };
    let model = v.model();
    let keys = v.key_help();
    let values: BTreeMap<String, Map<String, Json>> = tree
        .forms()
        .iter()
        .filter_map(|f| match f {
            TuiWidget::Form { id, .. } => Some((id.clone(), v.form_values(id))),
            _ => None,
        })
        .collect();
    let ui = FormUi::default();
    let cx = Ctx {
        model: &model,
        keys: &keys,
        values: &values,
        ui: &ui,
        root: &tree,
        now: now(),
    };
    let mut buf = Buffer::empty(Rect::new(0, 0, W, H));
    let mut drawn = Drawn::default();
    render::render(&tree, buf.area, &mut buf, &cx, &mut drawn);
    terminal_colors_only(&buf);
    let text = (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n");
    (tree, text)
}

/// Every cell uses the terminal's own palette: named colours or the default, never a fixed
/// RGB or indexed colour, and never a painted background (badges and the cursor reverse).
fn terminal_colors_only(buf: &Buffer) {
    use ratatui::style::Color;
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let c = &buf[(x, y)];
            assert_eq!(c.bg, Color::Reset, "painted background at ({x}, {y})");
            assert!(
                !matches!(c.fg, Color::Rgb(..) | Color::Indexed(_)),
                "fixed colour {:?} at ({x}, {y})",
                c.fg
            );
        }
    }
}

fn has(screen: &str, wanted: &[&str]) {
    for w in wanted {
        assert!(screen.contains(w), "`{w}` not on screen:\n{screen}");
    }
}

/// Presses `key`; it must be bound (by the view or a built-in) and run cleanly.
async fn press(v: &mut TabView<TuiWidget>, key: &str) -> Vec<Effect> {
    match v.key(key).await {
        Ok(Some(e)) => e,
        Ok(None) => panic!("`{key}` is not bound"),
        Err(e) => panic!("`{key}`: {e}"),
    }
}

/// The one action among `effects`: `(name, rows, args)`.
fn action(effects: &[Effect]) -> (String, Vec<String>, Json) {
    let found: Vec<_> = effects
        .iter()
        .filter_map(|e| match e {
            Effect::Action {
                action, rows, args, ..
            } => Some((
                action.clone(),
                rows.iter().map(|r| r.0.clone()).collect::<Vec<_>>(),
                args.clone(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(found.len(), 1, "one action in {effects:?}");
    found.into_iter().next().unwrap()
}

fn launch(effects: &[Effect]) -> Launch {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::Launch(l) => Some(l.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no launch in {effects:?}"))
}

fn notice(effects: &[Effect]) -> String {
    effects
        .iter()
        .find_map(|e| match e {
            Effect::Notify(t) => Some(t.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no notice in {effects:?}"))
}

fn state(v: &TabView<TuiWidget>, key: &str) -> Json {
    v.state().get(key).cloned().unwrap_or(Json::Null)
}

/// Submits form `id` as the shell does: declares its fields, keeps initial values, sets
/// `values`, and returns the action it submits.
async fn submit(v: &mut TabView<TuiWidget>, id: &str, values: &Json) -> Effect {
    let (tree, _) = screen(v).await;
    let Some(TuiWidget::Form { fields, submit, .. }) = tree
        .forms()
        .into_iter()
        .find(|f| matches!(f, TuiWidget::Form { id: i, .. } if i == id))
        .cloned()
    else {
        panic!("no form `{id}` in {tree:#?}")
    };
    v.form_declare(
        id,
        fields
            .iter()
            .map(|f| FormField {
                key: f.key.clone(),
                kind: f.kind.into(),
                required: f.required,
            })
            .collect(),
    );
    let set = v.form_values(id);
    for f in &fields {
        if !set.contains_key(&f.key)
            && let Some(init) = &f.value
        {
            v.form_set(id, &f.key, init.clone()).unwrap();
        }
    }
    for (k, val) in values.as_object().unwrap() {
        assert!(
            fields.iter().any(|f| &f.key == k),
            "form `{id}` has no field `{k}`"
        );
        v.form_set(id, k, val.clone())
            .unwrap_or_else(|e| panic!("{id}.{k}: {e}"));
    }
    v.form_submit(
        id,
        &submit.action,
        submit.args.clone().unwrap_or(Json::Null),
    )
    .unwrap_or_else(|e| panic!("submit `{id}`: {e}"))
}

/// Every key the view binds runs cleanly on a fresh instance over `snap` (cursor on the
/// first row); returns `(key, effects)`.
async fn every_key(
    tab: &str,
    package: &str,
    snap: &ModelSnapshot,
) -> BTreeMap<String, Vec<Effect>> {
    let v = open(tab, package, snap).await;
    let keys: Vec<String> = v
        .key_help()
        .into_iter()
        .filter(|k| k.from_view)
        .map(|k| k.key)
        .collect();
    assert!(!keys.is_empty(), "{tab} binds keys");
    let mut out = BTreeMap::new();
    for k in keys {
        let mut v = open(tab, package, snap).await;
        // A key may pass to the shell (`Ok(None)`) in the view's current mode.
        let e = v
            .key(&k)
            .await
            .unwrap_or_else(|e| panic!("{tab} `{k}`: {e}"))
            .unwrap_or_default();
        // Whatever the key opened still renders.
        screen(&v).await;
        out.insert(k, e);
    }
    out
}

// ------------------------------------------------------------------ the GUI views

/// A GUI tree as JSON, checked against the spec vocabulary by [`check_gui`].
#[derive(Debug, Deserialize)]
#[serde(transparent)]
struct GuiTree(Json);

impl LuauType for GuiTree {
    fn luau_type() -> Cow<'static, str> {
        Cow::Borrowed("any")
    }
}

impl DefaultView for GuiTree {
    fn table(_: &ViewModel<'_>) -> Self {
        GuiTree(json!({ "type": "table" }))
    }
}

/// Widget types and their fields (spec table, plus the GUI's `button` and `link`).
fn gui_fields(t: &str) -> Option<&'static [&'static str]> {
    Some(match t {
        "col" | "row" => &["children", "sizes", "gap"],
        "block" => &["child", "title", "border", "tone"],
        "split" => &["dir", "ratio", "a", "b"],
        "table" => &["columns", "show_tags", "empty"],
        "list" => &["items", "cursor"],
        "text" => &["text", "tone", "bold", "dim", "wrap"],
        "spans" => &["spans"],
        "badge" => &["text", "tone"],
        "kv" => &["pairs"],
        "progress" => &["value", "label"],
        "tree" => &["nodes", "cursor"],
        "form" => &["id", "fields", "submit"],
        "hints" => &[],
        "markdown" | "empty" => &["text"],
        "button" => &["label", "effect"],
        "link" => &["text", "url"],
        "grid" => &["children", "columns", "gap", "row_height"],
        "tabs" => &["pages", "selected", "select"],
        "scroll" => &["child", "offset", "max_height"],
        "card" => &["title", "value", "subtitle", "tone", "child"],
        "sidebar" => &["side", "main", "width", "position"],
        "overlay" => &["child", "top", "width", "height", "title"],
        "spacer" => &["size"],
        _ => return None,
    })
}

fn check_gui(w: &Json, path: &str) {
    let o = w
        .as_object()
        .unwrap_or_else(|| panic!("{path}: not a widget: {w}"));
    let t = o
        .get("type")
        .and_then(Json::as_str)
        .unwrap_or_else(|| panic!("{path}: no type: {w}"));
    let fields = gui_fields(t).unwrap_or_else(|| panic!("{path}: unknown widget `{t}`"));
    for k in o.keys() {
        assert!(
            k == "type" || fields.contains(&k.as_str()),
            "{path}: `{t}` has no field `{k}`"
        );
    }
    let tone_ok = |v: Option<&Json>| {
        v.is_none_or(|t| {
            matches!(
                t.as_str(),
                Some("info" | "success" | "warning" | "danger" | "muted")
            )
        })
    };
    assert!(tone_ok(o.get("tone")), "{path}: bad tone in {w}");
    match t {
        "col" | "row" => {
            for (i, c) in o["children"].as_array().into_iter().flatten().enumerate() {
                check_gui(c, &format!("{path}.{t}[{i}]"));
            }
        }
        "block" | "scroll" => check_gui(&o["child"], &format!("{path}.{t}")),
        "grid" => {
            for (i, c) in o["children"].as_array().into_iter().flatten().enumerate() {
                check_gui(c, &format!("{path}.grid[{i}]"));
            }
        }
        "tabs" => {
            for (i, p) in o["pages"].as_array().into_iter().flatten().enumerate() {
                check_gui(&p["child"], &format!("{path}.tabs[{i}]"));
            }
        }
        "card" => {
            if let Some(c) = o.get("child") {
                check_gui(c, &format!("{path}.card"));
            }
        }
        "sidebar" => {
            check_gui(&o["side"], &format!("{path}.side"));
            check_gui(&o["main"], &format!("{path}.main"));
        }
        "overlay" => {
            check_gui(&o["child"], &format!("{path}.child"));
            check_gui(&o["top"], &format!("{path}.top"));
        }
        "split" => {
            check_gui(&o["a"], &format!("{path}.a"));
            check_gui(&o["b"], &format!("{path}.b"));
        }
        "button" => {
            let e = o["effect"].as_object().unwrap();
            for k in e.keys() {
                assert!(
                    vett_view::EFFECT_KEYS.contains(&k.as_str()),
                    "{path}: button effect `{k}`"
                );
            }
        }
        "form" => {
            for f in o["fields"].as_array().unwrap() {
                assert!(
                    matches!(
                        f["kind"].as_str(),
                        Some("text" | "secret" | "select" | "check" | "multi")
                    ),
                    "{path}: field kind in {f}"
                );
            }
        }
        _ => {}
    }
}

/// Opens the GUI view of `tab`, renders it, and renders again after each of `keys`.
async fn gui(tab: &str, package: &str, snap: &ModelSnapshot, keys: &[&str]) {
    let host = host(Surface::Gui).await;
    assert_eq!(
        host.view_name(tab).as_deref(),
        Some(format!("{tab}.gui").as_str()),
        "{tab} has a gui view"
    );
    let mut v: TabView<GuiTree> = host.open(info(tab, package, Surface::Gui)).await;
    v.apply_snapshot(snap.clone());
    let tree = v
        .render()
        .await
        .unwrap_or_else(|e| panic!("gui {tab}: {e}"));
    check_gui(&tree.0, tab);
    for k in keys {
        v.key(k)
            .await
            .unwrap_or_else(|e| panic!("gui {tab} `{k}`: {e}"));
        let tree = v
            .render()
            .await
            .unwrap_or_else(|e| panic!("gui {tab} after `{k}`: {e}"));
        check_gui(&tree.0, &format!("{tab} after `{k}`"));
    }
}

// ------------------------------------------------------------------ tasks

fn tasks_snapshot() -> ModelSnapshot {
    let task = |id: &str, slug: &str, status: &str, priority: &str, wt: Option<&str>| {
        let mut r = Row::new(id)
            .cell("slug", slug)
            .cell("name", format!("{slug} work"))
            .cell("project", "vett")
            .cell("repo", "o/vett")
            .cell("status", status)
            .cell("kind", "dev")
            .cell("priority", priority)
            .cell("branch", format!("vett/{slug}"))
            .cell("base", "main")
            .cell("updated", ts("2026-12-18T12:00:00Z"));
        if let Some(wt) = wt {
            r = r.cell("worktree", wt);
        }
        r
    };
    let mut urgent = task(
        "t1",
        "fix-login",
        "in_progress",
        "urgent",
        Some("/w/fix-login"),
    );
    urgent.tag = Some(tag("urgent", "Urgent", WireTone::Danger));
    urgent.prompt = Some("Fix the login".into());
    let docs = task("t2", "docs", "planned", "normal", None).cell("pr", 12_i64);
    snapshot(
        "tasks",
        cols(&[
            ("priority", "!"),
            ("slug", "task"),
            ("project", "project"),
            ("status", "state"),
            ("kind", "kind"),
            ("branch", "branch"),
            ("worktree", "worktree"),
        ]),
        vec![urgent, docs],
        &[("urgent", 1)],
    )
}

#[tokio::test]
async fn tasks_view() {
    let snap = tasks_snapshot();
    let mut v = open("tasks", "tasks", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "tasks (2)",
            "fix-login",
            "in_progress",
            "vett/fix-login",
            "Urgent 1",
        ],
    );

    // enter: the detail pane.
    press(&mut v, "enter").await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "Task: fix-login",
            "/w/fix-login",
            "base main",
            "Fix the login",
        ],
    );

    // Every key runs.
    let keys = every_key("tasks", "tasks", &snap).await;
    for k in [
        "enter", "esc", "n", "l", "L", "t", "c", "x", "A", "+", "-", "S", "p", "y",
    ] {
        assert!(keys.contains_key(k), "tasks binds `{k}`");
    }
    assert_eq!(action(&keys["+"]).0, "raise");
    assert_eq!(action(&keys["-"]).0, "lower");
    assert_eq!(
        action(&keys["A"]),
        ("abandon".into(), vec!["t1".into()], Json::Null)
    );
    assert_eq!(
        launch(&keys["t"]),
        Launch::Terminal {
            path: "/w/fix-login".into()
        }
    );
    assert_eq!(
        launch(&keys["c"]),
        Launch::Editor {
            path: "/w/fix-login".into()
        }
    );
    assert!(matches!(&keys["y"][..], [Effect::Copy(b)] if b == "vett/fix-login"));

    // l: an agent session in the worktree, recorded as launched.
    let (name, rows, args) = action(&keys["l"]);
    assert_eq!((name.as_str(), rows), ("launch", vec!["t1".to_owned()]));
    assert_eq!(args["terminal"], "default");
    assert_eq!(
        launch(&keys["l"]),
        Launch::Agent {
            path: "/w/fix-login".into(),
            task: Some("fix-login".into()),
            prompt: Some("Fix the login".into()),
            mode: None,
            effort: None,
            model: None,
        }
    );

    // A task without a worktree: l records the launch only; t says why not.
    let mut v = open("tasks", "tasks", &snap).await;
    press(&mut v, "j").await;
    let e = press(&mut v, "l").await;
    assert_eq!(action(&e).0, "launch");
    assert!(!e.iter().any(|e| matches!(e, Effect::Launch(_))));
    assert!(notice(&press(&mut v, "t").await).contains("no worktree"));
    // p on a task with a PR says so.
    assert!(notice(&press(&mut v, "p").await).contains("#12"));
}

#[tokio::test]
async fn tasks_wizards() {
    let snap = tasks_snapshot();

    // n: new task.
    let mut v = open("tasks", "tasks", &snap).await;
    press(&mut v, "n").await;
    assert_eq!(state(&v, "mode"), "new_task");
    let (_, s) = screen(&v).await;
    has(&s, &["New task", "name", "priority", "Create"]);
    let e = submit(
        &mut v,
        "new_task",
        &json!({ "name": "add search", "base": "auto" }),
    )
    .await;
    let (name, _, args) = action(&[e]);
    assert_eq!(name, "create");
    assert_eq!(args["name"], "add search");
    assert_eq!(args["project"], "vett");
    assert_eq!(args["priority"], "normal");
    assert_eq!(args["base"], "auto");
    press(&mut v, "esc").await;
    assert_eq!(state(&v, "mode"), Json::Null);
    let (tree, _) = screen(&v).await;
    assert_eq!(tree.forms().len(), 0);

    // L: launch with options; submit records, l in the wizard launches with them.
    let mut v = open("tasks", "tasks", &snap).await;
    press(&mut v, "L").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Launch fix-login", "prompt", "effort"]);
    let e = submit(
        &mut v,
        "launch",
        &json!({ "mode": "auto", "effort": "high", "mentions": "@src/lib.rs" }),
    )
    .await;
    let (name, rows, args) = action(&[e]);
    assert_eq!((name.as_str(), rows), ("launch", vec!["t1".to_owned()]));
    assert_eq!(
        (args["mode"].clone(), args["effort"].clone()),
        (json!("auto"), json!("high"))
    );
    let e = press(&mut v, "l").await;
    let Launch::Agent { mode, effort, .. } = launch(&e) else {
        panic!("{e:?}")
    };
    assert_eq!(
        (mode.as_deref(), effort.as_deref()),
        (Some("auto"), Some("high"))
    );
    assert_eq!(action(&e).2["mentions"], json!(["@src/lib.rs"]));
    assert_eq!(state(&v, "mode"), Json::Null, "launching closes the wizard");

    // x: delete, asking what to remove.
    let mut v = open("tasks", "tasks", &snap).await;
    press(&mut v, "x").await;
    let e = submit(&mut v, "delete", &json!({ "delete_branch": true })).await;
    let (name, rows, args) = action(&[e]);
    assert_eq!((name.as_str(), rows), ("delete", vec!["t1".to_owned()]));
    assert_eq!(
        args,
        json!({ "remove_worktree": true, "delete_branch": true, "force": false })
    );

    // S: status.
    let mut v = open("tasks", "tasks", &snap).await;
    press(&mut v, "S").await;
    let e = submit(&mut v, "status", &json!({ "status": "blocked" })).await;
    assert_eq!(action(&[e]).2, json!({ "status": "blocked" }));

    // p: open a pull request.
    let mut v = open("tasks", "tasks", &snap).await;
    press(&mut v, "p").await;
    let e = submit(&mut v, "open_pr", &json!({ "draft": true })).await;
    let (name, _, args) = action(&[e]);
    assert_eq!(name, "open_pr");
    assert_eq!(args["base"], "main");
    assert_eq!(args["draft"], true);
}

#[tokio::test]
async fn tasks_gui() {
    gui(
        "tasks",
        "tasks",
        &tasks_snapshot(),
        &["enter", "n", "L", "x", "S", "p", "esc"],
    )
    .await;
}

// ------------------------------------------------------------------ more tabs

// ---- reviews

fn reviews_snapshot() -> ModelSnapshot {
    let req = |n: i64, title: &str, ci: &str, conflict: bool| {
        Row::new(format!("o/demo#{n}"))
            .cell("pr", format!("o/demo#{n}"))
            .cell("project", "demo")
            .cell("repo", "o/demo")
            .cell("number", n)
            .cell("title", title)
            .cell("author", "alice")
            .cell("stage", "ready")
            .cell("branch", format!("feat-{n}"))
            .cell("base", "main")
            .cell("ci", ci)
            .cell("conflict", conflict)
            .cell(
                "checks",
                if conflict {
                    "conflict ✘ CI"
                } else {
                    "✔ CI"
                },
            )
            .cell("labels", list(&["bug"]))
            .cell("review", "")
            .cell("updated", ts("2026-12-18T12:00:00Z"))
            .cell("url", format!("https://github.com/o/demo/pull/{n}"))
    };
    let mut one = req(5, "Fix flaky login", "failure", true);
    one.tag = Some(tag("ci_failing", "CI failing", WireTone::Danger));
    snapshot(
        "reviews",
        cols(&[
            ("pr", "PR"),
            ("title", "title"),
            ("checks", "checks"),
            ("author", "author"),
        ]),
        vec![one, req(6, "Add search", "success", false)],
        &[("ci_failing", 1), ("conflict", 1)],
    )
}

fn runs_snapshot() -> ModelSnapshot {
    let run = |id: &str, state: &str| {
        Row::new(id)
            .cell("short_id", &id[..4])
            .cell("pr", "o/demo#5")
            .cell("project", "demo")
            .cell("title", "Fix flaky login")
            .cell("state", state)
            .cell("effort", "high")
            .cell("url", "https://github.com/o/demo/pull/5")
    };
    let drafted = run("r300", "drafted")
        .cell("verdict", "request_changes")
        .cell("summary", "Needs a test")
        .cell("comments", 2_i64)
        .cell(
            "draft_comments",
            list(&["a.rs:3 major: x", "b.rs:9 nit: y"]),
        )
        .cell("included", list(&["a.rs:3 major: x"]));
    snapshot(
        "review_runs",
        cols(&[
            ("short_id", "id"),
            ("pr", "PR"),
            ("state", "state"),
            ("effort", "effort"),
        ]),
        vec![
            drafted,
            run("r301", "failed").cell("reason", "agent crashed"),
            run("r302", "running"),
        ],
        &[("drafted", 1), ("failed", 1), ("running", 1)],
    )
}

#[tokio::test]
async fn reviews_view() {
    let snap = reviews_snapshot();
    let mut v = open("reviews", "reviews", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "reviews (2)",
            "o/demo#5",
            "Fix flaky login",
            "CI failing 1",
            "Conflict 1",
        ],
    );
    press(&mut v, "v").await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &["PR status: o/demo#5", "merge conflicts", "feat-5 → main"],
    );

    let keys = every_key("reviews", "reviews", &snap).await;
    for k in ["enter", "v", "esc", "s", "o", "m", "L", "J", "y"] {
        assert!(keys.contains_key(k), "reviews binds `{k}`");
    }
    assert!(
        matches!(&keys["o"][..], [Effect::OpenUrl(u)] if u == "https://github.com/o/demo/pull/5")
    );
    assert!(matches!(&keys["J"][..], [Effect::OpenTab(t)] if t == "review_runs"));
    assert!(matches!(&keys["y"][..], [Effect::Copy(b)] if b == "feat-5"));

    // s: the start wizard, on the selection.
    let mut v = open("reviews", "reviews", &snap).await;
    press(&mut v, "ctrl+a").await;
    press(&mut v, "s").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Start 2 reviews", "effort", "agents"]);
    let e = submit(&mut v, "start", &json!({ "effort": "high", "agents": "2" })).await;
    let (name, rows, args) = action(&[e]);
    assert_eq!(name, "start");
    assert_eq!(rows, vec!["o/demo#5".to_owned(), "o/demo#6".to_owned()]);
    assert_eq!(
        args,
        json!({ "effort": "high", "agents": "2", "force_over_cap": false })
    );

    // m / L.
    let mut v = open("reviews", "reviews", &snap).await;
    press(&mut v, "m").await;
    let e = submit(&mut v, "milestone", &json!({ "milestone": "v1.0" })).await;
    assert_eq!(action(&[e]).0, "milestone");
    press(&mut v, "esc").await;
    press(&mut v, "L").await;
    let e = submit(&mut v, "labels", &json!({ "add": "p1", "remove": "bug" })).await;
    let (name, rows, args) = action(&[e]);
    assert_eq!(
        (name.as_str(), rows),
        ("labels", vec!["o/demo#5".to_owned()])
    );
    assert_eq!(args, json!({ "add": "p1", "remove": "bug" }));
}

#[tokio::test]
async fn review_runs_view() {
    let snap = runs_snapshot();
    let v = open("review_runs", "reviews", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "review_runs (3)",
            "r300",
            "drafted",
            "Ready to post 1",
            "Failed 1",
        ],
    );

    let keys = every_key("review_runs", "reviews", &snap).await;
    for k in ["enter", "esc", "P", "c", "D", "x", "R", "d", "v", "o", "K"] {
        assert!(keys.contains_key(k), "review_runs binds `{k}`");
    }
    assert_eq!(
        action(&keys["P"]),
        ("post".into(), vec!["r300".into()], Json::Null)
    );
    assert_eq!(action(&keys["D"]).0, "delete");
    assert_eq!(action(&keys["d"]).0, "delete");
    assert!(
        notice(&keys["c"]).contains("drafted"),
        "a drafted run cannot be cancelled"
    );
    assert!(notice(&keys["R"]).contains("drafted"));
    assert!(matches!(&keys["K"][..], [Effect::OpenTab(t)] if t == "reviews"));

    // The failed run: R retries; the running one: c cancels.
    let mut v = open("review_runs", "reviews", &snap).await;
    press(&mut v, "j").await;
    assert_eq!(
        action(&press(&mut v, "R").await),
        ("retry".into(), vec!["r301".into()], Json::Null)
    );
    press(&mut v, "enter").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Review r301", "agent crashed"]);
    press(&mut v, "j").await;
    assert_eq!(action(&press(&mut v, "c").await).0, "cancel");

    // enter on a drafted run: the draft editor.
    let mut v = open("review_runs", "reviews", &snap).await;
    press(&mut v, "enter").await;
    assert_eq!(state(&v, "mode"), "draft");
    let (_, s) = screen(&v).await;
    has(
        &s,
        &["Draft of r300", "verdict", "a.rs:3 major: x", "Save draft"],
    );
    press(&mut v, "v").await;
    assert_eq!(v.form_values("draft")["verdict"], "approve");
    let e = submit(
        &mut v,
        "draft",
        &json!({ "summary": "LGTM", "include": ["a.rs:3 major: x", "b.rs:9 nit: y"] }),
    )
    .await;
    let (name, rows, args) = action(&[e]);
    assert_eq!(
        (name.as_str(), rows),
        ("edit_draft", vec!["r300".to_owned()])
    );
    assert_eq!(args["verdict"], "approve");
    assert_eq!(args["summary"], "LGTM");
    assert_eq!(args["include"].as_array().unwrap().len(), 2);
    press(&mut v, "esc").await;
    assert_eq!(state(&v, "mode"), Json::Null);
}

#[tokio::test]
async fn reviews_gui() {
    gui(
        "reviews",
        "reviews",
        &reviews_snapshot(),
        &["enter", "s", "m", "L", "esc"],
    )
    .await;
    gui(
        "review_runs",
        "reviews",
        &runs_snapshot(),
        &["enter", "v", "esc", "j", "enter"],
    )
    .await;
}

// ---- prs

fn prs_snapshot() -> ModelSnapshot {
    let pr = |n: i64, title: &str| {
        Row::new(format!("o/vett#{n}"))
            .cell("project", "vett")
            .cell("repo", "o/vett")
            .cell("number", n)
            .cell("title", title)
            .cell("author", "me")
            .cell("stage", "ready")
            .cell("branch", format!("vett/b{n}"))
            .cell("base", "main")
            .cell("url", format!("https://github.com/o/vett/pull/{n}"))
            .cell("updated", ts("2026-12-18T12:00:00Z"))
    };
    let mut failing = pr(1, "Fix login")
        .cell("ci", "failure")
        .cell("conflict", true)
        .cell("checks", "conflict ✘ CI")
        .cell("review", "changes_requested")
        .cell("changes_by", list(&["alice"]))
        .cell("reviews", "✘ alice, ✎ 2")
        .cell("unresolved", 2_i64)
        .cell("milestone", "v1.0")
        .cell("labels", list(&["bug"]))
        .cell("status", "In progress");
    failing.tag = Some(tag("ci_failing", "CI failing", WireTone::Danger));
    let draft = pr(2, "Docs")
        .cell("stage", "draft")
        .cell("ci", "success")
        .cell("checks", "✔ CI");
    snapshot(
        "prs",
        cols(&[
            ("repo", "repo"),
            ("number", "#"),
            ("title", "title"),
            ("stage", ""),
            ("status", "status"),
            ("checks", "checks"),
            ("reviews", "reviews"),
            ("branch", "branch"),
        ]),
        vec![failing, draft],
        &[("ci_failing", 1), ("conflict", 1)],
    )
}

#[tokio::test]
async fn prs_view() {
    let snap = prs_snapshot();
    let mut v = open("prs", "prs", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "prs (2)",
            "Fix login",
            "conflict ✘ CI",
            "✘ alice",
            "CI failing 1",
            "Conflict 1",
        ],
    );
    // Pages switch only while the detail is open; otherwise digits pass to the shell.
    assert_eq!(v.key("2").await.unwrap(), None);
    press(&mut v, "v").await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "PR o/vett#1",
            "Overview",
            "Checks",
            "Labels",
            "vett/b1 → main",
        ],
    );
    assert!(!s.contains("conflicting"), "checks are on page 2:\n{s}");
    press(&mut v, "2").await;
    assert_eq!(state(&v, "page"), 2);
    let (_, s) = screen(&v).await;
    has(&s, &["changes_requested", "2 unresolved", "conflicting"]);
    assert!(!s.contains("vett/b1 → main"), "{s}");
    press(&mut v, "]").await;
    let (_, s) = screen(&v).await;
    has(&s, &["labels", "bug", "v1.0"]);
    press(&mut v, "]").await;
    assert_eq!(state(&v, "page"), 1, "wraps around");
    press(&mut v, "[").await;
    assert_eq!(state(&v, "page"), 3);
    press(&mut v, "1").await;
    assert_eq!(state(&v, "page"), 1);

    let keys = every_key("prs", "prs", &snap).await;
    for k in [
        "enter", "v", "esc", "o", "y", "s", "l", "M", "d", "m", "L", "I", "[", "]", "1", "2", "3",
    ] {
        assert!(keys.contains_key(k), "prs binds `{k}`");
    }
    assert!(
        matches!(&keys["o"][..], [Effect::OpenUrl(u)] if u == "https://github.com/o/vett/pull/1")
    );
    assert!(matches!(&keys["y"][..], [Effect::Copy(u)] if u.ends_with("/pull/1")));
    assert_eq!(
        action(&keys["l"]),
        ("task".into(), vec!["o/vett#1".into()], Json::Null)
    );
    assert_eq!(action(&keys["d"]).0, "draft");
}

#[tokio::test]
async fn prs_wizards() {
    let snap = prs_snapshot();
    let cases = [
        (
            "s",
            "review",
            json!({ "effort": "high", "agents": "2" }),
            "review",
            json!({ "effort": "high", "agents": "2", "priority": "normal", "force_over_cap": false }),
        ),
        (
            "M",
            "merge",
            json!({ "method": "rebase" }),
            "merge",
            json!({ "method": "rebase", "stack": false, "force": false }),
        ),
        (
            "m",
            "milestone",
            json!({ "milestone": "v2.0" }),
            "milestone",
            json!({ "milestone": "v2.0" }),
        ),
        (
            "L",
            "labels",
            json!({ "edit": "+p1 -bug" }),
            "labels",
            json!({ "edit": "+p1 -bug" }),
        ),
        (
            "I",
            "issue",
            json!({ "title": "Flaky", "labels": "bug" }),
            "issue",
            json!({ "title": "Flaky", "labels": "bug", "milestone": "v1.0" }),
        ),
    ];
    for (key, form, values, act, args) in cases {
        let mut v = open("prs", "prs", &snap).await;
        press(&mut v, key).await;
        assert_eq!(state(&v, "mode"), form);
        let e = submit(&mut v, form, &values).await;
        assert_eq!(
            action(&[e]),
            (act.to_owned(), vec!["o/vett#1".to_owned()], args),
            "{key}"
        );
        press(&mut v, "esc").await;
        assert_eq!(screen(&v).await.0.forms().len(), 0);
    }
}

#[tokio::test]
async fn prs_gui() {
    gui(
        "prs",
        "prs",
        &prs_snapshot(),
        &["enter", "s", "M", "m", "L", "I", "esc"],
    )
    .await;
}

// ---- builds

fn builds_snapshot() -> ModelSnapshot {
    let b = |id: &str, state: &str, wh: &str| {
        Row::new(id)
            .cell("short_id", &id[..3])
            .cell("state", state)
            .cell("project", "vett")
            .cell("command", "cargo test")
            .cell("cwd", "/src/vett")
            .cell("where", wh)
            .cell("priority", "normal")
            .cell("requested_by", "me")
            .cell("when", ts("2026-12-19T11:00:00Z"))
    };
    let mut failed = b("b01-failed", "failed", "big-box")
        .cell("exit_code", 101_i64)
        .cell("note", "tests failed");
    failed.tag = Some(tag("failed", "Failed", WireTone::Danger));
    let ok = b("b02-ok", "succeeded", "big-box").cell("took", Value::DurationMs(83_000));
    let running = b("b03-run", "running", "local");
    snapshot(
        "builds",
        cols(&[
            ("short_id", "id"),
            ("state", "state"),
            ("project", "project"),
            ("where", "where"),
            ("command", "command"),
            ("note", "note"),
        ]),
        vec![failed, ok, running],
        &[("failed", 1), ("running", 1)],
    )
}

#[tokio::test]
async fn builds_view() {
    let snap = builds_snapshot();
    let mut v = open("builds", "builds", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "builds (3)",
            "cargo test",
            "big-box",
            "tests failed",
            "Failed 1",
            "Running 1",
        ],
    );
    press(&mut v, "enter").await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "Build b01 (failed)",
            "failed (exit 101)",
            "/src/vett",
            " command ",
        ],
    );
    // The command is in a scroll region of its own.
    let (tree, _) = screen(&v).await;
    assert!(format!("{tree:?}").contains("Scroll"), "{tree:#?}");

    let keys = every_key("builds", "builds", &snap).await;
    for k in ["enter", "esc", "c", "R", "f", "t", "y"] {
        assert!(keys.contains_key(k), "builds binds `{k}`");
    }
    assert!(notice(&keys["c"]).contains("already failed"));
    assert!(notice(&keys["f"]).contains("only a succeeded remote build"));
    assert!(notice(&keys["t"]).contains("did not run here"));
    assert_eq!(
        action(&keys["R"]),
        ("rerun".into(), vec!["b01-failed".into()], Json::Null)
    );
    assert!(matches!(&keys["y"][..], [Effect::Copy(c)] if c == "cargo test"));

    // The running local build: a terminal in its cwd.
    let mut v = open("builds", "builds", &snap).await;
    press(&mut v, "G").await;
    assert_eq!(
        launch(&press(&mut v, "t").await),
        Launch::Terminal {
            path: "/src/vett".into()
        }
    );
    assert!(notice(&press(&mut v, "f").await).contains("ran locally"));
}

#[tokio::test]
async fn builds_wizards() {
    let snap = builds_snapshot();
    // c on the running build.
    let mut v = open("builds", "builds", &snap).await;
    press(&mut v, "G").await;
    press(&mut v, "c").await;
    let e = submit(&mut v, "cancel", &json!({ "reason": "stuck" })).await;
    assert_eq!(
        action(&[e]),
        (
            "cancel".into(),
            vec!["b03-run".into()],
            json!({ "reason": "stuck" })
        )
    );
    // f on the succeeded remote build.
    let mut v = open("builds", "builds", &snap).await;
    press(&mut v, "j").await;
    press(&mut v, "f").await;
    let e = submit(&mut v, "fetch", &json!({ "paths": "target/app" })).await;
    assert_eq!(
        action(&[e]),
        (
            "fetch".into(),
            vec!["b02-ok".into()],
            json!({ "destination": "/src/vett", "paths": "target/app" })
        )
    );
}

#[tokio::test]
async fn builds_gui() {
    gui(
        "builds",
        "builds",
        &builds_snapshot(),
        &["enter", "R", "esc"],
    )
    .await;
}

// ---- dashboard

fn dashboard_snapshot() -> ModelSnapshot {
    let p = |id: &str, name: &str, tasks: i64, builds: i64, drafts: i64, health: &str| {
        Row::new(id)
            .cell("project", name)
            .cell("repo", format!("o/{name}"))
            .cell(
                "url",
                Value::Link {
                    label: format!("o/{name}"),
                    uri: format!("https://github.com/o/{name}"),
                },
            )
            .cell("root", format!("/src/{name}"))
            .cell("branch", "main")
            .cell("health", health)
            .cell("tasks", tasks)
            .cell("planned", 1_i64)
            .cell("in_progress", 1_i64)
            .cell("in_review", 0_i64)
            .cell("blocked", 1_i64)
            .cell("builds", builds)
            .cell("reviews_running", 1_i64)
            .cell("reviews_queued", 0_i64)
            .cell("drafts", drafts)
            .cell("cost_today", Value::Float(1.25))
            .cell("cost_week", Value::Float(9.5))
            .cell("last_activity", ts("2026-12-19T11:00:00Z"))
    };
    let mut busy = p("p1", "vett", 3, 1, 2, "attention");
    busy.tag = Some(tag("attention", "Needs attention", WireTone::Danger));
    let mut s = snapshot(
        "dashboard",
        cols(&[
            ("project", "project"),
            ("health", "state"),
            ("tasks", "tasks"),
            ("builds", "builds"),
            ("drafts", "drafts"),
        ]),
        vec![busy, p("p2", "site", 0, 0, 0, "idle")],
        &[("attention", 1), ("drafts", 1), ("busy", 0)],
    );
    s.extras = json!({
        "totals": {
            "projects": 2, "tasks": 3, "planned": 2, "in_progress": 2, "in_review": 0,
            "blocked": 2, "builds": 1, "reviews_running": 2, "reviews_queued": 0,
            "drafts": 2, "cost_today": 2.5, "cost_week": 19.0
        },
        "cost": {
            "today": 2.5, "week": 19.0, "cap": 50.0, "spent": 19.0, "level": "ok",
            "daily": [
                {"day": "2026-12-18", "cost": 4.0},
                {"day": "2026-12-19", "cost": 2.5}
            ]
        },
        "builds": [{"id": "b1", "project": "vett", "state": "running", "command": "cargo test", "since": "2026-12-19T11:50:00Z"}],
        "reviews": [{"id": "r1", "project": "vett", "number": 12, "title": "Fix login", "state": "drafted"}],
        "events": [
            {"at": "2026-12-19T11:58:00Z", "kind": "build.started", "project": "vett"},
            {"at": "2026-12-19T11:00:00Z", "kind": "review.drafted", "project": "vett"}
        ],
        "github": {"remaining": 4200, "limit": 5000, "low": false, "graphql_remaining": 4900, "reset": "2026-12-19T13:00:00Z"},
        "daemon": {"version": "0.4.1", "uptime_secs": 60}
    });
    s
}

#[tokio::test]
async fn dashboard_view() {
    let snap = dashboard_snapshot();
    let mut v = open("dashboard", "dashboard", &snap).await;
    let (_, s) = screen(&v).await;
    // Cards over everything, the table, and the activity panel.
    has(
        &s,
        &[
            "Projects",
            "Tasks",
            "2 doing · 0 review · 2 blocked",
            "Cost today",
            "$2.50",
            "week $19.00 · cap $50.00",
            "GitHub",
            "4200",
            "of 5000 requests left",
            "vett",
            "site",
            "attention",
            "Activity",
            "build.started",
        ],
    );
    // `]` pages the side panel: queue, then cost.
    press(&mut v, "]").await;
    let (_, s) = screen(&v).await;
    has(&s, &["build b1", "cargo test", "review #12", "Fix login"]);
    press(&mut v, "]").await;
    let (_, s) = screen(&v).await;
    has(&s, &["12-18  $4.00", "12-19  $2.50"]);
    press(&mut v, "[").await;
    press(&mut v, "[").await;
    let (_, s) = screen(&v).await;
    has(&s, &["build.started"]);
    // `enter` opens the project in a modal.
    press(&mut v, "enter").await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "Project: vett",
            "/src/vett",
            "3 active: 1 planned · 1 doing · 0 in review · 1 blocked",
            "$1.25 today · $9.50 this week",
            "Recent",
            "review.drafted",
        ],
    );
    // While a modal is open the panel keys stay out of the way.
    assert_eq!(press(&mut v, "esc").await, vec![]);
    let (_, s) = screen(&v).await;
    assert!(!s.contains("Project: vett"), "esc closed the detail:\n{s}");

    let keys = every_key("dashboard", "dashboard", &snap).await;
    for k in [
        "enter", "esc", "n", "A", "D", "S", "t", "c", "o", "r", "[", "]",
    ] {
        assert!(keys.contains_key(k), "dashboard binds `{k}`");
    }
    assert_eq!(
        launch(&keys["t"]),
        Launch::Terminal {
            path: "/src/vett".into()
        }
    );
    assert_eq!(
        launch(&keys["c"]),
        Launch::Editor {
            path: "/src/vett".into()
        }
    );
    assert_eq!(
        action(&keys["D"]),
        ("remove".into(), vec!["p1".into()], Json::Null)
    );
    assert_eq!(
        action(&keys["S"]),
        ("sync".into(), vec!["p1".into()], Json::Null)
    );
    assert_eq!(
        keys["o"],
        vec![Effect::OpenUrl("https://github.com/o/vett".into())]
    );
    assert_eq!(keys["r"], vec![Effect::Refresh]);
}

#[tokio::test]
async fn dashboard_wizards() {
    let mut v = open("dashboard", "dashboard", &dashboard_snapshot()).await;
    press(&mut v, "j").await;
    press(&mut v, "n").await;
    let (_, s) = screen(&v).await;
    has(&s, &["New task in site"]);
    let e = submit(
        &mut v,
        "new_task",
        &json!({ "name": "landing page", "issue": "4" }),
    )
    .await;
    assert_eq!(
        action(&[e]),
        (
            "task".into(),
            vec!["p2".into()],
            json!({ "name": "landing page", "issue": "4", "priority": "normal" })
        )
    );
    // The result closes the form and refreshes.
    let fx = v
        .on_result(json!({"action": "task", "ok": true, "value": {}}))
        .await
        .unwrap();
    assert!(fx.contains(&Effect::Refresh), "{fx:?}");
    let (_, s) = screen(&v).await;
    assert!(!s.contains("New task in site"), "{s}");

    press(&mut v, "A").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Add a project", "path to a git repository"]);
    let e = submit(&mut v, "add_project", &json!({ "path": "/src/new" })).await;
    let (name, _, args) = action(&[e]);
    assert_eq!(
        (name.as_str(), args),
        ("add", json!({ "path": "/src/new" }))
    );
    let fx = v
        .on_result(json!({"action": "add", "ok": false, "error": "not a git repository"}))
        .await
        .unwrap();
    assert_eq!(
        fx,
        vec![Effect::Notify("add failed: not a git repository".into())]
    );
}

#[tokio::test]
async fn dashboard_welcomes_without_projects() {
    let mut empty = dashboard_snapshot();
    empty.rows.clear();
    empty.total = 0;
    empty.extras = Json::Null;
    let mut v = open("dashboard", "dashboard", &empty).await;
    let (_, s) = screen(&v).await;
    has(&s, &["Welcome to vett", "No projects are registered yet"]);
    press(&mut v, "A").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Add a project", "path to a git repository"]);
    // Keys that need a project say so instead of failing.
    press(&mut v, "esc").await;
    assert_eq!(
        press(&mut v, "n").await,
        vec![Effect::Notify("no project selected".into())]
    );
}

#[tokio::test]
async fn dashboard_gui() {
    gui(
        "dashboard",
        "dashboard",
        &dashboard_snapshot(),
        &["enter", "n", "esc", "A", "]"],
    )
    .await;
}

// ---- worktrees

fn worktrees_snapshot() -> ModelSnapshot {
    let wt = |path: &str, branch: &str, agents: i64| {
        Row::new(path)
            .cell("path", path)
            .cell("project", "vett")
            .cell("branch", branch)
            .cell("kind", "task")
            .cell("agents", agents)
            .cell("dirty", false)
            .cell("missing", false)
            .cell("unpushed", 0_i64)
            .cell("size", 2_097_152_i64)
    };
    let busy = wt("/w/fix-login", "vett/fix-login", 1)
        .cell("task", "fix-login")
        .cell("status", "in_progress");
    let mut done = wt("/w/old", "vett/old", 0)
        .cell("removable", true)
        .cell("reason", "merged")
        .cell("status", "✓ merged");
    done.tag = Some(tag("removable", "Removable", WireTone::Success));
    let gone = wt("/w/gone", "vett/gone", 0).cell("missing", true);
    snapshot(
        "worktrees",
        cols(&[
            ("project", "project"),
            ("path", "path"),
            ("branch", "branch"),
            ("kind", "kind"),
            ("agents", "agents"),
            ("status", "status"),
        ]),
        vec![busy, done, gone],
        &[("removable", 1), ("missing", 1)],
    )
}

#[tokio::test]
async fn worktrees_view() {
    let snap = worktrees_snapshot();
    let mut v = open("worktrees", "worktrees", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "worktrees (3)",
            "1 removable",
            "/w/fix-login",
            "Removable 1",
            "Gone 1",
        ],
    );
    press(&mut v, "enter").await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &["Worktree: vett", "task (task fix-login)", "clean", "2.0M"],
    );

    let keys = every_key("worktrees", "worktrees", &snap).await;
    for k in ["enter", "esc", "t", "c", "l", "x", "P", "S", "i", "y"] {
        assert!(keys.contains_key(k), "worktrees binds `{k}`");
    }
    assert_eq!(
        launch(&keys["t"]),
        Launch::Terminal {
            path: "/w/fix-login".into()
        }
    );
    assert_eq!(
        launch(&keys["c"]),
        Launch::Editor {
            path: "/w/fix-login".into()
        }
    );
    assert!(matches!(&keys["i"][..], [Effect::Query(q)] if q == "is:idle"));
    assert!(matches!(&keys["y"][..], [Effect::Copy(p)] if p == "/w/fix-login"));
    // An agent already runs: l asks, l again launches.
    assert!(notice(&keys["l"]).contains("already runs"));
    let mut v = open("worktrees", "worktrees", &snap).await;
    press(&mut v, "l").await;
    let e = press(&mut v, "l").await;
    assert_eq!(
        launch(&e),
        Launch::Agent {
            path: "/w/fix-login".into(),
            task: Some("fix-login".into()),
            prompt: None,
            mode: None,
            effort: None,
            model: None
        }
    );
    // An idle one launches at once; a missing one refuses.
    press(&mut v, "j").await;
    assert!(
        matches!(launch(&press(&mut v, "l").await), Launch::Agent { path, .. } if path == "/w/old")
    );
    press(&mut v, "j").await;
    assert!(notice(&press(&mut v, "t").await).contains("missing"));
}

#[tokio::test]
async fn worktrees_wizards() {
    let snap = worktrees_snapshot();
    let mut v = open("worktrees", "worktrees", &snap).await;
    press(&mut v, "x").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Remove /w/fix-login?", "delete the branch too"]);
    let e = submit(&mut v, "remove", &json!({ "delete_branch": true })).await;
    assert_eq!(
        action(&[e]),
        (
            "remove".into(),
            vec!["/w/fix-login".into()],
            json!({ "delete_branch": true, "force": false })
        )
    );
    press(&mut v, "esc").await;
    assert_eq!(state(&v, "mode"), Json::Null);

    let mut v = open("worktrees", "worktrees", &snap).await;
    press(&mut v, "P").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Remove idle non-task"]);
    let e = submit(&mut v, "prune", &json!({})).await;
    assert_eq!(
        action(std::slice::from_ref(&e)).2,
        json!({ "delete_branch": false })
    );
    assert_eq!(action(&[e]).0, "prune");

    let mut v = open("worktrees", "worktrees", &snap).await;
    press(&mut v, "S").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Remove the 1 suggested"]);
    let e = submit(&mut v, "prune_suggested", &json!({ "delete_branch": true })).await;
    let (name, _, args) = action(&[e]);
    assert_eq!(
        (name.as_str(), args),
        ("prune_suggested", json!({ "delete_branch": true }))
    );
}

#[tokio::test]
async fn worktrees_gui() {
    gui(
        "worktrees",
        "worktrees",
        &worktrees_snapshot(),
        &["enter", "x", "P", "S", "i", "esc"],
    )
    .await;
}

// ---- settings

fn settings_snapshot() -> ModelSnapshot {
    let s = |scope: &str, key: &str, section: &str, kind: &str, value: &str| {
        Row::new(format!("{scope}:{key}"))
            .cell("scope", scope)
            .cell("key", key)
            .cell("section", section)
            .cell("kind", kind)
            .cell("value", value)
            .cell("source", "global")
            .cell("description", format!("about {key}"))
    };
    let mut semver =
        s("global", "milestones.semver", "toggles", "bool", "true").cell("changed", true);
    semver.tag = Some(tag("changed", "Changed", WireTone::Info));
    let effort = s("global", "review.effort", "reviews", "enum", "high")
        .cell("choices", list(&["low", "medium", "high"]));
    let files = s(
        "vett",
        "context.files",
        "context",
        "files",
        "AGENTS.md, docs/a.md",
    )
    .cell("project", "vett");
    let editor = s("global", "apps.editor", "apps", "command", "code");
    snapshot(
        "settings",
        cols(&[
            ("section", "section"),
            ("key", "setting"),
            ("value", "value"),
            ("source", "from"),
            ("scope", "scope"),
        ]),
        vec![semver, effort, files, editor],
        &[("changed", 1)],
    )
}

#[tokio::test]
async fn settings_view() {
    let snap = settings_snapshot();
    let mut v = open("settings", "settings", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "Global",
            "Context files",
            "Interface",
            "milestones.semver",
            "Changed 1",
        ],
    );
    press(&mut v, "i").await;
    let (_, s) = screen(&v).await;
    has(&s, &["about milestones.semver", "toggles"]);

    let keys = every_key("settings", "settings", &snap).await;
    for k in ["h", "l", "left", "right", "enter", "i", "x", "s", "esc"] {
        assert!(keys.contains_key(k), "settings binds `{k}`");
    }
    assert!(matches!(&keys["l"][..], [Effect::Query(q)] if q == "section:context scope:global"));
    assert!(matches!(&keys["h"][..], [Effect::Query(q)] if q == "section:ui scope:global"));
    assert!(matches!(&keys["s"][..], [Effect::Query(q)] if q == "scope:vett"));
    // enter on a toggle flips it at once.
    assert_eq!(
        action(&keys["enter"]),
        (
            "set".into(),
            vec!["global:milestones.semver".into()],
            json!({ "value": "false" })
        )
    );
    assert_eq!(
        action(&keys["x"]),
        (
            "reset".into(),
            vec!["global:milestones.semver".into()],
            Json::Null
        )
    );
}

#[tokio::test]
async fn settings_wizards() {
    let snap = settings_snapshot();
    // A choice: a select of its choices.
    let mut v = open("settings", "settings", &snap).await;
    press(&mut v, "j").await;
    press(&mut v, "enter").await;
    assert_eq!(state(&v, "mode"), "edit");
    let (tree, s) = screen(&v).await;
    has(&s, &["review.effort — Global", "Save"]);
    assert!(
        matches!(&tree.forms()[0], TuiWidget::Form { fields, .. } if fields[0].options == ["low", "medium", "high"])
    );
    let e = submit(&mut v, "edit", &json!({ "value": "low" })).await;
    assert_eq!(
        action(&[e]),
        (
            "set".into(),
            vec!["global:review.effort".into()],
            json!({ "value": "low" })
        )
    );
    // Files: a list typed in order.
    let mut v = open("settings", "settings", &snap).await;
    press(&mut v, "j").await;
    press(&mut v, "j").await;
    press(&mut v, "enter").await;
    let (_, s) = screen(&v).await;
    has(&s, &["context.files — Project vett"]);
    let e = submit(&mut v, "edit", &json!({ "value": "AGENTS.md @src/lib.rs" })).await;
    assert_eq!(action(&[e]).2, json!({ "value": "AGENTS.md @src/lib.rs" }));
    // A command: text, prefilled.
    let mut v = open("settings", "settings", &snap).await;
    press(&mut v, "G").await;
    press(&mut v, "enter").await;
    let e = submit(&mut v, "edit", &json!({})).await;
    assert_eq!(action(&[e]).2, json!({ "value": "code" }));
}

#[tokio::test]
async fn settings_gui() {
    gui(
        "settings",
        "settings",
        &settings_snapshot(),
        &["l", "s", "i", "j", "enter", "esc"],
    )
    .await;
}

// ---- cargo

fn cargo_snapshot() -> ModelSnapshot {
    let mut root = Row::new("/p/vett/Cargo.toml")
        .cell("path", "/p/vett/Cargo.toml")
        .cell("project", "vett")
        .cell("relative", "Cargo.toml")
        .cell("dir", ".")
        .cell("workspace_root", true);
    root.tag = Some(tag("root", "root", WireTone::Info));
    let tui = Row::new("/p/vett/crates/tui/Cargo.toml")
        .cell("path", "/p/vett/crates/tui/Cargo.toml")
        .cell("project", "vett")
        .cell("relative", "crates/tui/Cargo.toml")
        .cell("dir", "crates/tui")
        .cell("workspace_root", false);
    snapshot(
        "cargo",
        cols(&[("project", "Project"), ("relative", "Manifest")]),
        vec![root, tui],
        &[("root", 1)],
    )
}

#[tokio::test]
async fn cargo_view() {
    let snap = cargo_snapshot();
    let mut v = open("cargo", "cargo", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &["cargo (2)", "crates/tui/Cargo.toml", "Workspace roots 1"],
    );
    press(&mut v, "j").await;
    press(&mut v, "enter").await;
    let (_, s) = screen(&v).await;
    has(&s, &["workspace root", "crates/tui"]);
    let keys = every_key("cargo", "cargo", &snap).await;
    assert_eq!(keys.len(), 4);
    assert_eq!(
        launch(&keys["e"]),
        Launch::Editor {
            path: "/p/vett/Cargo.toml".into()
        }
    );
    assert_eq!(
        launch(&keys["t"]),
        Launch::Terminal {
            path: "/p/vett".into()
        }
    );
    assert!(matches!(&keys["y"][..], [Effect::Copy(p)] if p == "/p/vett/Cargo.toml"));
}

#[tokio::test]
async fn cargo_gui() {
    gui("cargo", "cargo", &cargo_snapshot(), &["enter", "j"]).await;
}

// ---- milestones

fn milestones_snapshot() -> ModelSnapshot {
    let ms = |id: &str, title: &str, state: &str, open: i64, closed: i64, high: i64| {
        Row::new(id)
            .cell("project", "demo")
            .cell("repo", "o/demo")
            .cell("title", title)
            .cell("state", state)
            .cell("open", open)
            .cell("closed", closed)
            .cell("high", high)
            .cell("progress", closed * 100 / (open + closed).max(1))
            .cell(
                "url",
                format!("https://github.com/o/demo/milestone/{title}"),
            )
    };
    let mut v1 = ms("o/demo/1", "v1.0", "open", 3, 1, 1)
        .cell("due", ts("2026-12-01T12:00:00Z"))
        .cell("description", "The first release");
    v1.tag = Some(tag("overdue", "Overdue", WireTone::Danger));
    let v2 = ms("o/demo/2", "v2.0", "open", 0, 2, 0);
    let old = ms("o/demo/3", "v0.9", "closed", 0, 5, 0);
    snapshot(
        "milestones",
        cols(&[
            ("repo", "repo"),
            ("title", "title"),
            ("open", "open"),
            ("state", "state"),
        ]),
        vec![v1, v2, old],
        &[("overdue", 1)],
    )
}

#[tokio::test]
async fn milestones_view() {
    let snap = milestones_snapshot();
    let v = open("milestones", "milestones", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "milestones (3)",
            "v1.0",
            "Overdue 1",
            "o/demo · v1.0",
            "2026-12-01",
            "The first release",
            "25%",
            // The card grid: open, closed, overdue, progress.
            " open ",
            " closed ",
            " overdue ",
            " progress ",
        ],
    );

    let keys = every_key("milestones", "milestones", &snap).await;
    for k in ["enter", "i", "esc", "o", "V", "n", "e", "R", "x", "O", "I"] {
        assert!(keys.contains_key(k), "milestones binds `{k}`");
    }
    assert!(keys["enter"].contains(&Effect::OpenTab("milestone_items".into())));
    assert_eq!(keys["V"], vec![Effect::OpenTab("boards".into())]);
    assert_eq!(
        keys["o"],
        vec![Effect::OpenUrl(
            "https://github.com/o/demo/milestone/v1.0".into()
        )]
    );
    assert!(notice(&keys["O"]).contains("already open"));

    // O on a closed milestone reopens it; R and x on one without open items say so.
    let mut v = open("milestones", "milestones", &snap).await;
    press(&mut v, "G").await;
    assert_eq!(
        action(&press(&mut v, "O").await),
        ("reopen".into(), vec!["o/demo/3".into()], Json::Null)
    );
    assert!(notice(&press(&mut v, "x").await).contains("already closed"));
    press(&mut v, "k").await;
    assert!(notice(&press(&mut v, "R").await).contains("no open items"));
}

#[tokio::test]
async fn milestones_wizards() {
    let snap = milestones_snapshot();

    let mut v = open("milestones", "milestones", &snap).await;
    press(&mut v, "n").await;
    let (_, s) = screen(&v).await;
    has(&s, &["New milestone", "due (YYYY-MM-DD)"]);
    let e = submit(
        &mut v,
        "new",
        &json!({ "title": "v3.0", "due_on": "2027-01-31" }),
    )
    .await;
    let (name, _, args) = action(&[e]);
    assert_eq!(name, "new");
    assert_eq!(
        (
            args["repo"].clone(),
            args["title"].clone(),
            args["bump"].clone()
        ),
        (json!("o/demo"), json!("v3.0"), json!("minor"))
    );

    let mut v = open("milestones", "milestones", &snap).await;
    press(&mut v, "e").await;
    let e = submit(&mut v, "edit", &json!({ "title": "v1.1" })).await;
    let (name, rows, args) = action(&[e]);
    assert_eq!((name.as_str(), rows), ("edit", vec!["o/demo/1".to_owned()]));
    assert_eq!(args["title"], "v1.1");
    assert_eq!(args["due_on"], "2026-12-01");
    assert_eq!(args["clear_due"], false);

    let mut v = open("milestones", "milestones", &snap).await;
    press(&mut v, "R").await;
    let e = submit(&mut v, "roll", &json!({})).await;
    assert_eq!(
        action(&[e]),
        (
            "roll".into(),
            vec!["o/demo/1".into()],
            json!({ "to": "v2.0" })
        )
    );

    let mut v = open("milestones", "milestones", &snap).await;
    press(&mut v, "x").await;
    let e = submit(&mut v, "close", &json!({ "roll_to": "v2.0" })).await;
    assert_eq!(
        action(&[e]),
        (
            "close".into(),
            vec!["o/demo/1".into()],
            json!({ "roll_to": "v2.0", "force": false })
        )
    );

    let mut v = open("milestones", "milestones", &snap).await;
    press(&mut v, "I").await;
    let e = submit(&mut v, "issue", &json!({ "description": "login breaks" })).await;
    assert_eq!(
        action(&[e]),
        (
            "issue".into(),
            vec!["o/demo/1".into()],
            json!({ "description": "login breaks" })
        )
    );
    press(&mut v, "esc").await;
    assert_eq!(state(&v, "mode"), Json::Null);
}

#[tokio::test]
async fn milestones_gui() {
    gui(
        "milestones",
        "milestones",
        &milestones_snapshot(),
        &["i", "n", "e", "R", "x", "I", "esc"],
    )
    .await;
}

// ---- milestone_items

fn items_snapshot() -> ModelSnapshot {
    let mut issue = Row::new("o/demo#10")
        .cell("project", "demo")
        .cell("repo", "o/demo")
        .cell("kind", "issue")
        .cell("number", 10_i64)
        .cell("title", "Crash on start")
        .cell("author", "ann")
        .cell("state", "open")
        .cell("milestone", "v1.0")
        .cell("labels", list(&["bug", "p1"]))
        .cell("status", "In Progress")
        .cell("prs", 0_i64)
        .cell("blocked_by", list(&["#11"]))
        .cell("url", "https://github.com/o/demo/issues/10");
    issue.tag = Some(tag("blocked", "Blocked", WireTone::Warning));
    let pr = Row::new("o/demo#12")
        .cell("repo", "o/demo")
        .cell("kind", "pr")
        .cell("number", 12_i64)
        .cell("title", "Fix the crash")
        .cell("state", "merged")
        .cell("milestone", "v1.0")
        .cell("url", "https://github.com/o/demo/pull/12");
    snapshot(
        "milestone_items",
        cols(&[
            ("state", ""),
            ("number", "#"),
            ("title", "title"),
            ("status", "status"),
            ("labels", "labels"),
        ]),
        vec![issue, pr],
        &[("blocked", 1)],
    )
}

#[tokio::test]
async fn milestone_items_view() {
    let snap = items_snapshot();
    let mut v = open("milestone_items", "milestones", &snap).await;
    let (_, s) = screen(&v).await;
    has(
        &s,
        &[
            "milestone_items (2)",
            "Crash on start",
            "In Progress",
            "bug, p1",
            "Blocked 1",
        ],
    );
    press(&mut v, "enter").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Issue o/demo#10", "@ann", "#11"]);

    let keys = every_key("milestone_items", "milestones", &snap).await;
    for k in ["enter", "esc", "o", "l", "m", "L", "P", "B", "M"] {
        assert!(keys.contains_key(k), "milestone_items binds `{k}`");
    }
    assert_eq!(keys["M"], vec![Effect::OpenTab("milestones".into())]);
    assert_eq!(
        keys["o"],
        vec![Effect::OpenUrl(
            "https://github.com/o/demo/issues/10".into()
        )]
    );

    // Pull requests have no parent, blockers or tasks.
    let mut v = open("milestone_items", "milestones", &snap).await;
    press(&mut v, "j").await;
    assert!(notice(&press(&mut v, "P").await).contains("only issues"));
    assert!(notice(&press(&mut v, "l").await).contains("only issues"));
}

#[tokio::test]
async fn milestone_items_wizards() {
    let snap = items_snapshot();
    let row = vec!["o/demo#10".to_owned()];
    let cases = [
        (
            "m",
            "milestone",
            json!({ "milestone": "v2.0" }),
            json!({ "milestone": "v2.0" }),
        ),
        (
            "L",
            "labels",
            json!({ "edit": "+p0 -p1" }),
            json!({ "edit": "+p0 -p1" }),
        ),
        (
            "P",
            "parent",
            json!({ "parent": "20" }),
            json!({ "parent": "20" }),
        ),
        (
            "B",
            "blocker",
            json!({ "by": "11", "blocked": false }),
            json!({ "by": "11", "blocked": false }),
        ),
        (
            "l",
            "task",
            json!({}),
            json!({ "name": "issue 10 Crash on start", "base": "auto", "priority": "normal" }),
        ),
    ];
    for (key, form, values, args) in cases {
        let mut v = open("milestone_items", "milestones", &snap).await;
        press(&mut v, key).await;
        assert_eq!(state(&v, "mode"), form);
        let e = submit(&mut v, form, &values).await;
        assert_eq!(action(&[e]), (form.to_owned(), row.clone(), args), "{key}");
    }
}

#[tokio::test]
async fn milestone_items_gui() {
    gui(
        "milestone_items",
        "milestones",
        &items_snapshot(),
        &["enter", "m", "L", "P", "B", "l", "esc"],
    )
    .await;
}

// ---- graph

fn graph_snapshot() -> ModelSnapshot {
    let node = |n: i64, title: &str, status: &str| {
        Row::new(format!("o/demo#{n}"))
            .cell("issue", format!("#{n}"))
            .cell("key", format!("o/demo#{n}"))
            .cell("repo", "o/demo")
            .cell("number", n)
            .cell("title", title)
            .cell("state", "open")
            .cell("status", status)
            .cell("milestone", "v1.0")
            .cell("url", format!("https://github.com/o/demo/issues/{n}"))
    };
    let epic = node(1, "Login epic", "epic").cell("critical", true);
    let mut ready = node(2, "Add form", "ready").cell("parent", "#1");
    ready.tag = Some(tag("ready", "Ready", WireTone::Success));
    let mut blocked = node(3, "Wire API", "blocked")
        .cell("parent", "#1")
        .cell("blocked_by", list(&["#2"]));
    blocked.tag = Some(tag("blocked", "Blocked", WireTone::Danger));
    snapshot(
        "graph",
        cols(&[
            ("issue", "issue"),
            ("title", "title"),
            ("status", "status"),
            ("blocked_by", "blocked by"),
        ]),
        vec![epic, ready, blocked],
        &[("ready", 1), ("blocked", 1), ("critical", 1)],
    )
}

#[tokio::test]
async fn graph_view() {
    let snap = graph_snapshot();
    let mut v = open("graph", "graph", &snap).await;
    let (tree, s) = screen(&v).await;
    has(
        &s,
        &[
            "graph (3)",
            "Dependencies",
            "#1 Login epic [epic]",
            "#3 Wire API [blocked]  ⟵ #2",
            "Critical path 1",
        ],
    );
    // The tree nests the sub-issues under the epic.
    let json = serde_json::to_value(&tree).unwrap();
    let epic = &json["children"][1]["b"]["child"]["nodes"][0];
    assert_eq!(epic["id"], "o/demo#1", "{json}");
    assert_eq!(epic["children"][0]["text"], "#2 Add form [ready]", "{json}");
    press(&mut v, "i").await;
    let (_, s) = screen(&v).await;
    has(&s, &["o/demo#1", "critical path"]);

    let keys = every_key("graph", "graph", &snap).await;
    for k in ["enter", "o", "i", "esc", "l", "b", "u", "m", "L", "x", "F"] {
        assert!(keys.contains_key(k), "graph binds `{k}`");
    }
    assert_eq!(
        keys["enter"],
        vec![Effect::OpenUrl("https://github.com/o/demo/issues/1".into())]
    );
    assert_eq!(keys["F"], vec![Effect::Query(String::new())]);
    assert!(notice(&keys["u"]).contains("no open blockers"));
}

#[tokio::test]
async fn graph_wizards() {
    let snap = graph_snapshot();
    let mut v = open("graph", "graph", &snap).await;
    press(&mut v, "b").await;
    let e = submit(&mut v, "block", &json!({ "by": "3" })).await;
    assert_eq!(
        action(&[e]),
        (
            "block".into(),
            vec!["o/demo#1".into()],
            json!({ "by": "3" })
        )
    );

    let mut v = open("graph", "graph", &snap).await;
    press(&mut v, "G").await;
    press(&mut v, "u").await;
    let e = submit(&mut v, "unblock", &json!({})).await;
    assert_eq!(
        action(&[e]),
        (
            "unblock".into(),
            vec!["o/demo#3".into()],
            json!({ "by": "2" })
        )
    );

    let mut v = open("graph", "graph", &snap).await;
    press(&mut v, "m").await;
    let e = submit(&mut v, "milestone", &json!({ "milestone": "v2.0" })).await;
    assert_eq!(action(&[e]).2, json!({ "milestone": "v2.0" }));

    let mut v = open("graph", "graph", &snap).await;
    press(&mut v, "L").await;
    let e = submit(&mut v, "labels", &json!({ "edit": "+bug" })).await;
    assert_eq!(action(&[e]).0, "labels");

    let mut v = open("graph", "graph", &snap).await;
    press(&mut v, "l").await;
    let e = submit(&mut v, "task", &json!({ "priority": "high" })).await;
    let (name, _, args) = action(&[e]);
    assert_eq!(
        (name.as_str(), args["priority"].clone()),
        ("task", json!("high"))
    );

    let mut v = open("graph", "graph", &snap).await;
    press(&mut v, "x").await;
    let e = submit(
        &mut v,
        "export",
        &json!({ "path": "docs/issues.dot", "format": "dot" }),
    )
    .await;
    let (name, _, args) = action(&[e]);
    assert_eq!(name, "export");
    assert_eq!(args, json!({ "path": "docs/issues.dot", "format": "dot" }));
}

#[tokio::test]
async fn graph_gui() {
    gui(
        "graph",
        "graph",
        &graph_snapshot(),
        &["i", "b", "m", "L", "l", "x", "esc"],
    )
    .await;
}

// ---- boards

fn boards_snapshot() -> ModelSnapshot {
    let item = |n: i64, status: &str| {
        Row::new(format!("o/demo/7/1/o/demo#{n}"))
            .cell("project", "demo")
            .cell("board", "Roadmap")
            .cell("view", "Sprint")
            .cell("repo", "o/demo")
            .cell("number", n)
            .cell("title", format!("Item {n}"))
            .cell("state", "open")
            .cell("status", status)
            .cell("priority", "P1")
            .cell("who", "ann")
            .cell("prs", 1_i64)
            .cell("url", format!("https://github.com/o/demo/issues/{n}"))
    };
    snapshot(
        "boards",
        cols(&[
            ("view", "view"),
            ("status", "status"),
            ("number", "#"),
            ("priority", "prio"),
            ("title", "title"),
        ]),
        vec![item(30, "Todo"), item(31, "Done")],
        &[],
    )
}

#[tokio::test]
async fn boards_view() {
    let snap = boards_snapshot();
    let mut v = open("boards", "boards", &snap).await;
    let (_, s) = screen(&v).await;
    has(&s, &["boards (2)", "Sprint", "Todo", "Item 30"]);
    press(&mut v, "enter").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Roadmap · Sprint", "o/demo#30"]);

    let keys = every_key("boards", "boards", &snap).await;
    for k in ["enter", "esc", "o", "l", "S", "m", "L", "M"] {
        assert!(keys.contains_key(k), "boards binds `{k}`");
    }
    assert_eq!(
        keys["o"],
        vec![Effect::OpenUrl(
            "https://github.com/o/demo/issues/30".into()
        )]
    );
}

#[tokio::test]
async fn boards_wizards() {
    let snap = boards_snapshot();
    let row = vec!["o/demo/7/1/o/demo#30".to_owned()];
    let mut v = open("boards", "boards", &snap).await;
    press(&mut v, "S").await;
    let (_, s) = screen(&v).await;
    has(&s, &["Status of o/demo#30"]);
    let e = submit(&mut v, "status", &json!({ "status": "Done" })).await;
    assert_eq!(
        action(&[e]),
        ("status".into(), row.clone(), json!({ "status": "Done" }))
    );
    for (key, form, values) in [
        ("m", "milestone", json!({ "milestone": "v1.0" })),
        ("L", "labels", json!({ "edit": "+bug" })),
    ] {
        let mut v = open("boards", "boards", &snap).await;
        press(&mut v, key).await;
        let e = submit(&mut v, form, &values).await;
        assert_eq!(action(&[e]), (form.to_owned(), row.clone(), values));
    }
    let mut v = open("boards", "boards", &snap).await;
    press(&mut v, "l").await;
    let e = submit(&mut v, "task", &json!({})).await;
    assert_eq!(action(&[e]).2["name"], "issue 30 Item 30");
}

#[tokio::test]
async fn boards_gui() {
    gui(
        "boards",
        "boards",
        &boards_snapshot(),
        &["enter", "S", "m", "L", "l", "esc"],
    )
    .await;
}

// ---- key names

/// Every first-party key (the dashboard's aside) has a one- or two-word `short` for the
/// hint bar and a fuller `help` for the help screen.
#[tokio::test]
async fn every_key_has_a_short_name_and_a_help() {
    let tabs = [
        ("boards", "boards"),
        ("builds", "builds"),
        ("cargo", "cargo"),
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
    for (tab, package) in tabs {
        let v = open(tab, package, &ModelSnapshot::empty(tab)).await;
        for k in v.key_help() {
            let short = k
                .short
                .as_deref()
                .unwrap_or_else(|| panic!("{tab} `{}` has no short name", k.key));
            let words = short.split_whitespace().count();
            assert!(
                (1..=2).contains(&words),
                "{tab} `{}`: short `{short}`",
                k.key
            );
            assert!(
                k.help.split_whitespace().count() >= 2 || !k.from_view,
                "{tab} `{}`: help `{}` is not a full description",
                k.key,
                k.help
            );
        }
    }
}

#[tokio::test]
async fn first_party_views_say_loading_before_the_first_refresh() {
    let v = open("prs", "prs", &ModelSnapshot::empty("prs")).await;
    let (_, text) = screen(&v).await;
    assert!(text.contains("loading…"), "{text}");
    assert!(!text.contains("nothing needs attention"), "{text}");
    assert!(!text.contains("no open pull requests"), "{text}");
}
