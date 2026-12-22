//! Milestones of every registered repository (`milestones`) and the issues and pull requests
//! of the open ones (`milestone_items`).

mod actions;
mod commands;
mod tabs;
mod view;

use serde_json::Value;
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

const MILESTONES: &str = "milestones";
const ITEMS: &str = "milestone_items";

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

pub struct Milestones;

impl Package for Milestones {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: tabs::tabs(),
            commands: commands::declared(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        match tab {
            MILESTONES => tabs::milestones(host),
            ITEMS => tabs::items(host),
            _ => Err(unknown(format!("no tab `{tab}`"))),
        }
    }

    fn summary(&self, host: &Host, tab: &str, _rows: Vec<Value>) -> Result<Value, Error> {
        Ok(match tab {
            MILESTONES => tabs::summary(host),
            _ => Value::Null,
        })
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

    fn action_result(
        &self,
        _host: &Host,
        view: ViewContext,
        result: Value,
    ) -> Result<Value, Error> {
        Ok(vett_ui::draft_result(
            &view,
            &result,
            "issue",
            view::CONFIRM,
        ))
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        actions::invoke(host, function, &args)
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        view::render(&view).ok_or_else(|| unknown(format!("tab `{}` has no view", view.tab)))
    }

    fn command(
        &self,
        _host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        commands::run(&view, command)
            .ok_or_else(|| unknown(format!("no command `{command}` on `{}`", view.tab)))
    }
}

fn unknown(message: String) -> Error {
    Error::new("unknown_method", message)
}
