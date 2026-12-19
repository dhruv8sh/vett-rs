//! Tests of the scripted shell: widgets from Luau, their Luau types, rendering, and the shell
//! as a state machine over real Luau view packages.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use mlua::LuaSerdeExt;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};
use serde_json::{Map, Value as Json, json};
use vett_engine::{ErrKind, LuauType, PrimError};
use vett_protocol::{
    ActionOutcome, ActionResponse, Catalogue, ClientMsg, Column, ConfirmToken, Diagnostic, Field,
    FieldKind as SchemaKind, ModelDelta, ModelError, ModelSnapshot, RequestId, Row, RowOp, RuleTag,
    Schema, ServerMsg, Severity, Surface, TabId, TabInfo, Value, ValueKind,
};
use vett_view::{KeyHelp, TabView, ViewHost};

use super::form::FormUi;
use super::render::{self, Ctx, Drawn, duration, value_text};
use super::shell::{HostFactory, Mode, NoticeKind, Out, ScriptedApp};
use super::widget::{self, Node, Size, Tone, TuiWidget};
use crate::testutil::{find_text, line_text};

// ------------------------------------------------------------------ helpers

/// Asserts nothing came out, showing what did.
fn nothing<T: std::fmt::Debug>(v: &[T]) {
    assert!(v.is_empty(), "expected nothing, got {v:?}");
}

/// Evaluates a Luau expression and converts it the way the view host does.
fn luau(src: &str) -> Json {
    let lua = mlua::Lua::new();
    let v: mlua::Value = lua
        .load(format!("return {src}"))
        .eval()
        .unwrap_or_else(|e| panic!("{src}: {e}"));
    lua.from_value(v).unwrap()
}

fn widget(src: &str) -> Result<TuiWidget, String> {
    serde_json::from_value(luau(src)).map_err(|e| e.to_string())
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
        schema: Schema::new(vec![
            Field::new("name", SchemaKind::Text).text(),
            Field::new("project", SchemaKind::Text),
        ]),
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
    let dir = tempfile::tempdir().unwrap();
    let host = ViewHost::builder(Surface::Tui)
        .user_dir(dir.path())
        .build()
        .await;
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
        now: now(),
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

// ------------------------------------------------------------------ packages

/// Writes a package `name` exporting `views` (`(export name, Luau view expression)`).
fn package(root: &Path, name: &str, views: &[(&str, &str)]) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let mut entries = String::new();
    for (i, (export, src)) in views.iter().enumerate() {
        std::fs::write(dir.join(format!("v{i}.luau")), format!("return {src}")).unwrap();
        let _ = write!(entries, "[\"{export}\"] = require(\"./v{i}\"), ");
    }
    std::fs::write(
        dir.join("init.luau"),
        format!(
            "return vett.package{{ name = \"{name}\", version = \"1.0.0\", views = {{ {entries} }} }}"
        ),
    )
    .unwrap();
}

const ITEMS_VIEW: &str = r#"{
  render = function(model)
    return { type = "block", title = model.title .. " (" .. model.shown .. ")", child = {
      type = "col", sizes = { { fill = 1 }, { len = 1 } },
      children = { { type = "table", show_tags = true }, { type = "hints" } },
    } }
  end,
  keys = {
    d = { help = "delete", run = function() return { action = "delete" } end },
    y = { help = "copy id", run = function(model) return { copy = model.focused.id } end },
    o = { help = "other tab", run = function() return { open_tab = "other" } end },
    u = { help = "open", run = function() return { open_url = "https://example.com" } end },
    n = { help = "notify", run = function() return { notify = "hello" } end },
    x = { help = "explode", run = function() error("boom") end },
  },
}"#;

const FORM_VIEW: &str = r#"{
  render = function(model, state)
    return { type = "form", id = "new",
      fields = {
        { key = "title", label = "Title", kind = "text", required = true },
        { key = "token", label = "Token", kind = "secret" },
        { key = "kind", label = "Kind", kind = "select", options = { "bug", "feat" } },
        { key = "draft", label = "Draft", kind = "check" },
        { key = "labels", label = "Labels", kind = "multi", options = { "a", "b" } },
      },
      submit = { label = "Create", action = "create", args = { repo = "r" } },
    }
  end,
}"#;

const BROKEN_VIEW: &str = r#"{ render = function() return { type = "text", txt = "typo" } end }"#;

struct Harness {
    _dir: tempfile::TempDir,
    path: PathBuf,
    app: ScriptedApp,
}

