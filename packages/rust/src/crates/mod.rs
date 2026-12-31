//! The crates of every registered project, from their `Cargo.toml` files.

mod gui;
mod manifest;
mod mobile;
mod tui;
mod view;

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::tui::Cells;
use vett_sdk::{Host, Package, egui};
use vett_ui::{Model, column, field, rule, s};

use manifest::Found;

const TAB: &str = "crates";

/// More `Cargo.toml` files than any set of projects should have.
const MOST: u32 = 10_000;

pub struct Crates;

fn known(tab: &str) -> Result<(), Error> {
    if tab == TAB {
        Ok(())
    } else {
        Err(Error::new("unknown_method", format!("no tab `{tab}`")))
    }
}

fn tab() -> Value {
    let text = |k: &str| field(k, "text", json!({ "text": true }));
    json!({
        "title": "Crates",
        "surfaces": vett_ui::EVERYWHERE,
        "icon": "box",
        "position": 75,
        "key": "id",
        "fields": [
            text("project"),
            text("crate"),
            text("version"),
            text("location"),
            text("description"),
            field("broken", "bool", json!({})),
            text("path"),
        ],
        "columns": [
            column("project", "project", None),
            column("crate", "crate", None),
            column("version", "version", Some(10)),
            column("location", "location", None),
            column("description", "description", None),
        ],
        "rules": [rule("broken", "Unreadable", "danger", "is:broken")],
        "refresh_every": "5m",
    })
}

fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let found = host.primitive(
        "fs.glob",
        json!({ "pattern": "**/Cargo.toml", "max": MOST }),
    )?;
    if found["truncated"] == true {
        eprintln!("the search stopped early: not every crate is listed");
    }
    let mut files = Vec::new();
    for m in found["matches"].as_array().into_iter().flatten() {
        let relative = s(&m["relative"]);
        if manifest::hidden(&relative) {
            continue;
        }
        let path = s(&m["path"]);
        match host.primitive("fs.read", json!({ "path": path })) {
            Ok(file) => files.push(Found {
                project: s(&m["project"]),
                text: s(&file["text"]),
                path,
                relative,
            }),
            // One unreadable file must not empty the tab.
            Err(e) => eprintln!("{path}: {e}"),
        }
    }
    Ok(manifest::rows(files))
}

/// The highlighted crate, for component `id`.
fn shown<'a>(id: &str, view: &'a ViewContext) -> Result<Option<&'a Value>, Error> {
    known(&view.tab)?;
    if id == view::CRATE {
        Ok(Model::of(view).focused())
    } else {
        Err(Error::new("unknown_method", format!("no component `{id}`")))
    }
}

impl Package for Crates {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), tab())]),
            commands: view::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        known(tab)?;
        source(host)
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        known(&view.tab)?;
        Ok(view::render(&view))
    }

    fn command(
        &self,
        _host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        known(&view.tab)?;
        view::run_command(command, &view)
    }

    fn component(
        &self,
        _host: &Host,
        id: &str,
        view: &ViewContext,
        ui: &mut egui::Ui,
    ) -> Result<Value, Error> {
        Ok(shown(id, view)?.map_or(Value::Null, |r| gui::draw(ui, r, vett_ui::on_phone(view))))
    }

    fn cells(
        &self,
        _host: &Host,
        id: &str,
        view: &ViewContext,
        cells: &mut Cells<'_>,
    ) -> Result<Value, Error> {
        if let Some(r) = shown(id, view)? {
            tui::draw(cells, r);
        }
        Ok(Value::Null)
    }
}
