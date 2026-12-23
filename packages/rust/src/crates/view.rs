//! Both surfaces' views and keys: the table of crates and the details of one.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    self as ui, Model, TableOpts, ViewState, block, button, command, detail_open, nothing, on_row,
    pair, s, truthy,
};

use super::TAB;

pub(super) fn commands() -> Vec<Command> {
    [
        (
            "inspect",
            "enter",
            "inspect",
            "show or hide the crate's details",
            true,
        ),
        ("close", "esc", "close", "close the detail pane", false),
        ("editor", "e", "edit", "open the crate in the editor", true),
        (
            "terminal",
            "t",
            "terminal",
            "open a terminal in the crate",
            true,
        ),
        ("copy_path", "y", "copy path", "copy the crate's path", true),
    ]
    .into_iter()
    .map(|(name, key, short, help, on_item)| command(TAB, name, key, short, help, on_item))
    .collect()
}

fn detail(r: Option<&Value>) -> Value {
    let Some(r) = r else {
        return block(Some("Crate"), nothing("no crate selected"), None);
    };
    let tone = truthy(&r["broken"]).then_some("danger");
    let pairs = vec![
        pair("project", s(&r["project"]), None),
        pair("version", s(&r["version"]), None),
        pair("location", s(&r["location"]), None),
        pair("path", s(&r["path"]), None),
        pair("description", s(&r["description"]), tone),
    ];
    let name = match s(&r["crate"]) {
        name if name.is_empty() => s(&r["location"]),
        name => name,
    };
    block(Some(&format!("Crate: {name}")), ui::kv(pairs), None)
}

fn launch(kind: &str, r: &Value) -> Value {
    json!({ "launch": { "kind": kind, "path": s(&r["path"]) } })
}

/// What the highlighted crate can do (desktop).
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    ui::toolbar(vec![
        button("Editor", launch("editor", r)),
        button("Terminal", launch("terminal", r)),
        button("Copy path", ui::copy(&s(&r["path"]))),
    ])
}

pub(super) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let table = ui::table(
        &ui::empty_text(model, "no crates: no registered project has a Cargo.toml"),
        TableOpts {
            align: gui.then_some("left"),
            columns: ui::beside_detail(view, detail_open(view), &["project", "crate"]),
            ..TableOpts::default()
        },
    );
    ui::prune(ui::page(ui::Page {
        item_hints: (!gui).then(|| model.focused().is_some()),
        header: Some(ui::counts(model, &[("broken", "Unreadable", "danger")])),
        main: block(Some(&ui::title(model, model.query())), table, None),
        actions: if gui { actions(view) } else { None },
        detail: detail_open(view).then(|| detail(model.focused())),
        ..ui::Page::default()
    }))
}

pub(super) fn run_command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    let effects = match name {
        "inspect" => ViewState::of(view).set(json!({ "detail": !detail_open(view) })),
        "close" => ui::dismiss(view, detail_open(view)),
        "editor" | "terminal" => on_row(view, "crate", |r| launch(name, r)),
        "copy_path" => on_row(view, "crate", |r| ui::copy(&s(&r["path"]))),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    };
    Ok(ui::prune(effects))
}
