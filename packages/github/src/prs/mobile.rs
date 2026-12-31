//! The page on a phone, and what the package's other pull request pages share there.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{
    Model, Phone, button, cards, col, copy, counts_noted, link, merge, notify, phone, prune, text,
    toolbar,
};

use super::views::{
    RULES, blocked, cell, command, detail_views, only_mine, reference, review_runs, tools, wizard,
};

/// What can be done with all selected pull requests: its button, its command.
const SELECTED: [(&str, &str); 7] = [
    ("Review…", "review"),
    ("Add to the merge train", "train"),
    ("Assign…", "assign"),
    ("Set milestone…", "milestone"),
    ("Edit labels…", "labels"),
    ("Set board status…", "board_status"),
    ("Switch draft / ready", "draft"),
];

// ---------------------------------------------------------------- shared

/// [`cards`] without the rule's tag, for rows with a line that says the same.
pub(crate) fn plain_cards(empty: &str, title: &str, lines: &[&[&str]]) -> Value {
    merge(cards(empty, title, lines), json!({ "show_tags": false }))
}

/// A detail: which item it is of, over the rest. A panel's title would be cut, and the number
/// with it; these lines wrap.
pub(crate) fn about(reference: &str, title: &str, mut rest: Vec<Value>) -> Value {
    let title = merge(text(title, None), json!({ "bold": true }));
    rest.splice(0..0, [text(reference, Some("muted")), title]);
    col(rest, Vec::new())
}

/// `facts` (a `kv`) without what [`about`] and the buttons have.
pub(crate) fn facts(mut facts: Value) -> Value {
    if let Some(pairs) = facts["pairs"].as_array_mut() {
        pairs.retain(|p| p["key"] != "title" && p["key"] != "url");
    }
    facts
}

/// A form's panel as lines, its title wrapped as that of a detail.
pub(crate) fn sheet(mut panel: Value) -> Value {
    let title = text(
        panel["title"].as_str().unwrap_or(""),
        panel["tone"].as_str(),
    );
    let title = merge(title, json!({ "bold": true }));
    col(vec![title, panel["child"].take()], Vec::new())
}

/// The buttons of the open detail. A form acts on the selected rows, which a detail does not
/// show: while others are selected, those that open one say so instead.
pub(crate) fn of_one(model: Model<'_>, mut items: Vec<Value>) -> Option<Value> {
    let selected = model.selected();
    let others = selected
        .iter()
        .any(|id| Some(id.as_str()) != model.focused_id());
    if others {
        for item in &mut items {
            if item["effect"]["state"]["mode"].is_string() {
                item["effect"] =
                    notify("others are selected: go back and hold each to deselect it first");
            }
        }
    }
    toolbar(items)
}

/// `label` with how many rows are selected: `Review… (3)`.
pub(crate) fn counted(label: &str, model: Model<'_>) -> String {
    format!("{label} ({})", model.selected().len())
}

// ---------------------------------------------------------------- the page

/// What `r`, the pull request of the open detail, can do.
fn actions(view: &ViewContext, r: &Value) -> Vec<Value> {
    let run = |name: &str| command(name, view).unwrap_or_default();
    let on_it =
        |label: &str, action: &str| button(label, json!({ "action": action, "rows": [r["id"]] }));
    let mut items = Vec::new();
    if blocked(r, "merge").is_none() {
        items.push(merge(
            button("Merge…", run("merge")),
            json!({ "variant": "primary" }),
        ));
    }
    items.push(button("Review…", run("review")));
    items.push(button("Comment…", run("comment")));
    if blocked(r, "failing").is_none() {
        items.push(link("Failing check", cell(r, "failed_url")));
    }
    let ready = if cell(r, "stage") == "draft" {
        "Mark ready"
    } else {
        "Convert to draft"
    };
    items.extend([
        button("Review runs", review_runs(r)),
        on_it("Add to the merge train", "train"),
        on_it(ready, "draft"),
        button("Assign…", run("assign")),
    ]);
    if blocked(r, "status").is_none() {
        items.push(button("Set board status…", run("board_status")));
    }
    items.extend([
        button("Set milestone…", run("milestone")),
        button("Edit labels…", run("labels")),
        button("New issue…", run("issue")),
        button("Copy URL", copy(&cell(r, "url"))),
        link("Open on GitHub", cell(r, "url")),
    ]);
    items
}

/// The open form.
fn form(view: &ViewContext) -> Option<Value> {
    wizard(view).map(sheet)
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let mut tools = tools(view);
    if !model.selected().is_empty() {
        let all = SELECTED.iter().map(|(label, name)| {
            let effect = command(name, view).unwrap_or_default();
            button(&counted(label, model), effect)
        });
        tools.splice(0..0, all);
    }
    let empty = if only_mine(model.query()) {
        "no open pull requests of yours: untick Mine for everyone's"
    } else {
        "no open pull requests"
    };
    let r = model.focused();
    let lines: [&[&str]; 2] = [&["number", "project", "updated", "author"], &["needs"]];
    prune(phone(
        view,
        Phone {
            header: Some(counts_noted(model, &RULES)),
            toolbar: toolbar(tools),
            main: plain_cards(empty, "title", &lines),
            detail: r.map(|r| {
                let mut views = detail_views(view, r);
                for page in views["pages"].as_array_mut().into_iter().flatten() {
                    page["child"] = facts(page["child"].take());
                }
                about(&reference(r), &cell(r, "title"), vec![views])
            }),
            actions: r.and_then(|r| of_one(model, actions(view, r))),
            wizard: form(view),
        },
    ))
}
