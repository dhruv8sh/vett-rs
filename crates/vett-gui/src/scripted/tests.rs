//! The shell without a window, over package views ([`vett_view::testing`]).

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use serde_json::{Value as Json, json};
use vett_launch::terminal::{Kind, Terminal};
use vett_protocol::{
    ActionOutcome, ActionResponse, Catalogue, ClientMsg, Column, ConfirmToken, Field, FieldKind,
    ModelDelta, ModelSnapshot, RequestId, Row, RowOp, Schema, ServerMsg, Surface, TabId, TabInfo,
    ValueKind,
};
use vett_view::testing::{Fake, Views};
use vett_view::{AgentLaunch, Launch, NotLaunched, ViewEvent};

use super::launch::{Launcher, Resolved, Spawn, Spawned, SystemLauncher};
use super::shell::{Body, Command, HostFactory, Level, Overlay, Shell, UiEffect};
use super::widget::GuiWidget;

fn items_view() -> Fake {
    let mut view = Fake::new(|i| {
        let title = shown(&i.forms["new"]["title"]);
        Ok(json!({ "type": "col", "children": [
            { "type": "text", "text": format!("rows:{} title:{title}", i.model.shown) },
            { "type": "table", "show_tags": true },
            { "type": "form", "id": "new",
              "fields": [
                  { "key": "title", "label": "Title", "kind": "text", "required": true },
                  { "key": "env", "label": "Env", "kind": "select",
                    "options": ["dev", "prod"], "value": "dev" },
              ],
              "submit": { "label": "Create", "action": "create", "args": { "kind": "task" } } },
            { "type": "list", "items": [{ "text": "a" }], "cursor": 1 },
            { "type": "button", "label": "Go", "effect": { "open_tab": "other" } },
            { "type": "link", "text": "l", "url": "https://x" },
            { "type": "hints" },
        ] }))
    });
    view = view.keys(
        &[("d", "delete"), ("c", "copy"), ("o", ""), ("x", "")],
        |key, i| {
            Ok(match key {
                "d" => json!({ "action": "delete" }),
                "c" => json!({ "copy": i.model.focused.map(|r| r.id.0.clone()),
                    "open_url": "https://example.com" }),
                "o" => json!({ "open_tab": "other" }),
                _ => json!({ "bogus": 1 }),
            })
        },
    );
    view
}

fn broken_view() -> Fake {
    Fake::new(|_| Ok(json!({ "type": "text", "txt": "x" })))
}

/// A state or form value as text.
fn shown(v: &Json) -> String {
    v.as_str().map_or_else(|| v.to_string(), str::to_owned)
}

fn gui(views: &[(&str, Fake)]) -> Views {
    views
        .iter()
        .fold(Views::new(Surface::Gui), |all, (tab, view)| {
            all.with(tab, view.clone())
        })
}

/// Hosts over `views` as they are at each load.
fn factory(views: Arc<Mutex<Views>>) -> HostFactory {
    Arc::new(move || {
        let host = views.lock().unwrap().host();
        Box::pin(async move { host })
    })
}

fn shell_over(views: &[(&str, Fake)], launcher: Arc<FakeLauncher>) -> Shell {
    Shell::new(factory(Arc::new(Mutex::new(gui(views)))), launcher)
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
        tab_title: None,
        page_title: None,
        schema: Schema::new(vec![
            Field::new("name", FieldKind::Text).text(),
            Field::new("project", FieldKind::Text),
        ]),
        initial_query: String::new(),
        action_labels: [("delete".into(), "Delete branch".into())].into(),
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
            cut_middle: false,
        }],
        rows: rows
            .iter()
            .map(|(id, project)| Row::new(*id).cell("name", *id).cell("project", *project))
            .collect(),
        total: rows.len() as u64,
        ..ModelSnapshot::empty(tab)
    }
}

async fn shell_with(views: Arc<Mutex<Views>>) -> Shell {
    let mut s = Shell::new(factory(views), FakeLauncher::new());
    s.connected(catalogue(1, &[("items", 0), ("other", 1)]), Vec::new())
        .await;
    s.server(ServerMsg::Snapshot(snap(
        "items",
        1,
        &[("a", "vett"), ("b", "web"), ("c", "vett")],
    )))
    .await;
    s
}

