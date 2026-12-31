//! The merge train: open pull requests in the order they are to be merged, one train per
//! repository. The first of each says whether it is ready, and merging it is always the
//! person's decision.

mod mobile;
mod model;
mod store;
mod view;

use std::sync::Arc;

use serde_json::{Map, Value};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};

pub(crate) use model::add;
pub(crate) use store::Store;

const TAB: &str = "train";

pub(crate) struct Train {
    store: Arc<Store>,
    listed: model::Listed,
}

impl Train {
    pub(crate) fn new(store: Arc<Store>) -> Self {
        Self {
            store,
            listed: model::Listed::default(),
        }
    }
}

impl Package for Train {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), model::tab())]),
            commands: view::commands(),
            ..Declaration::default()
        })
    }

    fn source(&self, host: &Host, _tab: &str) -> Result<Vec<Value>, Error> {
        model::source(host, &self.store, &self.listed)
    }

    fn summary(&self, _host: &Host, _tab: &str, rows: Vec<Value>) -> Result<Value, Error> {
        Ok(model::summary(&rows, self.store.damaged()))
    }

    fn action(
        &self,
        host: &Host,
        _tab: &str,
        action: &str,
        rows: Vec<Value>,
        _args: Value,
        dry_run: bool,
    ) -> Result<Value, Error> {
        model::action(host, &self.store, &self.listed, action, &rows, dry_run)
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
        _host: &Host,
        command: &str,
        _args: Value,
        view: ViewContext,
    ) -> Result<Value, Error> {
        view::command(command, &view)
    }
}
