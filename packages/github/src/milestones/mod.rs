//! Milestones of every registered repository (`milestones`) and the issues and pull requests
//! of the open ones (`milestone_items`).

mod actions;
mod commands;
mod gui;
mod mobile;
mod tabs;
mod tui;
mod view;

pub(crate) use actions::{draft_or_create, given, item_action};
pub(crate) use mobile::open_only;
pub(crate) use tabs::{due_day, due_tone, project_names, styles};
pub(crate) use view::{LABELS, item_fields, label_field};

use serde_json::{Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::tui::Cells;
use vett_sdk::{Host, Package, egui};
use vett_ui::Model;

use crate::notes::Notes;

const MILESTONES: &str = "milestones";
const ITEMS: &str = "items";

#[derive(Default)]
pub struct Milestones {
    /// What the last load of each page could not get.
    notes: [Notes; 2],
}

impl Milestones {
    fn notes(&self, tab: &str) -> &Notes {
        &self.notes[usize::from(tab == ITEMS)]
    }
}

impl Package for Milestones {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: tabs::tabs(),
            commands: commands::declared(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        match tab {
            MILESTONES => tabs::milestones(host, self.notes(tab)),
            ITEMS => tabs::items(host, self.notes(tab)),
            _ => Err(unknown(format!("no tab `{tab}`"))),
        }
    }

    fn summary(&self, host: &Host, tab: &str, _rows: Vec<Value>) -> Result<Value, Error> {
        let mut out = match tab {
            MILESTONES => tabs::summary(host),
            _ => json!({}),
        };
        out["notes"] = self.notes(tab).get();
        Ok(out)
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
        actions::run(host, tab, action, &rows, &args)
    }

    fn action_result(
        &self,
        _host: &Host,
        view: ViewContext,
        result: Value,
    ) -> Result<Value, Error> {
        Ok(vett_ui::draft_result(
            &view,
            &result,
            "issue",
            view::CONFIRM,
        ))
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        actions::invoke(host, function, &args)
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        view::render(&view).ok_or_else(|| unknown(format!("tab `{}` has no view", view.tab)))
    }

    fn component(
        &self,
        _host: &Host,
        id: &str,
        view: &ViewContext,
        ui: &mut egui::Ui,
    ) -> Result<Value, Error> {
        if let Some(p) = shown(id, view)? {
            gui::draw(ui, &p, vett_ui::on_phone(view));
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
        if let Some(p) = shown(id, view)? {
            tui::draw(cells, &p);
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
        commands::run(&view, command)
            .ok_or_else(|| unknown(format!("no command `{command}` on `{}`", view.tab)))
    }
}

/// What component `id` shows: nothing without a highlighted milestone.
fn shown(id: &str, view: &ViewContext) -> Result<Option<view::Progress>, Error> {
    if (view.tab.as_str(), id) != (MILESTONES, view::PROGRESS) {
        return Err(unknown(format!("no component `{id}` on `{}`", view.tab)));
    }
    Ok(Model::of(view).focused().map(view::progress))
}

fn unknown(message: String) -> Error {
    Error::new("unknown_method", message)
}