async fn shell() -> Shell {
    let views = gui(&[("items", items_view()), ("other", broken_view())]);
    shell_with(Arc::new(Mutex::new(views))).await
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

/// A shell whose only page is drawn by `view`.
pub async fn shell_showing(id: &str, view: Fake) -> Shell {
    let mut s = shell_over(&[(id, view)], FakeLauncher::new());
    s.connected(catalogue(1, &[(id, 0)]), Vec::new()).await;
    s.server(ServerMsg::Snapshot(snap(id, 1, &[("a", "vett")])))
        .await;
    s
}

/// A shell with a phone's page called `items`, connected.
async fn phone_shell() -> (Shell, Catalogue) {
    let mut views = Views::new(Surface::Mobile);
    let view = Fake::new(|i| Ok(json!({ "type": "text", "text": i.model.shown.to_string() })));
    let view = view.keys(&[("d", "delete")], |_, _| Ok(json!({ "action": "delete" })));
    views = views.with("items", view);
    let mut s =
        Shell::new(factory(Arc::new(Mutex::new(views))), FakeLauncher::new()).on(Surface::Mobile);
    let mut all = catalogue(1, &[("items", 0), ("other", 1)]);
    all.tabs[0].surfaces.push(Surface::Mobile);
    s.connected(all.clone(), Vec::new()).await;
    s.server(ServerMsg::Snapshot(snap("items", 1, &[("a", "vett")])))
        .await;
    (s, all)
}

#[tokio::test]
async fn a_phone_shows_its_own_pages_and_goes_back_step_by_step() {
    let (mut s, _) = phone_shell().await;
    let f = s.frame().await;
    assert_eq!(f.tabs.len(), 1, "only the page for phones: {:?}", f.tabs);
    assert!(f.touch && !f.back);

    let state = json!({ "state": { "detail": true, "mode": "new", "ctx": 1, "kept": 2 } });
    s.command(Command::Button(state)).await;
    s.command(Command::OpenFocus).await;
    let f = s.frame().await;
    assert!(f.back && f.overlay.is_some());
    s.command(Command::Back).await;
    let f = s.frame().await;
    assert!(f.back && f.overlay.is_none());
    s.command(Command::Back).await;
    assert!(s.frame().await.back, "the form closed, the detail is open");
    s.command(Command::Back).await;
    assert!(!s.frame().await.back);
}

#[tokio::test]
async fn a_phones_page_outlives_its_connection() {
    let (mut s, all) = phone_shell().await;
    let (kept, rows) = s.kept().expect("a connected session is kept");
    assert_eq!((kept, rows.len()), (&all, 1));
    let rows: Vec<_> = rows.into_iter().cloned().collect();
    s.command(Command::Button(json!({ "state": { "detail": true } })))
        .await;
    s.disconnected(1, None);
    s.take_outbox();

    // Nothing is done, and nothing is done later either.
    s.command(Command::Key("d".into())).await;
    assert_eq!(s.take_outbox(), []);
    let said = s.frame().await.toasts;
    let last = said.last().expect("a word about it");
    assert!(last.text.contains("nothing was done"), "{said:?}");

    s.connected(all.clone(), Vec::new()).await;
    let f = s.frame().await;
    assert!(f.back && f.body == Body::Tree(shown_rows(1)), "{f:?}");

    // Another run, without the computer.
    let (mut again, _) = phone_shell().await;
    again.restore(all, rows).await;
    assert_eq!(again.frame().await.body, Body::Tree(shown_rows(1)));
}

fn shown_rows(n: usize) -> GuiWidget {
    serde_json::from_value(json!({ "type": "text", "text": n.to_string() })).unwrap()
}

#[tokio::test]
async fn connecting_subscribes_the_first_gui_tab() {
    let mut s = shell().await;
    assert_eq!(
        s.take_outbox(),
        [
            ClientMsg::Subscribe {
                tab: "items".into()
            },
            ClientMsg::Subscribe {
                tab: "other".into()
            }
        ]
    );
    let f = s.frame().await;
    let titles: Vec<&str> = f.tabs.iter().map(|t| t.1.as_str()).collect();
    assert_eq!(titles, ["ITEMS", "OTHER"]);
    assert_eq!(f.table.rows.len(), 3);
}

#[tokio::test]
async fn switching_tabs_moves_the_subscription() {
    let mut s = shell().await;
    s.take_outbox();
    s.command(Command::SelectTab("other".into())).await;
    assert_eq!(
        s.take_outbox(),
        [ClientMsg::Unsubscribe {
            tab: "items".into()
        }],
        "`other` is loading since the start"
    );
    // Selecting the active tab or an unknown one sends nothing.
    s.command(Command::SelectTab("other".into())).await;
    s.command(Command::SelectTab("tui-only".into())).await;
    assert_eq!(s.take_outbox(), []);
    // Keys switch too.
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
    let mut s = shell().await;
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
    let mut s = shell().await;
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
    let mut s = shell().await;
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
    assert_eq!(
        (c.label.as_str(), c.page.as_str()),
        ("Delete branch", "ITEMS")
    );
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
    let mut s = shell().await;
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
    let mut s = shell().await;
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
    let mut s = shell().await;
    s.command(Command::Key("x".into())).await;
    let t = s.toasts().last().unwrap();
    assert!(t.text.contains("unknown effect `bogus`"), "{}", t.text);
}

#[tokio::test]
async fn reload_reopens_views_and_resyncs() {
    let views = Arc::new(Mutex::new(gui(&[
        ("items", items_view()),
        ("other", broken_view()),
    ])));
    let mut s = shell_with(views.clone()).await;
    s.command(Command::SetQuery("name:b".into())).await;
    s.take_outbox();
    // The package changes; the next catalogue rebuilds the host.
    let v2 = Fake::new(|i| Ok(json!({ "type": "text", "text": format!("v2 {}", i.model.query) })));
    *views.lock().unwrap() = gui(&[("items", v2)]);
    s.server(ServerMsg::Catalogue(catalogue(
        2,
        &[("items", 0), ("other", 1)],
    )))
    .await;
    assert_eq!(
        s.take_outbox(),
        [
            ClientMsg::Subscribe {
                tab: "items".into()
            },
            ClientMsg::Subscribe {
                tab: "other".into()
            }
        ]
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
    let mut s = shell().await;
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
    let mut s = shell().await;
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
    let mut s = shell().await;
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
async fn a_click_shows_a_rows_details_and_hides_them_again() {
    let view = Fake::new(|_| Ok(json!({ "type": "table" })))
        .keys(&[("enter", "inspect")], |_, i| {
            // Open until told otherwise, as on the desktop.
            let open = i.state["detail"].as_bool().unwrap_or(true);
            Ok(json!({ "state": { "detail": !open } }))
        })
        .on_click("enter");
    let mut s = shell_with(Arc::new(Mutex::new(gui(&[("items", view)])))).await;
    let click = |row| Command::Click {
        row,
        ctrl: false,
        shift: false,
    };
    let detail = |s: &Shell| s.view("items").unwrap().state()["detail"].clone();
    let steps = [
        (click(1), json!(null), "another row: they stay open"),
        (click(1), json!(false), "the same one: hidden"),
        (click(2), json!(true), "another one: shown again"),
        (click(0), json!(true), "and stay so"),
        (
            Command::Highlight(1),
            json!(true),
            "a right click only highlights",
        ),
        (
            Command::Click {
                row: 1,
                ctrl: true,
                shift: false,
            },
            json!(true),
            "ctrl selects",
        ),
        (
            Command::Key("enter".into()),
            json!(false),
            "the key still toggles",
        ),
    ];
    for (command, want, why) in steps {
        s.command(command).await;
        assert_eq!(detail(&s), want, "{why}");
    }
}

#[tokio::test]
async fn what_a_drop_down_sets_is_in_the_filter_text() {
    let mut s = shell().await;
    s.command(Command::SetQuery("project:vett".into())).await;
    let picked =
        json!({ "query": "project:vett group:project", "state": { "grouped_by": "project" } });
    s.command(Command::Button(picked)).await;
    assert_eq!(s.frame().await.query, "project:vett group:project");
    let v = s.view("items").unwrap();
    assert_eq!(
        (v.rows().len(), &v.state()["grouped_by"]),
        (2, &json!("project"))
    );
}

#[tokio::test]
async fn clicks_move_and_select() {
    let mut s = shell().await;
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
    s.command(Command::ClearSelection).await;
    assert!(s.view("items").unwrap().selected().is_empty());
    s.command(Command::SelectAll).await;
    assert_eq!(s.view("items").unwrap().selected().len(), 3);
    s.command(Command::Key("k".into())).await;
    assert_eq!(s.view("items").unwrap().cursor(), Some(1));
}

#[tokio::test]
async fn forms_declare_seed_submit_and_clear() {
    let mut s = shell().await;
    let f = s.frame().await;
    assert_eq!(f.forms["new"]["env"], "dev", "seeded from `value`");
    s.take_outbox();
    s.command(Command::FormSubmit {
        form: "new".into(),
        action: "create".into(),
        args: json!({ "kind": "task" }),
        progress: None,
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
        progress: None,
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
    let mut s = shell().await;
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
        [
            ClientMsg::Subscribe {
                tab: "items".into()
            },
            ClientMsg::Subscribe {
                tab: "other".into()
            }
        ]
    );
    assert_eq!(s.view("items").unwrap().query(), "name:a");
}

#[tokio::test]
async fn diagnostics_are_listed() {
    let mut s = shell().await;
    s.server(ServerMsg::Diagnostics {
        diagnostics: vec![vett_protocol::Diagnostic {
            source: "loader".into(),
            package: Some("jira".into()),
            file: Some("package.ron".into()),
            line: Some(3),
            message: "boom".into(),
            severity: vett_protocol::Severity::Error,
        }],
    })
    .await;
    let f = s.frame().await;
    assert_eq!(
        f.diagnostics,
        ["daemon error [loader] jira/package.ron:3: boom"]
    );
}

#[tokio::test]
async fn tabs_without_a_gui_view_use_the_default_table() {
    let mut s = shell_over(&[], FakeLauncher::new());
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
    ) -> Pin<Box<dyn Future<Output = Result<String, NotLaunched>> + Send + '_>> {
        let bad = matches!(&l, Launch::Terminal { path } if path == "/bad");
        let asks = match &l {
            Launch::Agent(l) if !l.understood => Some(l.clone()),
            _ => None,
        };
        self.0.lock().unwrap().push(l);
        Box::pin(async move {
            if let Some(l) = asks {
                return Err(NotLaunched::AskBypass(Box::new(l)));
            }
            if bad {
                Err("cannot start kitty: nope".to_owned().into())
            } else {
                Ok("launched".into())
            }
        })
    }
}

fn fx_view() -> Fake {
    let mut view = Fake::new(|i| {
        if i.state["mode"] == json!("new") {
            return Ok(json!({ "type": "col", "children": [
                { "type": "text", "text": "form open" },
                { "type": "form", "id": "new",
                  "fields": [{ "key": "title", "label": "Title", "kind": "text" }],
                  "submit": { "label": "Create", "action": "create" } },
            ] }));
        }
        let text = format!("closed {}", shown(&i.state["last"]));
        Ok(json!({ "type": "text", "text": text }))
    })
    .keys(
        &[("n", ""), ("q", ""), ("r", ""), ("t", ""), ("b", "")],
        |key, _| {
            Ok(match key {
                "n" => json!({ "state": { "mode": "new" } }),
                "q" => json!({ "open_tab": { "tab": "items", "query": "project:web" } }),
                "r" => json!({ "refresh": true }),
                "t" => json!({ "launch": { "kind": "terminal", "path": "/w" } }),
                _ => json!({ "launch": { "kind": "terminal", "path": "/bad" } }),
            })
        },
    );
    view.on_result = |i, result| {
        Ok(if result["ok"] == json!(true) {
            let action = shown(&result["action"]);
            json!({ "state": { "last": action }, "notify": format!("closed {action}") })
        } else {
            let last = format!("err:{}", shown(&result["error"]));
            json!({ "state": { "mode": i.state["mode"], "last": last } })
        })
    };
    view
}

async fn fx_shell() -> (Shell, Arc<FakeLauncher>) {
    let launcher = FakeLauncher::new();
    let views = [("fx", fx_view()), ("items", items_view())];
    let mut s = shell_over(&views, launcher.clone());
    s.connected(catalogue(1, &[("fx", 0), ("items", 1)]), Vec::new())
        .await;
    s.server(ServerMsg::Snapshot(snap("fx", 1, &[("a", "vett")])))
        .await;
    s.take_outbox();
    (s, launcher)
}

fn body_text(f: &super::shell::Frame) -> String {
    format!("{:?}", f.body)
}

#[tokio::test]
async fn on_result_closes_the_form_after_success() {
    let (mut s, _) = fx_shell().await;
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
        progress: None,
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
        progress: None,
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
    let (mut s, _) = fx_shell().await;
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
        progress: None,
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

#[tokio::test]
async fn an_agent_without_permission_checks_is_confirmed_first() {
    let (mut s, launcher) = fx_shell().await;
    let effect =
        json!({ "launch": { "kind": "agent", "path": "/w", "mode": "bypassPermissions" } });
    let agent = |understood| {
        Launch::Agent(AgentLaunch {
            path: "/w".into(),
            mode: Some("bypassPermissions".into()),
            understood,
            ..AgentLaunch::default()
        })
    };
    for yes in [false, true] {
        s.command(Command::Button(effect.clone())).await;
        s.frame().await;
        let r = s.next_launched().await.unwrap();
        s.launched(r);
        let c = s.confirmation().unwrap();
        assert!(c.effects[0].contains("any command"), "{c:?}");
        s.command(Command::Confirm(yes)).await;
        s.frame().await;
    }
    let r = s.next_launched().await.unwrap();
    s.launched(r);
    assert!(s.confirmation().is_none());
    assert_eq!(s.toasts().last().unwrap().text, "launched");
    let seen = launcher.0.lock().unwrap().clone();
    assert_eq!(seen, [agent(false), agent(false), agent(true)]);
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
        shell: Ok(vec!["/bin/zsh".into()]),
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

#[tokio::test]
async fn a_shell_opens_in_the_windows_own_terminal() {
    let opened = Arc::new(Mutex::new(Vec::new()));
    let (l, spawn) = system(false);
    let to = opened.clone();
    let l = l.embedding(Box::new(move |e| to.lock().unwrap().push(e)));
    let path = "/w/x".to_owned();
    let msg = l.launch(Launch::Terminal { path }).await.unwrap();
    assert_eq!(msg, "", "it is there to be seen");
    let opened = opened.lock().unwrap();
    let [vett_view::Embedding::Shell(e)] = &opened[..] else {
        panic!("{opened:?}");
    };
    assert_eq!((e.title.as_str(), e.shell), ("x", true));
    assert_eq!(e.cwd, PathBuf::from("/w/x"));
    assert!(spawn.seen.lock().unwrap().is_empty(), "no other window");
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

    use super::super::render::{Cx, FormBuffers, centred, widget};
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
        opened: Vec<String>,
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
                opened: Vec::new(),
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
            for c in &o.platform_output.commands {
                if let egui::OutputCommand::OpenUrl(u) = c {
                    self.opened.push(u.url.clone());
                }
            }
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
    fn a_link_is_a_button_that_opens_its_url() {
        let link = json!({ "type": "link", "text": "Open on GitHub", "url": "https://x" });
        let row = json!({ "type": "row", "children": [link] });
        for tree in [link, row] {
            let mut h = Headless::new(&tree, Vec::new(), 400.0);
            h.step(Vec::new());
            let d = h.step(Vec::new());
            let at = find(&d, "Open on GitHub").1;
            assert!(
                at.left() >= 8.0 + 10.0 + 20.0,
                "the icon is before it: {at:?}"
            );
            // At the button's edge, off the text.
            let edge = Pos2::new(at.left() - 25.0, at.center().y);
            let press = |pressed| Event::PointerButton {
                pos: edge,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            h.step(vec![Event::PointerMoved(edge), press(true)]);
            h.step(vec![press(false)]);
            assert_eq!(h.opened, ["https://x"]);
        }
    }

    #[test]
    fn a_filter_is_a_box_that_runs_its_effect() {
        let b = json!({ "type": "button", "label": "Mine", "checked": false,
            "effect": { "query": "is:mine" } });
        for tree in [b.clone(), json!({ "type": "row", "children": [b] })] {
            let mut h = Headless::new(&tree, Vec::new(), 400.0);
            h.step(Vec::new());
            let d = h.step(Vec::new());
            assert!(find(&d, "Mine").1.left() >= 26.0, "the box is before it");
            h.click(&d, "Mine");
            assert_eq!(h.out, [Command::Button(json!({ "query": "is:mine" }))]);
        }
    }

    fn menus() -> Json {
        let e = |l: &str| json!({ "label": l, "effect": { "notify": l } });
        let mut done = e("Done");
        done["checked"] = json!(true);
        json!({ "type": "row", "children": [
            { "type": "button", "label": "New", "effect": { "notify": "New" } },
            { "type": "menu", "label": "Status", "value": "Done", "items": [e("Any"), done] },
            { "type": "menu", "label": "Change", "items": [e("Close"), e("Reopen")] },
        ] })
    }

    #[test]
    fn a_menu_opens_under_its_button_and_runs_what_is_picked() {
        let menu = menus()["children"][1].clone();
        for tree in [menu, menus()] {
            let mut h = Headless::new(&tree, Vec::new(), 600.0);
            h.step(Vec::new());
            let d = h.step(Vec::new());
            assert!(!drawn(&d, "Any"), "closed");
            let button = find(&d, "Status: Done").1;
            let d = h.click(&d, "Status: Done");
            let (any, done) = (find(&d, "Any").1, find(&d, "Done").1);
            assert!(any.top() > button.bottom() && done.top() > any.bottom());
            assert!(
                (any.left() - done.left()).abs() < 1.5,
                "in line: {any:?}, {done:?}"
            );
            assert_eq!(h.out, [], "opening it does nothing");
            let d = h.click(&d, "Any");
            assert_eq!(h.out, [Command::Button(json!({ "notify": "Any" }))]);
            assert!(!drawn(&d, "Any"), "closed again");
        }
    }

    #[test]
    fn a_menu_is_as_wide_as_its_widest_entry() {
        let menu = menus()["children"][1].clone();
        let mut h = Headless::new(&menu, Vec::new(), 600.0);
        h.step(Vec::new());
        let d = h.step(Vec::new());
        let d = h.click(&d, "Status: Done");
        let beside = find(&d, "Any").1.right_center() + egui::vec2(150.0, 0.0);
        let press = |pressed| Event::PointerButton {
            pos: beside,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.step(vec![Event::PointerMoved(beside), press(true)]);
        h.step(vec![press(false)]);
        assert_eq!(h.out, [], "that is beside the menu");
    }

    #[test]
    fn a_menu_that_does_not_fit_is_a_menu_in_the_menu() {
        let mut h = Headless::new(&menus(), Vec::new(), 130.0);
        h.step(Vec::new());
        let d = h.step(Vec::new());
        assert!(drawn(&d, "New") && !drawn(&d, "Change"), "{d:?}");
        let d = h.click(&d, MORE);
        h.click(&d, "Change");
        let d = h.step(Vec::new());
        h.click(&d, "Reopen");
        assert_eq!(h.out, [Command::Button(json!({ "notify": "Reopen" }))]);
    }

    #[test]
    fn the_items_toolbar_starts_with_what_other_packages_add() {
        let mut tree = toolbar();
        tree["item"] = json!(true);
        let launch = KeyHelp {
            from: Some("tasks".into()),
            scope: vett_view::Scope::Item,
            ..key("l", Some("launch task"), "create a task")
        };
        let mut h = Headless::new(&tree, vec![launch], 300.0);
        h.frame.table.cursor = Some(0);
        h.step(Vec::new());
        let d = h.step(Vec::new());
        let at = find(&d, "Launch task").1;
        assert!(at.right() < find(&d, "o/demo#1").1.left(), "first");
        h.click(&d, "Launch task");
        assert_eq!(h.out, [Command::Key("l".into())]);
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
        assert_eq!(h.out, [Command::Highlight(1)]);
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
            from: None,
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

fn paged_view() -> Fake {
    let mut view = Fake::new(|i| {
        let keep = shown(&i.state["keep"]);
        Ok(
            json!({ "type": "tabs", "selected": i.state["page"], "select": { "state_key": "page" },
            "pages": [
                { "title": "One", "child": { "type": "text", "text": format!("page one {keep}") } },
                { "title": "Two", "child": { "type": "form", "id": "two",
                    "fields": [{ "key": "x", "label": "X", "kind": "text", "value": "seed" }],
                    "submit": { "label": "s", "action": "a" } } },
            ] }),
        )
    });
    view.init = |_| Ok(json!({ "page": 1, "keep": "yes" }));
    view
}

#[tokio::test]
async fn selecting_a_page_sets_the_state_key() {
    let mut s = shell_over(&[("items", paged_view())], FakeLauncher::new());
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
    let mut s = shell_over(&[], FakeLauncher::new());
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

#[tokio::test]
async fn r_reloads_the_tab() {
    let mut s = shell().await;
    s.take_outbox();
    s.command(Command::Key("r".into())).await;
    assert_eq!(
        s.take_outbox(),
        [ClientMsg::Refresh {
            tab: "items".into()
        }]
    );
}

#[tokio::test]
async fn quit_help_and_focus_keys() {
    let mut s = shell().await;
    s.set_projects(vec!["vett".into(), "web".into()]);
    s.command(Command::Key("?".into())).await;
    let Some(Overlay::Help(rows)) = s.frame().await.overlay else {
        panic!("no help")
    };
    assert!(rows.iter().any(|(k, h)| k.starts_with('q') && h == "quit"));
    s.command(Command::Key("q".into())).await;
    assert_eq!(s.frame().await.overlay, None, "any key closes the help");
    assert!(!s.take_effects().contains(&UiEffect::Quit));

    for k in ["P", "j", "space", "enter"] {
        s.command(Command::Key(k.into())).await;
    }
    let f = s.frame().await;
    assert_eq!((f.overlay, f.focus), (None, vec!["web".to_owned()]));
    s.command(Command::Key("F".into())).await;
    s.command(Command::Key("a".into())).await;
    s.command(Command::Key("esc".into())).await;
    assert_eq!(s.frame().await.focus, ["web"], "esc applies nothing");

    s.command(Command::Key("q".into())).await;
    assert!(s.take_effects().contains(&UiEffect::Quit));
}

// ---- pages of a tab ----

/// A tab "Work" holding ITEMS and "Rest", then NEW on its own; `items` binds `keys`.
async fn paged(keys: &[(&str, &str)]) -> Shell {
    let view = || Fake::new(|_| Ok(json!({ "type": "text", "text": "body" })));
    let items = view().keys(keys, |_, _| Ok(json!({ "notify": "own" })));
    let views = [("items", items), ("other", view()), ("new", view())];
    let mut s = shell_over(&views, FakeLauncher::new());
    let tabs = vec![
        TabInfo {
            tab_title: Some("Work".into()),
            ..tab("items", 0)
        },
        TabInfo {
            parent: Some("items".into()),
            page_title: Some("Rest".into()),
            ..tab("other", 1)
        },
        tab("new", 100),
    ];
    s.connected(Catalogue { tabs, rev: 1 }, Vec::new()).await;
    s
}

#[tokio::test]
async fn brackets_turn_the_pages_and_tabs_as_in_the_terminal() {
    let mut s = paged(&[]).await;
    for (key, on) in [
        ("]", "other"),
        ("]", "new"),
        ("[", "other"),
        ("{", "other"),
        ("1", "other"),
        ("tab", "other"),
        ("[", "items"),
        ("[", "new"),
        ("]", "items"),
    ] {
        s.command(Command::Key(key.into())).await;
        assert_eq!(s.active(), Some(&TabId::from(on)), "{key}");
    }
}

#[tokio::test]
async fn a_page_never_gets_the_brackets() {
    let mut s = paged(&[("]", "next panel")]).await;
    assert_eq!(s.frame().await.pages.keys.as_deref(), Some("[ ]"));
    s.command(Command::Key("]".into())).await;
    assert_eq!(s.active(), Some(&TabId::from("other")));
}

#[tokio::test]
async fn the_switcher_is_drawn_for_several_pages_only() {
    let mut s = paged(&[]).await;
    let f = s.frame().await;
    assert_eq!(f.tabs[0].1, "Work");
    let (texts, _) = draw_switcher(&f, None);
    let at = |t: &str| texts.iter().find(|(s, _)| s == t).map(|(_, r)| *r);
    assert!(at("ITEMS").is_some() && at("[ ]").is_some(), "{texts:?}");
    let rest = at("Rest").unwrap();
    let (_, sent) = draw_switcher(&f, Some(rest.center()));
    assert_eq!(sent, [Command::SelectTab("other".into())]);

    s.command(Command::SelectTab("new".into())).await;
    assert_eq!(draw_switcher(&s.frame().await, None).0, []);
}

/// Draws the page switcher, clicking at `click`: its texts and the commands it sent.
fn draw_switcher(
    f: &super::shell::Frame,
    click: Option<eframe::egui::Pos2>,
) -> (Vec<(String, eframe::egui::Rect)>, Vec<Command>) {
    draw_part(f, click, super::render::page_switcher)
}

#[test]
fn what_other_packages_add_shows_as_buttons_that_press_their_key() {
    let key = |k: &str, short: &str, from: Option<&str>| vett_view::KeyHelp {
        key: k.into(),
        help: "help".into(),
        short: Some(short.into()),
        scope: vett_view::Scope::Item,
        from: from.map(str::to_owned),
    };
    let mut frame = super::shell::Frame {
        keys: vec![
            key("m", "merge", None),
            key("l", "task", Some("tasks")),
            key("T", "task", Some("tasks")),
        ],
        table: super::shell::TableData {
            cursor: Some(0),
            ..super::shell::TableData::default()
        },
        ..super::shell::Frame::default()
    };
    let draw = |f: &_, click| draw_part(f, click, super::render::added_actions);
    let (texts, _) = draw(&frame, None);
    let names: Vec<&str> = texts.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(names, ["Task"], "once, and not the page's own");
    let at = Some(texts[0].1.center());
    assert_eq!(draw(&frame, at).1, [Command::Key("l".into())]);
    // The page has a toolbar for the row: it is there instead.
    frame.body = super::shell::Body::Tree(
        serde_json::from_value(
            serde_json::json!({ "type": "row", "item": true, "children": [
            { "type": "button", "label": "Comment", "effect": {} },
        ] }),
        )
        .unwrap(),
    );
    assert_eq!(draw(&frame, None).0, []);
    frame.body = super::shell::Body::Loading;
    frame.table.cursor = None;
    assert_eq!(draw(&frame, None).0, [], "no row to act on");
}

/// Draws one part of the window, clicking at `click`: its texts and the commands it sent.
fn draw_part(
    f: &super::shell::Frame,
    click: Option<eframe::egui::Pos2>,
    part: fn(&mut eframe::egui::Ui, &super::shell::Frame, &mut Vec<Command>),
) -> (Vec<(String, eframe::egui::Rect)>, Vec<Command>) {
    use eframe::egui::{self, Event, PointerButton};
    let ctx = egui::Context::default();
    let press = |pos, pressed| Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::default(),
    };
    let mut passes = vec![Vec::new(), Vec::new()];
    if let Some(p) = click {
        passes.extend([
            vec![Event::PointerMoved(p)],
            vec![press(p, true)],
            vec![press(p, false)],
        ]);
    }
    let (mut texts, mut sent) = (Vec::new(), Vec::new());
    for events in passes {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800.0, 200.0),
            )),
            events,
            ..egui::RawInput::default()
        };
        let mut o = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| part(ui, f, &mut sent));
        });
        o.textures_delta.clear();
        texts = o
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((
                    t.galley.text().to_owned(),
                    t.galley.rect.translate(t.pos.to_vec2()),
                )),
                _ => None,
            })
            .collect();
    }
    (texts, sent)
}

