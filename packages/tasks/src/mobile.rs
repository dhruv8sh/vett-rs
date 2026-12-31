//! The page on a phone: the tasks as cards, and one task or a form in their place.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{
    Model, Phone, button, cards, close, copy, counts, empty_text, filter_menu, group_menu, merge,
    phone, prune, sort_menu, toolbar,
};

use crate::model::{PRIORITIES, STATUSES};
use crate::views;

/// The project is last on its line: a long name is what may be cut.
const LINES: [&[&str]; 2] = [
    &["status", "workflow", "project"],
    &["marks", "priority", "updated"],
];

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let list = cards(&empty_text(model, "no tasks yet"), "name", &LINES);
    prune(phone(
        view,
        Phone {
            header: Some(counts(model, &views::RULES)),
            toolbar: tools(view),
            // The badge and the state say what the tags would.
            main: merge(list, json!({ "show_tags": false })),
            detail: Some(views::detail(view)),
            actions: actions(view),
            wizard: views::open_form(view),
        },
    ))
}

/// `in_progress` as `In progress`, with the value itself.
fn named(value: &str) -> (String, String) {
    let mut label = value.replace('_', " ");
    label[..1].make_ascii_uppercase();
    (label, value.to_owned())
}

/// The page's own actions and filters, or what the selected tasks can do.
fn tools(view: &ViewContext) -> Option<Value> {
    let model = Model::of(view);
    if !model.selected().is_empty() {
        return toolbar(vec![
            button("Raise priority", json!({ "action": "raise" })),
            button("Lower priority", json!({ "action": "lower" })),
            button("Set status…", views::status_form(view)),
        ]);
    }
    let new = button("New task…", views::new_task(view));
    toolbar(vec![
        merge(new, json!({ "variant": "primary" })),
        filter_menu(view, "Status", &["status", "state"], &STATUSES.map(named)),
        filter_menu(
            view,
            "Priority",
            &["priority", "prio"],
            &PRIORITIES.map(named),
        ),
        group_menu(view, &[("Project", "project"), ("Status", "status")]),
        sort_menu(
            view,
            &[
                ("Last updated", "updated-desc"),
                ("Newest", "created-desc"),
                ("Name", "name-asc"),
            ],
        ),
    ])
}

/// What the task shown can do. What opens a window on the computer is left out.
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let runs =
        |label: &str, action: &str| button(label, json!({ "action": action, "rows": [r["id"]] }));
    let mut items = vec![
        if views::is_empty(r, "pr") {
            button("Open pull request…", views::pr_form(view, r))
        } else {
            button("Go to pull request", views::pull_request(r))
        },
        button("Set status…", views::status_form(view)),
        runs("Raise priority", "raise"),
        runs("Lower priority", "lower"),
        button("Copy branch", copy(&views::cell(r, "branch"))),
    ];
    if !views::is_empty(r, "issue") {
        items.insert(1, button("Go to issue", views::issue(r)));
    }
    if views::cell(r, "status") != "abandoned" {
        items.push(runs("Abandon task", "abandon"));
    }
    items.push(button("Delete task…", views::delete_wizard(view)));
    toolbar(items)
}

/// Goes back to the list once the task shown is deleted: its details would turn into those of
/// the next one.
pub(crate) fn deleted(view: &ViewContext, result: &Value) -> Option<Value> {
    let done = result["action"] == "delete"
        && result["ok"] == true
        && result["value"]["dry_run"] != true
        && result["dry_run"] != true;
    (done && vett_ui::on_phone(view)).then(|| close(view))
}
