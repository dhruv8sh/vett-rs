//! Tests of the scripted shell: widgets from JSON, rendering, and the shell as a state machine
//! over package views ([`vett_view::testing`]).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use std::time::Duration;

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use serde_json::{Map, Value as Json, json};
use vett_engine::{ErrKind, PrimError};
use vett_protocol::{
    ActionOutcome, ActionResponse, Catalogue, ClientMsg, Column, ConfirmToken, Diagnostic, Field,
    FieldKind as SchemaKind, ModelDelta, ModelError, ModelSnapshot, RequestId, Row, RowOp, RuleTag,
    Schema, ServerMsg, Severity, Surface, TabId, TabInfo, Value, ValueKind,
};
use vett_view::testing::{Fake, Views};
use vett_view::{KeyHelp, TabView, ViewEvent, ViewHost, ViewInput};

use super::form::FormUi;
use super::render::{self, Ctx, Drawn, duration, value_text};
use super::shell::{HostFactory, Mode, NoticeKind, Out, ScriptedApp};
use super::widget::{self, Size, Tone, TuiWidget};
use crate::testutil::{find_text, line_text};

// ------------------------------------------------------------------ helpers

/// Asserts nothing came out, showing what did.
fn nothing<T: std::fmt::Debug>(v: &[T]) {
    assert!(v.is_empty(), "expected nothing, got {v:?}");
}