#[tokio::test]
async fn going_to_a_page_no_tab_shows_says_so() {
    let go = Fake::new(|_| Ok(json!({ "type": "text", "text": "body" })))
        .keys(&[("V", "runs")], |_, _| {
            Ok(json!({ "open_tab": "page:reviews:runs" }))
        });
    let mut s = shell_over(&[("items", go)], FakeLauncher::new());
    s.connected(catalogue(1, &[("items", 0)]), Vec::new()).await;
    s.command(Command::Key("V".into())).await;
    let f = s.frame().await;
    assert!(
        f.toasts
            .iter()
            .any(|t| t.text.contains("`page:reviews:runs` is not shown")),
        "{:?}",
        f.toasts
    );
}

#[tokio::test]
async fn every_page_loads_at_the_start_and_shows_its_rows_at_once() {
    let mut s = shell().await;
    s.take_outbox();
    s.server(ServerMsg::Snapshot(snap("other", 1, &[("early", "vett")])))
        .await;
    assert_eq!(
        s.take_outbox(),
        [ClientMsg::Unsubscribe {
            tab: "other".into()
        }],
        "let go once loaded"
    );
    s.command(Command::SelectTab("other".into())).await;
    assert_eq!(s.frame().await.table.rows.len(), 1);
}

#[tokio::test]
async fn every_page_keeps_its_query_over_a_reload() {
    let mut s = shell().await;
    s.command(Command::SetQuery("name:a".into())).await;
    s.command(Command::SelectTab("other".into())).await;
    s.server(ServerMsg::Catalogue(catalogue(
        2,
        &[("items", 0), ("other", 1)],
    )))
    .await;
    assert_eq!(s.view("items").unwrap().query(), "name:a");
}

