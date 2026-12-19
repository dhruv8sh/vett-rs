//! The shell without a window, over real Luau view packages in a tempdir.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::json;
use vett_protocol::{
    ActionOutcome, ActionResponse, Catalogue, ClientMsg, Column, ConfirmToken, Field, FieldKind,
    ModelDelta, ModelSnapshot, RequestId, Row, RowOp, Schema, ServerMsg, Surface, TabId, TabInfo,
    ValueKind,
};
use vett_view::ViewHost;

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
        Box::pin(async move { ViewHost::builder(Surface::Gui).user_dir(&dir).build().await })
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
        schema: Schema::new(vec![
            Field::new("name", FieldKind::Text).text(),
            Field::new("project", FieldKind::Text),
        ]),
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
    let mut s = Shell::new(factory(d.path().to_path_buf()));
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
    let mut s = Shell::new(factory(d.path().to_path_buf()));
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