fn value(src: &str) -> Json {
    serde_json::from_str(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn widget(src: &str) -> Result<TuiWidget, String> {
    serde_json::from_value(value(src)).map_err(|e| e.to_string())
}

fn ok(src: &str) -> TuiWidget {
    widget(src).unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn err(src: &str) -> String {
    match widget(src) {
        Ok(w) => panic!("{src} decoded as {w:?}"),
        Err(e) => e,
    }
}

fn key(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE)
}

/// A tab chord's key: `ctrl+<c>`.
fn ctrl(c: char) -> KeyEvent {
    KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL)
}

fn code(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

fn col(k: &str, title: &str, kind: ValueKind) -> Column {
    Column {
        key: k.into(),
        title: title.into(),
        kind,
        sortable: true,
        width: None,
        cut_middle: false,
    }
}

fn info(id: &str, position: i32) -> TabInfo {
    TabInfo {
        id: id.into(),
        title: format!("{}{}", id[..1].to_uppercase(), &id[1..]),
        package: "pkg".into(),
        surfaces: vec![Surface::Tui],
        icon: None,
        shortcut: None,
        position,
        parent: None,
        tab_title: None,
        page_title: None,
        schema: Schema::new(vec![
            Field::new("name", SchemaKind::Text).text(),
            Field::new("project", SchemaKind::Text),
        ]),
        initial_query: String::new(),
        action_labels: [("delete".into(), "Delete branch".into())].into(),
    }
}

fn row(id: &str, project: &str) -> Row {
    Row::new(id).cell("name", id).cell("project", project)
}

fn snap(tab: &str, rev: u64, rows: Vec<Row>) -> ModelSnapshot {
    ModelSnapshot {
        rev,
        columns: vec![col("name", "Name", ValueKind::String)],
        total: rows.len() as u64,
        rows,
        ..ModelSnapshot::empty(tab)
    }
}

fn screen(buf: &Buffer) -> String {
    (0..buf.area.height)
        .map(|y| line_text(buf, y))
        .collect::<Vec<_>>()
        .join("\n")
}

fn now() -> jiff::Timestamp {
    "2026-12-19T12:00:00Z".parse().unwrap()
}

/// A default-view instance (empty host) over `snapshot`, for renderer tests.
async fn instance(snapshot: ModelSnapshot) -> TabView<TuiWidget> {
    let host = ViewHost::new(Surface::Tui);
    let mut v: TabView<TuiWidget> = host.open(info(snapshot.tab.as_ref(), 0)).await;
    v.apply_snapshot(snapshot);
    v
}

fn draw_tree(
    tree: &TuiWidget,
    view: &TabView<TuiWidget>,
    ui: &FormUi,
    w: u16,
    h: u16,
) -> (Buffer, Drawn) {
    let model = view.model();
    let keys = view.key_help();
    let values: BTreeMap<String, Map<String, Json>> = tree
        .forms()
        .iter()
        .filter_map(|f| match f {
            TuiWidget::Form { id, .. } => Some((id.clone(), view.form_values(id))),
            _ => None,
        })
        .collect();
    let cx = Ctx {
        model: &model,
        keys: &keys,
        values: &values,
        ui,
        root: tree,
        busy: &BTreeMap::new(),
        now: now(),
        components: None,
        component: None,
    };
    let mut buf = Buffer::empty(Rect::new(0, 0, w, h));
    let mut drawn = Drawn::default();
    render::render(tree, buf.area, &mut buf, &cx, &mut drawn);
    (buf, drawn)
}

fn app_screen(app: &ScriptedApp, w: u16, h: u16) -> (Buffer, Drawn) {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    let mut drawn = Drawn::default();
    t.draw(|f| drawn = app.draw(f)).unwrap();
    (t.backend().buffer().clone(), drawn)
}

// ------------------------------------------------------------------ views

/// A key handler's `{ effect: ... }`, or nothing.
type Answer = vett_view::testing::Answer;

fn table_and_hints() -> Json {
    json!({ "type": "col", "sizes": [{ "fill": 1 }, { "len": 1 }],
        "children": [{ "type": "table", "show_tags": true }, { "type": "hints" }] })
}

fn items_view() -> Fake {
    let mut view = Fake::new(|i| {
        Ok(json!({ "type": "block",
            "title": format!("{} ({})", i.model.title, i.model.shown),
            "child": table_and_hints() }))
    })
    .keys(
        &[
            ("d", "delete"),
            ("y", "copy id"),
            ("o", "other tab"),
            ("u", "open"),
            ("n", "notify"),
            ("x", "explode"),
            (
                "L",
                "a help text long enough that the help overlay must wrap it onto a second line and then still cut the rest of it with an ellipsis at the end",
            ),
        ],
        items_key,
    );
    view.keys.get_mut("L").unwrap().short = Some("longest".into());
    view
}

fn items_key(key: &str, input: &ViewInput<'_>) -> Answer {
    Ok(match key {
        "d" => json!({ "action": "delete" }),
        "y" => json!({ "copy": input.model.focused.map(|r| r.id.0.clone()) }),
        "o" => json!({ "open_tab": "other" }),
        "u" => json!({ "open_url": "https://example.com" }),
        "n" => json!({ "notify": "hello" }),
        "x" => return Err(PrimError::internal("boom")),
        _ => Json::Null,
    })
}

const FORM_VIEW: &str = r#"{ "type": "form", "id": "new",
  "fields": [
    { "key": "title", "label": "Title", "kind": "text", "required": true },
    { "key": "token", "label": "Token", "kind": "secret" },
    { "key": "kind", "label": "Kind", "kind": "select", "options": ["bug", "feat"] },
    { "key": "draft", "label": "Draft", "kind": "check" },
    { "key": "labels", "label": "Labels", "kind": "multi", "options": ["a", "b"] }
  ],
  "submit": { "label": "Create", "action": "create", "args": { "repo": "r" } }
}"#;

fn form_view() -> Fake {
    Fake::new(|_| Ok(value(FORM_VIEW)))
}

fn broken_view() -> Fake {
    Fake::new(|_| Ok(json!({ "type": "text", "txt": "typo" })))
}

fn builds_view() -> Fake {
    let mut view = Fake::new(|i| {
        let mut side = json!({ "type": "empty", "text": "press i" });
        if i.state["detail"] == json!(true)
            && let Some(row) = i.model.focused
        {
            side = json!({ "type": "kv",
                "pairs": [{ "key": "id", "value": row.id.0, "tone": "info" }] });
        }
        Ok(json!({ "type": "col", "sizes": [{ "fill": 1 }, { "len": 6 }, { "len": 1 }], "children": [
            { "type": "split", "dir": "h", "ratio": 0.6,
              "a": { "type": "block", "title": i.state["title"],
                     "child": { "type": "table", "columns": ["name"] } },
              "b": { "type": "block", "title": "Detail", "child": side } },
            { "type": "form", "id": "note",
              "fields": [{ "key": "text", "label": "Note", "kind": "text", "required": true }],
              "submit": { "label": "Add", "action": "note" } },
            { "type": "hints" },
        ] }))
    })
    .keys(&[("i", "detail"), ("r", "rerun")], |key, i| {
        Ok(match key {
            "i" => json!({ "state": {
                "detail": i.state["detail"] != json!(true),
                "title": i.state["title"],
            } }),
            _ => json!({ "action": "rerun", "args": { "force": true } }),
        })
    });
    view.init = |info| Ok(json!({ "detail": false, "title": info.title }));
    view
}

/// A state value as text.
fn shown(v: &Json) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

fn fx_view() -> Fake {
    let mut view = Fake::new(|i| {
        let (mode, last) = (shown(&i.state["mode"]), shown(&i.state["last"]));
        Ok(json!({ "type": "text", "text": format!("mode={mode} last={last}") }))
    })
    .keys(
        &[
            ("t", "items for alpha"),
            ("r", "refresh"),
            ("e", "edit"),
            ("a", "agent"),
            ("s", "submit"),
        ],
        |key, _| {
            Ok(match key {
                "t" => json!({ "open_tab": { "tab": "items", "query": "project:alpha" } }),
                "r" => json!({ "refresh": true }),
                "e" => json!({ "launch": { "kind": "editor", "path": "/w/f.rs" } }),
                "a" => json!({ "launch":
                    { "kind": "agent", "path": "/w", "task": "t", "mode": "plan" } }),
                _ => json!({ "action": "create", "state": { "mode": "form" } }),
            })
        },
    );
    view.on_result = |_, result| {
        Ok(if result["ok"] == json!(true) {
            let last = format!("{}:{}", shown(&result["action"]), shown(&result["value"]));
            json!({ "state": { "last": last }, "notify": "closed" })
        } else {
            let last = format!("error:{}", shown(&result["error"]));
            json!({ "state": { "mode": "form", "last": last } })
        })
    };
    view
}

fn tui(views: &[(&str, Fake)]) -> Views {
    views
        .iter()
        .fold(Views::new(Surface::Tui), |all, (tab, view)| {
            all.with(tab, view.clone())
        })
}

struct Harness {
    /// What the next reload finds installed.
    views: Arc<Mutex<Views>>,
    app: ScriptedApp,
}

fn factory(views: Arc<Mutex<Views>>) -> HostFactory {
    Arc::new(move || {
        let host = views.lock().unwrap().host();
        Box::pin(async move { host })
    })
}

async fn app_over(views: Views) -> Harness {
    let views = Arc::new(Mutex::new(views));
    let mut app = ScriptedApp::new(factory(views.clone())).await;
    app.set_now(now());
    Harness { views, app }
}

fn catalogue(rev: u64, tabs: Vec<TabInfo>) -> Catalogue {
    Catalogue { tabs, rev }
}

async fn harness() -> Harness {
    app_over(tui(&[
        ("items", items_view()),
        ("new", form_view()),
        ("broken", broken_view()),
    ]))
    .await
}

fn tabs() -> Vec<TabInfo> {
    vec![
        info("items", 0),
        info("other", 1),
        info("new", 2),
        info("broken", 3),
    ]
}

/// A harness connected with [`tabs`]; `items` is active and has rows a, b, c.
async fn connected() -> Harness {
    let mut h = harness().await;
    let out = h.app.connect(catalogue(1, tabs()), Vec::new()).await;
    assert_eq!(subscribed(&out), ["items", "other", "new", "broken"]);
    h.app
        .server(ServerMsg::Snapshot(snap(
            "items",
            1,
            vec![row("a", "alpha"), row("b", "beta"), row("c", "alpha")],
        )))
        .await;
    h
}

fn sent(out: &[Out]) -> Vec<&ClientMsg> {
    out.iter()
        .filter_map(|o| match o {
            Out::Send(m) => Some(m),
            _ => None,
        })
        .collect()
}

fn action_id(out: &[Out]) -> RequestId {
    match sent(out).as_slice() {
        [ClientMsg::Action(a)] => a.id,
        other => panic!("{other:?}"),
    }
}

fn respond(id: RequestId, outcome: ActionOutcome) -> ServerMsg {
    ServerMsg::ActionResponse(ActionResponse { id, outcome })
}

// ------------------------------------------------------------------ widgets from JSON

#[test]
fn layouts_decode() {
    let w = ok(
        r#"{ "type": "col", "gap": 1, "sizes": [{ "fill": 2 }, { "len": 3 }, { "pct": 20 }], "children": [{ "type": "text", "text": "a" }, { "type": "empty", "text": "b" }, { "type": "hints" }] }"#,
    );
    let TuiWidget::Col {
        children,
        sizes,
        gap,
    } = w
    else {
        panic!()
    };
    assert_eq!(children.len(), 3);
    assert_eq!(sizes.unwrap(), [Size::Fill(2), Size::Len(3), Size::Pct(20)]);
    assert_eq!(gap, Some(1));
    assert!(matches!(
        ok(r#"{ "type": "row", "children": [] }"#),
        TuiWidget::Row { children, sizes: None, gap: None } if children.is_empty()
    ));
}

#[test]
fn block_defaults_to_a_border() {
    let w = ok(r#"{ "type": "block", "child": { "type": "text", "text": "x" } }"#);
    assert!(matches!(
        w,
        TuiWidget::Block {
            border: true,
            title: None,
            tone: None,
            ..
        }
    ));
    let w = ok(
        r#"{ "type": "block", "title": "T", "border": false, "tone": "danger", "child": { "type": "hints" } }"#,
    );
    assert!(matches!(
        w,
        TuiWidget::Block { border: false, tone: Some(Tone::Danger), title: Some(t), .. } if t == "T"
    ));
}

#[test]
fn split_decodes() {
    let w = ok(
        r##"{ "type": "split", "dir": "v", "ratio": 0.25, "a": { "type": "table" }, "b": { "type": "markdown", "text": "# hi" } }"##,
    );
    assert!(
        matches!(w, TuiWidget::Split { dir: widget::Dir::V, ratio, .. } if (ratio - 0.25).abs() < 1e-9)
    );
    assert!(err(r#"{ "type": "split", "dir": "x", "ratio": 1, "a": { "type": "hints" }, "b": { "type": "hints" } }"#).contains("unknown variant `x`"));
}

#[test]
fn table_fields_are_optional() {
    assert_eq!(
        ok(r#"{ "type": "table" }"#),
        TuiWidget::Table {
            columns: None,
            show_tags: None,
            empty: None,
            lines: None,
            align: None,
            tint: None,
        }
    );
    assert_eq!(
        ok(r#"{ "type": "table", "columns": ["name"], "show_tags": false, "empty": "none" }"#),
        TuiWidget::Table {
            columns: Some(vec!["name".into()]),
            show_tags: Some(false),
            empty: Some("none".into()),
            lines: None,
            align: None,
            tint: None,
        }
    );
}

#[test]
fn content_widgets_decode() {
    assert!(matches!(
        ok(r#"{ "type": "list", "cursor": 2, "items": [{ "text": "a", "tone": "info", "badge": "new", "id": "1" }, { "text": "b" }] }"#),
        TuiWidget::List { items, cursor: Some(2) } if items.len() == 2 && items[0].tone == Some(Tone::Info)
    ));
    assert!(matches!(
        ok(
            r#"{ "type": "text", "text": "t", "tone": "muted", "bold": true, "dim": true, "wrap": false }"#
        ),
        TuiWidget::Text {
            bold: true,
            dim: true,
            wrap: Some(false),
            tone: Some(Tone::Muted),
            ..
        }
    ));
    assert!(matches!(
        ok(r#"{ "type": "spans", "spans": [{ "text": "a", "tone": "success", "bold": true }, { "text": "b", "dim": true }] }"#),
        TuiWidget::Spans { spans } if spans.len() == 2 && spans[1].dim
    ));
    assert!(matches!(
        ok(r#"{ "type": "markdown", "text": "**b**" }"#),
        TuiWidget::Markdown { .. }
    ));
    assert!(matches!(
        ok(r#"{ "type": "badge", "text": "ok", "tone": "warning" }"#),
        TuiWidget::Badge {
            tone: Some(Tone::Warning),
            ..
        }
    ));
    assert!(matches!(
        ok(r#"{ "type": "kv", "pairs": [{ "key": "k", "value": "v", "tone": "danger" }] }"#),
        TuiWidget::Kv { pairs } if pairs[0].tone == Some(Tone::Danger)
    ));
    assert_eq!(
        ok(r#"{ "type": "hints" }"#),
        TuiWidget::Hints { scope: None }
    );
    assert!(matches!(
        ok(r#"{ "type": "empty", "text": "nothing" }"#),
        TuiWidget::Empty { .. }
    ));
}

#[test]
fn forms_decode() {
    let w = ok(
        r#"{ "type": "form", "id": "f", "fields": [{ "key": "a", "label": "A", "kind": "text", "required": true, "value": "x" }, { "key": "b", "label": "B", "kind": "secret" }, { "key": "c", "label": "C", "kind": "select", "options": ["1", "2"] }, { "key": "d", "label": "D", "kind": "check", "value": true }, { "key": "e", "label": "E", "kind": "multi", "options": ["x"], "value": ["x"] }], "submit": { "label": "Go", "action": "go", "args": { "n": 1 } } }"#,
    );
    let TuiWidget::Form { id, fields, submit } = w else {
        panic!()
    };
    assert_eq!(id, "f");
    assert_eq!(fields.len(), 5);
    assert!(fields[0].required);
    assert_eq!(fields[3].value, Some(json!(true)));
    assert_eq!(submit.args, Some(json!({ "n": 1 })));
    let e = err(
        r#"{ "type": "form", "id": "f", "fields": [{ "key": "a", "label": "A", "kind": "date" }], "submit": { "label": "Go", "action": "go" } }"#,
    );
    assert!(e.contains("unknown variant `date`"), "{e}");
}

#[test]
fn errors_name_what_is_wrong() {
    let e = err(r#"{ "type": "gauge" }"#);
    assert!(e.contains("unknown variant `gauge`"), "{e}");
    let e = err(r#"{ "type": "text", "txt": "x" }"#);
    assert!(e.contains("unknown field `txt`"), "{e}");
    let e = err(r#"{ "type": "text" }"#);
    assert!(e.contains("missing field `text`"), "{e}");
    let e = err(r#"{ "type": "badge", "text": "x", "tone": "loud" }"#);
    assert!(e.contains("unknown variant `loud`"), "{e}");
    assert!(e.contains("muted"), "{e}");
    let e = err(r#"{ "type": "list", "items": [{ "text": "a", "colour": "red" }] }"#);
    assert!(e.contains("unknown field `colour`"), "{e}");
    let e = err(r#"{ "type": "col", "children": { "x": 1 } }"#);
    assert!(e.contains("expected a sequence"), "{e}");
    let e = err(r#"{ "type": "row", "children": [], "sizes": [{ "wide": 1 }] }"#);
    assert!(e.contains("unknown variant `wide`"), "{e}");
    let e = err(r#"{ "type": "hints", "extra": 1 }"#);
    assert!(e.contains("unknown field `extra`"), "{e}");
}

#[test]
fn vett_view_points_at_the_bad_widget() {
    // The tree decode used by vett-view reports the deepest failing widget.
    let tree = value(
        r#"{ "type": "col", "children": [{ "type": "text", "text": "ok" }, { "type": "badge", "text": "x", "tone": "loud" }] }"#,
    );
    let e = serde_json::from_value::<TuiWidget>(tree).unwrap_err();
    assert!(e.to_string().contains("loud"), "{e}");
}

#[test]
fn trees_find_their_forms_and_tables() {
    let w = ok(
        r#"{ "type": "split", "dir": "h", "ratio": 0.5, "a": { "type": "table" }, "b": { "type": "block", "child": { "type": "form", "id": "f", "fields": [], "submit": { "label": "s", "action": "a" } } } }"#,
    );
    assert!(w.has_table());
    assert_eq!(w.forms().len(), 1);
}

#[test]
fn layout_widgets_decode() {
    let w = ok(
        r#"{ "type": "tabs", "selected": 2, "select": { "state_key": "page" }, "pages": [{ "title": "A", "child": { "type": "text", "text": "a" } }, { "title": "B", "badge": "3", "tone": "danger", "child": { "type": "text", "text": "b" } }] }"#,
    );
    let TuiWidget::Tabs {
        pages,
        selected: 2,
        select: Some(sel),
    } = w
    else {
        panic!()
    };
    assert_eq!(sel.state_key, "page");
    assert_eq!(pages[1].tone, Some(Tone::Danger));
    assert!(matches!(
        ok(r#"{ "type": "tabs", "selected": 1, "pages": [] }"#),
        TuiWidget::Tabs { pages, .. } if pages.is_empty()
    ));
    assert!(matches!(
        ok(
            r#"{ "type": "scroll", "offset": 3, "max_height": 10, "child": { "type": "markdown", "text": "x" } }"#
        ),
        TuiWidget::Scroll {
            offset: Some(3),
            max_height: Some(10),
            ..
        }
    ));
    assert!(matches!(
        ok(
            r#"{ "type": "overlay", "width": 50, "height": 40, "title": "Sure?", "child": { "type": "table" }, "top": { "type": "text", "text": "y/n" } }"#
        ),
        TuiWidget::Overlay {
            width: Some(50),
            title: Some(_),
            ..
        }
    ));
    assert_eq!(
        ok(r#"{ "type": "spacer" }"#),
        TuiWidget::Spacer { size: None }
    );
    assert_eq!(
        ok(r#"{ "type": "spacer", "size": 2 }"#),
        TuiWidget::Spacer { size: Some(2) }
    );
}

#[test]
fn layout_widget_errors_name_what_is_wrong() {
    let e = err(r#"{ "type": "tabs", "selected": 0, "pages": [] }"#);
    assert!(e.contains("whole number from 1"), "{e}");
    let e = err(
        r#"{ "type": "tabs", "selected": 1, "pages": [{ "title": "a", "child": { "type": "hints" }, "icon": "x" }] }"#,
    );
    assert!(e.contains("unknown field `icon`"), "{e}");
    let e = err(r#"{ "type": "tabs", "selected": 1, "pages": [], "select": { "key": "p" } }"#);
    assert!(e.contains("unknown field `key`"), "{e}");
    let e = err(r#"{ "type": "tabs", "selected": 1, "pages": { "x": 1 } }"#);
    assert!(e.contains("expected a sequence"), "{e}");
    let e = err(r#"{ "type": "overlay", "child": { "type": "hints" } }"#);
    assert!(e.contains("missing field `top`"), "{e}");
    let e = err(r#"{ "type": "spacer", "width": 1 }"#);
    assert!(e.contains("unknown field `width`"), "{e}");
    let e = err(r#"{ "type": "scroll" }"#);
    assert!(e.contains("missing field `child`"), "{e}");
}

const FORM: &str =
    r#"{ "type": "form", "id": "%s", "fields": [], "submit": { "label": "s", "action": "a" } }"#;

fn form_src(id: &str) -> String {
    FORM.replace("%s", id)
}

#[test]
fn forms_inside_layout_containers_are_found() {
    let src = format!(
        r#"{{ "type": "overlay", "title": "t", "child": {{ "type": "row", "children": [{g}, {{ "type": "block", "title": "c", "child": {c} }}] }}, "top": {{ "type": "tabs", "selected": 2, "pages": [{{ "title": "hidden", "child": {hidden} }}, {{ "title": "shown", "child": {{ "type": "split", "dir": "h", "ratio": 0.3, "a": {side}, "b": {{ "type": "scroll", "child": {main} }} }} }}] }} }}"#,
        g = form_src("grid"),
        c = form_src("card"),
        hidden = form_src("hidden"),
        side = form_src("side"),
        main = form_src("main"),
    );
    let w = ok(&src);
    let ids: Vec<&str> = w
        .forms()
        .iter()
        .map(|f| match f {
            TuiWidget::Form { id, .. } => id.as_str(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(ids, ["grid", "card", "side", "main"]);
}

async fn draw_src(src: &str, w: u16, h: u16) -> Buffer {
    let v = instance(snap("t", 1, vec![])).await;
    draw_tree(&ok(src), &v, &FormUi::default(), w, h).0
}

#[tokio::test]
async fn tabs_show_titles_and_only_the_selected_page() {
    let buf = draw_src(
        r#"{ "type": "tabs", "selected": 2, "pages": [{ "title": "Overview", "child": { "type": "text", "text": "first page" } }, { "title": "Checks", "badge": "2", "tone": "danger", "child": { "type": "text", "text": "second page" } }] }"#,
        40,
        4,
    )
    .await;
    let s = screen(&buf);
    assert!(s.contains(" Overview ") && s.contains(" Checks "), "{s}");
    assert!(s.contains(" 2 "), "{s}");
    assert!(
        s.contains("second page") && !s.contains("first page"),
        "{s}"
    );
    let (x, y) = find_text(&buf, "Checks").unwrap();
    assert!(buf[(x, y)].modifier.contains(Modifier::REVERSED));
    let (x, y) = find_text(&buf, "Overview").unwrap();
    assert!(!buf[(x, y)].modifier.contains(Modifier::REVERSED));
    // Past the end shows the last page.
    let buf = draw_src(
        r#"{ "type": "tabs", "selected": 9, "pages": [{ "title": "A", "child": { "type": "text", "text": "a!" } }, { "title": "B", "child": { "type": "text", "text": "b!" } }] }"#,
        20,
        3,
    )
    .await;
    assert!(screen(&buf).contains("b!"));
}

#[tokio::test]
async fn scroll_clips_at_the_offset_with_a_scrollbar() {
    let text: Vec<String> = (1..=20).map(|i| format!("line{i:02}")).collect();
    let src = format!(
        r#"{{ "type": "scroll", "offset": 5, "child": {{ "type": "text", "text": "{}" }} }}"#,
        text.join("\\n")
    );
    let buf = draw_src(&src, 12, 4).await;
    let s = screen(&buf);
    assert!(line_text(&buf, 0).starts_with("line06"), "{s}");
    assert!(line_text(&buf, 3).starts_with("line09"), "{s}");
    assert!(!s.contains("line05") && !s.contains("line10"), "{s}");
    // The scrollbar is the last column.
    let bar: String = (0..4).map(|y| buf[(11, y)].symbol().to_owned()).collect();
    assert!(bar.trim() != "", "scrollbar in {s:?}");
    // An offset past the end stops at the last screenful; short content has no bar.
    let src = src.replace("\"offset\": 5", "\"offset\": 99");
    let buf = draw_src(&src, 12, 4).await;
    assert!(line_text(&buf, 3).starts_with("line20"), "{}", screen(&buf));
    let buf = draw_src(
        r#"{ "type": "scroll", "child": { "type": "text", "text": "short" } }"#,
        12,
        4,
    )
    .await;
    assert_eq!(buf[(11, 0)].symbol(), " ");
    // max_height caps the area.
    let src = src.replace("\"offset\": 99", "\"max_height\": 2");
    let buf = draw_src(&src, 12, 4).await;
    assert!(screen(&buf).contains("line02") && !screen(&buf).contains("line03"));
}

#[tokio::test]
async fn overlay_is_centred_over_its_base() {
    let base: Vec<String> = (0..10).map(|_| "x".repeat(40)).collect();
    let src = format!(
        r#"{{ "type": "overlay", "width": 50, "height": 50, "title": "Sure?", "child": {{ "type": "text", "text": "{}" }}, "top": {{ "type": "text", "text": "TOP" }} }}"#,
        base.join("\\n")
    );
    let buf = draw_src(&src, 40, 10).await;
    let s = screen(&buf);
    // 20x5 at (10, 2): the border's corner, the title, the child inside.
    assert_eq!(buf[(10, 2)].symbol(), "┌", "{s}");
    assert_eq!(buf[(29, 6)].symbol(), "┘", "{s}");
    assert!(line_text(&buf, 2).contains("Sure?"), "{s}");
    assert_eq!(find_text(&buf, "TOP"), Some((12, 3)));
    // The base shows around it and is cleared under it.
    assert_eq!(buf[(0, 0)].symbol(), "x");
    assert_eq!(buf[(15, 4)].symbol(), " ");
    assert_eq!(
        render::centred(Rect::new(0, 0, 40, 10), 50, 50),
        Rect::new(10, 2, 20, 5)
    );
}

#[tokio::test]
async fn spacer_takes_its_size_in_a_col() {
    let buf = draw_src(
        r#"{ "type": "col", "children": [{ "type": "text", "text": "top" }, { "type": "spacer", "size": 2 }, { "type": "text", "text": "bottom" }], "sizes": [{ "len": 1 }] }"#,
        20,
        6,
    )
    .await;
    assert_eq!(find_text(&buf, "top"), Some((0, 0)));
    // The spacer is 2 rows; the rest fills.
    assert_eq!(find_text(&buf, "bottom"), Some((0, 3)));
    let buf = draw_src(
        r#"{ "type": "row", "children": [{ "type": "spacer", "size": 4 }, { "type": "text", "text": "R" }] }"#,
        20,
        1,
    )
    .await;
    assert_eq!(find_text(&buf, "R"), Some((4, 0)));
}

// ------------------------------------------------------------------ rendering

#[test]
fn durations_read_naturally() {
    assert_eq!(duration(450), "450ms");
    assert_eq!(duration(3_200), "3.2s");
    assert_eq!(duration(245_000), "4m 05s");
    assert_eq!(duration(7_800_000), "2h 10m");
    assert_eq!(duration(3 * 86_400_000 + 4 * 3_600_000), "3d 4h");
}

#[test]
fn every_value_kind_formats() {
    let n = now();
    let ts: jiff::Timestamp = "2026-12-19T09:00:00Z".parse().unwrap();
    let cases = [
        (Value::Null, ""),
        (Value::Bool(true), "yes"),
        (Value::Bool(false), "no"),
        (Value::Int(42), "42"),
        (Value::Float(1.5), "1.5"),
        (Value::String("s".into()), "s"),
        (Value::Timestamp(ts), "3h ago"),
        (Value::DurationMs(1_500), "1.5s"),
        (
            Value::List(vec![Value::String("a".into()), Value::Int(2)]),
            "a, 2",
        ),
        (
            Value::Map(BTreeMap::from([("k".to_owned(), Value::Int(1))])),
            "k=1",
        ),
        (
            Value::Link {
                label: "PR #1".into(),
                uri: "https://x".into(),
            },
            "PR #1",
        ),
        (
            Value::Badge {
                text: "ok".into(),
                tone: vett_protocol::Tone::Success,
            },
            "ok",
        ),
        (Value::Unsupported, ""),
    ];
    for (v, want) in cases {
        assert_eq!(value_text(&v, n), want, "{v:?}");
    }
}

#[tokio::test]
async fn value_cells_render_in_the_table() {
    let ts: jiff::Timestamp = "2026-12-19T11:58:00Z".parse().unwrap();
    let mut s = snap(
        "items",
        1,
        vec![
            Row::new("r")
                .cell("name", "r")
                .cell("when", Value::Timestamp(ts))
                .cell("took", Value::DurationMs(90_000))
                .cell(
                    "link",
                    Value::Link {
                        label: "home".into(),
                        uri: "https://h".into(),
                    },
                )
                .cell(
                    "state",
                    Value::Badge {
                        text: "open".into(),
                        tone: vett_protocol::Tone::Success,
                    },
                )
                .cell(
                    "tags",
                    Value::List(vec![Value::String("x".into()), Value::String("y".into())]),
                ),
        ],
    );
    s.columns = vec![
        col("name", "Name", ValueKind::String),
        col("when", "When", ValueKind::Timestamp),
        col("took", "Took", ValueKind::Duration),
        col("link", "Link", ValueKind::Link),
        col("state", "State", ValueKind::Badge),
        col("tags", "Tags", ValueKind::List),
    ];
    let v = instance(s).await;
    let (buf, _) = draw_tree(&ok(r#"{ "type": "table" }"#), &v, &FormUi::default(), 90, 4);
    let text = screen(&buf);
    for want in ["When", "2m ago", "1m 30s", "home", "open", "x, y"] {
        assert!(text.contains(want), "{want} in\n{text}");
    }
    let (x, y) = find_text(&buf, "home").unwrap();
    assert!(buf[(x, y)].modifier.contains(Modifier::UNDERLINED));
    let (x, y) = find_text(&buf, "open").unwrap();
    // A badge: the tone's colour, reversed by the terminal; no painted background.
    assert_eq!(buf[(x, y)].fg, Color::Green);
    assert_eq!(buf[(x, y)].bg, Color::Reset);
    assert!(buf[(x, y)].modifier.contains(Modifier::REVERSED));
}

#[tokio::test]
async fn table_draws_cursor_selection_and_tags() {
    let mut rows = vec![row("a", "p"), row("b", "p"), row("c", "p")];
    rows[1].tag = Some(RuleTag {
        rule: "hot".into(),
        label: "hot".into(),
        tone: vett_protocol::Tone::Danger,
    });
    let mut v = instance(snap("items", 1, rows)).await;
    v.move_cursor(vett_view::Move::Down);
    v.move_cursor(vett_view::Move::Down);
    v.toggle_selection();
    v.move_cursor(vett_view::Move::Up);
    let (buf, drawn) = draw_tree(&ok(r#"{ "type": "table" }"#), &v, &FormUi::default(), 30, 6);
    assert_eq!(drawn.table_height, Some(5));
    assert!(line_text(&buf, 0).contains("Name"));
    assert!(buf[(0, 0)].modifier.contains(Modifier::BOLD));
    // b (row 2 on screen) has the cursor: reversed.
    let (x, y) = find_text(&buf, "b").unwrap();
    assert_eq!(y, 2);
    assert!(buf[(x, y)].modifier.contains(Modifier::REVERSED));
    // c is selected.
    assert!(line_text(&buf, 3).starts_with("[x]"), "{}", screen(&buf));
    assert!(line_text(&buf, 1).starts_with("[ ]"), "{}", screen(&buf));
    // The tag, in its tone.
    let (x, y) = find_text(&buf, "hot").unwrap();
    assert_eq!(y, 2);
    // A badge: the tone's colour, reversed by the terminal; no painted background.
    assert_eq!(buf[(x, y)].fg, Color::Red);
    assert_eq!(buf[(x, y)].bg, Color::Reset);
    assert!(buf[(x, y)].modifier.contains(Modifier::REVERSED));
    // Without tags.
    let (buf, _) = draw_tree(
        &ok(r#"{ "type": "table", "show_tags": false }"#),
        &v,
        &FormUi::default(),
        30,
        6,
    );
    assert!(find_text(&buf, "hot").is_none());
}

#[tokio::test]
async fn table_picks_columns_and_says_when_empty() {
    let v = instance(snap("items", 1, vec![row("a", "alpha")])).await;
    let (buf, _) = draw_tree(
        &ok(r#"{ "type": "table", "columns": ["project", "name"] }"#),
        &v,
        &FormUi::default(),
        40,
        3,
    );
    let head = line_text(&buf, 0);
    assert!(
        head.find("project").unwrap() < head.find("Name").unwrap(),
        "{head}"
    );
    assert!(line_text(&buf, 1).contains("alpha"));
    let v = instance(snap("items", 1, vec![])).await;
    let (buf, _) = draw_tree(
        &ok(r#"{ "type": "table", "empty": "all clear" }"#),
        &v,
        &FormUi::default(),
        40,
        4,
    );
    assert!(screen(&buf).contains("all clear"));
}

#[tokio::test]
async fn model_errors_show_above_the_table() {
    let mut s = snap("items", 1, vec![row("a", "p")]);
    s.error = Some(ModelError {
        message: "gh is down".into(),
        kind: None,
    });
    let v = instance(s).await;
    let (buf, _) = draw_tree(&ok(r#"{ "type": "table" }"#), &v, &FormUi::default(), 40, 4);
    assert!(line_text(&buf, 0).contains("error: gh is down"));
    assert!(line_text(&buf, 1).contains("Name"));
}

#[tokio::test]
async fn layout_honours_sizes_and_gap() {
    let v = instance(snap("items", 1, vec![])).await;
    let tree = ok(
        r#"{ "type": "row", "gap": 2, "sizes": [{ "len": 5 }, { "fill": 1 }], "children": [{ "type": "text", "text": "LEFT" }, { "type": "text", "text": "RIGHT" }] }"#,
    );
    let (buf, _) = draw_tree(&tree, &v, &FormUi::default(), 30, 1);
    assert_eq!(find_text(&buf, "LEFT"), Some((0, 0)));
    assert_eq!(find_text(&buf, "RIGHT"), Some((7, 0)));
    let tree = ok(
        r#"{ "type": "col", "sizes": [{ "len": 1 }, { "pct": 50 }, { "fill": 1 }], "children": [{ "type": "text", "text": "A" }, { "type": "text", "text": "B" }, { "type": "text", "text": "C" }] }"#,
    );
    let (buf, _) = draw_tree(&tree, &v, &FormUi::default(), 5, 11);
    assert_eq!(find_text(&buf, "A"), Some((0, 0)));
    assert_eq!(find_text(&buf, "B"), Some((0, 1)));
    assert_eq!(find_text(&buf, "C"), Some((0, 7)));
    let tree = ok(
        r#"{ "type": "split", "dir": "h", "ratio": 0.25, "a": { "type": "text", "text": "A" }, "b": { "type": "text", "text": "B" } }"#,
    );
    let (buf, _) = draw_tree(&tree, &v, &FormUi::default(), 40, 1);
    assert_eq!(find_text(&buf, "B"), Some((10, 0)));
}

#[tokio::test]
async fn blocks_lists_and_text_render() {
    let v = instance(snap("items", 1, vec![])).await;
    let tree = ok(
        r##"{ "type": "block", "title": "Panel", "tone": "warning", "child": { "type": "col", "children": [{ "type": "list", "cursor": 2, "items": [{ "text": "one" }, { "text": "two", "badge": "b", "tone": "info" }] }, { "type": "kv", "pairs": [{ "key": "branch", "value": "main", "tone": "success" }] }, { "type": "spans", "spans": [{ "text": "bold", "bold": true }, { "text": " plain" }] }, { "type": "badge", "text": "B", "tone": "danger" }, { "type": "markdown", "text": "# Head\n- item **strong**" }, { "type": "empty", "text": "void" }] } }"##,
    );
    let (buf, _) = draw_tree(&tree, &v, &FormUi::default(), 40, 40);
    let s = screen(&buf);
    for want in [
        "Panel",
        "one",
        "two",
        "branch",
        "main",
        "bold plain",
        "Head",
        "• item strong",
        "void",
    ] {
        assert!(s.contains(want), "{want} in\n{s}");
    }
    assert_eq!(buf[(0, 0)].fg, Color::Yellow, "border in the tone");
    let (x, y) = find_text(&buf, "two").unwrap();
    assert!(buf[(x, y)].modifier.contains(Modifier::REVERSED));
    assert_eq!(buf[(x, y)].fg, Color::Cyan);
    let (x, y) = find_text(&buf, "main").unwrap();
    assert_eq!(buf[(x, y)].fg, Color::Green);
    let (x, y) = find_text(&buf, "strong").unwrap();
    assert!(buf[(x, y)].modifier.contains(Modifier::BOLD));
}

#[tokio::test]
async fn hints_show_view_and_builtin_keys() {
    let v = instance(snap("items", 1, vec![])).await;
    let (buf, _) = draw_tree(
        &TuiWidget::Hints { scope: None },
        &v,
        &FormUi::default(),
        200,
        1,
    );
    let line = line_text(&buf, 0);
    // Built-in (global) keys are always collapsed behind `?`.
    assert_eq!(line.trim_end(), "… ? more", "{line}");
    let l = render::hints(&[KeyHelp {
        short: None,
        key: "d".into(),
        help: "delete".into(),
        scope: vett_view::Scope::Package,
        from: None,
    }]);
    assert_eq!(l.to_string(), "d delete");
}

#[tokio::test]
async fn forms_render_masked_and_focused() {
    let mut v = instance(snap("new", 1, vec![])).await;
    let tree = ok(FORM_VIEW);
    v.form_set("new", "title", json!("hello")).unwrap();
    v.form_set("new", "token", json!("pw")).unwrap();
    v.form_set("new", "draft", json!(true)).unwrap();
    v.form_set("new", "labels", json!(["b"])).unwrap();
    let ui = FormUi {
        focus: Some(0),
        ..FormUi::default()
    };
    let (buf, _) = draw_tree(&tree, &v, &ui, 40, 12);
    let s = screen(&buf);
    assert!(s.contains("Title*  hello"), "{s}");
    assert!(s.contains("Token   ••"), "{s}");
    assert!(!s.contains("pw"));
    assert!(s.contains("‹ bug ›"), "{s}");
    assert!(s.contains("Draft   [x]"), "{s}");
    assert!(s.contains("[ ] a") && s.contains("[x] b"), "{s}");
    assert!(s.contains("[ Create ]"), "{s}");
    // The text cursor sits after the text on the focused field.
    let (x, y) = find_text(&buf, "hello").unwrap();
    assert!(buf[(x + 5, y)].modifier.contains(Modifier::REVERSED));
    assert_eq!(buf[(0, y)].fg, Color::Cyan);
}

// ------------------------------------------------------------------ the shell

#[tokio::test]
async fn connecting_subscribes_the_first_tab_and_draws_it() {
    let h = connected().await;
    assert_eq!(h.app.active(), Some(&TabId::from("items")));
    let (buf, drawn) = app_screen(&h.app, 60, 12);
    let s = screen(&buf);
    assert!(line_text(&buf, 0).starts_with(" 1 Items "), "{s}");
    assert!(s.contains("Items (3)"), "{s}");
    assert!(s.contains("d delete"), "{s}");
    assert!(drawn.table_height.is_some());
}

#[tokio::test]
async fn switching_tabs_moves_the_subscription() {
    let mut h = connected().await;
    let out = h
        .app
        .server(ServerMsg::Snapshot(snap("other", 1, vec![])))
        .await;
    assert_eq!(
        sent(&out),
        [&ClientMsg::Unsubscribe {
            tab: "other".into()
        }],
        "a page in the background is let go once it loaded"
    );
    let out = h.app.key(ctrl('2')).await;
    assert_eq!(
        sent(&out),
        [
            &ClientMsg::Unsubscribe {
                tab: "items".into()
            },
            &ClientMsg::Subscribe {
                tab: "other".into()
            }
        ]
    );
    assert_eq!(h.app.active(), Some(&TabId::from("other")));
    let out = h.app.key(key('[')).await;
    assert_eq!(
        sent(&out),
        [
            &ClientMsg::Unsubscribe {
                tab: "other".into()
            },
            &ClientMsg::Subscribe {
                tab: "items".into()
            }
        ]
    );
    // The tab instance (and its cursor) survived.
    assert!(h.app.tab("other").is_some());
    // Switching to the active tab sends nothing.
    nothing(&h.app.key(ctrl('1')).await);
}

#[tokio::test]
async fn tab_without_a_view_uses_the_default_table() {
    let mut h = connected().await;
    h.app.key(ctrl('2')).await;
    h.app
        .server(ServerMsg::Snapshot(snap("other", 1, vec![row("z", "p")])))
        .await;
    let (buf, _) = app_screen(&h.app, 50, 10);
    let s = screen(&buf);
    assert!(s.contains("Other"), "{s}");
    assert!(s.contains(" z "), "{s}");
}

#[tokio::test]
async fn shortcuts_switch_tabs_including_sequences() {
    let mut h = harness().await;
    let mut t = tabs();
    t[1].shortcut = Some("g o".into());
    t[2].shortcut = Some("N".into());
    h.app.connect(catalogue(1, t), Vec::new()).await;
    h.app
        .server(ServerMsg::Snapshot(snap(
            "items",
            1,
            vec![row("a", "p"), row("b", "p")],
        )))
        .await;
    h.app.key(key('g')).await;
    assert_eq!(h.app.active(), Some(&TabId::from("items")), "waits");
    h.app.key(key('o')).await;
    assert_eq!(h.app.active(), Some(&TabId::from("other")));
    h.app.key(ctrl('1')).await;
    // An abandoned sequence replays: `g` (top) then `j` (down).
    h.app.key(key('j')).await;
    h.app.key(key('g')).await;
    h.app.key(key('j')).await;
    assert_eq!(h.app.active_tab().unwrap().view.cursor(), Some(1));
    h.app.key(ctrl('N')).await;
    assert_eq!(h.app.active(), Some(&TabId::from("new")));
}

#[tokio::test]
async fn deltas_apply_and_a_gap_asks_for_a_resync_once() {
    let mut h = connected().await;
    let ok_delta = ModelDelta {
        tab: "items".into(),
        base_rev: 1,
        rev: 2,
        ops: vec![RowOp::Upsert { row: row("d", "p") }],
    };
    nothing(&h.app.server(ServerMsg::Delta(ok_delta)).await);
    assert_eq!(h.app.active_tab().unwrap().view.rows().len(), 4);
    let gap = ModelDelta {
        tab: "items".into(),
        base_rev: 7,
        rev: 8,
        ops: vec![],
    };
    let out = h.app.server(ServerMsg::Delta(gap.clone())).await;
    assert_eq!(
        sent(&out),
        [&ClientMsg::Resync {
            tab: "items".into()
        }]
    );
    // Further deltas wait for the snapshot without asking again.
    nothing(&h.app.server(ServerMsg::Delta(gap)).await);
    h.app
        .server(ServerMsg::Snapshot(snap("items", 9, vec![row("a", "p")])))
        .await;
    assert!(!h.app.active_tab().unwrap().view.needs_resync());
    assert_eq!(h.app.active_tab().unwrap().view.rows().len(), 1);
}

#[tokio::test]
async fn actions_go_to_the_daemon_and_done_shows_briefly() {
    let mut h = connected().await;
    h.app.key(key('j')).await;
    let out = h.app.key(key('d')).await;
    let ClientMsg::Action(req) = sent(&out)[0] else {
        panic!()
    };
    assert_eq!(req.action, "delete");
    assert_eq!(req.tab, TabId::from("items"));
    assert_eq!(req.rows, ["b".into()]);
    h.app
        .server(respond(req.id, ActionOutcome::Done { result: Json::Null }))
        .await;
    let n = h.app.notice().unwrap();
    assert_eq!(n.kind, NoticeKind::Success);
    assert_eq!(n.text, "delete: done");
    assert!(!h.app.tick(Instant::now()));
    assert!(h.app.tick(Instant::now() + super::shell::NOTICE_TTL));
    assert!(h.app.notice().is_none());
}

#[tokio::test]
async fn action_failures_show_their_message() {
    let mut h = connected().await;
    let id = action_id(&h.app.key(key('d')).await);
    h.app
        .server(respond(
            id,
            ActionOutcome::Failed {
                error: PrimError::new(ErrKind::External, "gh exited 1"),
            },
        ))
        .await;
    let n = h.app.notice().unwrap();
    assert_eq!(n.kind, NoticeKind::Error);
    assert_eq!(n.text, "delete failed: gh exited 1");
    let (buf, _) = app_screen(&h.app, 60, 10);
    let (x, y) = find_text(&buf, "delete failed").unwrap();
    assert_eq!(y, 9);
    assert_eq!(buf[(x, y)].fg, Color::Red);
}

#[tokio::test]
async fn confirmation_flow_sends_confirm_on_yes() {
    let mut h = connected().await;
    let id = action_id(&h.app.key(key('d')).await);
    let preview = json!({
        "result": null,
        "effects": [
            { "primitive": "git.branch_delete", "effect": "destructive", "preview": { "branch": "feat/x" } },
            { "primitive": "fs.write", "effect": "write", "preview": null },
        ]
    });
    h.app
        .server(respond(
            id,
            ActionOutcome::NeedsConfirmation {
                preview,
                token: ConfirmToken("tok".into()),
            },
        ))
        .await;
    assert!(matches!(h.app.mode(), Mode::Confirm { action, .. } if action == "delete"));
    let (buf, _) = app_screen(&h.app, 80, 20);
    let s = screen(&buf);
    for want in [
        "Delete branch?",
        "This will:",
        "• git.branch_delete (destructive)",
        "branch: feat/x",
        "• fs.write (write)",
        "y Delete branch",
        "N Go back",
    ] {
        assert!(s.contains(want), "{want} in\n{s}");
    }
    let out = h.app.key(key('y')).await;
    let [ClientMsg::Confirm(c)] = sent(&out)[..] else {
        panic!("{out:?}")
    };
    assert_eq!(c.token, ConfirmToken("tok".into()));
    assert_ne!(c.id, id, "a fresh id");
    assert_eq!(h.app.mode(), &Mode::Normal);
    h.app
        .server(respond(c.id, ActionOutcome::Done { result: Json::Null }))
        .await;
    assert_eq!(h.app.notice().unwrap().text, "delete: done");
}

#[tokio::test]
async fn confirmation_defaults_to_no() {
    let mut h = connected().await;
    let id = action_id(&h.app.key(key('d')).await);
    h.app
        .server(respond(
            id,
            ActionOutcome::NeedsConfirmation {
                preview: json!({}),
                token: ConfirmToken("t".into()),
            },
        ))
        .await;
    let (buf, _) = app_screen(&h.app, 60, 14);
    assert!(screen(&buf).contains("No recorded effects."));
    nothing(&h.app.key(code(KeyCode::Enter)).await);
    assert_eq!(h.app.mode(), &Mode::Normal);
    assert_eq!(h.app.notice().unwrap().text, "delete: cancelled");
}

#[tokio::test]
async fn dry_run_previews_show_and_close() {
    let mut h = connected().await;
    let id = action_id(&h.app.key(key('d')).await);
    h.app
        .server(respond(
            id,
            ActionOutcome::Preview {
                preview: json!({ "effects": [{ "primitive": "x.y", "effect": "write" }] }),
            },
        ))
        .await;
    let (buf, _) = app_screen(&h.app, 60, 14);
    assert!(screen(&buf).contains("Dry run: delete"));
    h.app.key(key('z')).await;
    assert_eq!(h.app.mode(), &Mode::Normal);
}

#[tokio::test]
async fn local_effects_reach_the_runtime() {
    let mut h = connected().await;
    assert_eq!(h.app.key(key('y')).await, [Out::Copy("a".into())]);
    assert_eq!(
        h.app.key(key('u')).await,
        [Out::OpenUrl("https://example.com".into())]
    );
    h.app.key(key('n')).await;
    assert_eq!(h.app.notice().unwrap().text, "hello");
    let out = h.app.key(key('o')).await;
    assert_eq!(h.app.active(), Some(&TabId::from("other")));
    assert_eq!(
        sent(&out),
        [&ClientMsg::Unsubscribe {
            tab: "items".into()
        }],
        "`other` is loading since the start"
    );
    assert_eq!(h.app.key(key('q')).await, [Out::Quit]);
    assert!(h.app.quit());
}

#[tokio::test]
async fn view_errors_replace_the_tab_and_never_panic() {
    let mut h = connected().await;
    h.app.key(key('x')).await;
    let (buf, _) = app_screen(&h.app, 70, 12);
    let s = screen(&buf);
    assert!(s.contains("view error"), "{s}");
    assert!(s.contains("view `items.tui` failed in key `x`"), "{s}");
    assert!(s.contains("boom"), "{s}");
    // The next key clears it.
    h.app.key(key('j')).await;
    assert!(h.app.active_tab().unwrap().shown().is_ok());
    // A broken render shows the tree error.
    h.app.key(ctrl('4')).await;
    let (buf, _) = app_screen(&h.app, 70, 12);
    let s = screen(&buf);
    assert!(s.contains("invalid widget tree"), "{s}");
    assert!(s.contains("txt"), "{s}");
}

#[tokio::test]
async fn query_bar_filters_and_shows_problems() {
    let mut h = connected().await;
    h.app.key(key('/')).await;
    assert!(matches!(h.app.mode(), Mode::Query { .. }));
    for c in "name:b".chars() {
        h.app.key(key(c)).await;
    }
    assert_eq!(h.app.active_tab().unwrap().view.rows().len(), 1);
    h.app.key(code(KeyCode::Enter)).await;
    assert_eq!(h.app.mode(), &Mode::Normal);
    let (buf, _) = app_screen(&h.app, 60, 10);
    assert!(
        line_text(&buf, 8).starts_with("/name:b"),
        "{}",
        screen(&buf)
    );
    // Problems show inline; esc restores the query.
    h.app.key(key('/')).await;
    for c in " nope:1".chars() {
        h.app.key(key(c)).await;
    }
    let (buf, _) = app_screen(&h.app, 80, 10);
    assert!(line_text(&buf, 8).contains('⚠'), "{}", screen(&buf));
    h.app.key(code(KeyCode::Esc)).await;
    assert_eq!(h.app.active_tab().unwrap().view.query(), "name:b");
}

#[tokio::test]
async fn focus_applies_to_every_view() {
    let mut h = connected().await;
    h.app.key(ctrl('2')).await;
    h.app.key(ctrl('1')).await;
    h.app.set_projects(vec!["alpha".into(), "beta".into()]);
    h.app.key(key('P')).await;
    let (buf, _) = app_screen(&h.app, 60, 14);
    assert!(screen(&buf).contains("Focus projects"));
    h.app.key(code(KeyCode::Char(' '))).await;
    h.app.key(code(KeyCode::Enter)).await;
    assert_eq!(h.app.focus(), ["alpha"]);
    assert_eq!(h.app.tab("items").unwrap().view.focus(), ["alpha"]);
    assert_eq!(h.app.tab("other").unwrap().view.focus(), ["alpha"]);
    let ids: Vec<&str> = h
        .app
        .active_tab()
        .unwrap()
        .view
        .rows()
        .iter()
        .map(|r| r.id.0.as_str())
        .collect();
    assert_eq!(ids, ["a", "c"]);
    // Tabs opened later get it too.
    h.app.key(ctrl('3')).await;
    assert_eq!(h.app.tab("new").unwrap().view.focus(), ["alpha"]);
    let (buf, _) = app_screen(&h.app, 80, 10);
    assert!(line_text(&buf, 0).contains("focus: alpha"));
}

#[tokio::test]
async fn reload_rebuilds_views_and_resubscribes() {
    let mut h = connected().await;
    h.app.key(key('/')).await;
    h.app.key(key('a')).await;
    h.app.key(code(KeyCode::Enter)).await;
    // The package changes, then the daemon reloads.
    let v2 = Fake::new(|_| Ok(json!({ "type": "text", "text": "v2" })));
    *h.views.lock().unwrap() = tui(&[("items", v2)]);
    let out = h
        .app
        .server(ServerMsg::Catalogue(catalogue(2, tabs())))
        .await;
    assert_eq!(subscribed(&out), ["items", "other", "new", "broken"]);
    assert_eq!(h.app.notice().unwrap().text, "packages reloaded");
    assert_eq!(h.app.active_tab().unwrap().view.query(), "a", "query kept");
    let (buf, _) = app_screen(&h.app, 40, 6);
    assert!(screen(&buf).contains("v2"));
    // The same rev again is not a reload.
    let out = h
        .app
        .server(ServerMsg::Catalogue(catalogue(2, tabs())))
        .await;
    nothing(&out);
}

#[tokio::test]
async fn removed_tabs_close_and_the_first_takes_over() {
    let mut h = connected().await;
    let out = h
        .app
        .server(ServerMsg::Catalogue(catalogue(3, vec![info("other", 0)])))
        .await;
    assert_eq!(
        sent(&out),
        [&ClientMsg::Subscribe {
            tab: "other".into()
        }]
    );
    assert!(h.app.tab("items").is_none());
}

#[tokio::test]
async fn diagnostics_toggle_in_a_panel() {
    let mut h = connected().await;
    h.app
        .server(ServerMsg::Diagnostics {
            diagnostics: vec![Diagnostic {
                source: "loader".into(),
                package: Some("prs".into()),
                file: Some("package.ron".into()),
                line: Some(3),
                message: "unexpected symbol".into(),
                severity: Severity::Error,
            }],
        })
        .await;
    assert!(h.app.notice().unwrap().text.contains("press D"));
    h.app.key(key('D')).await;
    assert!(h.app.showing_diagnostics());
    let (buf, _) = app_screen(&h.app, 80, 16);
    let s = screen(&buf);
    assert!(s.contains("Diagnostics"), "{s}");
    assert!(s.contains("prs:package.ron:3: unexpected symbol"), "{s}");
    h.app.key(key('D')).await;
    assert!(!h.app.showing_diagnostics());
}

#[tokio::test]
async fn disconnect_and_reconnect_resubscribe() {
    let mut h = connected().await;
    h.app.disconnect();
    assert!(!h.app.connected());
    let (buf, _) = app_screen(&h.app, 60, 8);
    assert!(line_text(&buf, 0).contains("offline"));
    // Keys still work offline but send nothing.
    nothing(&sent(&h.app.key(ctrl('2')).await));
    let out = h.app.connect(catalogue(1, tabs()), Vec::new()).await;
    assert_eq!(subscribed(&out), ["other", "items", "new", "broken"]);
    assert_eq!(h.app.notice().unwrap().text, "reconnected to the daemon");
}

#[tokio::test]
async fn window_height_follows_the_table() {
    let mut h = harness().await;
    h.app.connect(catalogue(1, tabs()), Vec::new()).await;
    let rows = (0..50).map(|i| row(&format!("r{i:02}"), "p")).collect();
    h.app
        .server(ServerMsg::Snapshot(snap("items", 1, rows)))
        .await;
    let (_, drawn) = app_screen(&h.app, 60, 12);
    let height = drawn.table_height.unwrap();
    assert!(h.app.set_table_height(drawn.table_height).await);
    assert!(!h.app.set_table_height(drawn.table_height).await);
    let w = h.app.active_tab().unwrap().view.window().unwrap();
    assert_eq!(w.count, usize::from(height));
    h.app.key(key('G')).await;
    let (buf, _) = app_screen(&h.app, 60, 12);
    assert!(screen(&buf).contains("r49"), "{}", screen(&buf));
}

/// What draws the rows itself gets them all; the table on the same page only those in sight.
#[tokio::test]
async fn a_page_without_a_table_gets_every_row() {
    let view = Fake::new(|i| {
        let rows = json!({ "type": "text", "text": format!("{} rows", i.model.rows.len()) });
        let items = match i.state["table"].as_bool() {
            Some(true) => json!({ "type": "table" }),
            _ => json!({ "type": "component", "id": "columns" }),
        };
        Ok(json!({ "type": "col", "children": [rows, items] }))
    })
    .keys(&[("T", "")], |_, i| {
        let table = i.state["table"] != true;
        Ok(json!({ "state": { "table": table } }))
    });
    let mut h = app_over(tui(&[("items", view)])).await;
    let tabs = vec![info("items", 0)];
    h.app.connect(catalogue(1, tabs), Vec::new()).await;
    let rows = (0..50).map(|i| row(&format!("r{i:02}"), "p")).collect();
    let rows = ServerMsg::Snapshot(snap("items", 1, rows));
    h.app.server(rows).await;
    // As a table of another page leaves it.
    h.app.set_table_height(Some(8)).await;
    let says = |h: &Harness| screen(&app_screen(&h.app, 60, 20).0);
    assert!(says(&h).contains("50 rows"), "{}", says(&h));
    h.app.key(key('T')).await;
    assert!(says(&h).contains("8 rows"), "{}", says(&h));
    h.app.key(key('T')).await;
    assert!(says(&h).contains("50 rows"), "{}", says(&h));
}

// ------------------------------------------------------------------ forms end to end

#[tokio::test]
async fn forms_take_typing_focus_and_submit() {
    let mut h = connected().await;
    h.app.key(ctrl('3')).await;
    let tab = h.app.active_tab().unwrap();
    assert_eq!(tab.ui.focus, Some(0), "a new form takes focus");
    // `q` types instead of quitting.
    for c in "qa".chars() {
        nothing(&h.app.key(key(c)).await);
    }
    h.app.key(code(KeyCode::Left)).await;
    h.app.key(key('X')).await;
    h.app.key(code(KeyCode::Backspace)).await;
    h.app.key(code(KeyCode::End)).await;
    h.app.key(key('!')).await;
    assert_eq!(
        h.app.active_tab().unwrap().view.form_values("new")["title"],
        "qa!"
    );
    // Tab to the secret; it is masked on screen.
    h.app.key(code(KeyCode::Tab)).await;
    for c in "s3cret".chars() {
        h.app.key(key(c)).await;
    }
    let (buf, _) = app_screen(&h.app, 60, 14);
    let s = screen(&buf);
    assert!(s.contains("••••••"), "{s}");
    assert!(!s.contains("s3cret"), "{s}");
    // Select: space cycles; enter pops the list.
    h.app.key(code(KeyCode::Tab)).await;
    h.app.key(code(KeyCode::Char(' '))).await;
    assert_eq!(
        h.app.active_tab().unwrap().view.form_values("new")["kind"],
        "feat"
    );
    h.app.key(code(KeyCode::Enter)).await;
    let (buf, _) = app_screen(&h.app, 60, 14);
    assert!(
        h.app.active_tab().unwrap().ui.popup.is_some(),
        "{}",
        screen(&buf)
    );
    h.app.key(code(KeyCode::Up)).await;
    h.app.key(code(KeyCode::Enter)).await;
    assert_eq!(
        h.app.active_tab().unwrap().view.form_values("new")["kind"],
        "bug"
    );
    // Check toggles.
    h.app.key(code(KeyCode::Tab)).await;
    h.app.key(code(KeyCode::Char(' '))).await;
    // Multi: a checklist.
    h.app.key(code(KeyCode::Tab)).await;
    h.app.key(code(KeyCode::Down)).await;
    h.app.key(code(KeyCode::Char(' '))).await;
    // Shift+tab goes back and forth.
    h.app.key(code(KeyCode::BackTab)).await;
    h.app.key(code(KeyCode::Tab)).await;
    h.app.key(code(KeyCode::Tab)).await;
    let out = h.app.key(code(KeyCode::Enter)).await;
    let ClientMsg::Action(req) = sent(&out)[0] else {
        panic!("{out:?}")
    };
    assert_eq!(req.action, "create");
    assert_eq!(req.tab, TabId::from("new"));
    assert_eq!(
        req.args,
        json!({ "repo": "r", "title": "qa!", "token": "s3cret", "kind": "bug", "draft": true, "labels": ["b"] })
    );
    // Values stay until the action succeeds, then clear.
    assert!(
        !h.app
            .active_tab()
            .unwrap()
            .view
            .form_values("new")
            .is_empty()
    );
    h.app
        .server(respond(req.id, ActionOutcome::Done { result: Json::Null }))
        .await;
    assert!(
        h.app
            .active_tab()
            .unwrap()
            .view
            .form_values("new")
            .is_empty()
    );
    assert_eq!(h.app.notice().unwrap().text, "create: done");
}

#[tokio::test]
async fn required_fields_block_submit_inline() {
    let mut h = connected().await;
    h.app.key(ctrl('3')).await;
    for _ in 0..5 {
        h.app.key(code(KeyCode::Tab)).await;
    }
    let out = h.app.key(code(KeyCode::Enter)).await;
    assert!(out.is_empty(), "{out:?}");
    let (buf, _) = app_screen(&h.app, 70, 16);
    let s = screen(&buf);
    assert!(s.contains("required field `title` is empty"), "{s}");
    let (x, y) = find_text(&buf, "required field").unwrap();
    assert_eq!(buf[(x, y)].fg, Color::Red);
}

#[tokio::test]
async fn esc_leaves_the_form_and_tab_returns() {
    let mut h = connected().await;
    h.app.key(ctrl('3')).await;
    h.app.key(code(KeyCode::Esc)).await;
    assert_eq!(h.app.active_tab().unwrap().ui.focus, None);
    // Now `tab` steps into the form again rather than switching tabs.
    h.app.key(code(KeyCode::Tab)).await;
    assert_eq!(h.app.active_tab().unwrap().ui.focus, Some(0));
    assert_eq!(h.app.active(), Some(&TabId::from("new")));
}

/// A whole session: a package view with state, keys and a form, a fake daemon feeding
/// snapshots and answering actions.
#[tokio::test]
#[allow(clippy::too_many_lines, reason = "one whole session")]
async fn end_to_end_with_a_package_view() {
    let mut app = app_over(tui(&[("builds", builds_view())])).await.app;
    let mut builds = info("builds", 0);
    builds.title = "Builds".into();
    let out = app
        .connect(catalogue(1, vec![builds.clone()]), Vec::new())
        .await;
    assert_eq!(
        sent(&out),
        [&ClientMsg::Subscribe {
            tab: "builds".into()
        }]
    );
    app.server(ServerMsg::Snapshot(snap(
        "builds",
        1,
        vec![row("b1", "p"), row("b2", "p")],
    )))
    .await;
    // The form took focus; leave it to drive the table.
    app.key(code(KeyCode::Esc)).await;
    app.key(key('j')).await;
    app.key(key('i')).await;
    let (buf, drawn) = app_screen(&app, 80, 20);
    let s = screen(&buf);
    assert!(s.contains("Builds"), "{s}");
    assert!(s.contains("Detail"), "{s}");
    assert!(s.contains("id  b2"), "{s}");
    assert!(s.contains("[ Add ]"), "{s}");
    assert!(s.contains("i detail"), "{s}");
    app.set_table_height(drawn.table_height).await;
    // A delta moves rows; the detail follows the focused row.
    app.server(ServerMsg::Delta(ModelDelta {
        tab: "builds".into(),
        base_rev: 1,
        rev: 2,
        ops: vec![RowOp::Upsert {
            row: row("b3", "p"),
        }],
    }))
    .await;
    let out = app.key(key('r')).await;
    let ClientMsg::Action(req) = sent(&out)[0] else {
        panic!()
    };
    assert_eq!(
        (req.action.as_str(), &req.args),
        ("rerun", &json!({ "force": true }))
    );
    assert_eq!(req.rows, ["b2".into()]);
    app.server(respond(
        req.id,
        ActionOutcome::NeedsConfirmation {
            preview: json!({ "effects": [{ "primitive": "build.rerun", "effect": "external" }] }),
            token: ConfirmToken("t1".into()),
        },
    ))
    .await;
    let out = app.key(key('y')).await;
    let [ClientMsg::Confirm(c)] = sent(&out)[..] else {
        panic!()
    };
    app.server(respond(
        c.id,
        ActionOutcome::Failed {
            error: PrimError::new(ErrKind::Timeout, "token expired"),
        },
    ))
    .await;
    assert_eq!(app.notice().unwrap().text, "rerun failed: token expired");
    // Write a note through the form.
    app.key(code(KeyCode::Tab)).await;
    for c in "flaky".chars() {
        app.key(key(c)).await;
    }
    app.key(code(KeyCode::Tab)).await;
    let out = app.key(code(KeyCode::Enter)).await;
    let ClientMsg::Action(req) = sent(&out)[0] else {
        panic!("{out:?}")
    };
    assert_eq!(req.args, json!({ "text": "flaky" }));
    assert_eq!(
        app.active_tab().unwrap().view.state()["detail"],
        json!(true),
        "view state survives"
    );
}

// ------------------------------------------------------------------ newer effects

async fn fx() -> Harness {
    let mut h = app_over(tui(&[("fx", fx_view()), ("items", items_view())])).await;
    h.app
        .connect(
            catalogue(1, vec![info("fx", 0), info("items", 1)]),
            Vec::new(),
        )
        .await;
    h
}

fn tree_text(app: &ScriptedApp) -> String {
    match app.active_tab().unwrap().shown().unwrap() {
        TuiWidget::Text { text, .. } => text.clone(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn open_tab_with_a_query_switches_and_filters() {
    let mut h = fx().await;
    let out = h.app.key(key('t')).await;
    assert_eq!(h.app.active(), Some(&TabId::from("items")));
    assert_eq!(h.app.active_tab().unwrap().view.query(), "project:alpha");
    assert!(!sent(&out).contains(&&ClientMsg::Unsubscribe {
        tab: "items".into()
    }));
}

#[tokio::test]
async fn refresh_asks_the_daemon_for_this_tab() {
    let mut h = fx().await;
    assert_eq!(
        h.app.key(key('r')).await,
        [Out::Send(ClientMsg::Refresh { tab: "fx".into() })]
    );
    // Offline: nothing to send.
    h.app.disconnect();
    nothing(&h.app.key(key('r')).await);
}

#[tokio::test]
async fn launches_reach_the_runtime_and_report_back() {
    let mut h = fx().await;
    assert_eq!(
        h.app.key(key('e')).await,
        [Out::Launch(vett_view::Launch::Editor {
            path: "/w/f.rs".into()
        })]
    );
    assert!(matches!(
        h.app.key(key('a')).await.as_slice(),
        [Out::Launch(vett_view::Launch::Agent(l))] if l.mode.as_deref() == Some("plan")
    ));
    // One that skips every permission check asks, and only `y` launches it.
    let bypass = vett_view::AgentLaunch {
        path: "/w".into(),
        mode: Some("bypassPermissions".into()),
        ..vett_view::AgentLaunch::default()
    };
    let ask = || Err(vett_view::NotLaunched::AskBypass(Box::new(bypass.clone())));
    h.app.agent_launched(ask());
    let (buf, _) = app_screen(&h.app, 100, 30);
    assert!(screen(&buf).contains("any command"), "{}", screen(&buf));
    nothing(&h.app.key(key('n')).await);
    h.app.agent_launched(ask());
    assert!(matches!(
        h.app.key(key('y')).await.as_slice(),
        [Out::Launch(vett_view::Launch::Agent(l))] if l.understood
    ));
    h.app.launched(Ok("edited f.rs".into()));
    let n = h.app.notice().unwrap();
    assert_eq!(
        (n.kind, n.text.as_str()),
        (NoticeKind::Success, "edited f.rs")
    );
    h.app.launched(Err("no terminal found".into()));
    assert_eq!(h.app.notice().unwrap().kind, NoticeKind::Error);
}

#[tokio::test]
async fn on_result_tells_the_view_how_its_action_ended() {
    let mut h = fx().await;
    let id = action_id(&h.app.key(key('s')).await);
    assert_eq!(tree_text(&h.app), "mode=form last=null");
    h.app
        .server(respond(id, ActionOutcome::Done { result: json!(7) }))
        .await;
    // The view closed its form and its notify won over the shell's "done".
    assert_eq!(tree_text(&h.app), "mode=null last=create:7");
    assert_eq!(h.app.notice().unwrap().text, "closed");

    let id = action_id(&h.app.key(key('s')).await);
    h.app
        .server(respond(
            id,
            ActionOutcome::Failed {
                error: PrimError::new(ErrKind::External, "bad title"),
            },
        ))
        .await;
    assert_eq!(tree_text(&h.app), "mode=form last=error:bad title");
}

#[tokio::test]
async fn on_result_waits_for_the_confirmed_answer() {
    let mut h = fx().await;
    let id = action_id(&h.app.key(key('s')).await);
    h.app
        .server(respond(
            id,
            ActionOutcome::NeedsConfirmation {
                preview: Json::Null,
                token: ConfirmToken("tok".into()),
            },
        ))
        .await;
    assert_eq!(tree_text(&h.app), "mode=form last=null");
    let out = h.app.key(key('y')).await;
    let [ClientMsg::Confirm(c)] = sent(&out).as_slice() else {
        panic!("{out:?}")
    };
    h.app
        .server(respond(
            c.id,
            ActionOutcome::Done {
                result: json!("ok"),
            },
        ))
        .await;
    assert_eq!(tree_text(&h.app), "mode=null last=create:ok");
}

#[tokio::test]
async fn help_lists_view_and_shell_keys() {
    let mut h = fx().await;
    h.app.key(key('?')).await;
    assert_eq!(h.app.mode(), &Mode::Help);
    let (buf, _) = app_screen(&h.app, 90, 40);
    let s = screen(&buf);
    assert!(s.contains("items for alpha"), "{s}");
    assert!(s.contains("this help"), "{s}");
    h.app.key(key('x')).await;
    assert_eq!(h.app.mode(), &Mode::Normal);
}

// ------------------------------------------------------------------ actions never overflow

fn kh(key: &str, help: &str) -> KeyHelp {
    KeyHelp {
        key: key.into(),
        help: help.into(),
        short: None,
        scope: vett_view::Scope::Package,
        from: None,
    }
}

fn many_keys() -> Vec<KeyHelp> {
    vec![
        kh("n", "new task in the project"),
        kh("t", "terminal in the project"),
        kh("c", "open the project in the editor"),
        kh("D", "remove the project from vett"),
        kh("ü", "über wide help"),
        kh("x", "close"),
        kh("y", "copy the url"),
        kh("o", "open in the browser"),
    ]
}

#[test]
fn hints_shorten_then_collapse_into_a_more_marker() {
    let keys = many_keys();
    // Wide enough: unchanged.
    assert_eq!(render::hints_fit(&keys, 500), render::hints(&keys));
    // Shortened to the first word of each help.
    let l = render::hints_fit(&keys, 70).to_string();
    assert!(l.starts_with("n new  t terminal  c open  D remove"), "{l}");
    assert!(!l.contains('…') && l.chars().count() <= 70, "{l}");
    for w in [1_u16, 5, 8, 9, 12, 20, 33, 40] {
        let line = render::hints_fit(&keys, w);
        let text = line.to_string();
        assert!(line.width() <= usize::from(w), "{w}: `{text}`");
        if w >= 8 {
            assert!(text.ends_with(render::MORE), "{w}: `{text}`");
        }
        // Whole hints only: every shown help is a first word, never a cut one.
        let body = text.trim_end_matches(render::MORE).trim_end();
        for part in body.split("  ").filter(|p| !p.is_empty() && *p != "…") {
            assert!(
                [
                    "n new",
                    "t terminal",
                    "c open",
                    "D remove",
                    "ü über",
                    "x close",
                    "y copy",
                    "o open"
                ]
                .contains(&part),
                "{w}: cut hint `{part}` in `{text}`"
            );
        }
    }
}

#[tokio::test]
async fn a_long_hints_line_never_overflows_a_narrow_screen() {
    let mut view = Fake::new(|_| Ok(table_and_hints()));
    let keys: Vec<(String, String)> = many_keys().into_iter().map(|k| (k.key, k.help)).collect();
    let keys: Vec<(&str, &str)> = keys.iter().map(|(k, h)| (k.as_str(), h.as_str())).collect();
    view = view.keys(&keys, |_, _| Ok(Json::Null));
    let host = tui(&[("items", view)]).host();
    let mut v: TabView<TuiWidget> = host.open(info("items", 0)).await;
    v.apply_snapshot(snap("items", 1, vec![]));
    let tree = v.render().await.unwrap();
    let mut t = Terminal::new(TestBackend::new(30, 4)).unwrap();
    let model = v.model();
    let keys = v.key_help();
    let values = BTreeMap::new();
    let ui = FormUi::default();
    t.draw(|f| {
        let cx = Ctx {
            model: &model,
            keys: &keys,
            values: &values,
            ui: &ui,
            root: &tree,
            busy: &BTreeMap::new(),
            now: now(),
            components: None,
            component: None,
        };
        // Drawn into a 20-wide area of the 30-wide screen: nothing may land past it.
        let area = Rect::new(0, 0, 20, 4);
        render::render(&tree, area, f.buffer_mut(), &cx, &mut Drawn::default());
    })
    .unwrap();
    let buf = t.backend().buffer().clone();
    let last = line_text(&buf, 3);
    assert!(last.trim_end().ends_with("… ? more"), "`{last}`");
    for x in 20..30 {
        assert_eq!(buf[(x, 3)].symbol(), " ", "drawn past the area: `{last}`");
    }
    let (x, y) = find_text(&buf, "?").unwrap();
    assert_eq!(buf[(x, y)].fg, Color::Cyan, "the `?` is a key");
}

#[tokio::test]
async fn rows_of_badges_clip_with_an_ellipsis() {
    let src = r#"{ "type": "row", "children": [{ "type": "badge", "text": "alpha" }, { "type": "badge", "text": "beta" }, { "type": "text", "text": "日本語テキスト" }, { "type": "badge", "text": "gamma" }] }"#;
    for w in [4_u16, 9, 14, 17, 22, 30] {
        let buf = draw_src(src, w, 1).await;
        let line = line_text(&buf, 0);
        let s: String = (0..w).map(|x| buf[(x, 0)].symbol().to_owned()).collect();
        assert!(line.contains('…'), "{w}: `{line}`");
        // Whole badges, or a cut ending in `…`; never half a wide character.
        assert!(!s.contains('\u{FFFD}'), "{w}: `{s}`");
        for part in ["alpha", "beta"] {
            let p = &part[..2];
            if line.contains(p) {
                assert!(line.contains(part) || line.contains('…'), "{w}: `{line}`");
            }
        }
    }
    let buf = draw_src(src, 60, 1).await;
    let line = line_text(&buf, 0);
    assert!(line.starts_with(" alpha   beta "), "`{line}`");
    assert!(line.contains(" gamma "), "`{line}`");
    assert!(!line.contains('…'), "`{line}`");
    let cut = render::ellipsize(&ratatui::text::Line::from("日本語"), 4);
    assert_eq!(cut.to_string(), "日…");
}

#[test]
fn wrap2_keeps_two_lines_and_ends_a_cut_with_an_ellipsis() {
    assert_eq!(render::wrap2("short help", 20), ["short help"]);
    assert_eq!(
        render::wrap2("one two three four", 9),
        ["one two", "three…"]
    );
    assert_eq!(render::wrap2("one two three", 9), ["one two", "three"]);
    let long = "word ".repeat(40);
    let l = render::wrap2(&long, 20);
    assert_eq!(l.len(), 2);
    assert!(l[1].ends_with('…'), "{l:?}");
    assert!(
        l.iter()
            .all(|x| ratatui::text::Line::from(x.as_str()).width() <= 20),
        "{l:?}"
    );
    // A word wider than a line breaks inside it.
    let l = render::wrap2("abcdefghijklmnopqrstuvwxyz", 10);
    assert_eq!(l, ["abcdefghij", "klmnopqrs…"]);
    assert_eq!(render::wrap2("", 10), Vec::<String>::new());
}

#[test]
fn the_bar_shows_short_names_falling_back_to_the_first_word() {
    let keys = [
        KeyHelp {
            key: "n".into(),
            help: "new task in the selected project".into(),
            short: Some("new".into()),
            scope: vett_view::Scope::Package,
            from: None,
        },
        kh("t", "terminal in the project"),
        KeyHelp {
            key: "j".into(),
            help: "down".into(),
            short: Some(vett_view::Builtin::Down.short().into()),
            scope: vett_view::Scope::Global,
            from: None,
        },
    ];
    assert_eq!(
        render::hints(&keys).to_string(),
        "n new  t terminal  j down"
    );
}

#[test]
fn what_other_packages_add_has_its_own_part_of_the_help() {
    let task = KeyHelp {
        scope: vett_view::Scope::Item,
        from: Some("tasks".into()),
        ..kh("l", "start a task for it")
    };
    let open = KeyHelp {
        scope: vett_view::Scope::Item,
        ..kh("o", "open it")
    };
    let sections = super::shell::help_sections(&[open, task], Some("Items".into()));
    let entry = |k: &str, h: &str| vec![(k.to_owned(), h.to_owned())];
    assert_eq!(
        sections,
        [
            (Some("Items".to_owned()), vec![]),
            (Some("Highlighted item".to_owned()), entry("o", "open it")),
            (Some("Tasks".to_owned()), entry("l", "start a task for it")),
        ]
    );
}

#[tokio::test]
async fn built_in_keys_have_short_names() {
    let v = instance(snap("items", 1, vec![])).await;
    let help = v.key_help();
    let space = help.iter().find(|k| k.key == "space").unwrap();
    assert_eq!(space.short.as_deref(), Some("select"));
    assert_eq!(space.help, "toggle selection");
    let ctrl_a = help.iter().find(|k| k.key == "ctrl+a").unwrap();
    assert_eq!(ctrl_a.short.as_deref(), Some("all"));
}

#[tokio::test]
async fn the_bar_shows_short_names_and_the_overlay_the_full_help() {
    let mut h = fx().await;
    h.app.key(ctrl('2')).await;
    let (buf, _) = app_screen(&h.app, 300, 40);
    let s = screen(&buf);
    assert!(s.contains("L longest"), "{s}");
    assert!(!s.contains("a help text long enough"), "{s}");
    h.app.key(key('?')).await;
    let (buf, _) = app_screen(&h.app, 60, 60);
    let s = screen(&buf);
    let at = s.find("a help text long").unwrap_or_else(|| panic!("{s}"));
    let lines: Vec<&str> = s[at..].lines().take(3).collect();
    // Two lines for the key, the second cut with `…`; the next line is another key.
    assert!(lines[1].contains("second lin…│"), "{lines:?}");
    assert!(!lines[2].contains("ellipsis at the end"), "{lines:?}");
    assert!(!s.contains("at the end"), "{s}");
}

/// Columns are separated by lines and their text is centred, unless the view says otherwise.
#[tokio::test]
async fn table_draws_column_lines_and_aligns_text() {
    let mut model = snap("items", 1, vec![row("a", "p")]);
    model
        .columns
        .push(col("project", "Project", ValueKind::String));
    let v = instance(model).await;
    let width = 42;
    let (buf, _) = draw_tree(
        &ok(r#"{ "type": "table" }"#),
        &v,
        &FormUi::default(),
        width,
        4,
    );
    let head = line_text(&buf, 0);
    let body = line_text(&buf, 1);
    // One rule between the two columns, on the header and on rows, none before the first.
    assert_eq!(head.matches('│').count(), 1, "{}", screen(&buf));
    assert_eq!(body.matches('│').count(), 1, "{}", screen(&buf));
    let rule = head.chars().position(|c| c == '│').unwrap();
    assert_eq!(
        body.chars().position(|c| c == '│'),
        Some(rule),
        "rules line up"
    );
    // Centred: the name sits in the middle of its column, not at its left edge.
    let name_at = body.chars().position(|c| c == 'a').unwrap();
    assert!(
        name_at > 4 && name_at < rule - 1,
        "centred `a` at {name_at}: {body}"
    );
    let (x, y) = find_text(&buf, "│").unwrap();
    assert!(
        buf[(x, y)].modifier.contains(Modifier::DIM),
        "rules are dim"
    );

    let (buf, _) = draw_tree(
        &ok(r#"{ "type": "table", "lines": false, "align": "left" }"#),
        &v,
        &FormUi::default(),
        width,
        4,
    );
    let body = line_text(&buf, 1);
    assert!(!body.contains('│'), "{body}");
    assert_eq!(
        body.chars().position(|c| c == 'a'),
        Some(4),
        "left: after the mark and the spacing"
    );

    let (buf, _) = draw_tree(
        &ok(r#"{ "type": "table", "align": "right" }"#),
        &v,
        &FormUi::default(),
        width,
        4,
    );
    let body = line_text(&buf, 1);
    let rule = body.chars().position(|c| c == '│').unwrap();
    assert_eq!(
        body.chars().position(|c| c == 'a'),
        Some(rule - 2),
        "right: against the column spacing before the rule"
    );
    let e = err(r#"{ "type": "table", "align": "middle" }"#);
    assert!(e.contains("middle"), "{e}");
}

#[tokio::test]
async fn the_empty_body_says_loading_until_packages_are_known() {
    let mut h = harness().await;
    let (buf, _) = app_screen(&h.app, 120, 10);
    assert!(
        screen(&buf).contains("connecting to the daemon"),
        "{}",
        screen(&buf)
    );
    // Connected with tabs whose view has not opened yet: loading, not the sync hint.
    h.app
        .connect(catalogue(1, vec![info("ghost", 0)]), Vec::new())
        .await;
    let (buf, _) = app_screen(&h.app, 120, 10);
    let text = screen(&buf);
    assert!(!text.contains("no packages are installed"), "{text}");
    // No tabs at all: the install hint.
    h.app.connect(catalogue(2, vec![]), Vec::new()).await;
    let (buf, _) = app_screen(&h.app, 120, 10);
    assert!(
        screen(&buf).contains("no packages are installed"),
        "{}",
        screen(&buf)
    );
}

#[tokio::test]
async fn empty_states_say_loading_until_the_first_refresh() {
    let src = r#"{ "type": "col", "children": [{ "type": "table", "empty": "no rows here" }, { "type": "empty", "text": "nothing selected" }] }"#;
    let loading = instance(snap("t", 0, vec![])).await;
    assert!(loading.loading());
    let text = screen(&draw_tree(&ok(src), &loading, &FormUi::default(), 40, 6).0);
    assert!(text.contains("loading…"), "{text}");
    assert!(
        !text.contains("no rows here") && !text.contains("nothing selected"),
        "{text}"
    );
    let text = screen(&draw_src(src, 40, 6).await);
    assert!(
        text.contains("no rows here") && text.contains("nothing selected"),
        "{text}"
    );
}

#[tokio::test]
async fn the_bar_shows_view_keys_and_collapses_the_global_ones() {
    let keys = [
        KeyHelp {
            short: Some("new".into()),
            key: "n".into(),
            help: "new thing".into(),
            scope: vett_view::Scope::Package,
            from: None,
        },
        KeyHelp {
            short: Some("down".into()),
            key: "j".into(),
            help: "move down".into(),
            scope: vett_view::Scope::Global,
            from: None,
        },
    ];
    let line = render::hints_fit(&keys, 80).to_string();
    assert!(line.starts_with("n new"), "{line}");
    assert!(!line.contains("down"), "{line}");
    assert!(line.ends_with("… ? more"), "{line}");
}

#[tokio::test]
async fn table_always_shows_boxes() {
    let v = instance(snap("t", 1, vec![row("a", "alpha")])).await;
    let (buf, _) = draw_tree(&ok(r#"{ "type": "table" }"#), &v, &FormUi::default(), 30, 3);
    assert!(screen(&buf).contains("[ ]"), "{}", screen(&buf));
}

#[tokio::test]
async fn a_narrow_table_keeps_short_cells_and_cuts_long_ones_at_the_end() {
    let mut snapshot = snap(
        "t",
        1,
        vec![
            row("a", "alpha")
                .cell("name", "fix-the-login-redirect-loop-after-expiry")
                .cell("state", "planned")
                .cell("path", "/home/someone/worktrees/widgets/speed-up-ci"),
        ],
    );
    snapshot.columns = vec![
        col("name", "task", ValueKind::String),
        Column {
            width: Some(11),
            ..col("state", "state", ValueKind::String)
        },
        col("path", "worktree", ValueKind::String),
    ];
    let v = instance(snapshot).await;
    let table = ok(r#"{ "type": "table" }"#);
    let text = screen(&draw_tree(&table, &v, &FormUi::default(), 50, 3).0);
    assert!(text.contains("planned"), "{text}");
    assert!(text.contains("fix-the"), "{text}");
    // A path keeps its end.
    assert!(
        text.contains("speed-up-ci") || text.contains("up-ci"),
        "{text}"
    );
    assert!(text.contains('…'), "{text}");
    // Room for everything: nothing is cut.
    let text = screen(&draw_tree(&table, &v, &FormUi::default(), 140, 3).0);
    assert!(!text.contains('…'), "{text}");
}

#[tokio::test]
async fn grouped_rows_are_under_the_heading_of_their_project() {
    let rows = [
        ("a", "vett"),
        ("b", "edgezero"),
        ("c", "vett"),
        ("d", "vett"),
    ];
    let rows = rows.map(|(id, p)| row(id, p)).to_vec();
    let mut snapshot = snap("t", 1, rows);
    snapshot
        .columns
        .push(col("project", "project", ValueKind::String));
    let table = ok(r#"{ "type": "table" }"#);
    let mut v = instance(snapshot).await;
    v.set_query("group:project");
    v.set_window_height(Some(4));
    let lines = |v: &TabView<TuiWidget>| -> Vec<String> {
        let (buf, drawn) = draw_tree(&table, v, &FormUi::default(), 40, 5);
        // A click on a heading is on no row.
        for y in 1..5 {
            let heading = line_text(&buf, y).contains('(');
            let hit = matches!(mouse::at(&drawn.hits, 6, y), Some(Click::Row(_)));
            assert!(!(heading && hit), "{}", screen(&buf));
        }
        (0..5)
            .map(|y| line_text(&buf, y).trim().to_owned())
            .collect()
    };
    let l = lines(&v);
    assert!(!l[0].contains("project"), "the headings say it: {l:?}");
    assert_eq!(l[1], "vett (3)");
    assert!(l[2].ends_with('a') && l[4].ends_with('d'), "{l:?}");
    v.move_cursor(vett_view::Move::Bottom);
    let l = lines(&v);
    assert_eq!((l[1].as_str(), l[3].as_str()), ("vett (3)", "edgezero (1)"));
    assert!(l[2].ends_with('d') && l[4].ends_with('b'), "{l:?}");
    // One project needs no heading, and has its column.
    v.set_query("group:project project:vett");
    assert!(lines(&v)[0].contains("project"));
}

#[tokio::test]
async fn a_name_that_does_not_fit_loses_its_middle() {
    let mut snapshot = snap("t", 1, vec![row("a", "trusted-server")]);
    snapshot.columns = vec![
        Column {
            width: Some(9),
            cut_middle: true,
            ..col("project", "project", ValueKind::String)
        },
        col("name", "name", ValueKind::String),
    ];
    let v = instance(snapshot).await;
    let table = ok(r#"{ "type": "table" }"#);
    let text = screen(&draw_tree(&table, &v, &FormUi::default(), 40, 3).0);
    assert!(text.contains("trus…rver"), "{text}");
}

#[tokio::test]
async fn every_tab_stays_on_a_narrow_bar() {
    let mut h = harness().await;
    let names = [
        "dashboard",
        "pulls",
        "reviews",
        "builds",
        "tasks",
        "milestones",
        "worktrees",
        "settings",
    ];
    let tabs = names
        .iter()
        .zip(0..)
        .map(|(n, i)| info(n, i))
        .collect::<Vec<_>>();
    h.app.connect(catalogue(1, tabs), Vec::new()).await;
    h.app.switch(&TabId::from("settings")).await;
    for width in [80, 100] {
        let (buf, _) = app_screen(&h.app, width, 6);
        let bar = line_text(&buf, 0);
        assert!(bar.contains("8 Settings"), "{width}: {bar}");
        assert!(
            (1..=8).all(|n| bar.contains(&format!(" {n} "))),
            "{width}: {bar}"
        );
    }
    let (buf, _) = app_screen(&h.app, 200, 6);
    assert!(line_text(&buf, 0).contains("Milestones"));
}

#[tokio::test]
async fn a_long_form_label_leaves_the_values_on_screen() {
    let form = ok(r#"{ "type": "form", "id": "f", "fields": [
            { "key": "kind", "label": "kind", "kind": "select", "options": ["normal"] },
            { "key": "base", "label": "base (empty: default branch, auto: the agent picks)", "kind": "text", "value": "main" }
        ], "submit": { "label": "Create", "action": "create" } }"#);
    let v = instance(snap("t", 1, vec![])).await;
    let text = screen(&draw_tree(&form, &v, &FormUi::default(), 56, 8).0);
    assert!(text.contains("‹ normal ›"), "{text}");
    assert!(text.contains("auto: the agent picks)"), "{text}");
    assert!(text.contains("main"), "{text}");
    assert!(text.contains("tab: fill in the form"), "{text}");
}

#[tokio::test]
async fn a_failed_refresh_shows_its_hint_and_claims_nothing_is_missing() {
    let mut snapshot = snap("t", 1, vec![]);
    snapshot.error = Some(vett_protocol::ModelError {
        message: "GitHub CLI is not authenticated (hint: run `gh auth login`)".into(),
        kind: None,
    });
    let v = instance(snapshot).await;
    let table = ok(r#"{ "type": "table", "empty": "no review requests" }"#);
    let text = screen(&draw_tree(&table, &v, &FormUi::default(), 40, 8).0);
    assert!(text.contains("gh auth login"), "{text}");
    assert!(!text.contains("no review requests"), "{text}");
}

#[tokio::test]
async fn a_long_value_wraps_when_there_is_room_and_keeps_a_paths_end_when_not() {
    let kv = r#"{ "type": "kv", "pairs": [
        { "key": "path", "value": "/home/someone/worktrees/widgets/speed-up-ci" },
        { "key": "state", "value": "clean" }] }"#;
    let tall = screen(&draw_src(kv, 30, 4).await);
    assert!(tall.contains("/home/someone/worktre"), "{tall}");
    assert!(tall.contains("up-ci") && tall.contains("clean"), "{tall}");
    let short = screen(&draw_src(kv, 30, 2).await);
    assert!(short.contains("…"), "{short}");
    assert!(
        short.contains("speed-up-ci") && short.contains("clean"),
        "{short}"
    );
}

#[tokio::test]
async fn a_sub_tab_opens_in_its_parents_slot() {
    let mut h = harness().await;
    let child = TabInfo {
        parent: Some("items".into()),
        ..info("other", 1)
    };
    h.app
        .connect(catalogue(1, vec![info("items", 0), child]), Vec::new())
        .await;
    let ids: Vec<&str> = h.app.bar().iter().map(|t| t.id.0.as_str()).collect();
    assert_eq!(ids, ["items"], "sub-tabs have no bar entry");
    h.app.switch(&TabId::from("other")).await;
    let (buf, _) = app_screen(&h.app, 120, 10);
    let top = line_text(&buf, 0);
    assert!(top.contains("1 Items"), "{top}");
    assert!(!top.contains("Other"), "{top}");
    let (x, y) = find_text(&buf, "1 Items").unwrap();
    assert!(
        buf[(x, y)].modifier.contains(Modifier::REVERSED),
        "the parent stays highlighted"
    );
}

#[tokio::test]
async fn bare_digits_are_the_views_and_alt_switches_tabs_too() {
    let mut h = connected().await;
    h.app.key(key('2')).await;
    assert_eq!(
        h.app.active(),
        Some(&TabId::from("items")),
        "a bare digit does not switch"
    );
    h.app
        .key(KeyEvent::new(KeyCode::Char('2'), KeyModifiers::ALT))
        .await;
    assert_eq!(h.app.active(), Some(&TabId::from("other")));
}

// ------------------------------------------------------------------ mouse

use super::mouse::{self, Click};
use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};

/// Draws the app and sends it `kind` at the first `text` on screen, `dx` cells into it.
async fn mouse_at(
    app: &mut ScriptedApp,
    kind: MouseEventKind,
    text: &str,
    dx: u16,
    modifiers: KeyModifiers,
) -> Vec<Out> {
    let (buf, drawn) = app_screen(app, 100, 24);
    let (x, y) =
        find_text(&buf, text).unwrap_or_else(|| panic!("no `{text}` in\n{}", screen(&buf)));
    let ev = MouseEvent {
        kind,
        column: x + dx,
        row: y,
        modifiers,
    };
    app.mouse(ev, &drawn.hits).await
}

async fn click(app: &mut ScriptedApp, text: &str) -> Vec<Out> {
    let left = MouseEventKind::Down(MouseButton::Left);
    mouse_at(app, left, text, 0, KeyModifiers::NONE).await
}

fn cursor(app: &ScriptedApp) -> Option<usize> {
    app.active_tab().unwrap().view.cursor()
}

#[tokio::test]
async fn clicks_highlight_tick_and_extend_rows() {
    let mut h = connected().await;
    click(&mut h.app, "b ").await;
    let left = MouseEventKind::Down(MouseButton::Left);
    let (_, drawn) = app_screen(&h.app, 100, 24);
    let rows: Vec<_> = drawn
        .hits
        .iter()
        .filter(|x| matches!(x.click, Click::Row(_)))
        .map(|x| x.area)
        .collect();
    assert_eq!(rows.len(), 3);
    let at = |i: usize, dx: u16, modifiers| MouseEvent {
        kind: left,
        column: rows[i].x + dx,
        row: rows[i].y,
        modifiers,
    };
    h.app
        .mouse(at(2, 10, KeyModifiers::NONE), &drawn.hits)
        .await;
    assert_eq!(cursor(&h.app), Some(2));
    let selected = |h: &Harness| h.app.active_tab().unwrap().view.selected().len();
    assert_eq!(selected(&h), 0, "a plain click selects nothing");
    h.app.mouse(at(0, 1, KeyModifiers::NONE), &drawn.hits).await;
    assert_eq!(
        (cursor(&h.app), selected(&h)),
        (Some(0), 1),
        "the box ticks"
    );
    h.app
        .mouse(at(0, 10, KeyModifiers::CONTROL), &drawn.hits)
        .await;
    assert_eq!(selected(&h), 0, "ctrl toggles");
    h.app
        .mouse(at(2, 10, KeyModifiers::SHIFT), &drawn.hits)
        .await;
    assert_eq!(
        (cursor(&h.app), selected(&h)),
        (Some(2), 3),
        "shift extends"
    );
}

#[tokio::test]
async fn a_click_shows_a_rows_details_and_a_double_click_does_not_hide_them() {
    let view = plain()
        .keys(&[("enter", "inspect")], |_, i| {
            let open = i.state["detail"] == json!(true);
            Ok(json!({ "state": { "detail": !open } }))
        })
        .on_click("enter");
    let mut h = app_over(tui(&[("items", view)])).await;
    h.app
        .connect(catalogue(1, vec![info("items", 0)]), Vec::new())
        .await;
    let rows = vec![row("aaa", "alpha"), row("bbb", "alpha")];
    h.app
        .server(ServerMsg::Snapshot(snap("items", 1, rows)))
        .await;
    let detail = |h: &Harness| h.app.active_tab().unwrap().view.state()["detail"].clone();
    click(&mut h.app, "bbb").await;
    assert_eq!((cursor(&h.app), detail(&h)), (Some(1), json!(true)));
    click(&mut h.app, "bbb").await;
    assert_eq!(detail(&h), true, "a double click opens it once");
    click(&mut h.app, "aaa").await;
    assert_eq!((cursor(&h.app), detail(&h)), (Some(0), json!(true)));
    tokio::time::sleep(super::shell::DOUBLE_CLICK).await;
    click(&mut h.app, "aaa").await;
    assert_eq!(detail(&h), false, "again, later: hidden");
}

#[tokio::test]
async fn a_scrolled_tables_rows_are_the_ones_on_screen() {
    let mut h = connected().await;
    let rows = (0..40).map(|i| row(&format!("r{i:02}"), "alpha")).collect();
    h.app
        .server(ServerMsg::Snapshot(snap("items", 2, rows)))
        .await;
    h.app.set_table_height(Some(5)).await;
    h.app.key(key('G')).await;
    assert_eq!(cursor(&h.app), Some(39));
    click(&mut h.app, "r36").await;
    assert_eq!(cursor(&h.app), Some(36));
}

#[tokio::test]
async fn hints_tabs_and_the_status_line_are_clickable() {
    let mut h = connected().await;
    let out = click(&mut h.app, "y copy").await;
    assert_eq!(out, [Out::Copy("a".into())]);
    // The word, not just the key.
    let left = MouseEventKind::Down(MouseButton::Left);
    h.app
        .tick(std::time::Instant::now() + super::shell::NOTICE_TTL * 2);
    mouse_at(&mut h.app, left, "? help", 4, KeyModifiers::NONE).await;
    assert_eq!(h.app.mode(), &Mode::Help);
    click(&mut h.app, "Keys").await;
    assert_eq!(h.app.mode(), &Mode::Normal);
    click(&mut h.app, "2 ").await;
    assert_ne!(h.app.active(), Some(&TabId::from("items")));
}

#[tokio::test]
async fn the_status_line_ends_with_a_newer_vett_and_a_cup() {
    let mut h = connected().await;
    let mut line = async |standing: vett_view::Standing| {
        h.app.view_event(ViewEvent::Standing(standing)).await;
        let mut term = Terminal::new(TestBackend::new(120, 20)).unwrap();
        term.draw(|f| {
            h.app.draw(f);
        })
        .unwrap();
        line_text(term.backend().buffer(), 19)
    };
    let mut standing = vett_view::Standing::default();
    let before = line(standing.clone()).await;
    assert!(!before.contains("vett"), "{before}");
    standing.update = Some("9.9.9".into());
    standing.awake = Some("1 review running".into());
    let new = line(standing.clone()).await;
    assert!(new.contains("↑ vett 9.9.9 (`vett update`)  ☕"), "{new}");
    standing.restarts = true;
    let restart = line(standing).await;
    assert!(restart.contains("⟳ restart pending"), "{restart}");
}

#[tokio::test]
async fn forms_work_with_the_mouse() {
    let mut h = harness().await;
    h.app
        .connect(catalogue(1, vec![info("new", 0)]), Vec::new())
        .await;
    h.app
        .server(ServerMsg::Snapshot(snap("new", 1, vec![])))
        .await;
    let left = MouseEventKind::Down(MouseButton::Left);
    for c in "abcd".chars() {
        h.app.key(key(c)).await;
    }
    // Between `b` and `c`.
    mouse_at(&mut h.app, left, "abcd", 2, KeyModifiers::NONE).await;
    h.app.key(key('X')).await;
    click(&mut h.app, "Draft").await;
    click(&mut h.app, "[ ] b").await;
    click(&mut h.app, "‹ bug").await;
    click(&mut h.app, "feat").await;
    let values = h.app.active_tab().unwrap().view.form_values("new");
    assert_eq!(values["title"], "abXcd");
    assert_eq!(values["draft"], json!(true));
    assert_eq!(values["labels"], json!(["b"]));
    assert_eq!(values["kind"], "feat");
    let out = click(&mut h.app, "[ Create ]").await;
    assert!(matches!(sent(&out)[..], [ClientMsg::Action(_)]), "{out:?}");
}

#[tokio::test]
async fn pages_lists_and_overlays_take_clicks_where_they_are_drawn() {
    let v = instance(snap("t", 1, vec![])).await;
    let hits = |src: &str| draw_tree(&ok(src), &v, &FormUi::default(), 40, 10).1.hits;
    let h = hits(
        r#"{ "type": "tabs", "selected": 1, "select": { "state_key": "page" }, "pages": [{ "title": "One", "child": { "type": "text", "text": "1" } }, { "title": "Two", "child": { "type": "text", "text": "2" } }] }"#,
    );
    assert!(
        matches!(mouse::at(&h, 2, 0), Some(Click::Page { index: 1, .. })),
        "{h:?}"
    );
    assert!(
        matches!(mouse::at(&h, 9, 0), Some(Click::Page { index: 2, .. })),
        "{h:?}"
    );
    assert_eq!(mouse::at(&h, 2, 1), None);

    // In a scroll: offset by what is scrolled away, and clipped to the area.
    let h = hits(
        r#"{ "type": "block", "child": { "type": "scroll", "offset": 1, "max_height": 2, "child": { "type": "list", "items": [{ "text": "a", "effect": { "notify": "a" } }, { "text": "b", "effect": { "notify": "b" } }, { "text": "c", "effect": { "notify": "c" } }, { "text": "d", "effect": { "notify": "d" } }] } } }"#,
    );
    assert_eq!(
        mouse::at(&h, 2, 1),
        Some(&Click::Effect(json!({ "notify": "b" })))
    );
    assert_eq!(
        mouse::at(&h, 2, 2),
        Some(&Click::Effect(json!({ "notify": "c" })))
    );
    assert_eq!(mouse::at(&h, 2, 3), None);

    // An overlay covers what is under it; beside it closes.
    let h = hits(
        r#"{ "type": "overlay", "width": 50, "height": 50, "top": { "type": "text", "text": "top" }, "child": { "type": "list", "items": [{ "text": "a", "effect": { "notify": "a" } }] } }"#,
    );
    assert_eq!(mouse::at(&h, 0, 0), Some(&Click::Key("esc".into())));
    assert_eq!(mouse::at(&h, 20, 5), Some(&Click::Nothing));
}

#[tokio::test]
async fn a_confirmation_is_answered_by_its_buttons_only() {
    let mut h = connected().await;
    let out = h.app.key(key('d')).await;
    let ClientMsg::Action(req) = sent(&out)[0] else {
        panic!("{out:?}")
    };
    h.app
        .server(ServerMsg::ActionResponse(ActionResponse {
            id: req.id,
            outcome: ActionOutcome::NeedsConfirmation {
                preview: json!({}),
                token: ConfirmToken("t".into()),
            },
        }))
        .await;
    assert!(matches!(h.app.mode(), Mode::Confirm { .. }));
    nothing(
        &mouse_at(
            &mut h.app,
            MouseEventKind::ScrollDown,
            "Delete branch?",
            0,
            KeyModifiers::NONE,
        )
        .await,
    );
    nothing(&click(&mut h.app, "Delete branch?").await);
    nothing(&click(&mut h.app, "1 Items").await);
    assert!(matches!(h.app.mode(), Mode::Confirm { .. }), "still open");
    let out = click(&mut h.app, "y Delete branch").await;
    assert!(matches!(sent(&out)[..], [ClientMsg::Confirm(_)]), "{out:?}");
}

#[tokio::test]
async fn r_and_f5_reload_the_tab() {
    let mut h = connected().await;
    for k in [key('r'), KeyEvent::new(KeyCode::F(5), KeyModifiers::NONE)] {
        assert_eq!(
            h.app.key(k).await,
            [Out::Send(ClientMsg::Refresh {
                tab: "items".into()
            })]
        );
    }
}

#[test]
fn a_preview_reads_as_lines_without_empty_or_repeated_parts() {
    let preview = json!({
        "effects": [{
            "primitive": "task.abandon",
            "effect": "destructive",
            "preview": { "args": { "key": "k1", "force": false, "note": null }, "would_call": "task.abandon" },
        }],
        "result": "",
    });
    let text: Vec<String> = super::shell::preview_lines(&preview)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        text,
        [
            "This will:",
            "• task.abandon (destructive)",
            "    args:",
            "      force: false",
            "      key: k1",
        ]
    );
}

// ------------------------------------------------------------------ pages of a tab

/// A tab "Work" holding Items and Other, then New on its own.
async fn paged() -> Harness {
    let mut h = harness().await;
    let first = TabInfo {
        tab_title: Some("Work".into()),
        ..info("items", 0)
    };
    let second = TabInfo {
        parent: Some("items".into()),
        page_title: Some("Rest".into()),
        ..info("other", 1)
    };
    h.app
        .connect(
            catalogue(1, vec![first, second, info("new", 100)]),
            Vec::new(),
        )
        .await;
    h
}

#[tokio::test]
async fn brackets_turn_the_pages_of_a_tab_and_then_the_tabs() {
    let mut h = paged().await;
    let mut press = async |k: KeyEvent| {
        h.app.key(k).await;
        h.app.active().unwrap().0.clone()
    };
    assert_eq!(press(key(']')).await, "other");
    assert_eq!(press(key(']')).await, "new", "the next tab");
    // Out of the form's field, which takes what is typed.
    press(code(KeyCode::Esc)).await;
    assert_eq!(press(key('[')).await, "other", "back on its last page");
    assert_eq!(press(key('}')).await, "other", "for the page, not the tab");
    let tab = KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE);
    assert_eq!(press(tab).await, "other", "no key of the shell's");
    press(key(']')).await;
    press(code(KeyCode::Esc)).await;
    assert_eq!(press(key(']')).await, "items", "the order goes round");
}

#[tokio::test]
async fn the_page_switcher_shows_only_for_several_pages() {
    let mut h = paged().await;
    let (buf, _) = app_screen(&h.app, 100, 24);
    // The bar marks the tab that holds pages, and only that one.
    let bar = line_text(&buf, 0);
    assert!(bar.contains("1 Work ▾") && bar.contains("2 New"), "{bar}");
    assert_eq!(bar.matches('▾').count(), 1, "{bar}");
    let line = line_text(&buf, 1);
    for wanted in ["   Items   ", "   Rest   ", "[ ]  switch page"] {
        assert!(line.contains(wanted), "{wanted}: {line}");
    }
    // A band across the screen, with the page shown cut out of it.
    let band = |x: u16| buf[(x, 1)].modifier.contains(Modifier::REVERSED);
    let at = |text: &str| find_text(&buf, text).unwrap().0;
    assert!(band(at("Rest")) && band(at("switch page")) && band(99));
    assert!(!band(at("Items")));
    assert_eq!(line_text(&buf, 2).trim(), "", "a margin below");
    // A small terminal has no line to spare, nor a narrow one the words.
    let (buf, _) = app_screen(&h.app, 30, 12);
    assert_ne!(line_text(&buf, 2).trim(), "", "{}", screen(&buf));
    let line = line_text(&buf, 1);
    assert!(line.contains("Items") && line.contains("Rest"), "{line}");
    assert!(line.contains("[ ]") && !line.contains("switch"), "{line}");
    let click = MouseEventKind::Down(MouseButton::Left);
    mouse_at(&mut h.app, click, "Rest", 1, KeyModifiers::NONE).await;
    assert_eq!(h.app.active(), Some(&TabId::from("other")));

    h.app.switch(&TabId::from("new")).await;
    let (buf, _) = app_screen(&h.app, 100, 24);
    assert!(!screen(&buf).contains("Rest"), "{}", screen(&buf));
}

#[tokio::test]
async fn a_page_never_gets_the_brackets() {
    let mut h = app_over(tui(&[(
        "items",
        Fake::new(|_| Ok(table_and_hints())).keys(&[("]", "next panel")], |_, _| {
            Ok(json!({ "notify": "panel" }))
        }),
    )]))
    .await;
    let second = TabInfo {
        parent: Some("items".into()),
        ..info("other", 1)
    };
    h.app
        .connect(catalogue(1, vec![info("items", 0), second]), Vec::new())
        .await;
    let (buf, _) = app_screen(&h.app, 100, 24);
    assert!(line_text(&buf, 1).contains("[ ]"), "{}", screen(&buf));
    h.app.key(key(']')).await;
    assert_eq!(h.app.active(), Some(&TabId::from("other")));
    // Where there is no other page, it goes nowhere.
    h.app
        .connect(catalogue(2, vec![info("items", 0)]), Vec::new())
        .await;
    h.app.key(key(']')).await;
    assert!(!text_of(&h).contains("panel"), "{}", text_of(&h));
}

#[tokio::test]
async fn a_bare_digit_picks_no_page() {
    let mut h = paged().await;
    h.app.key(key('2')).await;
    assert_eq!(h.app.active(), Some(&TabId::from("items")));
}

/// The pages `out` subscribes to, in order.
fn subscribed(out: &[Out]) -> Vec<&str> {
    sent(out)
        .into_iter()
        .filter_map(|m| match m {
            ClientMsg::Subscribe { tab } => Some(tab.0.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn a_page_loaded_in_the_background_shows_its_rows_at_once() {
    let mut h = connected().await;
    let rows = vec![row("early", "alpha")];
    h.app
        .server(ServerMsg::Snapshot(snap("other", 1, rows)))
        .await;
    h.app.switch(&TabId::from("other")).await;
    let (buf, _) = app_screen(&h.app, 80, 12);
    assert!(screen(&buf).contains("early"), "{}", screen(&buf));
}

#[tokio::test]
async fn the_switcher_counts_the_rows_of_loaded_pages() {
    let mut h = paged().await;
    let rows = vec![row("a", "p"), row("b", "p")];
    h.app
        .server(ServerMsg::Snapshot(snap("other", 1, rows)))
        .await;
    let (buf, _) = app_screen(&h.app, 100, 24);
    let line = line_text(&buf, 1);
    assert!(line.contains("Rest (2)"), "{line}");
    assert!(!line.contains("Items ("), "still loading: {line}");
}

// ------------------------------------------------------------------ actions in progress

/// A popup with a form over a table; `x` closes nothing, `esc` closes the popup.
fn popup_view() -> Fake {
    let mut view = Fake::new(|i| {
        let table = json!({ "type": "table" });
        if i.state["open"] != json!(true) {
            return Ok(table);
        }
        Ok(
            json!({ "type": "overlay", "title": "Start a review", "child": table, "top":
            { "type": "form", "id": "start",
              "fields": [{ "key": "note", "label": "Note", "kind": "text" }],
              "submit": { "label": "Start", "action": "review.start",
                "progress": { "text": "asking the agent…", "when": { "note": "a" } } } } }),
        )
    })
    .keys(
        &[("o", "open"), ("esc", "close"), ("x", "other")],
        |key, _| {
            Ok(match key {
                "o" => json!({ "state": { "open": true } }),
                "esc" => json!({ "state": { "open": false } }),
                _ => json!({ "action": "other" }),
            })
        },
    );
    view.on_result = |_, result| Ok(json!({ "state": { "open": result["ok"] != json!(true) } }));
    view
}

/// The popup, submitted: the app and the request it sent.
async fn submitted() -> (Harness, RequestId) {
    let mut h = app_over(tui(&[("items", popup_view())])).await;
    h.app
        .connect(catalogue(1, vec![info("items", 0)]), Vec::new())
        .await;
    h.app
        .server(ServerMsg::Snapshot(snap("items", 1, vec![row("a", "p")])))
        .await;
    h.app.key(key('o')).await;
    h.app.key(code(KeyCode::Tab)).await;
    let out = h.app.key(code(KeyCode::Enter)).await;
    let ClientMsg::Action(req) = sent(&out)[0] else {
        panic!("{out:?}\n{}", screen(&app_screen(&h.app, 80, 20).0))
    };
    let id = req.id;
    (h, id)
}

fn text_of(h: &Harness) -> String {
    screen(&app_screen(&h.app, 100, 24).0)
}

const STARTING: &str = "review.start: in progress…";

#[tokio::test]
async fn a_submitted_popup_stays_open_and_takes_nothing_until_it_is_answered() {
    let (mut h, id) = submitted().await;
    let s = text_of(&h);
    assert!(s.contains("Start a review") && s.contains(STARTING), "{s}");
    assert!(!s.contains("[ Start ]"), "nothing to press twice: {s}");
    for k in [code(KeyCode::Enter), key('x'), key('q'), key(' ')] {
        nothing(&h.app.key(k).await);
    }
    nothing(&click(&mut h.app, "Note").await);
    assert_eq!(
        h.app
            .active_tab()
            .unwrap()
            .view
            .form_values("start")
            .get("note"),
        None,
        "nothing was typed"
    );
    // Refused: the popup is as it was, and can be sent again.
    let error = vett_engine::PrimError::new(vett_engine::ErrKind::InvalidArgs, "no");
    h.app
        .server(respond(id, ActionOutcome::Failed { error }))
        .await;
    let s = text_of(&h);
    assert!(s.contains("[ Start ]") && !s.contains(STARTING), "{s}");
    let out = h.app.key(code(KeyCode::Enter)).await;
    let ClientMsg::Action(again) = sent(&out)[0] else {
        panic!("{out:?}")
    };
    h.app
        .server(respond(
            again.id,
            ActionOutcome::Done { result: Json::Null },
        ))
        .await;
    let s = text_of(&h);
    assert!(
        !s.contains("Start a review") && !s.contains(STARTING),
        "{s}"
    );
}

#[tokio::test]
async fn a_form_with_its_own_progress_text_says_it() {
    let (mut h, id) = submitted().await;
    let error = vett_engine::PrimError::new(vett_engine::ErrKind::InvalidArgs, "no");
    h.app
        .server(respond(id, ActionOutcome::Failed { error }))
        .await;
    // From the button back to the field.
    h.app.key(code(KeyCode::BackTab)).await;
    h.app.key(key('a')).await;
    h.app.key(code(KeyCode::Enter)).await;
    h.app.key(code(KeyCode::Enter)).await;
    let s = text_of(&h);
    assert!(
        s.contains("asking the agent…") && !s.contains(STARTING),
        "{s}"
    );
    h.app.key(code(KeyCode::Esc)).await;
    let s = text_of(&h);
    assert!(
        !s.contains("Start a review") && s.contains("asking the agent…"),
        "{s}"
    );
}

#[tokio::test]
async fn esc_hides_a_busy_popup_and_the_status_line_goes_on_saying_so() {
    let (mut h, id) = submitted().await;
    h.app.key(code(KeyCode::Esc)).await;
    let s = text_of(&h);
    assert!(!s.contains("Start a review"), "{s}");
    assert!(s.contains(STARTING), "{s}");
    h.app
        .server(respond(id, ActionOutcome::Done { result: Json::Null }))
        .await;
    let s = text_of(&h);
    assert!(
        s.contains("review.start: done") && !s.contains(STARTING),
        "{s}"
    );
}

#[tokio::test]
async fn a_confirmed_popup_is_busy_again() {
    let (mut h, id) = submitted().await;
    let asks = ActionOutcome::NeedsConfirmation {
        preview: json!({}),
        token: ConfirmToken("t".into()),
    };
    h.app.server(respond(id, asks)).await;
    assert!(!text_of(&h).contains(STARTING), "waits for the person");
    let out = h.app.key(key('y')).await;
    assert!(matches!(sent(&out)[..], [ClientMsg::Confirm(_)]), "{out:?}");
    let s = text_of(&h);
    assert!(s.contains("Start a review") && s.contains(STARTING), "{s}");
    nothing(&h.app.key(code(KeyCode::Enter)).await);
}

#[tokio::test]
async fn losing_the_daemon_frees_the_popup() {
    let (mut h, _) = submitted().await;
    h.app.disconnect();
    let s = text_of(&h);
    assert!(s.contains("[ Start ]") && !s.contains(STARTING), "{s}");
}

#[tokio::test]
async fn a_packages_own_command_shows_while_it_runs() {
    let mut h = connected().await;
    let running = |on| ViewEvent::Running {
        title: "task.finish".into(),
        on,
    };
    h.app.view_event(running(true)).await;
    assert!(text_of(&h).contains("task.finish: in progress…"));
    h.app.view_event(running(false)).await;
    assert!(!text_of(&h).contains("in progress"));
}

// ------------------------------------------------------------------ scrolling a pane

/// A table beside a review: its title over a summary of `row` too long for the pane.
fn review_view() -> Fake {
    Fake::new(|i| {
        let id = i.model.focused.map_or("none", |r| r.id.0.as_str());
        let summary: Vec<String> = (1..=60).map(|n| format!("- {id} point {n}")).collect();
        Ok(json!({ "type": "split", "dir": "h", "ratio": 0.5,
            "a": { "type": "block", "title": "Runs", "child": { "type": "table" } },
            "b": { "type": "block", "title": "Review", "child":
                { "type": "col", "sizes": [{ "len": 1 }, { "fill": 1 }], "children": [
                    { "type": "text", "text": "the title" },
                    { "type": "markdown", "text": summary.join("\n") } ] } } }))
    })
}

async fn reviewing() -> Harness {
    let mut h = app_over(tui(&[("items", review_view())])).await;
    h.app
        .connect(catalogue(1, vec![info("items", 0)]), Vec::new())
        .await;
    let rows = vec![row("a", "p"), row("b", "p"), row("c", "p")];
    h.app
        .server(ServerMsg::Snapshot(snap("items", 1, rows)))
        .await;
    h
}

async fn wheel(h: &mut Harness, down: bool, over: &str) {
    let kind = if down {
        MouseEventKind::ScrollDown
    } else {
        MouseEventKind::ScrollUp
    };
    nothing(&mouse_at(&mut h.app, kind, over, 0, KeyModifiers::NONE).await);
}

#[tokio::test]
async fn the_wheel_over_a_review_scrolls_it_and_leaves_the_highlight() {
    let mut h = reviewing().await;
    assert!(text_of(&h).contains("a point 1 "), "{}", text_of(&h));
    wheel(&mut h, true, "a point 2").await;
    let s = text_of(&h);
    assert!(s.contains("the title") && !s.contains("a point 1 "), "{s}");
    assert_eq!(cursor(&h.app), Some(0));
    // Anywhere over the pane does it, here its title.
    wheel(&mut h, false, "the title").await;
    assert!(text_of(&h).contains("a point 1 "));
    wheel(&mut h, false, "a point 2").await;
    assert!(text_of(&h).contains("a point 1 "), "stops at the top");
    for _ in 0..60 {
        wheel(&mut h, true, "the title").await;
    }
    let s = text_of(&h);
    assert!(s.contains("a point 60"), "stops at the end: {s}");
    wheel(&mut h, false, "a point 60").await;
    assert!(!text_of(&h).contains("a point 60"), "one turn back shows");
    assert_eq!(cursor(&h.app), Some(0));
}

#[tokio::test]
async fn the_wheel_over_the_table_still_moves_and_another_review_starts_at_its_top() {
    let mut h = reviewing().await;
    wheel(&mut h, true, "a point 2").await;
    wheel(&mut h, true, "Name").await;
    assert_eq!(cursor(&h.app), Some(1));
    assert!(text_of(&h).contains("b point 1 "), "{}", text_of(&h));
}

#[tokio::test]
async fn a_pane_that_fits_does_not_pass_the_wheel_to_the_table() {
    let mut h = reviewing().await;
    // Tall enough for all of it.
    let hits = app_screen(&h.app, 100, 80).1.hits;
    let (buf, _) = app_screen(&h.app, 100, 80);
    let (column, row) = find_text(&buf, "a point 2").unwrap();
    let ev = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    };
    nothing(&h.app.mouse(ev, &hits).await);
    assert_eq!(cursor(&h.app), Some(0));
    assert!(screen(&app_screen(&h.app, 100, 80).0).contains("a point 1 "));
}

// ------------------------------------------------------------------ the page switcher's room

/// One tab of pages `p0`, `p1`, … called `names`, showing `shown`.
async fn switcher(names: &[&str], shown: usize, view: impl Fn() -> Fake) -> Harness {
    let ids: Vec<String> = (0..names.len()).map(|i| format!("p{i}")).collect();
    let views: Vec<(&str, Fake)> = ids.iter().map(|id| (id.as_str(), view())).collect();
    let mut h = app_over(tui(&views)).await;
    let tabs = ids
        .iter()
        .zip(names)
        .zip(0..)
        .map(|((id, name), i)| TabInfo {
            parent: (i > 0).then(|| "p0".into()),
            page_title: Some((*name).into()),
            ..info(id, i)
        });
    h.app
        .connect(catalogue(1, tabs.collect()), Vec::new())
        .await;
    h.app.switch(&TabId::from(ids[shown].as_str())).await;
    h
}

fn plain() -> Fake {
    Fake::new(|_| Ok(json!({ "type": "table" })))
}

/// The page a click at column `x` of the switcher goes to.
fn page_at(drawn: &Drawn, x: u16) -> Option<&str> {
    match mouse::at(&drawn.hits, x, 1) {
        Some(Click::Tab(id)) => Some(id.0.as_str()),
        _ => None,
    }
}

#[tokio::test]
async fn the_page_shown_is_in_the_switcher_at_every_width() {
    let names = [
        "Requests", "Runs", "Findings", "Drafts", "Posted", "Agents", "Costs", "Log",
    ];
    for shown in 0..names.len() {
        let h = switcher(&names, shown, plain).await;
        for width in (20..=130).chain([160, 200]) {
            let (buf, drawn) = app_screen(&h.app, width, 24);
            let line = line_text(&buf, 1);
            let name = names[shown];
            assert!(line.contains(name), "{width}: {name} not in {line}");
            let (x, _) = find_text(&buf, name).unwrap();
            assert_eq!(
                page_at(&drawn, x),
                Some(format!("p{shown}").as_str()),
                "{width}: {line}"
            );
        }
    }
}

#[tokio::test]
async fn a_click_on_the_switcher_goes_to_the_page_under_it() {
    let h = switcher(&["Work", "界面 设计", "Café"], 0, plain).await;
    for width in [30, 40, 60, 100, 200] {
        let (buf, drawn) = app_screen(&h.app, width, 24);
        // A page's cells are its name and the space around it; between two is a gap.
        let mut seen: Vec<&str> = (0..width).filter_map(|x| page_at(&drawn, x)).collect();
        seen.dedup();
        assert_eq!(seen, ["p0", "p1", "p2"], "{width}");
        for (text, id) in [("Work", "p0"), ("界", "p1"), ("C", "p2")] {
            let (x, _) = find_text(&buf, text).unwrap();
            assert_eq!(page_at(&drawn, x), Some(id), "{width} {text}");
        }
        let (x, _) = find_text(&buf, "Work").unwrap();
        let end = (x..width)
            .find(|x| page_at(&drawn, *x) != Some("p0"))
            .unwrap();
        assert_eq!(page_at(&drawn, end), None, "{width}: the gap");
        assert_eq!(page_at(&drawn, end + 1), Some("p1"), "{width}");
        assert_eq!(page_at(&drawn, width - 1), None, "{width}: past the names");
    }
}

#[tokio::test]
async fn pages_have_no_numbers() {
    let h = switcher(&["Work", "Rest"], 0, plain).await;
    let line = line_text(&app_screen(&h.app, 100, 24).0, 1);
    assert!(line.contains("Work") && line.contains("[ ]"), "{line}");
    assert!(!line.contains('1') && !line.contains('2'), "{line}");
}

#[tokio::test]
async fn the_switcher_has_a_margin_from_twenty_lines_on() {
    let h = switcher(&["Work", "Rest"], 0, || {
        Fake::new(|_| Ok(json!({ "type": "text", "text": "the page" })))
    })
    .await;
    for (height, line) in [(19, 2), (20, 3)] {
        let (buf, _) = app_screen(&h.app, 100, height);
        assert_eq!(find_text(&buf, "the page").unwrap().1, line, "{height}");
    }
}

#[tokio::test]
async fn the_switcher_counts_what_the_filter_leaves() {
    let mut h = switcher(&["Work", "Rest"], 0, plain).await;
    h.app
        .server(ServerMsg::Snapshot(snap("p1", 1, vec![])))
        .await;
    let rows = vec![row("a", "p"), row("b", "p")];
    h.app.server(ServerMsg::Snapshot(snap("p0", 1, rows))).await;
    let line = line_text(&app_screen(&h.app, 100, 24).0, 1);
    assert!(
        line.contains("Work (2)") && line.contains("Rest (0)"),
        "{line}"
    );
    for k in "/name:a".chars() {
        h.app.key(key(k)).await;
    }
    let line = line_text(&app_screen(&h.app, 100, 24).0, 1);
    assert!(line.contains("Work (1)"), "{line}");
}

#[tokio::test]
async fn a_page_that_failed_out_of_sight_says_so_when_opened() {
    let mut h = switcher(&["Work", "Rest"], 0, plain).await;
    let mut failed = snap("p1", 1, vec![]);
    failed.error = Some(vett_protocol::ModelError {
        message: "GitHub is down".into(),
        kind: None,
    });
    h.app.server(ServerMsg::Snapshot(failed)).await;
    assert!(!text_of(&h).contains("GitHub is down"));
    h.app.key(key(']')).await;
    assert!(text_of(&h).contains("GitHub is down"), "{}", text_of(&h));
}

/// The key a frontend calls `name`.
fn named(name: &str) -> KeyEvent {
    match name {
        "tab" => code(KeyCode::Tab),
        "shift+tab" => KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT),
        _ => match name.strip_prefix("ctrl+") {
            Some(c) => ctrl(c.parse().unwrap()),
            None => match name.strip_prefix("alt+") {
                Some(c) => KeyEvent::new(KeyCode::Char(c.parse().unwrap()), KeyModifiers::ALT),
                None => key(name.parse().unwrap()),
            },
        },
    }
}

#[tokio::test]
async fn the_same_keys_lead_to_the_same_page_as_in_the_desktop_app() {
    use vett_view::testing::{WALKS, walk_tabs, walk_views};
    for (keys, page) in WALKS {
        let mut h = app_over(walk_views(Surface::Tui)).await;
        h.app.connect(walk_tabs(), Vec::new()).await;
        for k in *keys {
            h.app.key(named(k)).await;
        }
        assert_eq!(h.app.active(), Some(&TabId::from(*page)), "{keys:?}");
    }
}

// ------------------------------------------------------------------ a wheel turned fast

fn wheel_event(kind: MouseEventKind, column: u16, row: u16) -> MouseEvent {
    MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    }
}

#[test]
fn turns_of_the_wheel_that_wait_are_one_move() {
    use MouseEventKind::{Moved, ScrollDown, ScrollUp};
    let at = |kind| Event::Mouse(wheel_event(kind, 5, 5));
    let gathered = |waiting: Vec<Event>| {
        let mut waiting = waiting.into_iter();
        let (turns, next) = super::turns(wheel_event(ScrollDown, 5, 5), || waiting.next().map(Ok));
        (turns, next.map(Result::unwrap), waiting.count())
    };
    let space = Event::Key(key(' '));
    assert_eq!(gathered(vec![]), (1, None, 0));
    let burst = vec![at(ScrollDown), at(Moved), at(ScrollDown), at(ScrollUp)];
    assert_eq!(gathered(burst), (2, None, 0));
    // What comes after the burst is next, and nothing after it is touched.
    let then = vec![at(ScrollDown), space.clone(), at(ScrollDown)];
    assert_eq!(gathered(then), (2, Some(space), 1));
    // Over something else it is another move.
    let elsewhere = Event::Mouse(wheel_event(ScrollDown, 90, 5));
    assert_eq!(gathered(vec![elsewhere.clone()]), (1, Some(elsewhere), 0));
}

/// A page that never answers again once `stuck`.
#[derive(Debug, Default)]
struct Stuck {
    keys: BTreeMap<String, vett_view::KeyText>,
    stuck: std::sync::atomic::AtomicBool,
}

impl vett_view::View for Stuck {
    fn name(&self) -> &'static str {
        "stuck"
    }
    fn keys(&self) -> &BTreeMap<String, vett_view::KeyText> {
        &self.keys
    }
    fn init<'a>(&'a self, _: &'a TabInfo) -> vett_view::ViewFuture<'a> {
        Box::pin(std::future::ready(Ok(Json::Null)))
    }
    fn render<'a>(&'a self, _: vett_view::ViewInput<'a>) -> vett_view::ViewFuture<'a> {
        if self.stuck.load(std::sync::atomic::Ordering::SeqCst) {
            return Box::pin(std::future::pending());
        }
        Box::pin(std::future::ready(Ok(json!({ "type": "table" }))))
    }
    fn key<'a>(&'a self, _: &'a str, _: vett_view::ViewInput<'a>) -> vett_view::ViewFuture<'a> {
        Box::pin(std::future::pending())
    }
    fn on_result<'a>(
        &'a self,
        _: vett_view::ViewInput<'a>,
        _: &'a Json,
    ) -> vett_view::ViewFuture<'a> {
        Box::pin(std::future::pending())
    }
}

#[derive(Debug)]
struct Only(Arc<Stuck>);

impl vett_view::ViewSource for Only {
    fn view(&self, _: &TabId, _: &Surface) -> Option<Arc<dyn vett_view::View>> {
        Some(self.0.clone())
    }
}

#[tokio::test]
async fn moving_the_highlight_does_not_wait_for_the_package() {
    let view = Arc::new(Stuck::default());
    let of_host = view.clone();
    let host: super::HostFactory = Arc::new(move || {
        let source = Arc::new(Only(of_host.clone()));
        Box::pin(async move { vett_view::ViewHost::with_source(Surface::Tui, source) })
    });
    let moving = async {
        let mut app = ScriptedApp::new(host).await;
        app.connect(catalogue(1, vec![info("items", 0)]), Vec::new())
            .await;
        let rows = (0..9).map(|i| row(&format!("r{i}"), "p")).collect();
        app.server(ServerMsg::Snapshot(snap("items", 1, rows)))
            .await;
        let (_, drawn) = app_screen(&app, 80, 24);
        app.set_table_height(drawn.table_height).await;
        view.stuck.store(true, std::sync::atomic::Ordering::SeqCst);

        let over = drawn.hits.iter().find(|h| matches!(h.click, Click::Row(1)));
        let over = over.unwrap().area;
        let ev = wheel_event(MouseEventKind::ScrollDown, over.x + 5, over.y);
        app.turn(ev, 4, &drawn.hits).await;
        assert_eq!(cursor(&app), Some(4));
        app.key(key('j')).await;
        assert_eq!(cursor(&app), Some(5));
        app.turn(ev, 100, &drawn.hits).await;
        assert_eq!(cursor(&app), Some(8), "stops at the end");
    };
    tokio::time::timeout(Duration::from_secs(5), moving)
        .await
        .expect("waited for the package");
}

#[tokio::test]
async fn several_turns_scroll_a_pane_as_far_as_one_by_one() {
    let (mut one, mut all) = (reviewing().await, reviewing().await);
    for _ in 0..4 {
        wheel(&mut one, true, "the title").await;
    }
    let (buf, drawn) = app_screen(&all.app, 100, 24);
    let (x, y) = find_text(&buf, "the title").unwrap();
    let ev = wheel_event(MouseEventKind::ScrollDown, x, y);
    all.app.turn(ev, 4, &drawn.hits).await;
    assert_eq!(text_of(&one), text_of(&all));
}

fn group(id: &str, name: &str, projects: &[&str]) -> vett_api::FocusGroupDto {
    vett_api::FocusGroupDto {
        id: id.into(),
        name: name.into(),
        projects: projects.iter().map(|p| (*p).to_owned()).collect(),
    }
}

fn know(groups: Vec<vett_api::FocusGroupDto>) -> ViewEvent {
    ViewEvent::Projects {
        projects: vec!["alpha".into(), "beta".into()],
        groups,
    }
}

async fn press(app: &mut ScriptedApp, keys: &str) -> Vec<Out> {
    let mut out = Vec::new();
    for c in keys.chars() {
        out = match c {
            '\n' => app.key(code(KeyCode::Enter)).await,
            c => app.key(key(c)).await,
        };
    }
    out
}

#[tokio::test]
async fn a_group_is_focused_named_and_followed() {
    let mut h = connected().await;
    let work = || group("1", "Work", &["alpha"]);
    h.app.view_event(know(vec![work()])).await;
    press(&mut h.app, "F").await;
    let (buf, _) = app_screen(&h.app, 80, 20);
    let text = screen(&buf);
    for t in ["Groups", "Projects", "Work", "[ ] beta", "rename", "delete"] {
        assert!(text.contains(t), "{t}\n{text}");
    }
    press(&mut h.app, "\n").await;
    assert_eq!(h.app.focus(), ["alpha"]);
    let (buf, _) = app_screen(&h.app, 80, 20);
    assert!(line_text(&buf, 0).contains("focus: Work"));
    // Another window renames it and gives it another project.
    let more = group("1", "Job", &["alpha", "beta"]);
    h.app.view_event(know(vec![more])).await;
    assert_eq!(h.app.tab("items").unwrap().view.focus(), ["alpha", "beta"]);
    let (buf, _) = app_screen(&h.app, 80, 20);
    assert!(line_text(&buf, 0).contains("focus: Job"));
    // Deleted: its projects stay, as an ordinary focus.
    h.app.view_event(know(Vec::new())).await;
    let (buf, _) = app_screen(&h.app, 80, 20);
    assert!(line_text(&buf, 0).contains("focus: alpha, beta"));
}

#[tokio::test]
async fn groups_are_saved_replaced_renamed_and_deleted() {
    use vett_view::GroupChange;
    let mut h = connected().await;
    let change = |out: Vec<Out>| match out.as_slice() {
        [Out::Group(c)] => c.clone(),
        other => panic!("{other:?}"),
    };
    let save = |name: &str, p: &str| GroupChange::Save {
        name: name.into(),
        projects: vec![p.into()],
    };
    h.app.view_event(know(Vec::new())).await;
    let out = press(&mut h.app, "P sMy q\n").await;
    assert_eq!(change(out), save("My q", "alpha"));
    // The dialog stays, and shows it once the daemon has it.
    h.app
        .view_event(know(vec![group("1", "My q", &["alpha"])]))
        .await;
    let (buf, _) = app_screen(&h.app, 80, 20);
    assert!(screen(&buf).contains("My q"), "{}", screen(&buf));
    // Tick beta instead, and save under the same name.
    press(&mut h.app, "aj sMY Q\n").await;
    let (buf, _) = app_screen(&h.app, 80, 20);
    assert!(screen(&buf).contains("Replace its projects"));
    let out = click(&mut h.app, "replace").await;
    assert_eq!(change(out), save("My q", "beta"));
    press(&mut h.app, "kkkr").await;
    let (buf, _) = app_screen(&h.app, 80, 20);
    assert!(screen(&buf).contains("New name of My q: My q"));
    assert_eq!(
        change(press(&mut h.app, "2\n").await),
        GroupChange::Rename {
            name: "My q".into(),
            to: "My q2".into()
        }
    );
    press(&mut h.app, "d").await;
    let (buf, _) = app_screen(&h.app, 80, 20);
    assert!(screen(&buf).contains("Delete the group My q?"));
    assert_eq!(
        change(press(&mut h.app, "y").await),
        GroupChange::Delete {
            name: "My q".into()
        }
    );
    let why = ViewEvent::GroupFailed("it is gone".into());
    h.app.view_event(why).await;
    let (buf, _) = app_screen(&h.app, 80, 20);
    assert!(screen(&buf).contains("it is gone"));
}

#[tokio::test]
async fn the_focus_dialog_is_clicked_and_scrolls_with_its_highlight() {
    let mut h = connected().await;
    h.app
        .view_event(know(vec![group("1", "Work", &["beta"])]))
        .await;
    press(&mut h.app, "F").await;
    click(&mut h.app, "[ ] alpha").await;
    click(&mut h.app, "Work").await;
    assert_eq!(h.app.focus(), ["beta"], "the group, not the ticks");
    // More than fits: the highlight stays in sight, and clicks land where they show.
    let projects: Vec<String> = (10..60).map(|i| format!("p{i}")).collect();
    let groups = vec![group("1", "Work", &["p10"])];
    h.app
        .view_event(ViewEvent::Projects { projects, groups })
        .await;
    press(&mut h.app, "F").await;
    press(&mut h.app, &"j".repeat(40)).await;
    let (buf, _) = app_screen(&h.app, 100, 24);
    assert!(screen(&buf).contains("p49"), "{}", screen(&buf));
    assert!(!screen(&buf).contains("p10"));
    click(&mut h.app, "[ ] p45").await;
    press(&mut h.app, "\n").await;
    assert!(h.app.focus().contains(&"p45".to_owned()));
}

struct Counter;

impl vett_sdk::Package for Counter {
    fn declare(
        &self,
        _: Json,
    ) -> Result<vett_sdk::protocol::Declaration, vett_sdk::protocol::Error> {
        Ok(vett_sdk::protocol::Declaration::default())
    }

    /// Counts presses; typed in after the second.
    fn cells(
        &self,
        _: &vett_sdk::Host,
        id: &str,
        _: &vett_api::ViewContext,
        c: &mut vett_sdk::tui::Cells<'_>,
    ) -> Result<Json, vett_sdk::protocol::Error> {
        if id == "broken" {
            return Err(vett_sdk::protocol::Error::failed("it broke"));
        }
        let mut seen = c
            .memory
            .get("seen")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_owned();
        for (x, y) in c.clicks() {
            let _ = write!(seen, "({x},{y})");
        }
        seen.extend(c.keys().map(|k| format!("[{k}]")));
        if c.wheel() != 0.0 {
            let _ = write!(seen, "~{}", c.wheel());
        }
        c.wants_keys = seen.contains('(') && !seen.contains("[esc]");
        let red = ratatui::style::Style::new().fg(ratatui::style::Color::Red);
        c.buf.set_string(0, 0, format!("seen {seen}"), red);
        c.memory.insert("seen".into(), seen.into());
        Ok(Json::Null)
    }
}

fn above(id: &str) -> Json {
    json!({ "type": "col", "sizes": [{ "len": 3 }, { "fill": 1 }], "children": [
        { "type": "component", "id": id, "keys": ["x"] },
        { "type": "text", "text": "below" },
    ] })
}

/// An app whose page is a component taking `x`, above a line of text.
async fn with_component(id: &str) -> (Harness, tokio::sync::mpsc::UnboundedReceiver<()>) {
    // A view is a plain function: the id is told apart in it.
    let view = match id {
        "count" => Fake::new(|_| Ok(above("count"))),
        _ => Fake::new(|_| Ok(above("broken"))),
    };
    let mut h = app_over(tui(&[("items", view)])).await;
    h.app
        .connect(catalogue(1, vec![info("items", 0)]), Vec::new())
        .await;
    let rows = vec![row("a", "alpha")];
    h.app
        .server(ServerMsg::Snapshot(snap("items", 1, rows)))
        .await;
    let local = Arc::new(vett_sdk::testing::Local::new(Counter));
    let ask: vett_view::Ask = Arc::new(move |req| {
        let local = local.clone();
        Box::pin(async move {
            let failed = |e: vett_sdk::protocol::Error| {
                vett_api::ErrorBody::new(vett_api::ErrorCode::Invalid, e.message)
            };
            local.frame(req).map_err(failed)
        })
    });
    let (tx, _) = tokio::sync::mpsc::unbounded_channel();
    let components = vett_view::Components::new(vett_api::Surface::Tui, tx, ask);
    let view = vett_api::ViewContext {
        tab: "items".into(),
        surface: vett_api::Surface::Tui,
        size: vett_api::Size {
            width: 80.0,
            height: 10.0,
        },
        model: json!({}),
        state: json!({}),
    };
    components.page("items", "1", &view, Arc::new(|_, out| out));
    let (tx, changes) = tokio::sync::mpsc::unbounded_channel();
    components.on_change(move || {
        let _ = tx.send(());
    });
    h.app.set_components(components);
    (h, changes)
}

/// The screen once the component answered.
async fn settled(
    app: &ScriptedApp,
    changes: &mut tokio::sync::mpsc::UnboundedReceiver<()>,
) -> String {
    app_screen(app, 100, 24);
    let wait = Duration::from_millis(60);
    while tokio::time::timeout(wait, changes.recv()).await.is_ok() {
        app_screen(app, 100, 24);
    }
    screen(&app_screen(app, 100, 24).0)
}

#[tokio::test]
async fn a_component_takes_its_presses_and_keys() {
    let (mut h, mut changes) = with_component("count").await;
    let text = settled(&h.app, &mut changes).await;
    assert!(text.contains("seen") && text.contains("below"), "{text}");
    // Its own key goes to it, another to the page.
    h.app.key(key('x')).await;
    h.app.key(key('z')).await;
    assert!(settled(&h.app, &mut changes).await.contains("seen [x]"));
    click(&mut h.app, "seen").await;
    let up = MouseEventKind::ScrollDown;
    mouse_at(&mut h.app, up, "seen", 5, KeyModifiers::NONE).await;
    let text = settled(&h.app, &mut changes).await;
    assert!(text.contains("seen [x](0,0)~3"), "{text}");
    // Being typed in, it takes every key, until it says otherwise.
    for k in [key('z'), code(KeyCode::Esc)] {
        h.app.key(k).await;
    }
    let text = settled(&h.app, &mut changes).await;
    assert!(text.contains("[z][esc]"), "{text}");
    h.app.key(key('z')).await;
    assert!(!settled(&h.app, &mut changes).await.contains("[esc][z]"));
}

#[tokio::test]
async fn a_failing_component_shows_why_and_leaves_the_rest() {
    let (h, mut changes) = with_component("broken").await;
    let text = settled(&h.app, &mut changes).await;
    assert!(
        text.contains("it broke") && text.contains("below"),
        "{text}"
    );
}

// ------------------------------------------------------------------ sending a form

fn sends() -> [KeyEvent; 3] {
    [
        KeyEvent::new(KeyCode::Enter, KeyModifiers::CONTROL),
        // What ctrl+enter is in terminals without the keyboard protocol, or what they have.
        ctrl('j'),
        KeyEvent::new(KeyCode::Enter, KeyModifiers::ALT),
    ]
}

#[tokio::test]
async fn ctrl_enter_sends_the_form_from_any_field() {
    for send in sends() {
        for tabs in 0..=5 {
            let mut h = connected().await;
            h.app.key(ctrl('3')).await;
            h.app.key(key('t')).await;
            for _ in 0..tabs {
                h.app.key(code(KeyCode::Tab)).await;
            }
            let out = h.app.key(send).await;
            let [ClientMsg::Action(req)] = sent(&out)[..] else {
                panic!("{send:?} after {tabs}: {out:?}")
            };
            assert_eq!(req.action, "create");
            assert_eq!(req.args["title"], "t");
        }
    }
}

#[tokio::test]
async fn ctrl_enter_takes_the_highlighted_option_of_an_open_list() {
    let mut h = connected().await;
    h.app.key(ctrl('3')).await;
    h.app.key(key('t')).await;
    h.app.key(code(KeyCode::Tab)).await;
    h.app.key(code(KeyCode::Tab)).await;
    h.app.key(code(KeyCode::Enter)).await;
    h.app.key(code(KeyCode::Down)).await;
    let out = h.app.key(sends()[0]).await;
    let [ClientMsg::Action(req)] = sent(&out)[..] else {
        panic!("{out:?}")
    };
    assert_eq!(req.args["kind"], "feat");
}

#[tokio::test]
async fn ctrl_enter_says_what_is_missing() {
    let mut h = connected().await;
    h.app.key(ctrl('3')).await;
    nothing(&h.app.key(sends()[0]).await);
    let s = screen(&app_screen(&h.app, 70, 20).0);
    assert!(s.contains("required field `title` is empty"), "{s}");
}

#[tokio::test]
async fn ctrl_enter_sends_a_popup_once_even_after_esc_left_its_fields() {
    let mut h = app_over(tui(&[("items", popup_view())])).await;
    h.app
        .connect(catalogue(1, vec![info("items", 0)]), Vec::new())
        .await;
    h.app
        .server(ServerMsg::Snapshot(snap("items", 1, vec![row("a", "p")])))
        .await;
    nothing(&h.app.key(sends()[0]).await);
    h.app.key(key('o')).await;
    h.app.key(code(KeyCode::Esc)).await;
    assert_eq!(h.app.active_tab().unwrap().ui.focus, None);
    let out = h.app.key(sends()[0]).await;
    assert!(matches!(sent(&out)[..], [ClientMsg::Action(_)]), "{out:?}");
    nothing(&h.app.key(sends()[0]).await);
}

// ------------------------------------------------------------------ how a form looks

/// A popup as packages make it: a titled block with a form.
fn popup_of(fields: &Json) -> TuiWidget {
    let tree = json!({ "type": "overlay", "width": 80, "height": 80,
        "child": { "type": "text", "text": "the page behind" },
        "top": { "type": "block", "title": "Start 1 review", "child": {
            "type": "form", "id": "f", "fields": fields,
            "submit": { "label": "Start", "action": "go" } } } });
    ok(&tree.to_string())
}

fn focused_on(i: usize) -> FormUi {
    FormUi {
        focus: Some(i),
        ..FormUi::default()
    }
}

#[tokio::test]
async fn a_popup_is_one_frame_as_tall_as_its_form_over_a_dimmed_page() {
    let v = instance(snap("t", 1, vec![])).await;
    let tree = popup_of(&json!([
        { "key": "effort", "label": "effort", "kind": "select", "options": ["", "low"] },
        { "key": "model", "label": "model", "kind": "text", "required": true },
    ]));
    let (buf, _) = draw_tree(&tree, &v, &focused_on(0), 80, 30);
    let s = screen(&buf);
    assert_eq!(s.matches('┌').count(), 1, "one frame:\n{s}");
    let (x, y) = find_text(&buf, "Start 1 review").unwrap();
    assert_eq!(buf[(x, y)].fg, Color::Cyan);
    let rows = s.lines().filter(|l| l.contains('│')).count();
    assert!((6..=10).contains(&rows), "{rows} rows:\n{s}");
    let (x, y) = find_text(&buf, "the page behind").unwrap();
    assert!(buf[(x, y)].modifier.contains(Modifier::DIM));

    // An option that is empty text still shows as one.
    assert!(s.contains("‹ – ›"), "{s}");
    // Only the field with the keys is marked.
    let (x, y) = find_text(&buf, "▌").unwrap();
    assert_eq!(s.matches('▌').count(), 1, "{s}");
    assert_eq!(find_text(&buf, "effort").unwrap().1, y);
    assert_eq!(buf[(x, y)].fg, Color::Cyan);
    // An empty text field shows where it is.
    let (x, y) = find_text(&buf, "model*").unwrap();
    assert!(
        buf[(x + 12, y)].modifier.contains(Modifier::UNDERLINED),
        "{s}"
    );
    // The way to send it stands beside the button.
    let button = s.lines().find(|l| l.contains("[ Start ]")).unwrap();
    assert!(button.contains("ctrl+enter"), "{s}");
}

#[tokio::test]
async fn a_long_form_scrolls_to_the_field_and_keeps_its_button() {
    let v = instance(snap("t", 1, vec![])).await;
    let options: Vec<String> = (0..40).map(|i| format!("comment-{i}")).collect();
    let tree = popup_of(&json!([
        { "key": "summary", "label": "summary", "kind": "text" },
        { "key": "include", "label": "include", "kind": "multi", "options": options },
    ]));
    let (buf, _) = draw_tree(&tree, &v, &focused_on(0), 60, 16);
    let s = screen(&buf);
    assert!(s.contains("summary") && s.contains("[ Start ]"), "{s}");
    assert!(s.contains("more ↓"), "{s}");
    assert!(!s.contains("comment-30"), "{s}");

    let mut ui = focused_on(1);
    ui.options.insert(("f".into(), "include".into()), 30);
    let (buf, drawn) = draw_tree(&tree, &v, &ui, 60, 16);
    let s = screen(&buf);
    assert!(s.contains("comment-30") && s.contains("[ Start ]"), "{s}");
    assert!(!s.contains("summary"), "{s}");
    // A click lands on the option drawn there.
    let (x, y) = find_text(&buf, "comment-30").unwrap();
    let hit = drawn
        .hits
        .iter()
        .rev()
        .find(|h| h.area.contains((x, y).into()));
    assert!(
        matches!(hit.unwrap().click, Click::Option { option: 30, .. }),
        "{hit:?}"
    );
}

#[tokio::test]
async fn long_text_stays_visible_at_its_cursor() {
    let mut v = instance(snap("t", 1, vec![])).await;
    let tree = ok(r#"{ "type": "form", "id": "f",
        "fields": [{ "key": "a", "label": "a", "kind": "text" }, { "key": "b", "label": "b", "kind": "text" }],
        "submit": { "label": "Go", "action": "go" } }"#);
    let long: String = ('a'..='z').chain('A'..='Z').collect();
    v.form_set("f", "a", json!(long)).unwrap();
    let (buf, _) = draw_tree(&tree, &v, &focused_on(0), 30, 10);
    let s = screen(&buf);
    assert!(s.contains("XYZ") && !s.contains("abc"), "{s}");
    let (buf, _) = draw_tree(&tree, &v, &focused_on(1), 30, 10);
    let s = screen(&buf);
    assert!(s.contains("abc") && s.contains('…'), "{s}");
}

#[tokio::test]
async fn a_click_in_scrolled_text_puts_the_cursor_there() {
    let mut h = connected().await;
    h.app.key(ctrl('3')).await;
    for c in ('a'..='z').chain('A'..='Z') {
        h.app.key(key(c)).await;
    }
    let left = MouseEventKind::Down(MouseButton::Left);
    let mut t = Terminal::new(TestBackend::new(40, 20)).unwrap();
    let mut drawn = Drawn::default();
    t.draw(|f| drawn = h.app.draw(f)).unwrap();
    let (x, y) = find_text(t.backend().buffer(), "XYZ").unwrap();
    let ev = crossterm::event::MouseEvent {
        kind: left,
        column: x,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    h.app.mouse(ev, &drawn.hits).await;
    h.app.key(key('_')).await;
    let title = h.app.active_tab().unwrap().view.form_values("new")["title"].clone();
    assert!(title.as_str().unwrap().ends_with("W_XYZ"), "{title}");
}

/// Every line of a text of several is kept, shown, and edited in place.
#[tokio::test]
async fn an_area_takes_several_lines() {
    let view = Fake::new(|_| {
        Ok(json!({ "type": "form", "id": "f", "fields": [
            { "key": "title", "label": "title", "kind": "text", "value": "v1" },
            { "key": "body", "label": "notes", "kind": "area", "value": "## Fixes\n- one\n\n- three",
              "required": true },
        ], "submit": { "label": "Go", "action": "go" } }))
    });
    let mut app = app_over(tui(&[("items", view)])).await.app;
    app.connect(catalogue(1, vec![info("items", 0)]), Vec::new())
        .await;
    app.server(ServerMsg::Snapshot(snap("items", 1, vec![row("a", "p")])))
        .await;
    let shown = screen(&app_screen(&app, 40, 16).0);
    for line in ["## Fixes", "- one", "- three", "enter new line"] {
        assert!(shown.contains(line), "`{line}`:\n{shown}");
    }
    let mut press = async |codes: &[KeyCode]| {
        let mut out = Vec::new();
        for c in codes {
            out = app.key(code(*c)).await;
        }
        out
    };
    // Down the lines from the top; `enter` breaks one.
    press(&[KeyCode::Tab, KeyCode::Down, KeyCode::End, KeyCode::Enter]).await;
    press(&[KeyCode::Char('-'), KeyCode::Char('q'), KeyCode::Home]).await;
    press(&[KeyCode::Char('>'), KeyCode::Up, KeyCode::Up]).await;
    press(&[KeyCode::End, KeyCode::Backspace]).await;
    let shown = screen(&app_screen(&app, 40, 16).0);
    assert!(
        shown.contains(">-q") && shown.contains("## Fixe"),
        "{shown}"
    );

    // A click puts the cursor on the line it is on, at its end when beyond.
    let mut terminal = Terminal::new(TestBackend::new(40, 16)).unwrap();
    let mut drawn = Drawn::default();
    terminal.draw(|f| drawn = app.draw(f)).unwrap();
    let (x, y) = find_text(terminal.backend().buffer(), "- one").unwrap();
    let click = crossterm::event::MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: x + 12,
        row: y,
        modifiers: KeyModifiers::NONE,
    };
    app.mouse(click, &drawn.hits).await;
    app.key(key('!')).await;
    let out = app.key(sends()[0]).await;
    let [ClientMsg::Action(req)] = sent(&out)[..] else {
        panic!("{out:?}")
    };
    assert_eq!(
        req.args,
        json!({ "title": "v1", "body": "## Fixe\n- one!\n>-q\n\n- three" })
    );
}

#[tokio::test]
async fn an_area_wraps_and_scrolls_to_its_cursor() {
    let v = instance(snap("t", 1, vec![])).await;
    let long = format!("{}\nthe end", "some words ".repeat(60));
    let tree = popup_of(&json!([
        { "key": "body", "label": "notes", "kind": "area", "value": long },
    ]));
    let (buf, _) = draw_tree(&tree, &v, &focused_on(0), 60, 16);
    let s = screen(&buf);
    assert!(s.contains("more ↓") && s.contains("[ Start ]"), "{s}");
    assert!(!s.contains("the end"), "{s}");
    let mut ui = focused_on(0);
    ui.set_cursor("f", "body", usize::MAX);
    let s = screen(&draw_tree(&tree, &v, &ui, 60, 16).0);
    assert!(s.contains("the end") && s.contains("more ↑"), "{s}");
}