fn factory(path: PathBuf) -> HostFactory {
    Arc::new(move || {
        let p = path.clone();
        Box::pin(async move { ViewHost::builder(Surface::Tui).user_dir(&p).build().await })
    })
}

fn catalogue(rev: u64, tabs: Vec<TabInfo>) -> Catalogue {
    Catalogue { tabs, rev }
}

async fn harness() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    package(
        &path,
        "views",
        &[
            ("items.tui", ITEMS_VIEW),
            ("new.tui", FORM_VIEW),
            ("broken.tui", BROKEN_VIEW),
        ],
    );
    let mut app = ScriptedApp::new(factory(path.clone())).await;
    let d = app.host().host().diagnostics();
    assert!(d.is_empty(), "{d:#?}");
    app.set_now(now());
    Harness {
        _dir: dir,
        path,
        app,
    }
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
    assert_eq!(
        out,
        [Out::Send(ClientMsg::Subscribe {
            tab: "items".into()
        })]
    );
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

// ------------------------------------------------------------------ widgets from Luau

#[test]
fn layouts_decode() {
    let w = ok(
        r#"{ type = "col", gap = 1, sizes = { { fill = 2 }, { len = 3 }, { pct = 20 } },
            children = { { type = "text", text = "a" }, { type = "empty", text = "b" }, { type = "hints" } } }"#,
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
        ok(r#"{ type = "row", children = {} }"#),
        TuiWidget::Row { children, sizes: None, gap: None } if children.is_empty()
    ));
}

#[test]
fn block_defaults_to_a_border() {
    let w = ok(r#"{ type = "block", child = { type = "text", text = "x" } }"#);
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
        r#"{ type = "block", title = "T", border = false, tone = "danger", child = { type = "hints" } }"#,
    );
    assert!(matches!(
        w,
        TuiWidget::Block { border: false, tone: Some(Tone::Danger), title: Some(t), .. } if t == "T"
    ));
}

