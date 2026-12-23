//! The keys of both tabs, the same on the terminal and the desktop.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, ViewContext};
use vett_ui::{Model, ViewState, command, dismiss, notify, on_row, open, open_tab, open_url, s};

use crate::view::{day, detail_shown, others};
use crate::{ITEMS, MILESTONES};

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
        ),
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
        i("task", "l", "task", "start a task for the issue", true),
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
    ]
}

fn toggle_detail(view: &ViewContext) -> Value {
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

/// The prefill of the `task` wizard.
pub(crate) fn task_values(r: &Value) -> Value {
    json!({
        "name": format!("issue {} {}", s(&r["number"]), s(&r["title"])),
        "base": "auto",
        "priority": "normal",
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
    Some(match name {
        "items" => row(&|r| {
            let title = s(&r["title"]);
            vett_ui::merge(
                open_tab("page:milestones:items"),
                notify(format!("items of {title}: filter with milestone:{title}")),
            )
        }),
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
            open(view, "new", json!({ "repo": repo, "bump": "minor" }))
        }
        "edit" => row(&|r| open(view, "edit", edit_values(r))),
        "roll" => row(&|r| {
            if s(&r["open"]) == "0" || r["open"].is_null() {
                return notify(format!("{} has no open items to move", s(&r["title"])));
            }
            match others(Model::of(view), r).into_iter().next() {
                Some(to) => open(view, "roll", json!({ "to": to })),
                None => notify(format!("no other open milestone in {}", s(&r["repo"]))),
            }
        }),
        "close" => row(&|r| {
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
        "issue" => row(&|_| open(view, "issue", json!({}))),
        _ => return None,
    })
}

fn item(view: &ViewContext, name: &str) -> Option<Value> {
    let row = |f: &dyn Fn(&Value) -> Value| on_row(view, "item", f);
    // Pull requests have no tasks, parents or blockers.
    let issue = |mode: &str, values: &dyn Fn(&Value) -> Value| {
        row(&|r| {
            if s(&r["kind"]) == "pr" {
                return notify(format!("only issues have {mode}s"));
            }
            open(view, mode, values(r))
        })
    };
    Some(match name {
        "inspect" => toggle_detail(view),
        "esc" => dismiss(view, detail_shown(view)),
        "open" => row(&|r| open_url(&s(&r["url"]))),
        "task" => issue("task", &task_values),
        "milestone" => row(&|r| {
            open(
                view,
                "milestone",
                json!({ "milestone": s(&r["milestone"]) }),
            )
        }),
        "labels" => row(&|_| open(view, "labels", json!({}))),
        "parent" => issue("parent", &|r| json!({ "parent": s(&r["parent"]) })),
        "blocker" => issue("blocker", &|_| json!({ "blocked": true })),
        "back" => open_tab("page:milestones:milestones"),
        _ => return None,
    })
}
