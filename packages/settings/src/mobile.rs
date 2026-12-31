//! The page on a phone: the section and the scope to pick from menus, the settings as cards,
//! and one of them with its value to change.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui as ui;

use crate::view::{self, SECTIONS};

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = ui::Model::of(view);
    ui::phone(
        view,
        ui::Phone {
            header: Some(ui::counts_noted(model, &[("changed", "Changed", "info")])),
            toolbar: toolbar(view),
            main: ui::cards(
                "no setting matches",
                "key",
                &[&["card_value"], &["card_from", "card_scope", "section"]],
            ),
            detail: model.focused().map(detail),
            actions: model.focused().and_then(|r| actions(view, r)),
            wizard: view::wizard(view),
        },
    )
}

/// The filters say what shows, so nothing of it is kept in the view's state.
fn toolbar(view: &ViewContext) -> Option<Value> {
    let sections = SECTIONS.map(|(id, title)| (title.to_owned(), id.to_owned()));
    let projects = ui::v(&ui::Model::of(view).extras()["projects"]);
    let scopes: Vec<(String, String)> = std::iter::once("global".to_owned())
        .chain(projects.as_array().into_iter().flatten().map(ui::s))
        .map(|scope| (view::scope_label(&scope), scope))
        .collect();
    ui::toolbar(vec![
        ui::filter_menu(view, "Section", &["section"], &sections),
        ui::filter_menu(view, "Scope", &["scope"], &scopes),
    ])
}

fn detail(r: &Value) -> Value {
    ui::block(
        Some(&ui::s(&r["key"])),
        ui::col(vec![view::description(r), view::facts(r)], Vec::new()),
        None,
    )
}

/// A toggle flips and a choice is picked at once; the rest is typed into a form.
fn change(view: &ViewContext, r: &Value) -> Value {
    let choices = ui::v(&r["choices"]);
    let now = ui::s(&r["value"]);
    match (ui::s(&r["kind"]).as_str(), choices.as_array()) {
        ("bool", _) => {
            let label = if now == "true" { "Turn off" } else { "Turn on" };
            ui::button(label, view::flip(r))
        }
        ("enum", Some(choices)) => {
            let one = |c: &Value| {
                let c = ui::s(c);
                (c.clone(), c == now, view::set(r, &c))
            };
            ui::choice("Value", choices.iter().map(one).collect())
        }
        // The form saves to the selected settings.
        _ if ui::selected_instead(view) > 0 => ui::button(
            "Edit…",
            ui::notify("other settings are selected: press them long to clear that first"),
        ),
        _ => ui::button("Edit…", view::edit(view, r)),
    }
}

fn actions(view: &ViewContext, r: &Value) -> Option<Value> {
    ui::toolbar(vec![
        ui::merge(change(view, r), json!({ "variant": "primary" })),
        view::reset(r),
    ])
}
