//! Releases: what a milestone still needs, its notes and its draft release (`releases`).

mod actions;
mod commands;
mod mobile;
mod rows;
mod view;

use serde_json::{Map, Value};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

pub(crate) use commands::show_items;

const TAB: &str = "releases";

pub struct Releases;

impl Package for Releases {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), rows::tab())]),
            commands: commands::declared(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, _tab: &str) -> Result<Vec<Value>, Error> {
        rows::source(host)
    }

    fn summary(&self, host: &Host, _tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        Ok(rows::summary(host, &rows))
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
        actions::run(host, action, &rows, &args)
    }

    fn action_result(
        &self,
        _host: &Host,
        view: ViewContext,
        result: Value,
    ) -> Result<Value, Error> {
        Ok(actions::ended(&view, &result))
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
        commands::run(&view, command)
            .ok_or_else(|| unknown(format!("no command `{command}` on `{TAB}`")))
    }
}

fn unknown(message: String) -> Error {
    Error::new("unknown_method", message)
}