#[tokio::test]
async fn the_wheel_moves_the_cursor_and_stops_at_the_ends() {
    let mut s = shell().await;
    for (rows, at) in [(1, 1), (5, 2), (-1, 1), (-9, 0)] {
        s.command(Command::Wheel(rows)).await;
        assert_eq!(s.frame().await.table.cursor, Some(at), "{rows}");
    }
}

#[tokio::test]
async fn a_page_is_drawn_once_loaded_before_anyone_goes_there() {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    static DRAWN: AtomicUsize = AtomicUsize::new(0);
    let other = Fake::new(|_| {
        DRAWN.fetch_add(1, Relaxed);
        Ok(json!({ "type": "text", "text": "other" }))
    });
    let mut s = shell_over(
        &[("items", items_view()), ("other", other)],
        FakeLauncher::new(),
    );
    s.connected(catalogue(1, &[("items", 0), ("other", 1)]), Vec::new())
        .await;
    s.server(ServerMsg::Snapshot(snap("other", 1, &[]))).await;
    assert_eq!(DRAWN.load(Relaxed), 1);
}

/// A popup with a form and a button over a table; `esc` closes it.
fn popup_view() -> Fake {
    Fake::new(|i| {
        let table = json!({ "type": "table" });
        if i.state["open"] != json!(true) {
            return Ok(table);
        }
        Ok(
            json!({ "type": "overlay", "title": "Start a review", "child": table, "top":
            { "type": "form", "id": "start",
              "fields": [{ "key": "note", "label": "Note", "kind": "text" }],
              "submit": { "label": "Start", "action": "review.start" } } }),
        )
    })
    .keys(&[("o", ""), ("esc", ""), ("x", "")], |key, _| {
        Ok(match key {
            "o" => json!({ "state": { "open": true } }),
            "esc" => json!({ "state": { "open": false } }),
            _ => json!({ "action": "other" }),
        })
    })
}

