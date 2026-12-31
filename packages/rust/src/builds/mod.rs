//! The `builds` package: the build queue (queued and running) and recent finished builds.

mod mobile;
mod model;
pub(crate) mod view;

use serde_json::Value;
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

const TAB: &str = "builds";

pub struct Builds;

impl Package for Builds {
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
        model::source(host)
    }

    fn summary(&self, _host: &Host, _tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        Ok(model::summary(&rows))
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
        args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        view::command(command, &args, &view)
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        model::invoke(host, function, &args)
    }
}
