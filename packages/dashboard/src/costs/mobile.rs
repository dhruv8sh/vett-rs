//! The Costs page on a phone: the total and the cap over the rows as cards, and the cost of
//! each day as a page next to them.

use serde_json::Value;
use vett_sdk::protocol::ViewContext;
use vett_ui::{
    self as ui, Model, Phone, TabPage, ViewState, block, button, cards, choice, col, toolbar,
};

use super::view::{self, Pick};

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let pick = view::pick(model.query());
    let (groups, periods) = view::choices(view, pick);
    let detail = |r| block(Some("Agent calls"), view::detail(r), None);
    ui::prune(ui::phone(
        view,
        Phone {
            header: Some(ui::kv(view::facts(model, pick))),
            toolbar: toolbar(vec![
                choice("By", groups),
                choice("Period", periods),
                button("Daily cap…", view::cap_setting(model)),
            ]),
            main: pages(view, pick),
            detail: model.focused().map(detail),
            ..Phone::default()
        },
    ))
}

fn pages(view: &ViewContext, pick: Option<Pick>) -> Value {
    let pages = ["Breakdown", "Days"].map(|t| TabPage::new(t, Value::Null));
    let shown = ViewState::of(view).int("page").unwrap_or(1);
    ui::paged(pages.into(), shown, "page", |i| match i {
        0 => view::instead(view, pick).unwrap_or_else(|| rows(view, pick)),
        _ => days(view),
    })
}

fn rows(view: &ViewContext, pick: Option<Pick>) -> Value {
    let Some(p) = pick else {
        return cards("no agent calls", "action", &[]);
    };
    let empty = view::empty_text(view, p.since);
    let numbers: &[&str] = &["cost", "share", "count"];
    // Rows of several projects are under each other.
    if p.by != "project" && view::focus(Model::of(view)).len() > 1 {
        return cards(&empty, p.by, &[numbers, &["project"]]);
    }
    cards(&empty, p.by, &[numbers])
}

fn days(view: &ViewContext) -> Value {
    let chart = block(Some(&view::chart_title(view)), view::chart(view), None);
    let mut children = vec![chart];
    children.extend(view::note(Model::of(view)));
    col(children, Vec::new())
}
