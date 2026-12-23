//! What agent calls cost, by project, action, day and model.

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};
use vett_ui::{Model, TableOpts, block, column, field};

const TAB: &str = "costs";

pub struct Costs;

fn tab() -> Value {
    json!({
        "title": "Costs",
        "position": 11,
        "key": "id",
        "fields": [field("id", "text", json!({ "text": true }))],
        "columns": [column("id", "id", None)],
    })
}

impl Package for Costs {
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
            &vett_ui::empty_text(model, "no agent calls yet"),
            TableOpts::default(),
        );
        Ok(vett_ui::prune(block(
            Some(&vett_ui::title(model, "")),
            table,
            None,
        )))
    }
}
