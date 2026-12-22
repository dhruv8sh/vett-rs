//! The shell without a window, over real Luau view packages in a tempdir.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use vett_launch::terminal::{Kind, Terminal};
use vett_protocol::{
    ActionOutcome, ActionResponse, Catalogue, ClientMsg, Column, ConfirmToken, Field, FieldKind,
    ModelDelta, ModelSnapshot, RequestId, Row, RowOp, Schema, ServerMsg, Surface, TabId, TabInfo,
    ValueKind,
};
use vett_view::{Launch, ViewHost};

use super::launch::{Launcher, Resolved, Spawn, Spawned, SystemLauncher};
use super::shell::{Body, Command, HostFactory, Level, Shell, UiEffect};
use super::widget::GuiWidget;

const ITEMS_VIEW: &str = r#"{
  render = function(model, state)
    local f = state.forms.new or {}
    return { type = "col", children = {
      { type = "text", text = "rows:" .. model.shown .. " title:" .. tostring(f.title) },
      { type = "table", show_tags = true },
      { type = "form", id = "new", fields = {
          { key = "title", label = "Title", kind = "text", required = true },
          { key = "env", label = "Env", kind = "select", options = { "dev", "prod" }, value = "dev" },
        }, submit = { label = "Create", action = "create", args = { kind = "task" } } },
      { type = "list", items = { { text = "a" } }, cursor = 1 },
      { type = "tree", nodes = { { text = "r", children = { { text = "c" } } } }, cursor = 2 },
      { type = "button", label = "Go", effect = { open_tab = "other" } },
      { type = "link", text = "l", url = "https://x" },
      { type = "hints" },
    } }
  end,
  keys = {
    d = { help = "delete", run = function(model) return { action = "delete" } end },
    c = { help = "copy", run = function(model) return { copy = model.focused.id, open_url = "https://example.com" } end },
    o = { run = function() return { open_tab = "other" } end },
    x = { run = function() return { bogus = 1 } end },
  },
}"#;

const BROKEN_VIEW: &str = r#"{ render = function() return { type = "text", txt = "x" } end }"#;

fn write(root: &Path, pkg: &str, tab: &str, view: &str) {
    let dir = root.join(pkg);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("view.luau"), format!("return {view}")).unwrap();
    std::fs::write(
        dir.join("init.luau"),
        format!(
            "local v = require(\"./view\")\nreturn vett.package{{ name = \"{pkg}\", version = \"1.0.0\", views = {{ [\"{tab}.gui\"] = v }} }}"
        ),
    )
    .unwrap();
}

fn factory(dir: PathBuf) -> HostFactory {
    Arc::new(move || {
        let dir = dir.clone();
        Box::pin(async move {
            ViewHost::builder(Surface::Gui)
                .user_dir(&vett_lua::rooted(&dir))
                .build()
                .await
        })
    })
}

fn tab(id: &str, position: i32) -> TabInfo {
    TabInfo {
        id: id.into(),
        title: id.to_uppercase(),
        package: id.into(),
        surfaces: vec![Surface::Gui],
        icon: None,
        shortcut: None,
        position,
        parent: None,
        schema: Schema::new(vec![
            Field::new("name", FieldKind::Text).text(),
            Field::new("project", FieldKind::Text),
        ]),
        initial_query: String::new(),
    }
}

fn catalogue(rev: u64, tabs: &[(&str, i32)]) -> Catalogue {
    let mut tabs: Vec<TabInfo> = tabs.iter().map(|(t, p)| tab(t, *p)).collect();
    // A tab the GUI cannot show never appears.
    tabs.push(TabInfo {
        surfaces: vec![Surface::Tui],
        ..tab("tui-only", -1)
    });
    Catalogue { tabs, rev }
}

fn snap(tab: &str, rev: u64, rows: &[(&str, &str)]) -> ModelSnapshot {
    ModelSnapshot {
        rev,
        columns: vec![Column {
            key: "name".into(),
            title: "Name".into(),
            kind: ValueKind::String,
            sortable: true,
            width: None,
        }],
        rows: rows
            .iter()
            .map(|(id, project)| Row::new(*id).cell("name", *id).cell("project", *project))
            .collect(),
        total: rows.len() as u64,
        ..ModelSnapshot::empty(tab)
    }
}

async fn shell() -> (tempfile::TempDir, Shell) {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "items", "items", ITEMS_VIEW);
    write(d.path(), "other", "other", BROKEN_VIEW);
    let mut s = Shell::new(factory(d.path().to_path_buf()), FakeLauncher::new());
    s.connected(catalogue(1, &[("items", 0), ("other", 1)]), Vec::new())
        .await;
    s.server(ServerMsg::Snapshot(snap(
        "items",
        1,
        &[("a", "vett"), ("b", "web"), ("c", "vett")],
    )))
    .await;
    (d, s)
}

fn action_id(out: &[ClientMsg]) -> RequestId {
    out.iter()
        .find_map(|m| match m {
            ClientMsg::Action(a) => Some(a.id),
            ClientMsg::Confirm(c) => Some(c.id),
            _ => None,
        })
        .expect("an action or confirm")
}

fn respond(id: RequestId, outcome: ActionOutcome) -> ServerMsg {
    ServerMsg::ActionResponse(ActionResponse { id, outcome })
}

#[tokio::test]
async fn connecting_subscribes_the_first_gui_tab() {
    let (_d, mut s) = shell().await;
    assert_eq!(
        s.take_outbox(),
        [ClientMsg::Subscribe {
            tab: "items".into()
        }]
    );
    let f = s.frame().await;
    let titles: Vec<&str> = f.tabs.iter().map(|t| t.1.as_str()).collect();
    assert_eq!(titles, ["ITEMS", "OTHER"]);
    assert_eq!(f.table.rows.len(), 3);
}

#[tokio::test]
async fn switching_tabs_moves_the_subscription() {
    let (_d, mut s) = shell().await;
    s.take_outbox();
    s.command(Command::SelectTab("other".into())).await;
    assert_eq!(
        s.take_outbox(),
        [
            ClientMsg::Unsubscribe {
                tab: "items".into()
            },
            ClientMsg::Subscribe {
                tab: "other".into()
            }
        ]
    );
    // Selecting the active tab or an unknown one sends nothing.
    s.command(Command::SelectTab("other".into())).await;
    s.command(Command::SelectTab("tui-only".into())).await;
    assert_eq!(s.take_outbox(), []);
    // Keys switch too: `[` goes back.
    s.command(Command::Key("[".into())).await;
    assert_eq!(s.active(), Some(&TabId::from("items")));
    s.command(Command::Key("2".into())).await;
    assert_eq!(
        s.active(),
        Some(&TabId::from("items")),
        "a bare digit is the view's"
    );
    // ctrl+2 (Cmd+2 on macOS) picks the second tab.
    s.command(Command::Key("ctrl+2".into())).await;
    assert_eq!(s.active(), Some(&TabId::from("other")));
}

