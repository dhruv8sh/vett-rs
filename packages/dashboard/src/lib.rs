//! The dashboard: one row per registered project with its work in flight, and
//! what agents cost.

mod costs;
mod gui;
mod mobile;
mod model;
mod tui;
mod view;

pub use costs::Costs;
use serde_json::{Map, Value};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::tui::Cells;
use vett_sdk::{Host, Package, Parts, egui};
use vett_ui::{Model, on_phone};

const TAB: &str = "projects";

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

pub struct Dashboard;

pub fn package() -> Parts {
    Parts::new()
        .with(&[TAB], &["register_project", "remove_project"], Dashboard)
        .with(&["costs"], &[], Costs)
}

fn known(tab: &str) -> Result<(), Error> {
    if tab == TAB {
        Ok(())
    } else {
        Err(Error::new("unknown_method", format!("no tab `{tab}`")))
    }
}

fn unknown_component(id: &str) -> Error {
    Error::new("unknown_method", format!("no component `{id}`"))
}

impl Package for Dashboard {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        let mut tabs = Map::new();
        tabs.insert(TAB.into(), model::tab());
        Ok(Declaration {
            tabs,
            commands: view::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        known(tab)?;
        model::source(host)
    }

    fn summary(&self, host: &Host, tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        known(tab)?;
        Ok(model::summary(host, &rows))
    }

    fn action(
        &self,
        host: &Host,
        tab: &str,
        action: &str,
        rows: Vec<Value>,
        args: Value,
        _dry_run: bool,
    ) -> Result<Value, Error> {
        known(tab)?;
        model::action(host, action, &rows, &args)
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        known(&view.tab)?;
        if on_phone(&view) {
            return Ok(mobile::render(&view));
        }
        Ok(view::render(&view))
    }

    fn component(
        &self,
        _host: &Host,
        id: &str,
        view: &ViewContext,
        ui: &mut egui::Ui,
    ) -> Result<Value, Error> {
        known(&view.tab)?;
        let model = Model::of(view);
        match id {
            view::CARDS if on_phone(view) => gui::phone_cards(ui, &view::cards(model)),
            view::CARDS => gui::cards(ui, &view::cards(model)),
            view::COST => gui::cost(ui, &view::days(model), on_phone(view)),
            _ => return Err(unknown_component(id)),
        }
        Ok(Value::Null)
    }

    fn cells(
        &self,
        _host: &Host,
        id: &str,
        view: &ViewContext,
        cells: &mut Cells<'_>,
    ) -> Result<Value, Error> {
        known(&view.tab)?;
        match id {
            view::CARDS => tui::cards(cells, &view::cards(Model::of(view))),
            _ => return Err(unknown_component(id)),
        }
        Ok(Value::Null)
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

    fn action_result(
        &self,
        _host: &Host,
        view: ViewContext,
        result: Value,
    ) -> Result<Value, Error> {
        known(&view.tab)?;
        Ok(view::action_result(&view, &result))
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        model::invoke(host, function, &args)
    }
}
