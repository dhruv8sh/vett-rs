//! The `tasks` package: tasks of every registered project, most urgent first.

mod mobile;
mod model;
mod views;
mod workflow;

use serde_json::{Map, Value};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

/// The package's `package.ron`, as vett installs it.
pub const MANIFEST: &str = include_str!("../package.ron");

pub struct Tasks;

impl Package for Tasks {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([("tasks".to_owned(), model::tab())]),
            commands: views::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        match tab {
            "tasks" => model::source(host),
            _ => Err(Error::new("unknown_method", format!("no tab `{tab}`"))),
        }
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
        args: Value,
        _dry_run: bool,
    ) -> Result<Value, Error> {
        model::action(host, action, &rows, &args)
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        if vett_ui::on_phone(&view) {
            return Ok(mobile::render(&view));
        }
        Ok(views::render(&view))
    }

    fn command(
        &self,
        _host: &Host,
        command: &str,
        args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        views::command(command, &args, &view)
    }

    fn action_result(
        &self,
        _host: &Host,
        view: ViewContext,
        result: Value,
    ) -> Result<Value, Error> {
        if let Some(launched) = views::launched(&view, &result) {
            return Ok(launched);
        }
        if let Some(closed) = mobile::deleted(&view, &result) {
            return Ok(closed);
        }
        // The toast says that it was created; the pick is worth saying too.
        let made = &result["value"];
        if result["action"] == "create"
            && result["ok"] == true
            && made["suggested_base"].is_object()
        {
            return Ok(vett_ui::notify(vett_ui::task_created(made)));
        }
        Ok(vett_ui::draft_result(
            &view,
            &result,
            "open_pr",
            views::CONFIRM,
        ))
    }

    fn invoke(&self, host: &Host, function: &str, args: Value) -> Result<Value, Error> {
        model::invoke(host, function, &args)
    }
}