#[tokio::test]
async fn a_view_error_replaces_the_tab() {
    let (_d, mut s) = shell().await;
    s.command(Command::SelectTab("other".into())).await;
    let f = s.frame().await;
    let Body::Error(e) = f.body else {
        panic!("{:?}", f.body)
    };
    assert!(
        e.contains("invalid widget tree") && e.contains("txt"),
        "{e}"
    );
}

#[tokio::test]
async fn a_gap_resyncs_once() {
    let (_d, mut s) = shell().await;
    s.take_outbox();
    let gap = ModelDelta {
        tab: "items".into(),
        base_rev: 5,
        rev: 6,
        ops: vec![RowOp::Remove { id: "a".into() }],
    };
    s.server(ServerMsg::Delta(gap.clone())).await;
    s.server(ServerMsg::Delta(gap)).await;
    assert_eq!(
        s.take_outbox(),
        [ClientMsg::Resync {
            tab: "items".into()
        }]
    );
    s.server(ServerMsg::Snapshot(snap("items", 7, &[("z", "vett")])))
        .await;
    assert!(!s.view("items").unwrap().needs_resync());
    let ok = ModelDelta {
        tab: "items".into(),
        base_rev: 7,
        rev: 8,
        ops: vec![RowOp::Remove { id: "z".into() }],
    };
    s.server(ServerMsg::Delta(ok)).await;
    assert_eq!(s.take_outbox(), []);
    assert_eq!(s.frame().await.table.rows.len(), 0);
}

#[tokio::test]
async fn confirmation_flow() {
    let (_d, mut s) = shell().await;
    s.take_outbox();
    s.command(Command::Key("d".into())).await;
    let out = s.take_outbox();
    let ClientMsg::Action(req) = &out[0] else {
        panic!("{out:?}")
    };
    assert_eq!((req.action.as_str(), req.rows.len()), ("delete", 1));
    s.server(respond(
        req.id,
        ActionOutcome::NeedsConfirmation {
            preview: json!({ "effects": [{ "primitive": "git.branch_delete", "effect": "destructive" }] }),
            token: ConfirmToken("tok".into()),
        },
    ))
    .await;
    let c = s.confirmation().unwrap().clone();
    assert_eq!(c.effects, ["git.branch_delete (destructive)"]);
    assert!(c.preview.contains("branch_delete"));
    // While the dialog is open keys answer it, nothing else.
    s.command(Command::Key("j".into())).await;
    assert!(s.confirmation().is_some());
    s.command(Command::Key("y".into())).await;
    let out = s.take_outbox();
    let ClientMsg::Confirm(conf) = &out[0] else {
        panic!("{out:?}")
    };
    assert_eq!(conf.token, ConfirmToken("tok".into()));
    assert_ne!(conf.id, req.id, "a fresh id");
    s.server(respond(
        conf.id,
        ActionOutcome::Done {
            result: json!(null),
        },
    ))
    .await;
    let last = s.toasts().last().unwrap();
    assert_eq!(
        (last.level, last.text.as_str()),
        (Level::Success, "delete done")
    );
}

#[tokio::test]
async fn cancelling_sends_nothing() {
    let (_d, mut s) = shell().await;
    s.take_outbox();
    s.command(Command::Key("d".into())).await;
    let id = action_id(&s.take_outbox());
    s.server(respond(
        id,
        ActionOutcome::NeedsConfirmation {
            preview: json!({}),
            token: ConfirmToken("t".into()),
        },
    ))
    .await;
    s.command(Command::Confirm(false)).await;
    assert_eq!(s.take_outbox(), []);
    assert!(s.confirmation().is_none());
    assert!(s.toasts().last().unwrap().text.contains("cancelled"));
}

#[tokio::test]
async fn failures_toast() {
    let (_d, mut s) = shell().await;
    s.take_outbox();
    s.command(Command::Key("d".into())).await;
    let id = action_id(&s.take_outbox());
    s.server(respond(
        id,
        ActionOutcome::Failed {
            error: vett_engine::PrimError::invalid_args("no such branch"),
        },
    ))
    .await;
    let t = s.toasts().last().unwrap();
    assert_eq!(t.level, Level::Error);
    assert!(
        t.text.contains("delete failed") && t.text.contains("no such branch"),
        "{}",
        t.text
    );
    // A response nobody waits for is ignored.
    s.server(respond(
        RequestId(999),
        ActionOutcome::Done { result: json!(1) },
    ))
    .await;
    assert_eq!(s.toasts().len(), 1);
}

#[tokio::test]
async fn bad_key_effects_toast_the_view_error() {
    let (_d, mut s) = shell().await;
    s.command(Command::Key("x".into())).await;
    let t = s.toasts().last().unwrap();
    assert!(t.text.contains("unknown effect `bogus`"), "{}", t.text);
}

#[tokio::test]
async fn reload_reopens_views_and_resyncs() {
    let (d, mut s) = shell().await;
    s.command(Command::SetQuery("name:b".into())).await;
    s.take_outbox();
    // Edit the package on disk; the next catalogue rebuilds the host.
    write(
        d.path(),
        "items",
        "items",
        r#"{ render = function(m) return { type = "text", text = "v2 " .. m.query } end }"#,
    );
    s.server(ServerMsg::Catalogue(catalogue(
        2,
        &[("items", 0), ("other", 1)],
    )))
    .await;
    assert_eq!(
        s.take_outbox(),
        [ClientMsg::Resync {
            tab: "items".into()
        }]
    );
    s.server(ServerMsg::Snapshot(snap("items", 1, &[("b", "web")])))
        .await;
    let f = s.frame().await;
    let Body::Tree(GuiWidget::Text { text, .. }) = &f.body else {
        panic!("{:?}", f.body)
    };
    assert_eq!(text, "v2 name:b", "the query survives the reload");
    assert!(s.toasts().iter().any(|t| t.text.contains("reloaded")));
    // The active tab went away: the first remaining one is subscribed.
    s.server(ServerMsg::Catalogue(catalogue(3, &[("other", 0)])))
        .await;
    assert_eq!(
        s.take_outbox(),
        [ClientMsg::Subscribe {
            tab: "other".into()
        }]
    );
}

