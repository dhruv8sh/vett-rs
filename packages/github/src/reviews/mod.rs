//! Reviews: pull requests waiting for your review (`requests`), the review agents' runs
//! (`runs`), and the drafts they left for you to post (`drafts`).

mod actions;
mod keys;
mod mobile;
mod rows;
mod tabs;
mod view;

use serde_json::{Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

use crate::notes::Notes;

pub const REQUESTS: &str = "requests";
pub const RUNS: &str = "runs";
pub const DRAFTS: &str = "drafts";

#[derive(Default)]
pub struct Reviews {
    /// What the last load of each page could not get.
    notes: [Notes; 3],
}

impl Reviews {
    fn notes(&self, tab: &str) -> &Notes {
        let at = [REQUESTS, RUNS, DRAFTS].iter().position(|t| *t == tab);
        &self.notes[at.unwrap_or(0)]
    }
}

impl Package for Reviews {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: tabs::tabs(),
            commands: keys::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        match tab {
            REQUESTS => rows::requests(host, self.notes(tab)),
            RUNS => rows::runs(host, self.notes(tab)),
            DRAFTS => rows::drafts(host, self.notes(tab)),
            other => Err(unknown(format!("no tab `{other}`"))),
        }
    }

    fn summary(&self, _host: &Host, tab: &str, _rows: Vec<Value>) -> Result<Value, Error> {
        Ok(json!({ "notes": self.notes(tab).get() }))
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

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        match view.tab.as_str() {
            REQUESTS => Ok(view::requests(&view)),
            RUNS => Ok(view::runs(&view)),
            DRAFTS => Ok(view::drafts(&view)),
            other => Err(unknown(format!("no tab `{other}`"))),
        }
    }

    fn command(
        &self,
        _host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        keys::run(command, &view)
            .map(vett_ui::prune)
            .ok_or_else(|| unknown(format!("no command `{command}` on `{}`", view.tab)))
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        actions::exported(host, function, &args)
    }
}

fn unknown(message: String) -> Error {
    Error::new("unknown_method", message)
}
