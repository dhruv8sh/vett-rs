//! The page on a phone: the crates as cards, and one of them. The editor and terminal open on
//! the computer, so they are not here.

use serde_json::Value;
use vett_sdk::protocol::ViewContext;
use vett_ui::{self as ui, Model, button, s};

use super::view;

pub(super) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let copy = |r: &Value| ui::toolbar(vec![button("Copy path", ui::copy(&s(&r["path"])))]);
    ui::phone(
        view,
        ui::Phone {
            header: Some(ui::counts(model, &view::RULES)),
            main: ui::cards(
                &ui::empty_text(model, "no crates: no registered project has a Cargo.toml"),
                "card_name",
                &[&["version", "project", "location"], &["card_about"]],
            ),
            // The component names the crate itself.
            detail: model.focused().map(|_| ui::component(view::CRATE, &[])),
            actions: model.focused().and_then(copy),
            ..ui::Phone::default()
        },
    )
}