#[tokio::test]
async fn focus_filters_every_view() {
    let (_d, mut s) = shell().await;
    s.command(Command::SetFocus(vec!["vett".into()])).await;
    let f = s.frame().await;
    assert_eq!(f.table.rows.len(), 2);
    assert_eq!(f.focus, ["vett"]);
    // A view opened later gets the focus too.
    s.command(Command::SelectTab("other".into())).await;
    assert_eq!(s.view("other").unwrap().focus(), ["vett"]);
}

#[tokio::test]
async fn buttons_run_validated_effects() {
    let (_d, mut s) = shell().await;
    s.take_outbox();
    s.command(Command::Button(json!({ "open_tab": "other" })))
        .await;
    s.frame().await;
    assert_eq!(s.active(), Some(&TabId::from("other")));
    s.command(Command::SelectTab("items".into())).await;
    s.command(Command::Button(json!({ "copy": "text", "notify": "hey" })))
        .await;
    assert_eq!(s.take_effects(), [UiEffect::Copy("text".into())]);
    assert!(s.toasts().iter().any(|t| t.text == "hey"));
    s.command(Command::Button(json!({ "opne_url": "x" }))).await;
    assert!(
        s.toasts()
            .last()
            .unwrap()
            .text
            .contains("did you mean `open_url`?"),
        "{:?}",
        s.toasts()
    );
    s.take_outbox();
    s.command(Command::Button(
        json!({ "action": "archive", "args": { "n": 1 } }),
    ))
    .await;
    let out = s.take_outbox();
    let ClientMsg::Action(a) = &out[0] else {
        panic!("{out:?}")
    };
    assert_eq!(
        (a.action.as_str(), &a.args),
        ("archive", &json!({ "n": 1 }))
    );
}

#[tokio::test]
async fn key_effects_reach_the_window() {
    let (_d, mut s) = shell().await;
    s.command(Command::Key("c".into())).await;
    assert_eq!(
        s.take_effects(),
        [
            UiEffect::Copy("a".into()),
            UiEffect::OpenUrl("https://example.com".into())
        ]
    );
    s.command(Command::Key("/".into())).await;
    assert_eq!(s.take_effects(), [UiEffect::FocusQuery]);
    s.command(Command::Key("o".into())).await;
    s.frame().await;
    assert_eq!(s.active(), Some(&TabId::from("other")));
}

#[tokio::test]
async fn clicks_move_and_select() {
    let (_d, mut s) = shell().await;
    s.command(Command::Click {
        row: 2,
        ctrl: false,
        shift: false,
    })
    .await;
    assert_eq!(s.view("items").unwrap().cursor(), Some(2));
    s.command(Command::Click {
        row: 0,
        ctrl: true,
        shift: false,
    })
    .await;
    assert_eq!(s.view("items").unwrap().selected().len(), 1);
    s.command(Command::Click {
        row: 2,
        ctrl: false,
        shift: true,
    })
    .await;
    let v = s.view("items").unwrap();
    assert_eq!((v.cursor(), v.selected().len()), (Some(2), 3));
    // `space` and `ctrl+a`/`esc` are the view built-ins.
    s.command(Command::Key("esc".into())).await;
    assert!(s.view("items").unwrap().selected().is_empty());
    s.command(Command::Key("ctrl+a".into())).await;
    assert_eq!(s.view("items").unwrap().selected().len(), 3);
    s.command(Command::Key("k".into())).await;
    assert_eq!(s.view("items").unwrap().cursor(), Some(1));
}

#[tokio::test]
async fn forms_declare_seed_submit_and_clear() {
    let (_d, mut s) = shell().await;
    let f = s.frame().await;
    assert_eq!(f.forms["new"]["env"], "dev", "seeded from `value`");
    s.take_outbox();
    s.command(Command::FormSubmit {
        form: "new".into(),
        action: "create".into(),
        args: json!({ "kind": "task" }),
    })
    .await;
    assert_eq!(s.take_outbox(), []);
    let f = s.frame().await;
    assert!(
        f.form_errors["new"].contains("`title`"),
        "{:?}",
        f.form_errors
    );
    s.command(Command::FormSet {
        form: "new".into(),
        key: "title".into(),
        value: json!(3),
    })
    .await;
    assert!(s.frame().await.form_errors["new"].contains("expected a string"));
    s.command(Command::FormSet {
        form: "new".into(),
        key: "title".into(),
        value: json!("Fix it"),
    })
    .await;
    let f = s.frame().await;
    assert!(f.form_errors.is_empty());
    let Body::Tree(GuiWidget::Col { children, .. }) = &f.body else {
        panic!()
    };
    assert_eq!(
        *children[0].0,
        GuiWidget::Text {
            text: "rows:3 title:Fix it".into(),
            tone: None,
            bold: None,
            dim: None,
            wrap: None
        },
        "the view sees state.forms"
    );
    s.command(Command::FormSubmit {
        form: "new".into(),
        action: "create".into(),
        args: json!({ "kind": "task" }),
    })
    .await;
    let out = s.take_outbox();
    let ClientMsg::Action(a) = &out[0] else {
        panic!("{out:?}")
    };
    assert_eq!(
        a.args,
        json!({ "title": "Fix it", "env": "dev", "kind": "task" })
    );
    s.server(respond(
        a.id,
        ActionOutcome::Done {
            result: json!(null),
        },
    ))
    .await;
    let f = s.frame().await;
    assert_eq!(f.forms["new"].get("title"), None, "cleared after success");
}

#[tokio::test]
async fn disconnects_toast_and_keep_views() {
    let (_d, mut s) = shell().await;
    s.command(Command::SetQuery("name:a".into())).await;
    s.disconnected(1, Some("refused".into()));
    let f = s.frame().await;
    assert!(matches!(
        f.status,
        super::shell::Status::Connecting { attempt: 1, .. }
    ));
    assert!(s.toasts().iter().any(|t| t.text.contains("reconnecting")));
    s.take_outbox();
    s.connected(catalogue(1, &[("items", 0), ("other", 1)]), Vec::new())
        .await;
    assert_eq!(
        s.take_outbox(),
        [ClientMsg::Subscribe {
            tab: "items".into()
        }]
    );
    assert_eq!(s.view("items").unwrap().query(), "name:a");
}

#[tokio::test]
async fn diagnostics_are_listed() {
    let (_d, mut s) = shell().await;
    s.server(ServerMsg::Diagnostics {
        diagnostics: vec![vett_protocol::Diagnostic {
            source: "loader".into(),
            package: Some("jira".into()),
            file: Some("init.luau".into()),
            line: Some(3),
            message: "boom".into(),
            severity: vett_protocol::Severity::Error,
        }],
    })
    .await;
    let f = s.frame().await;
    assert_eq!(
        f.diagnostics,
        ["daemon error [loader] jira/init.luau:3: boom"]
    );
}