async fn submitted() -> (Shell, RequestId) {
    let mut s = shell_over(&[("items", popup_view())], FakeLauncher::new());
    s.connected(catalogue(1, &[("items", 0)]), Vec::new()).await;
    s.server(ServerMsg::Snapshot(snap("items", 1, &[("a", "p")])))
        .await;
    s.command(Command::Key("o".into())).await;
    s.frame().await;
    s.take_outbox();
    s.command(submit()).await;
    let id = action_id(&s.take_outbox());
    (s, id)
}

fn submit() -> Command {
    Command::FormSubmit {
        form: "start".into(),
        action: "review.start".into(),
        args: Json::Null,
        progress: None,
    }
}

const STARTING: &str = "review.start: in progress…";

#[tokio::test]
async fn a_submitted_popup_takes_nothing_until_it_is_answered() {
    let (mut s, id) = submitted().await;
    let f = s.frame().await;
    assert_eq!(f.busy_forms["start"], STARTING);
    assert_eq!(f.progress.as_deref(), Some(STARTING));
    let typed = Command::FormSet {
        form: "start".into(),
        key: "note".into(),
        value: json!("late"),
    };
    let button = Command::Button(json!({ "action": "other" }));
    for c in [submit(), typed, button, Command::Key("x".into())] {
        s.command(c.clone()).await;
        assert_eq!(s.take_outbox(), [], "{c:?}");
    }
    assert_eq!(s.frame().await.forms["start"].get("note"), None);
    let error = vett_engine::PrimError::new(vett_engine::ErrKind::InvalidArgs, "no");
    s.server(respond(id, ActionOutcome::Failed { error })).await;
    let f = s.frame().await;
    assert!(f.busy_forms.is_empty() && f.progress.is_none(), "{f:?}");
    s.command(submit()).await;
    action_id(&s.take_outbox());
}

