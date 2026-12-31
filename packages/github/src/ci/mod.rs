//! Recent GitHub Actions runs of every project: what fails, in which step, and the end of its
//! log.

mod mobile;
mod model;
mod view;

use serde_json::{Map, Value};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

const TAB: &str = "ci";

pub struct Ci;

impl Package for Ci {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), model::tab())]),
            commands: view::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, _tab: &str) -> Result<Vec<Value>, Error> {
        model::source(host)
    }

    fn summary(&self, host: &Host, _tab: &str, _rows: Vec<Value>) -> Result<Value, Error> {
        Ok(model::summary(host))
    }

    fn action(
        &self,
        host: &Host,
        _tab: &str,
        action: &str,
        rows: Vec<Value>,
        _args: Value,
        _dry_run: bool,
    ) -> Result<Value, Error> {
        model::action(host, action, &rows)
    }

    fn action_result(
        &self,
        _host: &Host,
        view: ViewContext,
        result: Value,
    ) -> Result<Value, Error> {
        Ok(view::action_result(&view, &result))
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
        host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        view::command(host, command, &view)
    }
}
