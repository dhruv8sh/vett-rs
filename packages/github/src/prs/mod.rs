//! The `prs` package: open pull requests across registered projects, yours first.

pub(crate) mod mobile;
pub(crate) mod model;
mod views;

pub(crate) use model::action;
pub(crate) use views::{assign_fields, comment_fields};

use std::sync::Arc;

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

use crate::notes::Notes;
use crate::train::{self, Store};
use crate::{filters, merge_method};

#[derive(Default)]
pub struct Prs {
    /// Where `train` puts pull requests.
    train: Arc<Store>,
    notes: Notes,
}

impl Prs {
    pub(crate) fn new(train: Arc<Store>) -> Self {
        Self {
            train,
            notes: Notes::default(),
        }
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
            "prs" => model::source(host, &self.notes),
            _ => Err(Error::new("unknown_method", format!("no tab `{tab}`"))),
        }
    }

    fn summary(&self, host: &Host, _tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        Ok(json!({
            "filters": filters::values(&views::FILTERS, &rows),
            "notes": self.notes.get(),
            "methods": merge_method::summary(host, &rows),
        }))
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
        Ok(if vett_ui::on_phone(&view) {
            mobile::render(&view)
        } else {
            views::render(&view)
        })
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