#[test]
fn split_decodes() {
    let w = ok(
        r##"{ type = "split", dir = "v", ratio = 0.25, a = { type = "table" }, b = { type = "markdown", text = "# hi" } }"##,
    );
    assert!(
        matches!(w, TuiWidget::Split { dir: widget::Dir::V, ratio, .. } if (ratio - 0.25).abs() < 1e-9)
    );
    assert!(err(r#"{ type = "split", dir = "x", ratio = 1, a = { type = "hints" }, b = { type = "hints" } }"#).contains("unknown variant `x`"));
}

#[test]
fn table_fields_are_optional() {
    assert_eq!(
        ok(r#"{ type = "table" }"#),
        TuiWidget::Table {
            columns: None,
            show_tags: None,
            empty: None
        }
    );
    assert_eq!(
        ok(r#"{ type = "table", columns = { "name" }, show_tags = false, empty = "none" }"#),
        TuiWidget::Table {
            columns: Some(vec!["name".into()]),
            show_tags: Some(false),
            empty: Some("none".into())
        }
    );
}

#[test]
fn content_widgets_decode() {
    assert!(matches!(
        ok(r#"{ type = "list", cursor = 2, items = { { text = "a", tone = "info", badge = "new", id = "1" }, { text = "b" } } }"#),
        TuiWidget::List { items, cursor: Some(2) } if items.len() == 2 && items[0].tone == Some(Tone::Info)
    ));
    assert!(matches!(
        ok(
            r#"{ type = "text", text = "t", tone = "muted", bold = true, dim = true, wrap = false }"#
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
        ok(r#"{ type = "spans", spans = { { text = "a", tone = "success", bold = true }, { text = "b", dim = true } } }"#),
        TuiWidget::Spans { spans } if spans.len() == 2 && spans[1].dim
    ));
    assert!(matches!(
        ok(r#"{ type = "markdown", text = "**b**" }"#),
        TuiWidget::Markdown { .. }
    ));
    assert!(matches!(
        ok(r#"{ type = "badge", text = "ok", tone = "warning" }"#),
        TuiWidget::Badge {
            tone: Some(Tone::Warning),
            ..
        }
    ));
    assert!(matches!(
        ok(r#"{ type = "kv", pairs = { { key = "k", value = "v", tone = "danger" } } }"#),
        TuiWidget::Kv { pairs } if pairs[0].tone == Some(Tone::Danger)
    ));
    assert!(matches!(
        ok(r#"{ type = "progress", value = 0.5, label = "half" }"#),
        TuiWidget::Progress { label: Some(_), .. }
    ));
    assert!(matches!(
        ok(r#"{ type = "progress", value = 1 }"#),
        TuiWidget::Progress { label: None, .. }
    ));
    assert!(matches!(
        ok(r#"{ type = "tree", cursor = 1, nodes = { { text = "root", children = { { text = "leaf", tone = "info", id = "l" } } } } }"#),
        TuiWidget::Tree { nodes, cursor: Some(1) } if nodes[0].children.len() == 1
    ));
    assert_eq!(ok(r#"{ type = "hints" }"#), TuiWidget::Hints {});
    assert!(matches!(
        ok(r#"{ type = "empty", text = "nothing" }"#),
        TuiWidget::Empty { .. }
    ));
}

#[test]
fn forms_decode() {
    let w = ok(r#"{ type = "form", id = "f",
        fields = {
          { key = "a", label = "A", kind = "text", required = true, value = "x" },
          { key = "b", label = "B", kind = "secret" },
          { key = "c", label = "C", kind = "select", options = { "1", "2" } },
          { key = "d", label = "D", kind = "check", value = true },
          { key = "e", label = "E", kind = "multi", options = { "x" }, value = { "x" } },
        },
        submit = { label = "Go", action = "go", args = { n = 1 } } }"#);
    let TuiWidget::Form { id, fields, submit } = w else {
        panic!()
    };
    assert_eq!(id, "f");
    assert_eq!(fields.len(), 5);
    assert!(fields[0].required);
    assert_eq!(fields[3].value, Some(json!(true)));
    assert_eq!(submit.args, Some(json!({ "n": 1 })));
    let e = err(
        r#"{ type = "form", id = "f", fields = { { key = "a", label = "A", kind = "date" } }, submit = { label = "Go", action = "go" } }"#,
    );
    assert!(e.contains("unknown variant `date`"), "{e}");
}

#[test]
fn errors_name_what_is_wrong() {
    let e = err(r#"{ type = "gauge" }"#);
    assert!(e.contains("unknown variant `gauge`"), "{e}");
    let e = err(r#"{ type = "text", txt = "x" }"#);
    assert!(e.contains("unknown field `txt`"), "{e}");
    let e = err(r#"{ type = "text" }"#);
    assert!(e.contains("missing field `text`"), "{e}");
    let e = err(r#"{ type = "badge", text = "x", tone = "loud" }"#);
    assert!(e.contains("unknown variant `loud`"), "{e}");
    assert!(e.contains("muted"), "{e}");
    let e = err(r#"{ type = "list", items = { { text = "a", colour = "red" } } }"#);
    assert!(e.contains("unknown field `colour`"), "{e}");
    let e = err(r#"{ type = "col", children = { x = 1 } }"#);
    assert!(e.contains("expected a list"), "{e}");
    let e = err(r#"{ type = "row", children = {}, sizes = { { wide = 1 } } }"#);
    assert!(e.contains("unknown variant `wide`"), "{e}");
    let e = err(r#"{ type = "hints", extra = 1 }"#);
    assert!(e.contains("unknown field `extra`"), "{e}");
}

#[test]
fn vett_view_points_at_the_bad_widget() {
    // The tree decode used by vett-view reports the deepest failing widget.
    let tree = luau(
        r#"{ type = "col", children = { { type = "text", text = "ok" }, { type = "badge", text = "x", tone = "loud" } } }"#,
    );
    let e = serde_json::from_value::<TuiWidget>(tree).unwrap_err();
    assert!(e.to_string().contains("loud"), "{e}");
}

#[test]
fn every_luau_type_compiles() {
    let lua = mlua::Lua::new();
    let decls = [
        TuiWidget::luau_decl(),
        format!("type T = {}", Tone::luau_type()),
        format!("type T = {}", Size::luau_type()),
        format!("type T = {}", widget::Dir::luau_type()),
        format!("type T = {}", widget::ListItem::luau_type()),
        format!("type T = {}", widget::Span::luau_type()),
        format!("type T = {}", widget::Pair::luau_type()),
        format!("type T = {}", widget::TreeNode::luau_type()),
        format!("type T = {}", widget::FormFieldSpec::luau_type()),
        format!("type T = {}", widget::Submit::luau_type()),
        format!("type T = {}", widget::FieldKind::luau_type()),
    ];
    for d in &decls {
        lua.load(d.as_str())
            .into_function()
            .unwrap_or_else(|e| panic!("{d}\n{e}"));
    }
    let decl = TuiWidget::luau_decl();
    for t in [
        "col", "row", "block", "split", "table", "list", "text", "spans", "markdown", "badge",
        "kv", "progress", "tree", "form", "hints", "empty",
    ] {
        assert!(decl.contains(&format!("type: \"{t}\"")), "{t} in {decl}");
    }
    assert!(decl.contains("children: { TuiWidget }"), "{decl}");
    assert_eq!(Node::luau_type(), "TuiWidget");
}

#[test]
fn trees_find_their_forms_and_tables() {
    let w = ok(
        r#"{ type = "split", dir = "h", ratio = 0.5, a = { type = "table" }, b = { type = "block", child = { type = "form", id = "f", fields = {}, submit = { label = "s", action = "a" } } } }"#,
    );
    assert!(w.has_table());
    assert_eq!(w.forms().len(), 1);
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
    let (buf, _) = draw_tree(&ok(r#"{ type = "table" }"#), &v, &FormUi::default(), 90, 4);
    let text = screen(&buf);
    for want in ["When", "2m ago", "1m 30s", "home", "open", "x, y"] {
        assert!(text.contains(want), "{want} in\n{text}");
    }
    let (x, y) = find_text(&buf, "home").unwrap();
    assert!(buf[(x, y)].modifier.contains(Modifier::UNDERLINED));
    let (x, y) = find_text(&buf, "open").unwrap();
    assert_eq!(buf[(x, y)].bg, Color::Green);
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
    let (buf, drawn) = draw_tree(&ok(r#"{ type = "table" }"#), &v, &FormUi::default(), 30, 6);
    assert_eq!(drawn.table_height, Some(5));
    assert!(line_text(&buf, 0).contains("Name"));
    assert!(buf[(0, 0)].modifier.contains(Modifier::BOLD));
    // b (row 2 on screen) has the cursor: reversed.
    let (x, y) = find_text(&buf, "b").unwrap();
    assert_eq!(y, 2);
    assert!(buf[(x, y)].modifier.contains(Modifier::REVERSED));
    // c is selected.
    assert!(line_text(&buf, 3).starts_with("●"), "{}", screen(&buf));
    assert!(!line_text(&buf, 1).starts_with("●"));
    // The tag, in its tone.
    let (x, y) = find_text(&buf, "hot").unwrap();
    assert_eq!(y, 2);
    assert_eq!(buf[(x, y)].bg, Color::Red);
    // Without tags.
    let (buf, _) = draw_tree(
        &ok(r#"{ type = "table", show_tags = false }"#),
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
        &ok(r#"{ type = "table", columns = { "project", "name" } }"#),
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
        &ok(r#"{ type = "table", empty = "all clear" }"#),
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
    let (buf, _) = draw_tree(&ok(r#"{ type = "table" }"#), &v, &FormUi::default(), 40, 4);
    assert!(line_text(&buf, 0).contains("error: gh is down"));
    assert!(line_text(&buf, 1).contains("Name"));
}

#[tokio::test]
async fn layout_honours_sizes_and_gap() {
    let v = instance(snap("items", 1, vec![])).await;
    let tree = ok(
        r#"{ type = "row", gap = 2, sizes = { { len = 5 }, { fill = 1 } },
        children = { { type = "text", text = "LEFT" }, { type = "text", text = "RIGHT" } } }"#,
    );
    let (buf, _) = draw_tree(&tree, &v, &FormUi::default(), 30, 1);
    assert_eq!(find_text(&buf, "LEFT"), Some((0, 0)));
    assert_eq!(find_text(&buf, "RIGHT"), Some((7, 0)));
    let tree = ok(
        r#"{ type = "col", sizes = { { len = 1 }, { pct = 50 }, { fill = 1 } },
        children = { { type = "text", text = "A" }, { type = "text", text = "B" }, { type = "text", text = "C" } } }"#,
    );
    let (buf, _) = draw_tree(&tree, &v, &FormUi::default(), 5, 11);
    assert_eq!(find_text(&buf, "A"), Some((0, 0)));
    assert_eq!(find_text(&buf, "B"), Some((0, 1)));
    assert_eq!(find_text(&buf, "C"), Some((0, 7)));
    let tree = ok(
        r#"{ type = "split", dir = "h", ratio = 0.25, a = { type = "text", text = "A" }, b = { type = "text", text = "B" } }"#,
    );
    let (buf, _) = draw_tree(&tree, &v, &FormUi::default(), 40, 1);
    assert_eq!(find_text(&buf, "B"), Some((10, 0)));
}

#[tokio::test]
async fn blocks_lists_trees_and_text_render() {
    let v = instance(snap("items", 1, vec![])).await;
    let tree = ok(
        r##"{ type = "block", title = "Panel", tone = "warning", child = {
        type = "col", children = {
          { type = "list", cursor = 2, items = { { text = "one" }, { text = "two", badge = "b", tone = "info" } } },
          { type = "tree", nodes = { { text = "root", children = { { text = "kid" } } } } },
          { type = "kv", pairs = { { key = "branch", value = "main", tone = "success" } } },
          { type = "spans", spans = { { text = "bold", bold = true }, { text = " plain" } } },
          { type = "badge", text = "B", tone = "danger" },
          { type = "progress", value = 0.5 },
          { type = "markdown", text = "# Head\n- item **strong**" },
          { type = "empty", text = "void" },
        } } }"##,
    );
    let (buf, _) = draw_tree(&tree, &v, &FormUi::default(), 40, 40);
    let s = screen(&buf);
    for want in [
        "Panel",
        "one",
        "two",
        "└─ root",
        "└─ kid",
        "branch",
        "main",
        "bold plain",
        "50%",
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
    let (buf, _) = draw_tree(&TuiWidget::Hints {}, &v, &FormUi::default(), 200, 1);
    let line = line_text(&buf, 0);
    assert!(
        line.starts_with("k/up up  j/down down  g/home top"),
        "{line}"
    );
    assert!(line.contains("/ filter"), "{line}");
    assert_eq!(buf[(0, 0)].fg, Color::Cyan);
    let l = render::hints(&[KeyHelp {
        key: "d".into(),
        help: "delete".into(),
        from_view: true,
    }]);
    assert_eq!(l.to_string(), "d delete");
}

#[tokio::test]
async fn forms_render_masked_and_focused() {
    let mut v = instance(snap("new", 1, vec![])).await;
    let tree = ok(FORM_VIEW
        .split_once("return ")
        .unwrap()
        .1
        .rsplit_once("\n  end")
        .unwrap()
        .0);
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
    let out = h.app.key(key('2')).await;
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
    let out = h.app.key(code(KeyCode::BackTab)).await;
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
    nothing(&h.app.key(key('1')).await);
}

#[tokio::test]
async fn tab_without_a_view_uses_the_default_table() {
    let mut h = connected().await;
    h.app.key(key('2')).await;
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
    h.app.key(key('1')).await;
    // An abandoned sequence replays: `g` (top) then `j` (down).
    h.app.key(key('j')).await;
    h.app.key(key('g')).await;
    h.app.key(key('j')).await;
    assert_eq!(h.app.active_tab().unwrap().view.cursor(), Some(1));
    h.app.key(key('N')).await;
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
        "Confirm delete",
        "This will:",
        "• git.branch_delete (destructive)",
        "branch: feat/x",
        "• fs.write (write)",
        "y run",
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
    assert!(sent(&out).contains(&&ClientMsg::Subscribe {
        tab: "other".into()
    }));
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
    h.app.key(key('4')).await;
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
    h.app.key(key('2')).await;
    h.app.key(key('1')).await;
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
    h.app.key(key('3')).await;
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
    // The package changes on disk, then the daemon reloads.
    package(
        &h.path,
        "views",
        &[(
            "items.tui",
            r#"{ render = function() return { type = "text", text = "v2" } end }"#,
        )],
    );
    let out = h
        .app
        .server(ServerMsg::Catalogue(catalogue(2, tabs())))
        .await;
    assert_eq!(
        sent(&out),
        [&ClientMsg::Subscribe {
            tab: "items".into()
        }]
    );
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
        [
            &ClientMsg::Unsubscribe {
                tab: "items".into()
            },
            &ClientMsg::Subscribe {
                tab: "other".into()
            }
        ]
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
                file: Some("init.luau".into()),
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
    assert!(s.contains("prs:init.luau:3: unexpected symbol"), "{s}");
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
    nothing(&sent(&h.app.key(key('2')).await));
    let out = h.app.connect(catalogue(1, tabs()), Vec::new()).await;
    assert_eq!(
        sent(&out),
        [&ClientMsg::Subscribe {
            tab: "other".into()
        }]
    );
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

// ------------------------------------------------------------------ forms end to end

#[tokio::test]
async fn forms_take_typing_focus_and_submit() {
    let mut h = connected().await;
    h.app.key(key('3')).await;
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
    h.app.key(key('3')).await;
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
    h.app.key(key('3')).await;
    h.app.key(code(KeyCode::Esc)).await;
    assert_eq!(h.app.active_tab().unwrap().ui.focus, None);
    // Now `tab` steps into the form again rather than switching tabs.
    h.app.key(code(KeyCode::Tab)).await;
    assert_eq!(h.app.active_tab().unwrap().ui.focus, Some(0));
    assert_eq!(h.app.active(), Some(&TabId::from("new")));
}

/// A whole session: a real Luau package with state, keys and a form, a fake daemon feeding
/// snapshots and answering actions.
#[tokio::test]
#[allow(clippy::too_many_lines, reason = "one whole session")]
async fn end_to_end_with_a_real_package() {
    let dir = tempfile::tempdir().unwrap();
    package(
        dir.path(),
        "builds",
        &[(
            "builds.tui",
            r#"{
              init = function(info) return { detail = false, title = info.title } end,
              render = function(model, state)
                local side = { type = "empty", text = "press i" }
                if state.detail and model.focused then
                  side = { type = "kv", pairs = { { key = "id", value = model.focused.id, tone = "info" } } }
                end
                return { type = "col", sizes = { { fill = 1 }, { len = 6 }, { len = 1 } }, children = {
                  { type = "split", dir = "h", ratio = 0.6,
                    a = { type = "block", title = state.title, child = { type = "table", columns = { "name" } } },
                    b = { type = "block", title = "Detail", child = side } },
                  { type = "form", id = "note", fields = { { key = "text", label = "Note", kind = "text", required = true } },
                    submit = { label = "Add", action = "note" } },
                  { type = "hints" },
                } }
              end,
              keys = {
                i = { help = "detail", run = function(model, state)
                  return { state = { detail = not state.detail, title = state.title } }
                end },
                r = { help = "rerun", run = function(model) return { action = "rerun", args = { force = true } } end },
              },
            }"#,
        )],
    );
    let mut app = ScriptedApp::new(factory(dir.path().to_path_buf())).await;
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

const FX_VIEW: &str = r#"{
  render = function(model, state)
    return { type = "text", text = "mode=" .. tostring(state.mode) .. " last=" .. tostring(state.last) }
  end,
  keys = {
    t = { help = "items for alpha", run = function() return { open_tab = { tab = "items", query = "project:alpha" } } end },
    r = { help = "refresh", run = function() return { refresh = true } end },
    e = { help = "edit", run = function() return { launch = { kind = "editor", path = "/w/f.rs" } } end },
    a = { help = "agent", run = function() return { launch = { kind = "agent", path = "/w", task = "t", mode = "plan" } } end },
    s = { help = "submit", run = function(model, state) return { action = "create", state = { mode = "form" } } end },
  },
  on_result = function(model, state, result)
    if result.ok then
      return { state = { last = result.action .. ":" .. tostring(result.value) }, notify = "closed" }
    end
    return { state = { mode = "form", last = "error:" .. result.error } }
  end,
}"#;

async fn fx() -> Harness {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().to_path_buf();
    package(
        &path,
        "views",
        &[("fx.tui", FX_VIEW), ("items.tui", ITEMS_VIEW)],
    );
    let mut app = ScriptedApp::new(factory(path.clone())).await;
    let d = app.host().host().diagnostics();
    assert!(d.is_empty(), "{d:#?}");
    app.connect(
        catalogue(1, vec![info("fx", 0), info("items", 1)]),
        Vec::new(),
    )
    .await;
    Harness {
        _dir: dir,
        path,
        app,
    }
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
    assert!(sent(&out).contains(&&ClientMsg::Subscribe {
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
        [Out::Launch(vett_view::Launch::Agent { mode: Some(m), .. })] if m == "plan"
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
    assert_eq!(tree_text(&h.app), "mode=form last=nil");
    h.app
        .server(respond(id, ActionOutcome::Done { result: json!(7) }))
        .await;
    // The view closed its form and its notify won over the shell's "done".
    assert_eq!(tree_text(&h.app), "mode=nil last=create:7");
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
    assert_eq!(tree_text(&h.app), "mode=form last=nil");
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
    assert_eq!(tree_text(&h.app), "mode=nil last=create:ok");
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
