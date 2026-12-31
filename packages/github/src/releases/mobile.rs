//! The page on a phone.

use vett_sdk::protocol::ViewContext;
use vett_ui::{Model, Phone, button, cards, copy, empty_text, link, merge, s, toolbar};

use serde_json::{Value, json};

use super::view;
use crate::issues::mobile::page;
use crate::milestones::open_only;

fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut items = view::buttons(view);
    let made = view::released(view, &s(&r["id"]));
    if !made.is_empty() {
        items.insert(0, link("Open draft release", made));
    }
    items.push(button("Copy URL", copy(&s(&r["url"]))));
    toolbar(items)
}

pub(super) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    page(
        view,
        Phone {
            header: Some(view::header(model)),
            toolbar: toolbar(vec![open_only(view)]),
            main: merge(
                cards(
                    &empty_text(model, "no milestones: the Milestones page creates one"),
                    "title",
                    &[&["counts"], &["due_day", "state", "project"]],
                ),
                json!({ "show_tags": false }),
            ),
            detail: Some(view::detail(view)),
            actions: actions(view),
            // Each form says which milestone it is for.
            wizard: view::wizard(view),
        },
    )
}