#[tokio::test]
async fn tabs_without_a_gui_view_use_the_default_table() {
    let d = tempfile::tempdir().unwrap();
    let mut s = Shell::new(factory(d.path().to_path_buf()), FakeLauncher::new());
    s.connected(catalogue(1, &[("plain", 0)]), Vec::new()).await;
    s.server(ServerMsg::Snapshot(snap("plain", 1, &[("a", "x")])))
        .await;
    let f = s.frame().await;
    let Body::Tree(GuiWidget::Col { children, .. }) = &f.body else {
        panic!("{:?}", f.body)
    };
    assert!(matches!(*children[0].0, GuiWidget::Table { .. }));
    assert_eq!(f.table.rows.len(), 1);
    assert!(f.keys.iter().any(|k| k.key == "j"));
}

#[tokio::test]
async fn first_party_packages_load_for_the_gui() {
    let host = ViewHost::builder(Surface::Gui)
        .embedded(vett_packages::first_party())
        .build()
        .await;
    let errors: Vec<_> = host
        .host()
        .diagnostics()
        .into_iter()
        .filter(|d| d.severity == vett_lua::Severity::Error)
        .collect();
    assert!(errors.is_empty(), "{errors:#?}");
}

// ---- effects added with vett-view's launch/refresh/open_tab-query and on_result ----

/// Records launches; a path of `/bad` fails.
#[derive(Default)]
struct FakeLauncher(Mutex<Vec<Launch>>);

impl FakeLauncher {
    fn new() -> Arc<Self> {
        Arc::new(FakeLauncher::default())
    }
}

impl Launcher for FakeLauncher {
    fn launch(
        &self,
        l: Launch,
    ) -> Pin<Box<dyn Future<Output = Result<String, String>> + Send + '_>> {
        let bad = matches!(&l, Launch::Terminal { path } if path == "/bad");
        self.0.lock().unwrap().push(l);
        Box::pin(async move {
            if bad {
                Err("cannot start kitty: nope".into())
            } else {
                Ok("launched".into())
            }
        })
    }
}

const FX_VIEW: &str = r#"{
  render = function(model, state)
    if state.mode == "new" then
      return { type = "col", children = {
        { type = "text", text = "form open" },
        { type = "form", id = "new", fields = { { key = "title", label = "Title", kind = "text" } },
          submit = { label = "Create", action = "create" } },
      } }
    end
    return { type = "text", text = "closed " .. tostring(state.last) }
  end,
  keys = {
    n = { run = function() return { state = { mode = "new" } } end },
    q = { run = function() return { open_tab = { tab = "items", query = "project:web" } } end },
    r = { run = function() return { refresh = true } end },
    t = { run = function() return { launch = { kind = "terminal", path = "/w" } } end },
    b = { run = function() return { launch = { kind = "terminal", path = "/bad" } } end },
  },
  on_result = function(model, state, result)
    if result.ok then
      return { state = { last = result.action }, notify = "closed " .. result.action }
    end
    return { state = { mode = state.mode, last = "err:" .. tostring(result.error) } }
  end,
}"#;

async fn fx_shell() -> (tempfile::TempDir, Shell, Arc<FakeLauncher>) {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "fx", "fx", FX_VIEW);
    write(d.path(), "items", "items", ITEMS_VIEW);
    let launcher = FakeLauncher::new();
    let mut s = Shell::new(factory(d.path().to_path_buf()), launcher.clone());
    s.connected(catalogue(1, &[("fx", 0), ("items", 1)]), Vec::new())
        .await;
    s.server(ServerMsg::Snapshot(snap("fx", 1, &[("a", "vett")])))
        .await;
    s.take_outbox();
    (d, s, launcher)
}

fn body_text(f: &super::shell::Frame) -> String {
    format!("{:?}", f.body)
}

#[tokio::test]
async fn open_tab_with_a_query_switches_and_sets_it() {
    let (_d, mut s, _) = fx_shell().await;
    s.command(Command::Key("q".into())).await;
    let f = s.frame().await;
    assert_eq!(f.active, Some(TabId::from("items")));
    assert_eq!(f.query, "project:web");
    assert_eq!(s.view("items").unwrap().query(), "project:web");
}

#[tokio::test]
async fn refresh_asks_the_daemon_for_the_tab() {
    let (_d, mut s, _) = fx_shell().await;
    s.command(Command::Key("r".into())).await;
    assert_eq!(
        s.take_outbox(),
        [ClientMsg::Refresh {
            tab: TabId::from("fx")
        }]
    );
    s.command(Command::Button(json!({ "refresh": true }))).await;
    assert_eq!(s.take_outbox().len(), 1);
}

