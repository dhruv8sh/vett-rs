//! The `prs` package: open pull requests across registered projects, yours first.

pub(crate) mod model;
mod views;

pub(crate) use model::action;
pub(crate) use views::{assign_fields, comment_fields};

use std::sync::Arc;

use serde_json::{Map, Value};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

use crate::train::{self, Store};

#[derive(Default)]
pub struct Prs {
    /// Where `train` puts pull requests.
    train: Arc<Store>,
}

impl Prs {
    pub(crate) fn new(train: Arc<Store>) -> Self {
        Self { train }
    }
}

impl Package for Prs {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([("prs".to_owned(), model::tab())]),
            commands: views::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, tab: &str) -> Result<Vec<Value>, Error> {
        match tab {
            "prs" => model::source(host),
            _ => Err(Error::new("unknown_method", format!("no tab `{tab}`"))),
        }
    }

    fn action(
        &self,
        host: &Host,
        _tab: &str,
        action: &str,
        rows: Vec<Value>,
        args: Value,
        dry_run: bool,
    ) -> Result<Value, Error> {
        if action == "train" {
            return train::add(host, &self.train, &rows, dry_run);
        }
        model::action(host, action, &rows, &args)
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        Ok(views::render(&view))
    }

    fn command(
        &self,
        _host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        views::command(command, &view)
    }
}
