//! The `settings` package: every setting, globally and in each registered project, with its
//! value and where the value comes from.

mod mobile;
mod model;
mod view;

use std::sync::{Mutex, PoisonError};

use serde_json::{Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

const TAB: &str = "settings";

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

#[derive(Default)]
pub struct Settings {
    /// The projects whose settings the last `source` could not read, for the `summary` that
    /// follows it.
    notes: Mutex<Vec<String>>,
}

impl Package for Settings {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        let mut tabs = serde_json::Map::new();
        tabs.insert(TAB.into(), model::tab());
        Ok(Declaration {
            tabs,
            commands: view::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        if tab != TAB {
            return Err(Error::new("unknown_method", format!("no tab `{tab}`")));
        }
        let (rows, notes) = model::source(host)?;
        *self.notes.lock().unwrap_or_else(PoisonError::into_inner) = notes;
        Ok(rows)
    }

    fn summary(&self, _host: &Host, _tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        let mut out = model::summary(&rows);
        out["notes"] = json!(*self.notes.lock().unwrap_or_else(PoisonError::into_inner));
        Ok(out)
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