#[tokio::test]
async fn launches_go_to_the_launcher_and_toast() {
    let (_d, mut s, launcher) = fx_shell().await;
    s.command(Command::Key("t".into())).await;
    s.command(Command::Button(json!({
        "launch": { "kind": "agent", "path": "/w", "task": "t1", "mode": "plan" }
    })))
    .await;
    assert!(launcher.0.lock().unwrap().is_empty(), "waits for settle");
    s.frame().await;
    assert_eq!(
        *launcher.0.lock().unwrap(),
        [
            Launch::Terminal { path: "/w".into() },
            Launch::Agent {
                path: "/w".into(),
                task: Some("t1".into()),
                prompt: None,
                mode: Some("plan".into()),
                effort: None,
                model: None
            }
        ]
    );
    assert_eq!(
        s.toasts()
            .iter()
            .filter(|t| t.level == Level::Success && t.text == "launched")
            .count(),
        2
    );
    s.command(Command::Key("b".into())).await;
    s.frame().await;
    let last = s.toasts().last().unwrap();
    assert_eq!(
        (last.level, last.text.as_str()),
        (Level::Error, "cannot start kitty: nope")
    );
    s.command(Command::Button(
        json!({ "launch": { "kind": "shell", "path": "/" } }),
    ))
    .await;
    assert!(
        s.toasts().last().unwrap().text.contains("launch"),
        "bad launch tables are refused: {:?}",
        s.toasts()
    );
    assert_eq!(launcher.0.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn on_result_closes_the_form_after_success() {
    let (_d, mut s, _) = fx_shell().await;
    s.command(Command::Key("n".into())).await;
    assert!(body_text(&s.frame().await).contains("form open"));
    s.command(Command::FormSet {
        form: "new".into(),
        key: "title".into(),
        value: json!("T"),
    })
    .await;
    s.command(Command::FormSubmit {
        form: "new".into(),
        action: "create".into(),
        args: Json::Null,
    })
    .await;
    let id = action_id(&s.take_outbox());
    // A failure keeps it open and tells the view why.
    s.server(respond(
        id,
        ActionOutcome::Failed {
            error: vett_engine::PrimError::new(vett_engine::ErrKind::InvalidArgs, "bad title"),
        },
    ))
    .await;
    let f = s.frame().await;
    assert!(body_text(&f).contains("form open"), "{f:?}");
    assert_eq!(s.view("fx").unwrap().state()["last"], "err:bad title");
    s.command(Command::FormSubmit {
        form: "new".into(),
        action: "create".into(),
        args: Json::Null,
    })
    .await;
    let id = action_id(&s.take_outbox());
    s.server(respond(id, ActionOutcome::Done { result: json!(7) }))
        .await;
    let f = s.frame().await;
    assert!(body_text(&f).contains("closed create"), "{f:?}");
    assert!(s.toasts().iter().any(|t| t.text == "closed create"));
}

#[tokio::test]
async fn on_result_follows_a_confirmation_to_the_originating_tab() {
    let (_d, mut s, _) = fx_shell().await;
    s.command(Command::Key("n".into())).await;
    s.frame().await;
    s.command(Command::FormSet {
        form: "new".into(),
        key: "title".into(),
        value: json!("T"),
    })
    .await;
    s.command(Command::FormSubmit {
        form: "new".into(),
        action: "create".into(),
        args: Json::Null,
    })
    .await;
    let id = action_id(&s.take_outbox());
    s.server(respond(
        id,
        ActionOutcome::NeedsConfirmation {
            preview: json!({}),
            token: ConfirmToken("tok".into()),
        },
    ))
    .await;
    assert_eq!(s.view("fx").unwrap().state().get("last"), None, "not yet");
    s.command(Command::SelectTab("items".into())).await;
    s.command(Command::Confirm(true)).await;
    let id = action_id(&s.take_outbox());
    s.server(respond(
        id,
        ActionOutcome::Done {
            result: json!(null),
        },
    ))
    .await;
    assert_eq!(s.view("fx").unwrap().state()["last"], "create");
}

// ---- the system launcher, with a fake spawner ----

#[derive(Default)]
struct FakeSpawn {
    seen: Mutex<Vec<Spawned>>,
    fail: bool,
}

impl Spawn for FakeSpawn {
    fn spawn(&self, p: &Spawned) -> std::io::Result<()> {
        self.seen.lock().unwrap().push(p.clone());
        if self.fail {
            Err(std::io::Error::other("no such program"))
        } else {
            Ok(())
        }
    }
}

fn kitty() -> Resolved {
    Resolved {
        terminal: Some(Ok(Terminal {
            kind: Kind::Kitty,
            program: "kitty".into(),
        })),
        shell: "/bin/zsh".into(),
        claude: "claude".into(),
        ..Resolved::default()
    }
}

fn args(p: &Spawned) -> Vec<String> {
    p.args
        .iter()
        .map(|a| a.to_string_lossy().into_owned())
        .collect()
}

fn system(fail: bool) -> (SystemLauncher, Arc<FakeSpawn>) {
    let spawn = Arc::new(FakeSpawn {
        fail,
        ..FakeSpawn::default()
    });
    (SystemLauncher::with_spawner(None, spawn.clone()), spawn)
}

#[test]
fn terminal_launch_opens_the_shell_in_the_path() {
    let (l, spawn) = system(false);
    let msg = l
        .run(
            Launch::Terminal {
                path: "/w/x".into(),
            },
            kitty(),
        )
        .unwrap();
    assert_eq!(msg, "opened kitty in /w/x");
    let seen = spawn.seen.lock().unwrap();
    assert_eq!(seen[0].program, "kitty");
    assert_eq!(seen[0].cwd, PathBuf::from("/w/x"));
    assert!(args(&seen[0]).contains(&"/bin/zsh".to_owned()), "{seen:?}");
}

#[test]
fn editor_launch_uses_the_setting_then_the_environment() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().to_string_lossy().into_owned();
    let (l, spawn) = system(false);
    let r = Resolved {
        editor: Some("code -w".into()),
        visual: Some("nvim".into()),
        ..Resolved::default()
    };
    l.run(Launch::Editor { path: path.clone() }, r).unwrap();
    let r = Resolved {
        visual: Some("nvim".into()),
        ..Resolved::default()
    };
    l.run(Launch::Editor { path: path.clone() }, r).unwrap();
    let seen = spawn.seen.lock().unwrap();
    assert_eq!(seen[0].program, "code");
    assert_eq!(args(&seen[0]), ["-w".to_owned(), path.clone()]);
    assert_eq!(seen[0].cwd, d.path());
    assert_eq!(seen[1].program, "nvim");
    let r = Resolved {
        editor: Some("'unclosed".into()),
        ..Resolved::default()
    };
    assert!(
        l.run(Launch::Editor { path }, r)
            .unwrap_err()
            .contains("badly quoted")
    );
}

#[test]
fn agent_launch_plans_a_claude_session() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().to_string_lossy().into_owned();
    let (l, spawn) = system(false);
    let agent = |mode: Option<&str>, effort: Option<&str>| Launch::Agent {
        path: path.clone(),
        task: Some("t1".into()),
        prompt: Some("fix it".into()),
        mode: mode.map(str::to_owned),
        effort: effort.map(str::to_owned),
        model: Some("opus".into()),
    };
    let msg = l.run(agent(Some("edit"), Some("high")), kitty()).unwrap();
    assert_eq!(msg, "launched t1 in kitty");
    let seen = spawn.seen.lock().unwrap().clone();
    assert_eq!(seen[0].program, "kitty");
    assert_eq!(seen[0].cwd, d.path());
    let a = args(&seen[0]);
    for want in [
        "VETT_TASK=t1",
        "claude",
        "--permission-mode",
        "acceptEdits",
        "--effort",
        "high",
        "--model",
        "opus",
        "fix it",
    ] {
        assert!(a.iter().any(|x| x == want), "{want} in {a:?}");
    }
    assert!(
        l.run(agent(Some("yolo"), None), kitty())
            .unwrap_err()
            .contains("unknown launch mode")
    );
    assert!(
        l.run(agent(None, Some("huge")), kitty())
            .unwrap_err()
            .contains("unknown effort")
    );
    let no_terminal = Resolved {
        terminal: Some(Err("no terminal found".into())),
        ..kitty()
    };
    assert_eq!(
        l.run(agent(None, None), no_terminal).unwrap_err(),
        "no terminal found"
    );
    let missing = Launch::Agent {
        path: "/nonexistent/vett-wt".into(),
        task: None,
        prompt: None,
        mode: None,
        effort: None,
        model: None,
    };
    assert!(
        l.run(missing, kitty())
            .unwrap_err()
            .contains("worktree is missing")
    );
    assert_eq!(
        spawn.seen.lock().unwrap().len(),
        1,
        "failures spawn nothing"
    );
}

