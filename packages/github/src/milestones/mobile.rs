//! Both pages on a phone.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{
    Model, Phone, ViewState, button, cards, copy, empty_text, filter, merge, num, open, s, toolbar,
};

use super::commands::run;
use super::view;
use crate::issues::mobile::{gone, others_selected, page, selection_note};

/// Shows only what is open, or all.
pub(crate) fn open_only(view: &ViewContext) -> Value {
    let query = Model::of(view).query();
    let on = query.split_whitespace().any(|w| w == "is:open");
    let mut words: Vec<&str> = query.split(' ').filter(|w| *w != "is:open").collect();
    if !on {
        words.insert(0, "is:open");
    }
    filter("Open only", on, json!({ "query": words.join(" ").trim() }))
}

/// What the effects of the command `name` are now.
fn does(view: &ViewContext, name: &str) -> Value {
    run(view, name).unwrap_or_default()
}

// ---------------------------------------------------------------- milestones

fn milestone_actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut items = vec![button("Show items", does(view, "items"))];
    if !others_selected(view) {
        items.push(button("New issue…", does(view, "issue")));
        items.push(button("Edit…", does(view, "edit")));
        let open = num(&r["open"]).unwrap_or(0.0) > 0.0;
        if open && !view::others(Model::of(view), r).is_empty() {
            items.push(button("Move open items…", does(view, "roll")));
        }
        if s(&r["state"]) != "closed" {
            items.push(button("Close milestone…", does(view, "close")));
        }
    }
    if s(&r["state"]) == "closed" {
        items.push(button("Reopen milestone", does(view, "reopen")));
    }
    items.extend(view::github(r));
    toolbar(items)
}

pub(super) fn milestones(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let mode = ViewState::of(view).mode().unwrap_or("").to_owned();
    page(
        view,
        Phone {
            header: Some(vett_ui::counts_noted(model, &view::MILESTONE_RULES)),
            toolbar: toolbar(vec![
                view::primary("New milestone…", does(view, "new")),
                open_only(view),
            ]),
            main: merge(
                cards(
                    &empty_text(model, "no milestones: New milestone creates one"),
                    "title",
                    &[&["counts"], &["due_day", "state", "project"]],
                ),
                json!({ "show_tags": false }),
            ),
            detail: Some(selection_note(
                view,
                view::milestone_detail(model.focused(), view.surface),
            )),
            actions: milestone_actions(view),
            wizard: view::drafted(view).or_else(|| {
                (!gone(view))
                    .then(|| view::milestone_wizard(model, &mode))
                    .flatten()
            }),
        },
    )
}

// ---------------------------------------------------------------- items

/// The forms of an item: what each is called, its command, and whether it is for issues only.
const FORMS: [(&str, &str, bool); 4] = [
    ("Set milestone…", "milestone", false),
    ("Edit labels…", "labels", false),
    ("Set parent…", "parent", true),
    ("Edit blockers…", "blocker", true),
];

fn is_pr(r: &Value) -> bool {
    s(&r["kind"]) == "pr"
}

/// What the selected items can do together, then the page's own.
fn item_tools(view: &ViewContext) -> Option<Value> {
    let model = Model::of(view);
    let ids = model.selected();
    let n = ids.len();
    let mut items = Vec::new();
    if n > 0 {
        let prs = ids.iter().any(|id| model.row(id).is_none_or(is_pr));
        for (label, mode, values) in [
            ("Milestone", "milestone", json!({ "milestone": "" })),
            ("Labels", "labels", json!({ "edit": "" })),
            ("Parent", "parent", json!({ "parent": "" })),
        ] {
            // Pull requests have no parents.
            if mode != "parent" || !prs {
                let form = open(view, mode, values);
                items.push(button(&format!("{label} of {n}…"), form));
            }
        }
    }
    if !model.query().is_empty() {
        items.push(button("Show all", json!({ "query": "" })));
    }
    items.push(open_only(view));
    toolbar(items)
}

fn item_actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut items = Vec::new();
    if !others_selected(view) {
        let forms = FORMS.iter().filter(|f| !(f.2 && is_pr(r)));
        items.extend(forms.map(|(label, name, _)| button(label, does(view, name))));
    }
    items.extend(crate::tasks::go(r));
    items.extend(view::github(r));
    items.push(button("Copy URL", copy(&s(&r["url"]))));
    toolbar(items)
}

fn item_wizard(view: &ViewContext) -> Option<Value> {
    let state = ViewState::of(view);
    let mode = state.mode().filter(|_| !gone(view))?;
    view::item_wizard(Model::of(view), mode)
}

pub(super) fn items(view: &ViewContext) -> Value {
    let model = Model::of(view);
    page(
        view,
        Phone {
            header: Some(vett_ui::counts_noted(model, &view::ITEM_RULES)),
            toolbar: item_tools(view),
            main: cards(
                &empty_text(model, "no open milestone items"),
                "title",
                &[
                    &["ref", "state", "updated", "project"],
                    &["milestone", "status", "author", "labels"],
                ],
            ),
            detail: Some(selection_note(
                view,
                view::item_detail(model.focused(), view.surface),
            )),
            actions: item_actions(view),
            wizard: item_wizard(view),
        },
    )
}
