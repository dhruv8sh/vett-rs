//! The page on a phone: the worktrees as cards, and one of them with what can be done with it.
//! Terminals, editors and agents open on the computer, so they are not here.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{self as ui, Model, ViewState, block, button, col, empty, s};

use super::view;

pub(super) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    ui::phone(
        view,
        ui::Phone {
            header: Some(ui::counts(model, &view::RULES)),
            toolbar: toolbar(view),
            main: ui::merge(
                ui::cards(
                    &ui::empty_text(model, "no worktrees: no project is registered"),
                    "branch",
                    &[
                        &["project", "size_text", "card_agents"],
                        &["card_state"],
                        &["card_path"],
                    ],
                ),
                json!({ "show_tags": false }),
            ),
            detail: model.focused().map(detail),
            actions: model.focused().and_then(|r| actions(view, r)),
            wizard: view::wizard(view, model, &ViewState::of(view)),
        },
    )
}

fn toolbar(view: &ViewContext) -> Option<Value> {
    let mut items = Vec::new();
    let n = Model::of(view).selected().len();
    if n > 0 {
        items.push(remove_selected(view, n));
    }
    items.extend(view::page_actions(view));
    ui::toolbar(items)
}

fn detail(r: &Value) -> Value {
    let children = std::iter::once(view::facts(r)).chain(view::suggestion(r));
    block(
        Some(&s(&r["branch"])),
        col(children.collect(), Vec::new()),
        None,
    )
}

fn remove_selected(view: &ViewContext, n: usize) -> Value {
    button(&format!("Remove {n} selected…"), view::remove_form(view))
}

fn actions(view: &ViewContext, r: &Value) -> Option<Value> {
    let mut items = Vec::new();
    if !empty(&r["task"]) {
        items.push(ui::merge(
            button("Go to task", view::task_of(r)),
            json!({ "variant": "primary" }),
        ));
    }
    items.push(button("Copy path", ui::copy(&s(&r["path"]))));
    items.push(match ui::selected_instead(view) {
        0 => {
            let label = view::remove_label(Model::of(view));
            button(&format!("{label}…"), view::remove_form(view))
        }
        n => remove_selected(view, n),
    });
    ui::toolbar(items)
}
