//! Stacks: open pull requests that build on each other.

mod chain;
mod mobile;
mod model;
mod view;

use std::sync::{Mutex, PoisonError};

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

use crate::merge_method;

const TAB: &str = "stacks";

#[derive(Default)]
pub struct Stacks {
    /// What the last `source` could not read, for the `summary` that follows it.
    problems: Mutex<Vec<String>>,
}

impl Package for Stacks {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), model::tab())]),
            commands: view::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, _tab: &str) -> Result<Vec<Value>, Error> {
        let (rows, problems) = model::source(host)?;
        *self.problems.lock().unwrap_or_else(PoisonError::into_inner) = problems;
        Ok(rows)
    }

    fn summary(&self, host: &Host, _tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        let problems = self.problems.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(json!({ "problems": *problems, "methods": merge_method::summary(host, &rows) }))
    }

    fn action(
        &self,
        host: &Host,
        _tab: &str,
        action: &str,
        rows: Vec<Value>,
        args: Value,
        dry_run: bool,
    ) -> Result<Value, Error> {
        model::action(host, action, &rows, &args, dry_run)
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        Ok(if vett_ui::on_phone(&view) {
            mobile::render(&view)
        } else {
            view::render(&view)
        })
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