#[tokio::test]
async fn a_form_with_its_own_progress_text_says_it() {
    for (typed, wanted) in [("auto", "asking the agent…"), ("main", STARTING)] {
        let (mut s, id) = submitted().await;
        let error = vett_engine::PrimError::new(vett_engine::ErrKind::InvalidArgs, "no");
        s.server(respond(id, ActionOutcome::Failed { error })).await;
        s.command(Command::FormSet {
            form: "start".into(),
            key: "note".into(),
            value: json!(typed),
        })
        .await;
        s.command(Command::FormSubmit {
            form: "start".into(),
            action: "review.start".into(),
            args: Json::Null,
            progress: serde_json::from_value(
                json!({ "text": "asking the agent…", "when": { "note": "auto" } }),
            )
            .unwrap(),
        })
        .await;
        let f = s.frame().await;
        assert_eq!(f.busy_forms["start"], wanted);
        assert_eq!(f.progress.as_deref(), Some(wanted));
    }
}

#[tokio::test]
async fn esc_hides_a_busy_popup_and_the_progress_stays() {
    let (mut s, id) = submitted().await;
    s.frame().await;
    s.command(Command::Key("esc".into())).await;
    let f = s.frame().await;
    assert!(!body_text(&f).contains("Overlay"), "{f:?}");
    assert_eq!(f.progress.as_deref(), Some(STARTING));
    // The table under it works again.
    s.command(Command::Key("x".into())).await;
    action_id(&s.take_outbox());
    s.server(respond(id, ActionOutcome::Done { result: Json::Null }))
        .await;
    let f = s.frame().await;
    assert_eq!(f.progress.as_deref(), Some("other: in progress…"));
}

