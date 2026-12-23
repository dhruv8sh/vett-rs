//! The merge train: pull requests to merge in order, each once it is ready.

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};
use vett_ui::{Model, TableOpts, block, column, field};

const TAB: &str = "train";

pub struct Train;

fn tab() -> Value {
    json!({
        "title": "Merge train",
        "position": 22,
        "key": "id",
        "fields": [field("id", "text", json!({ "text": true }))],
        "columns": [column("id", "id", None)],
    })
}

impl Package for Train {
    fn declare(&self, _config: Value) -> Result<Declaration, Error> {
        Ok(Declaration {
            tabs: Map::from_iter([(TAB.to_owned(), tab())]),
            ..Declaration::default()
        })
    }

    fn source(&self, _host: &Host, _tab: &str) -> Result<Vec<Value>, Error> {
        Ok(Vec::new())
    }

    fn render(&self, _host: &Host, view: ViewContext) -> Result<Value, Error> {
        let model = Model::of(&view);
        let table = vett_ui::table(
            &vett_ui::empty_text(model, "the merge train is empty"),
            TableOpts::default(),
        );
        Ok(vett_ui::prune(block(
            Some(&vett_ui::title(model, "")),
            table,
            None,
        )))
    }
}