#[test]
fn spawn_failures_are_errors() {
    let (l, _) = system(true);
    let e = l
        .run(Launch::Terminal { path: "/w".into() }, kitty())
        .unwrap_err();
    assert_eq!(e, "cannot start kitty: no such program");
}

// ------------------------------------------------------------------ layout widgets, drawn

mod layouts {
    use eframe::egui::{self, Event, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};
    use serde_json::{Value as Json, json};

    use super::super::render::{Cx, FormBuffers, SIDEBAR_WIDTH, centred, widget};
    use super::super::shell::{Command, Frame};
    use super::super::widget::GuiWidget;

    const SCREEN: Vec2 = Vec2::new(800.0, 600.0);

    fn decode(v: &Json) -> GuiWidget {
        serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{v}: {e}"))
    }

    /// Every text drawn, with where.
    fn texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Rect)> {
        fn walk(s: &Shape, out: &mut Vec<(String, Rect)>) {
            match s {
                Shape::Text(t) => out.push((t.galley.text().to_owned(), t.visual_bounding_rect())),
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        for c in shapes {
            walk(&c.shape, &mut out);
        }
        out
    }

    /// Draws `w` headless for each of `events` (one frame each); returns the last frame's
    /// texts and every command.
    fn draw(w: &GuiWidget, events: &[Vec<Event>]) -> (Vec<(String, Rect)>, Vec<Command>) {
        let ctx = egui::Context::default();
        let frame = Frame::default();
        let mut forms = FormBuffers::default();
        let mut out = Vec::new();
        let mut shown = Vec::new();
        let mut run = |ev: Vec<Event>| {
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, SCREEN)),
                events: ev,
                ..RawInput::default()
            };
            let mut o = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    let mut cx = Cx {
                        frame: &frame,
                        forms: &mut forms,
                        out: &mut out,
                        now: jiff::Timestamp::UNIX_EPOCH,
                    };
                    widget(ui, w, &mut cx);
                });
            });
            o.textures_delta.clear();
            shown = texts(&o.shapes);
        };
        run(Vec::new());
        for ev in events {
            run(ev.clone());
        }
        (shown, out)
    }

    fn at<'a>(texts: &'a [(String, Rect)], t: &str) -> &'a Rect {
        &texts
            .iter()
            .find(|(s, _)| s == t)
            .unwrap_or_else(|| panic!("`{t}` not drawn: {texts:?}"))
            .1
    }

    fn text(t: &str) -> Json {
        json!({ "type": "text", "text": t })
    }

    #[test]
    fn grid_places_equal_cells_left_to_right_then_down() {
        let w = decode(&json!({ "type": "grid", "columns": 2, "gap": 0,
            "children": [text("A"), text("B"), text("C")] }));
        let (t, _) = draw(&w, &[]);
        let (first, second, third) = (at(&t, "A"), at(&t, "B"), at(&t, "C"));
        assert!((first.top() - second.top()).abs() < 1.0, "{t:?}");
        assert!(
            second.left() > first.left() + 300.0,
            "half the width apart: {t:?}"
        );
        assert!(
            (third.left() - first.left()).abs() < 1.0 && third.top() > first.bottom() - 1.0,
            "{t:?}"
        );
    }

    #[test]
    fn tabs_draw_titles_and_the_selected_page_and_clicks_select() {
        let w = decode(
            &json!({ "type": "tabs", "selected": 1, "select": { "state_key": "page" },
            "pages": [
                { "title": "Overview", "child": text("first page") },
                { "title": "Checks", "badge": "2", "tone": "danger", "child": text("second page") },
            ] }),
        );
        let (t, out) = draw(&w, &[]);
        at(&t, "Overview");
        at(&t, "2");
        at(&t, "first page");
        assert!(!t.iter().any(|(s, _)| s == "second page"), "{t:?}");
        assert_eq!(out, []);
        let p = at(&t, "Checks").center();
        let press = |pressed| Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (_, out) = draw(
            &w,
            &[
                vec![Event::PointerMoved(p), press(true)],
                vec![press(false)],
            ],
        );
        assert_eq!(
            out,
            [Command::SelectPage {
                state_key: "page".into(),
                index: 2
            }]
        );
        // Without `select`, titles are not clickable.
        let mut v = w.clone();
        if let GuiWidget::Tabs { select, .. } = &mut v {
            *select = None;
        }
        let (_, out) = draw(
            &v,
            &[
                vec![Event::PointerMoved(p), press(true)],
                vec![press(false)],
            ],
        );
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn scroll_clips_to_its_max_height() {
        let lines: Vec<String> = (1..=80).map(|i| format!("line{i:02}")).collect();
        let w = decode(&json!({ "type": "col", "children": [
            { "type": "scroll", "max_height": 100, "child": text(&lines.join("\n")) },
            text("after"),
        ] }));
        let (t, _) = draw(&w, &[]);
        let after = at(&t, "after");
        assert!(after.top() < 200.0, "the region is capped: {t:?}");
    }

    #[test]
    fn card_draws_title_value_and_subtitle() {
        let w = decode(
            &json!({ "type": "card", "title": "Open", "value": "12", "subtitle": "of 20",
            "tone": "danger", "child": text("inside") }),
        );
        let (t, _) = draw(&w, &[]);
        let (title, value, sub, inside) = (
            at(&t, "Open"),
            at(&t, "12"),
            at(&t, "of 20"),
            at(&t, "inside"),
        );
        assert!(title.top() < value.top() && value.top() < sub.top() && sub.top() < inside.top());
        assert!(value.height() > title.height(), "the value is big");
    }

    #[test]
    fn sidebar_is_fixed_width_on_either_side() {
        let w = decode(
            &json!({ "type": "sidebar", "width": 150, "side": text("SIDE"), "main": text("MAIN") }),
        );
        let (t, _) = draw(&w, &[]);
        let (s, m) = (at(&t, "SIDE").left(), at(&t, "MAIN").left());
        assert!((m - s - 160.0).abs() < 2.0, "{s} {m}");
        let w = decode(
            &json!({ "type": "sidebar", "position": "right", "side": text("SIDE"), "main": text("MAIN") }),
        );
        let (t, _) = draw(&w, &[]);
        let (s, m) = (at(&t, "SIDE").left(), at(&t, "MAIN").left());
        assert!(
            s > m + 400.0 && s > SCREEN.x - SIDEBAR_WIDTH - 20.0,
            "{s} {m}"
        );
    }

    #[test]
    fn overlay_centres_its_panel_over_the_base() {
        let w = decode(
            &json!({ "type": "overlay", "width": 50, "height": 50, "title": "Sure?",
            "child": text("BASE"), "top": text("TOP") }),
        );
        // An area shows from its second frame.
        let (t, _) = draw(&w, &[vec![]]);
        at(&t, "BASE");
        let title = at(&t, "Sure?");
        let top = at(&t, "TOP");
        assert!(title.left() > 150.0 && title.top() > 100.0, "{t:?}");
        assert!(top.top() > title.top());
        let r = centred(
            Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0)),
            50.0,
            50.0,
        );
        assert_eq!(
            r,
            Rect::from_min_max(Pos2::new(100.0, 50.0), Pos2::new(300.0, 150.0))
        );
    }

    #[test]
    fn spacer_adds_its_size() {
        let without =
            decode(&json!({ "type": "col", "gap": 0, "children": [text("a"), text("b")] }));
        let with = decode(
            &json!({ "type": "col", "gap": 0, "children": [text("a"), { "type": "spacer", "size": 40 }, text("b")] }),
        );
        let (t0, _) = draw(&without, &[]);
        let (t1, _) = draw(&with, &[]);
        let d = at(&t1, "b").top() - at(&t0, "b").top();
        assert!((d - 40.0).abs() < 1.0, "{d}");
        // In a sized col, a spacer without a size of its own takes `size` points.
        let sized = decode(&json!({ "type": "col", "gap": 0, "sizes": [{ "len": 20 }],
            "children": [text("a"), { "type": "spacer", "size": 50 }, text("b")] }));
        let (t2, _) = draw(&sized, &[]);
        let explicit = decode(
            &json!({ "type": "col", "gap": 0, "sizes": [{ "len": 20 }, { "len": 50 }, { "fill": 1 }],
            "children": [text("a"), { "type": "spacer" }, text("b")] }),
        );
        let (t3, _) = draw(&explicit, &[]);
        assert!(
            (at(&t2, "b").top() - at(&t3, "b").top()).abs() < 0.5,
            "{t2:?} {t3:?}"
        );
    }
}

