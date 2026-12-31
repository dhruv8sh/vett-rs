//! Open issues of the registered projects, in a milestone or not, and what can start now.

pub(crate) mod mobile;
mod model;
mod view;

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

use crate::notes::Notes;
use crate::{filters, issue_text};

const TAB: &str = "issues";

#[derive(Default)]
pub struct Issues {
    notes: Notes,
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
        self.notes.set(notes);
        Ok(rows)
    }

    fn summary(&self, host: &Host, _tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        let mut projects: Vec<String> = crate::milestones::project_names(host)?
            .into_values()
            .collect();
        projects.sort();
        projects.dedup();
        Ok(
            json!({ "projects": projects, "notes": self.notes.get(), "filters": filters::values(&view::MENUS, &rows) }),
        )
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
        if let Some(shown) = issue_text::action_result(&view, &result) {
            return Ok(shown);
        }
        Ok(vett_ui::draft_result(&view, &result, "new", view::CONFIRM))
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        Ok(view::render(&view))
    }

    fn command(
        &self,
        host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        view::command(host, command, &view)
    }
}
