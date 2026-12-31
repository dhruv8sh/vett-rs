//! Worktrees of the registered projects, their agents and what can be removed.

mod mobile;
mod model;
mod view;

use serde_json::{Map, Value};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

const TAB: &str = "worktrees";

#[derive(Default)]
pub struct Worktrees {
    sizes: model::Sizes,
}

fn known(tab: &str) -> Result<(), Error> {
    if tab == TAB {
        Ok(())
    } else {
        Err(Error::new("unknown_method", format!("no tab `{tab}`")))
    }
}

impl Package for Worktrees {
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
        model::source(host, &self.sizes)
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
        model::action(host, &self.sizes, action, &rows, &args)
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

    fn action_result(
        &self,
        _host: &Host,
        view: ViewContext,
        result: Value,
    ) -> Result<Value, Error> {
        known(&view.tab)?;
        Ok(view::said(&view, &result))
    }
}
