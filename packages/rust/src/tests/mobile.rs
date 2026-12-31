//! The page on a phone: the results as cards, and one of them with its failure.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{self as ui, Model};

use super::view;

pub(super) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let none = view::no_results(model);
    let main = if none {
        view::setup(model)
    } else {
        let cards = ui::cards(
            &ui::empty_text(model, "no test results"),
            "card_name",
            &[
                &["card_outcome", "took", "written", "project"],
                &["crate", "card_from"],
            ],
        );
        // The outcome on the card says it.
        ui::merge(cards, json!({ "show_tags": false }))
    };
    ui::phone(
        view,
        ui::Phone {
            header: Some(view::header(model)),
            toolbar: (!none).then(|| view::toolbar(view)).flatten(),
            main,
            detail: model.focused().map(detail),
            actions: view::actions(view),
            wizard: None,
        },
    )
}

fn detail(r: &Value) -> Value {
    ui::block(
        Some(&ui::s(&r["test"])),
        ui::col(
            vec![
                ui::text(view::headline(r), view::tone(&ui::s(&r["outcome"]))),
                ui::text(view::origin(r), Some("muted")),
                ui::text(view::failure(r), None),
            ],
            Vec::new(),
        ),
        None,
    )
}
