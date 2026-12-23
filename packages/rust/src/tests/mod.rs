//! Test results: failing, flaky and slow tests.

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Declaration, Error, ViewContext};
use vett_sdk::{Host, Package};
use vett_ui::{Model, TableOpts, block, column, field};

const TAB: &str = "tests";

pub struct Tests;

fn tab() -> Value {
    json!({
        "title": "Tests",
        "position": 41,
        "key": "id",
        "fields": [field("id", "text", json!({ "text": true }))],
        "columns": [column("id", "id", None)],
    })
}

impl Package for Tests {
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
            &vett_ui::empty_text(model, "no test results"),
            TableOpts::default(),
        );
        Ok(vett_ui::prune(block(
            Some(&vett_ui::title(model, "")),
            table,
            None,
        )))
    }
}