mod overflow {
    use eframe::egui::{self, Event, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};
    use serde_json::{Value as Json, json};
    use vett_view::KeyHelp;

    use super::super::render::{Cx, FormBuffers, MORE, widget};
    use super::super::shell::{Body, Command, Frame};
    use super::super::widget::GuiWidget;

    /// A headless window `width` points wide drawing one tree, frame by frame.
    struct Headless {
        ctx: egui::Context,
        frame: Frame,
        forms: FormBuffers,
        out: Vec<Command>,
        size: Vec2,
    }

    /// `(text, where, rows, cut with an ellipsis)` of every text drawn.
    type Drawn = Vec<(String, Rect, usize, bool)>;

    impl Headless {
        fn new(tree: &Json, keys: Vec<KeyHelp>, width: f32) -> Self {
            let w: GuiWidget = serde_json::from_value(tree.clone()).unwrap();
            Headless {
                ctx: egui::Context::default(),
                frame: Frame {
                    body: Body::Tree(w),
                    keys,
                    ..Frame::default()
                },
                forms: FormBuffers::default(),
                out: Vec::new(),
                size: Vec2::new(width, 400.0),
            }
        }

        fn step(&mut self, events: Vec<Event>) -> Drawn {
            fn walk(s: &Shape, out: &mut Drawn) {
                match s {
                    Shape::Text(t) => out.push((
                        t.galley.text().to_owned(),
                        t.visual_bounding_rect(),
                        t.galley.rows.len(),
                        t.galley.elided,
                    )),
                    Shape::Vec(v) => v.iter().for_each(|s| walk(s, out)),
                    _ => {}
                }
            }
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
                events,
                ..RawInput::default()
            };
            let (frame, forms, out) = (&self.frame, &mut self.forms, &mut self.out);
            let mut o = self.ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    if let Body::Tree(t) = &frame.body {
                        let mut cx = Cx {
                            frame,
                            forms,
                            out,
                            now: jiff::Timestamp::UNIX_EPOCH,
                        };
                        widget(ui, t, &mut cx);
                    }
                });
            });
            o.textures_delta.clear();
            let mut d = Vec::new();
            for c in &o.shapes {
                walk(&c.shape, &mut d);
            }
            d
        }

        /// Clicks the text `t` (drawn in `d`), then draws two settling frames.
        fn click(&mut self, d: &Drawn, t: &str) -> Drawn {
            self.press(d, t, PointerButton::Primary)
        }

        fn press(&mut self, d: &Drawn, t: &str, button: PointerButton) -> Drawn {
            let p = find(d, t).1.center();
            let press = |pressed| Event::PointerButton {
                pos: p,
                button,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            self.step(vec![Event::PointerMoved(p), press(true)]);
            self.step(vec![press(false)]);
            self.step(Vec::new())
        }
    }

    fn find<'a>(d: &'a Drawn, t: &str) -> &'a (String, Rect, usize, bool) {
        d.iter().find(|(s, ..)| s == t).unwrap_or_else(|| {
            panic!(
                "`{t}` not drawn: {:?}",
                d.iter().map(|x| &x.0).collect::<Vec<_>>()
            )
        })
    }

    fn drawn(d: &Drawn, t: &str) -> bool {
        d.iter().any(|(s, ..)| s == t)
    }

    fn toolbar() -> Json {
        let b = |l: &str| json!({ "type": "button", "label": l, "effect": { "notify": l } });
        json!({ "type": "row", "children": [
            { "type": "link", "text": "o/demo#1", "url": "https://x" },
            b("Review"), b("Task"), b("Merge"), b("Draft"), b("Milestone"), b("Labels"), b("New issue"),
        ] })
    }

    #[test]
    fn a_wide_toolbar_shows_every_button_and_no_menu() {
        let mut h = Headless::new(&toolbar(), Vec::new(), 1200.0);
        h.step(Vec::new());
        let d = h.step(Vec::new());
        for l in ["o/demo#1", "Review", "New issue"] {
            assert!(drawn(&d, l), "{l}");
        }
        assert!(!drawn(&d, MORE));
    }

    #[test]
    fn a_narrow_toolbar_collapses_into_a_menu_whose_items_run_their_effects() {
        let mut h = Headless::new(&toolbar(), Vec::new(), 260.0);
        h.step(Vec::new());
        let d = h.step(Vec::new());
        assert!(drawn(&d, "Review"), "the first buttons stay");
        assert!(!drawn(&d, "New issue"), "the last ones move");
        let more = find(&d, MORE).1;
        assert!(more.right() <= 260.0, "nothing overflows: {more:?}");
        for (t, r, ..) in &d {
            assert!(r.right() <= 260.0 + 0.5, "`{t}` overflows at {r:?}");
        }
        // The menu lists the rest; clicking one runs its effect.
        let d = h.click(&d, MORE);
        assert!(drawn(&d, "New issue"), "in the menu");
        assert_eq!(h.out, []);
        h.click(&d, "New issue");
        assert_eq!(h.out, [Command::Button(json!({ "notify": "New issue" }))]);
    }

    #[test]
    fn a_list_row_with_an_effect_runs_it_when_clicked() {
        let list = json!({ "type": "list", "cursor": 1, "items": [
            { "text": "plain" }, { "text": "go", "effect": { "notify": "went" } },
        ] });
        let mut h = Headless::new(&list, Vec::new(), 400.0);
        h.step(Vec::new());
        let d = h.step(Vec::new());
        let d = h.click(&d, "plain");
        assert_eq!(h.out, []);
        h.click(&d, "go");
        assert_eq!(h.out, [Command::Button(json!({ "notify": "went" }))]);
    }

    #[test]
    fn a_rows_menu_lists_the_item_keys_only_and_presses_the_one_picked() {
        let item = |k: &str, short: &str| KeyHelp {
            scope: vett_view::Scope::Item,
            ..key(k, Some(short), "help")
        };
        let keys = vec![
            item("l", "launch"),
            item("enter", "inspect"),
            item("v", "inspect"),
            key("n", Some("new"), "help"),
        ];
        let mut h = Headless::new(&json!({ "type": "table" }), keys, 500.0);
        h.frame.table.columns = vec![
            serde_json::from_value(json!({ "key": "title", "title": "Title", "kind": "string" }))
                .unwrap(),
        ];
        h.frame.table.rows = vec![
            vett_protocol::Row::new("a").cell("title", "first"),
            vett_protocol::Row::new("b").cell("title", "second"),
        ];
        h.frame.table.cursor = Some(0);
        for _ in 0..3 {
            h.step(Vec::new());
        }
        let d = h.step(Vec::new());
        // On the text itself: it must not take the row's click.
        let d = h.press(&d, "second", PointerButton::Secondary);
        assert_eq!(
            h.out,
            [Command::Click {
                row: 1,
                ctrl: false,
                shift: false
            }]
        );
        assert!(drawn(&d, "launch") && !drawn(&d, "new"), "{d:?}");
        assert_eq!(d.iter().filter(|(t, ..)| t == "inspect").count(), 1);
        h.out.clear();
        h.click(&d, "launch");
        assert_eq!(h.out, [Command::Key("l".into())]);
    }

    fn key(k: &str, short: Option<&str>, help: &str) -> KeyHelp {
        KeyHelp {
            key: k.into(),
            help: help.into(),
            short: short.map(str::to_owned),
            scope: vett_view::Scope::Package,
        }
    }

    fn keys() -> Vec<KeyHelp> {
        let mut v = vec![
            key("n", Some("new"), "new task in the selected project"),
            key("t", None, "terminal in the project"),
            key(
                "L",
                Some("labels"),
                "add or remove labels on every selected pull request, then refresh the list so that the change shows; this help is far too long for two rows of the key list",
            ),
        ];
        for c in 'a'..='m' {
            v.push(key(&c.to_string(), Some("act"), "some action"));
        }
        v
    }

    #[test]
    fn hints_show_short_names_and_collapse_into_the_full_key_list() {
        let mut h = Headless::new(&json!({ "type": "hints" }), keys(), 1600.0);
        h.step(Vec::new());
        let d = h.step(Vec::new());
        assert!(
            drawn(&d, "new") && drawn(&d, "terminal"),
            "short, else the first word"
        );
        assert!(!drawn(&d, "new task in the selected project"));
        assert!(!drawn(&d, MORE));

        let mut h = Headless::new(&json!({ "type": "hints" }), keys(), 220.0);
        h.step(Vec::new());
        let d = h.step(Vec::new());
        assert!(drawn(&d, MORE));
        for (t, r, ..) in &d {
            assert!(r.right() <= 220.5, "`{t}` overflows at {r:?}");
        }
        let d = h.click(&d, MORE);
        // The menu lists every key with its full help, in at most two rows.
        assert!(drawn(&d, "new task in the selected project"));
        let long = d
            .iter()
            .find(|(s, ..)| s.starts_with("add or remove labels"))
            .expect("the long help");
        assert_eq!(long.2, 2, "two rows");
        assert!(long.3, "cut with `…`: {}", long.0);
        // A short help is neither wrapped nor cut.
        let short = find(&d, "some action");
        assert_eq!((short.2, short.3), (1, false));
    }
}

