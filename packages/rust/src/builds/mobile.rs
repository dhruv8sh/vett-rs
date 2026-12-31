//! The page on a phone: the builds as cards, and one of them with what can be done with it.
//! A terminal opens on the computer, so it is not here.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui as ui;

use super::view;

pub(super) fn render(view: &ViewContext) -> Value {
    let model = ui::Model::of(view);
    let cards = ui::cards(
        &ui::empty_text(model, "no builds yet: New build… starts one"),
        "command",
        &[
            &["card_state", "took", "when"],
            &["project", "where", "note"],
        ],
    );
    ui::phone(
        view,
        ui::Phone {
            header: Some(ui::counts_noted(model, &view::RULES)),
            toolbar: toolbar(view),
            // The state on the card says it.
            main: ui::merge(cards, json!({ "show_tags": false })),
            detail: model.focused().map(detail),
            actions: view::actions(view),
            wizard: view::wizard(view),
        },
    )
}

fn toolbar(view: &ViewContext) -> Option<Value> {
    let model = ui::Model::of(view);
    let selected = model.selected();
    let n = selected.len();
    let mut items = Vec::new();
    if n > 0 {
        // One that has ended cannot be cancelled.
        if selected
            .iter()
            .all(|id| model.row(id).is_some_and(view::active))
        {
            items.push(ui::button(
                &format!("Cancel {n} selected…"),
                ui::open(view, "cancel", json!({ "reason": "" })),
            ));
        }
        items.push(ui::button(
            &format!("Run {n} again"),
            json!({ "action": "rerun", "rows": selected }),
        ));
    }
    items.push(ui::merge(
        ui::button("New build…", view::new_beside(view)),
        json!({ "variant": "primary" }),
    ));
    ui::toolbar(items)
}

fn detail(r: &Value) -> Value {
    ui::block(
        Some(&view::heading(r)),
        ui::col(vec![view::command_text(r), view::facts(r)], Vec::new()),
        None,
    )
}
