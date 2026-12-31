//! The page on a phone.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{
    Model, Phone, button, col, copy, counts, empty, empty_text, phone, prune, s, toolbar,
};

use super::view::{RULES, actions, adder, facts, next_lines};
use crate::prs::mobile as shared;

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let mut header = vec![counts(model, &RULES)];
    header.extend(next_lines(view));
    let mut tools = vec![adder()];
    if !model.selected().is_empty() {
        let label = shared::counted("Remove from the train", model);
        tools.insert(0, button(&label, json!({ "action": "remove" })));
    }
    let none = empty_text(
        model,
        "the merge train is empty: a pull request's actions on the Pull requests page add it",
    );
    let r = model.focused();
    let lines: [&[&str]; 2] = [&["number", "place", "project", "updated"], &["state"]];
    prune(phone(
        view,
        Phone {
            header: Some(col(header, Vec::new())),
            toolbar: toolbar(tools),
            main: shared::plain_cards(&none, "title", &lines),
            detail: r.map(|r| {
                let facts = shared::facts(facts(r));
                shared::about(&s(&r["id"]), &s(&r["title"]), vec![facts])
            }),
            actions: r.and_then(|r| {
                let mut items = actions(view, r);
                if !empty(&r["url"]) {
                    items.push(button("Copy URL", copy(&s(&r["url"]))));
                }
                toolbar(items)
            }),
            ..Phone::default()
        },
    ))
}