#[tokio::test]
async fn a_packages_own_command_shows_while_it_runs() {
    let mut s = shell().await;
    for (on, wanted) in [(true, Some("task.finish: in progress…")), (false, None)] {
        let title = "task.finish".into();
        s.view_event(ViewEvent::Running { title, on }).await;
        assert_eq!(s.frame().await.progress.as_deref(), wanted);
    }
}

#[tokio::test]
async fn a_page_that_failed_out_of_sight_says_so_when_opened() {
    let mut s = shell().await;
    let mut failed = snap("other", 1, &[]);
    failed.error = Some(vett_protocol::ModelError {
        message: "GitHub is down".into(),
        kind: None,
    });
    s.server(ServerMsg::Snapshot(failed)).await;
    assert_eq!(s.frame().await.table.error, None);
    s.command(Command::SelectTab("other".into())).await;
    let shown = s.frame().await.table.error.clone();
    assert_eq!(shown.as_deref(), Some("GitHub is down"));
}

#[tokio::test]
async fn the_wheel_does_nothing_on_an_empty_table_or_behind_a_question() {
    let views = gui(&[
        ("items", items_view()),
        ("other", Fake::new(|_| Ok(json!({ "type": "table" })))),
    ]);
    let mut s = shell_with(Arc::new(Mutex::new(views))).await;
    s.server(ServerMsg::Snapshot(snap("other", 1, &[]))).await;
    s.command(Command::SelectTab("other".into())).await;
    s.command(Command::Wheel(1)).await;
    assert_eq!(s.frame().await.table.cursor, None);

    s.command(Command::SelectTab("items".into())).await;
    let before = s.frame().await.table.cursor;
    s.command(Command::Key("P".into())).await;
    assert!(s.frame().await.overlay.is_some(), "the projects dialog");
    s.command(Command::Wheel(1)).await;
    assert_eq!(s.frame().await.table.cursor, before);
}

#[tokio::test]
async fn the_same_keys_lead_to_the_same_page_as_in_the_terminal() {
    use vett_view::testing::{WALKS, walk_tabs, walk_views};
    // The search field is a text field here, which keeps its keys from the shell.
    for (keys, page) in WALKS.iter().filter(|(keys, _)| !keys.contains(&"/")) {
        let views = Arc::new(Mutex::new(walk_views(Surface::Gui)));
        let mut s = Shell::new(factory(views), FakeLauncher::new());
        s.connected(walk_tabs(), Vec::new()).await;
        for k in *keys {
            s.command(Command::Key((*k).into())).await;
        }
        assert_eq!(s.active(), Some(&TabId::from(*page)), "{keys:?}");
        // The switcher's highlight is that page, and a click there is the same.
        let pages = s.frame().await.pages.clone();
        if !pages.pages.is_empty() {
            assert_eq!(pages.pages[pages.shown].0.0, *page, "{keys:?}");
            for (i, (id, _)) in pages.pages.iter().enumerate() {
                s.command(Command::SelectTab(id.clone())).await;
                assert_eq!(s.frame().await.pages.shown, i, "{keys:?}");
            }
        }
    }
}

