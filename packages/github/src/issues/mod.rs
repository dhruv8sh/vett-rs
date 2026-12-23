//! Open issues of the registered projects, in a milestone or not, and what can start now.

mod model;
mod view;

use std::sync::{Mutex, PoisonError};

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

const TAB: &str = "issues";

#[derive(Default)]
pub struct Issues {
    /// What the last load could not get; `summary`, which follows it, gives it to the views.
    notes: Mutex<Vec<String>>,
}

impl Package for Issues {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), model::tab())]),
            commands: view::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, _tab: &str) -> Result<Vec<Value>, Error> {
        let (rows, notes) = model::source(host)?;
        *self.notes.lock().unwrap_or_else(PoisonError::into_inner) = notes;
        Ok(rows)
    }

    fn summary(&self, host: &Host, _tab: &str, _rows: Vec<Value>) -> Result<Value, Error> {
        let mut projects: Vec<String> = crate::milestones::project_names(host)?
            .into_values()
            .collect();
        projects.sort();
        projects.dedup();
        let notes = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(json!({ "projects": projects, "notes": *notes }))
    }

    fn action(
        &self,
        host: &Host,
        _tab: &str,
        action: &str,
        rows: Vec<Value>,
        args: Value,
        _dry_run: bool,
    ) -> Result<Value, Error> {
        model::action(host, action, &rows, &args)
    }

    fn action_result(
        &self,
        _host: &Host,
        view: ViewContext,
        result: Value,
    ) -> Result<Value, Error> {
        Ok(vett_ui::draft_result(&view, &result, "new", view::CONFIRM))
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        Ok(view::render(&view))
    }

    fn command(
        &self,
        _host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        view::command(command, &view)
    }
}