const PAGED_VIEW: &str = r#"{
  init = function() return { page = 1, keep = "yes" } end,
  render = function(model, state)
    return { type = "tabs", selected = state.page, select = { state_key = "page" }, pages = {
      { title = "One", child = { type = "text", text = "page one " .. state.keep } },
      { title = "Two", child = { type = "form", id = "two", fields = { { key = "x", label = "X", kind = "text", value = "seed" } }, submit = { label = "s", action = "a" } } },
    } }
  end,
}"#;

#[tokio::test]
async fn selecting_a_page_sets_the_state_key() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "items", "items", PAGED_VIEW);
    let mut s = Shell::new(factory(d.path().to_path_buf()), FakeLauncher::new());
    s.connected(catalogue(1, &[("items", 0)]), Vec::new()).await;
    s.server(ServerMsg::Snapshot(snap("items", 1, &[("a", "p")])))
        .await;
    let f = s.frame().await;
    assert!(f.forms.is_empty(), "the hidden page's form is not declared");
    s.command(Command::SelectPage {
        state_key: "page".into(),
        index: 2,
    })
    .await;
    let v = s.view("items").unwrap();
    assert_eq!(v.state()["page"], json!(2));
    assert_eq!(
        v.state()["keep"],
        json!("yes"),
        "the rest of the state stays"
    );
    let f = s.frame().await;
    assert_eq!(
        f.forms["two"]["x"],
        json!("seed"),
        "the shown page's form is declared"
    );
}

#[tokio::test]
async fn the_body_is_loading_until_the_catalogue_says_there_are_no_tabs() {
    let d = tempfile::tempdir().unwrap();
    let mut s = Shell::new(factory(d.path().to_path_buf()), FakeLauncher::new());
    assert_eq!(s.frame().await.body, Body::Loading);
    s.connected(
        Catalogue {
            tabs: vec![],
            rev: 1,
        },
        Vec::new(),
    )
    .await;
    assert_eq!(s.frame().await.body, Body::None);
}
