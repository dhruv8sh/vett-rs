//! Reviews: pull requests waiting for your review (`reviews`), and the review agents' runs
//! (`review_runs`) with their drafts to post.

mod actions;
mod keys;
mod rows;
mod tabs;
mod view;

use serde_json::Value;
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

pub const REQUESTS: &str = "reviews";
pub const RUNS: &str = "review_runs";

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

pub struct Reviews;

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
            REQUESTS => rows::requests(host),
            RUNS => rows::runs(host),
            other => Err(unknown(format!("no tab `{other}`"))),
        }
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
            .map(vett_pkg_ui::prune)
            .ok_or_else(|| unknown(format!("no command `{command}` on `{}`", view.tab)))
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        actions::exported(host, function, &args)
    }
}

fn unknown(message: String) -> Error {
    Error::new("unknown_method", message)
}
