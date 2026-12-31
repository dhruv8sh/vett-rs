//! Failed, flaky and slow tests of the registered projects, from the `JUnit` reports
//! nextest writes.
//!
//! The output of vett's own builds is not read: a build is any command, its log mixes both
//! streams of every test, and a test may print lines that look like results.

mod config;
mod junit;
mod mobile;
mod model;
mod view;

use serde_json::{Map, Value};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

const TAB: &str = "tests";

pub struct Tests;

fn known(tab: &str) -> Result<(), Error> {
    if tab == TAB {
        Ok(())
    } else {
        Err(Error::new("unknown_method", format!("no tab `{tab}`")))
    }
}

impl Package for Tests {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), model::tab())]),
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
        model::summary(host, &rows)
    }

    fn action(
        &self,
        host: &Host,
        tab: &str,
        action: &str,
        rows: Vec<Value>,
        _args: Value,
        dry_run: bool,
    ) -> Result<Value, Error> {
        known(tab)?;
        model::action(host, action, &rows, dry_run)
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
        view::command(command, &view)
    }
}
