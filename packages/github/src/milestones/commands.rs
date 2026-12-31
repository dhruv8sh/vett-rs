//! The keys of both tabs, the same on the terminal and the desktop.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, ViewContext};
use vett_ui::{
    Model, ViewState, command, dismiss, notify, on_one, on_phone, on_row, on_rows, open, open_tab,
    open_url, s,
};

use super::view::{day, detail_shown, others};
use super::{ITEMS, MILESTONES};
use crate::issues::mobile::opened;
use crate::releases::show_items;
use crate::tasks;

pub(crate) fn declared() -> Vec<Command> {
    let mut out = milestone_commands();
    out.extend(item_commands());
    out
}

fn milestone_commands() -> Vec<Command> {
    let m = |name, key, short, help, on_item| command(MILESTONES, name, key, short, help, on_item);
    vec![
        m(
            "items",
            "enter",
            "items",
            "list the milestone's items",
            true,
        ),
        m(
            "details",
            "i",
            "details",
            "show or hide the milestone's details",
            true,
        )
        .clicked(),
        m(
            "esc",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        m(
            "open",
            "o",
            "open",
            "open the milestone in the browser",
            true,
        ),
        m(
            "new",
            "n",
            "new",
            "new milestone: the next version, or a typed title",
            false,
        ),
        m(
            "edit",
            "e",
            "edit",
            "edit the milestone's title, due date and description",
            true,
        ),
        m(
            "roll",
            "R",
            "roll",
            "roll the open items into another milestone",
            true,
        ),
        m(
            "close",
            "x",
            "close",
            "close the milestone (rolling or leaving its open items)",
            true,
        ),
        m("reopen", "O", "reopen", "reopen the milestone", true),
        m(
            "issue",
            "I",
            "issue",
            "create a new issue in the milestone (the agent drafts it)",
            true,
        ),
    ]
}

fn item_commands() -> Vec<Command> {
    let i = |name, key, short, help, on_item| {
        command(ITEMS, name, key, short, help, on_item).in_context(if on_item {
            "item"
        } else {
            "items"
        })
    };
    vec![
        i(
            "inspect",
            "enter",
            "inspect",
            "show or hide the item's details",
            true,
        ),
        i(
            "esc",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        i("open", "o", "open", "open the item in the browser", true),
        i(
            "milestone",
            "m",
            "milestone",
            "set the item's milestone (asks first)",
            true,
        ),
        i(
            "labels",
            "L",
            "labels",
            "add or remove the item's labels",
            true,
        ),
        i(
            "parent",
            "P",
            "parent",
            "set the item's sub-issue parent",
            true,
        ),
        i(
            "blocker",
            "B",
            "blockers",
            "add or remove the item's blockers",
            true,
        ),
        i("back", "M", "back", "go back to the milestones", false),
        tasks::key(ITEMS).in_context("item"),
    ]
}

/// Shows or hides the detail; on a phone it hides with a button.
fn toggle_detail(view: &ViewContext) -> Value {
    if on_phone(view) {
        return opened(view, json!({}));
    }
    ViewState::of(view).set(json!({ "detail": !detail_shown(view) }))
}

/// The prefill of the `edit` wizard.
pub(crate) fn edit_values(r: &Value) -> Value {
    json!({
        "title": s(&r["title"]),
        "due_on": day(&r["due"]),
        "description": s(&r["description"]),
        "clear_due": false,
    })
}

pub(crate) fn run(view: &ViewContext, name: &str) -> Option<Value> {
    match view.tab.as_str() {
        MILESTONES => milestone(view, name),
        ITEMS => item(view, name),
        _ => None,
    }
}

fn milestone(view: &ViewContext, name: &str) -> Option<Value> {
    let row = |f: &dyn Fn(&Value) -> Value| on_row(view, "milestone", f);
    // A form acts on the selected one.
    let one = |f: &dyn Fn(&Value) -> Value| on_one(view, "milestone", f);
    Some(match name {
        "items" => row(&show_items),
        "details" => toggle_detail(view),
        "esc" => dismiss(view, detail_shown(view)),
        "open" => row(&|r| open_url(&s(&r["url"]))),
        "new" => {
            let model = Model::of(view);
            if model.extras()["repos"] == json!([]) {
                return Some(notify(
                    "no GitHub repository yet: add a project with one on the Project List tab",
                ));
            }
            let repo = model.focused().map(|r| s(&r["repo"]));
            let values = json!({
                "repo": repo, "bump": "minor", "title": "", "due_on": "", "description": "",
            });
            open(view, "new", values)
        }
        "edit" => one(&|r| open(view, "edit", edit_values(r))),
        "roll" => one(&|r| {
            if s(&r["open"]) == "0" || r["open"].is_null() {
                return notify(format!("{} has no open items to move", s(&r["title"])));
            }
            match others(Model::of(view), r).into_iter().next() {
                Some(to) => open(view, "roll", json!({ "to": to })),
                None => notify(format!("no other open milestone in {}", s(&r["repo"]))),
            }
        }),
        "close" => one(&|r| {
            if s(&r["state"]) == "closed" {
                return notify(format!("{} is already closed", s(&r["title"])));
            }
            open(view, "close", json!({ "roll_to": "", "force": false }))
        }),
        "reopen" => row(&|r| {
            if s(&r["state"]) == "open" {
                return notify(format!("{} is already open", s(&r["title"])));
            }
            json!({ "action": "reopen", "rows": [r["id"]] })
        }),
        "issue" => one(&|_| {
            let empty = json!({ "description": "", "title": "", "labels": "" });
            open(view, "issue", empty)
        }),
        _ => return None,
    })
}

fn item(view: &ViewContext, name: &str) -> Option<Value> {
    let row = |f: &dyn Fn(&Value) -> Value| on_row(view, "item", f);
    // Every selected one, when several are.
    let rows = |f: &dyn Fn(&Value) -> Value| on_rows(view, "item", f);
    // Pull requests have no parents or blockers.
    let is_issue = |mode: &str, then: &dyn Fn(&Value) -> Value| {
        let model = Model::of(view);
        let ids = model.action_rows();
        let mut shown = ids.iter().filter_map(|id| model.row(id));
        if shown.any(|r| s(&r["kind"]) == "pr") {
            return notify(format!("only issues have {mode}s"));
        }
        if mode == "blocker" {
            on_one(view, "item", then)
        } else {
            on_rows(view, "item", then)
        }
    };
    let issue = |mode: &str, values: &dyn Fn(&Value) -> Value| {
        is_issue(mode, &|r| open(view, mode, values(r)))
    };
    Some(match name {
        "inspect" => toggle_detail(view),
        "esc" => dismiss(view, detail_shown(view)),
        "open" => row(&|r| open_url(&s(&r["url"]))),
        "milestone" => rows(&|r| {
            open(
                view,
                "milestone",
                json!({ "milestone": s(&r["milestone"]) }),
            )
        }),
        "labels" => rows(&|_| open(view, "labels", json!({ "edit": "" }))),
        "parent" => issue("parent", &|r| json!({ "parent": s(&r["parent"]) })),
        "blocker" => issue("blocker", &|_| json!({ "by": "", "blocked": true })),
        "task" => row(&tasks::show),
        "back" => open_tab("page:github:milestones"),
        _ => return None,
    })
}
