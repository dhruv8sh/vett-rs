//! The page on a phone.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{Model, Phone, button, col, copy, counts, empty, link, merge, phone, prune, s};

use super::view::{self, RULES, facts, no_stacks, on_prs, problems, reference, wizard};
use crate::prs::mobile as shared;

/// What `r`, the pull request of the open detail, can do.
fn actions(view: &ViewContext, r: &Value) -> Vec<Value> {
    let mut items = Vec::new();
    if empty(&r["no_merge"]) {
        let label = if empty(&r["below"]) {
            "Merge…"
        } else {
            "Merge with those below…"
        };
        items.push(merge(
            button(label, view::merge(view)),
            json!({ "variant": "primary" }),
        ));
    }
    items.push(button("Go to pull request", on_prs(r)));
    items.push(button("Copy URL", copy(&s(&r["url"]))));
    items.push(link("Open on GitHub", s(&r["url"])));
    items
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let problems = problems(model);
    let empty = no_stacks(model, problems.len());
    let mut header = vec![counts(model, &RULES)];
    header.extend(problems);
    let r = model.focused();
    // `chain` is the title behind its number, set in by its place in the stack.
    let lines: [&[&str]; 2] = [&["project", "updated", "author"], &["needs"]];
    prune(phone(
        view,
        Phone {
            header: Some(col(header, Vec::new())),
            main: shared::plain_cards(&empty, "chain", &lines),
            detail: r.map(|r| {
                let facts = shared::facts(facts(r));
                shared::about(&reference(r), &s(&r["title"]), vec![facts])
            }),
            actions: r.and_then(|r| shared::of_one(model, actions(view, r))),
            wizard: wizard(view).map(shared::sheet),
            ..Phone::default()
        },
    ))
}