/// A daemon whose packages list pages but never draw one or answer a key.
async fn stuck_daemon(listener: tokio::net::UnixListener, asked: Arc<Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let pages = ["work", "runs", "drafts", "alone", "panels", "more"];
    let tabs: Json = pages
        .map(|p| (p.to_owned(), json!({})))
        .into_iter()
        .collect();
    let packages = json!({ "generation": 1, "packages": [{
        "name": "p", "version": "1.0.0", "state": "running", "tabs": tabs, "bindings": {} }] });
    let body = packages.to_string();
    let mut open = Vec::new();
    loop {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut head = vec![0; 4096];
        let n = stream.read(&mut head).await.unwrap();
        let first = String::from_utf8_lossy(&head[..n]);
        if first
            .lines()
            .next()
            .is_some_and(|l| l.contains("/packages HTTP"))
        {
            let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length:";
            let answer = format!("{head} {}\r\n\r\n{body}", body.len());
            stream.write_all(answer.as_bytes()).await.unwrap();
        } else {
            asked.lock().unwrap().push(first.into_owned());
            open.push(stream);
        }
    }
}

#[tokio::test]
async fn pages_turn_while_a_package_is_stuck() {
    let private = std::os::unix::fs::PermissionsExt::from_mode(0o700);
    let home = tempfile::Builder::new().permissions(private).tempdir();
    let home = home.unwrap();
    let socket = home.path().join("s");
    let listener = tokio::net::UnixListener::bind(&socket).unwrap();
    let asked = Arc::default();
    tokio::spawn(stuck_daemon(listener, Arc::clone(&asked)));
    let client = vett_client::Client::new(&socket);
    let (remote, _events) = vett_view::Remote::new(client, Surface::Gui);
    let host: HostFactory = Arc::new(move || {
        let remote = remote.clone();
        Box::pin(
            async move { vett_view::ViewHost::with_source(Surface::Gui, remote.source().await) },
        )
    });
    let turning = async {
        let mut s = Shell::new(host, FakeLauncher::new());
        s.connected(vett_view::testing::walk_tabs(), Vec::new())
            .await;
        for (command, page, shown) in [
            (Command::Key("]".into()), "runs", 1),
            (Command::SelectTab("drafts".into()), "drafts", 2),
            (Command::Key("]".into()), "alone", 0),
            (Command::Key("ctrl+1".into()), "work", 0),
        ] {
            s.command(command).await;
            let f = s.frame().await;
            assert_eq!(f.active, Some(page.into()));
            assert_eq!(f.pages.shown, shown, "{page}");
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), turning)
        .await
        .expect("nothing waits for the package");
    let asked = asked.lock().unwrap();
    assert!(asked.iter().any(|a| a.contains("/render")), "{asked:?}");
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
        projects: vec!["vett".into(), "web".into()],
        groups,
    }
}

#[tokio::test]
async fn a_group_is_focused_and_followed() {
    let mut s = shell().await;
    s.view_event(know(vec![group("1", "Work", &["vett"])]))
        .await;
    s.command(Command::OpenFocus).await;
    s.command(Command::Key("enter".into())).await;
    let f = s.frame().await;
    assert_eq!((f.overlay, f.focus), (None, vec!["vett".to_owned()]));
    assert_eq!(f.focus_group.as_deref(), Some("Work"));
    // Another window renames it and gives it another project.
    s.view_event(know(vec![group("1", "Job", &["vett", "web"])]))
        .await;
    let f = s.frame().await;
    assert_eq!(f.focus, ["vett", "web"]);
    assert_eq!(f.focus_group.as_deref(), Some("Job"));
    assert_eq!(s.view("items").unwrap().focus(), ["vett", "web"]);
    // Deleted: its projects stay.
    s.view_event(know(Vec::new())).await;
    let f = s.frame().await;
    assert_eq!((f.focus.len(), f.focus_group), (2, None));
}

#[tokio::test]
async fn the_header_and_a_click_choose_a_group_too() {
    let mut s = shell().await;
    s.view_event(know(vec![
        group("1", "Work", &["vett"]),
        group("2", "Empty", &[]),
    ]))
    .await;
    s.command(Command::FocusGroup("1".into())).await;
    assert_eq!(s.frame().await.focus, ["vett"]);
    s.command(Command::FocusGroup("2".into())).await;
    assert_eq!(s.frame().await.focus, ["vett"], "it would mean everything");
    s.command(Command::SetFocus(vec!["web".into()])).await;
    assert_eq!(s.frame().await.focus_group, None);
    s.command(Command::Key("F".into())).await;
    s.command(Command::PickFocus(2)).await;
    let Some(Overlay::Focus(d)) = s.frame().await.overlay else {
        panic!("still open")
    };
    assert_eq!(d.cursor(), 2);
    s.command(Command::PickFocus(0)).await;
    let f = s.frame().await;
    assert_eq!((f.overlay, f.focus_group), (None, Some("Work".into())));
}

#[tokio::test]
async fn changing_a_group_keeps_the_dialog_and_shows_why_it_failed() {
    let mut s = shell().await;
    s.view_event(know(vec![group("1", "Work", &["vett"])]))
        .await;
    for k in ["F", "r"] {
        s.command(Command::Key(k.into())).await;
    }
    s.command(Command::GroupName("Job".into())).await;
    s.command(Command::Key("enter".into())).await;
    let f = s.frame().await;
    assert!(matches!(f.overlay, Some(Overlay::Focus(_))));
    let shows = |s: &Shell, t: &str| s.toasts().iter().any(|x| x.text.contains(t));
    assert!(shows(&s, "not connected"), "this shell has no daemon");
    s.view_event(ViewEvent::GroupFailed("the name is taken".into()))
        .await;
    assert!(shows(&s, "the name is taken"));
    // The open dialog follows the daemon.
    s.view_event(know(vec![group("1", "Job", &["vett"])])).await;
    let Some(Overlay::Focus(d)) = s.frame().await.overlay else {
        panic!("still open")
    };
    assert_eq!(d.on_group().unwrap().name, "Job");
}
