//! The three pages on a phone.

use serde_json::{Value, json};
use vett_sdk::protocol::ViewContext;
use vett_ui::{
    Model, Phone, block, button, cards, counts_noted, empty_text, link, markdown, s, toolbar, v,
};

use super::keys::{edit_request_draft, postable, run};
use super::view;
use crate::issues::mobile::{gone, others_selected, page, selection_note};

/// What the effects of the command `name` are now.
fn does(view: &ViewContext, name: &str) -> Value {
    run(name, view).unwrap_or_default()
}

fn many(what: &str, n: usize) -> String {
    format!("{what} {n} {}", if n == 1 { "review" } else { "reviews" })
}

fn github(r: &Value) -> Option<Value> {
    let url = s(&r["url"]);
    (!url.is_empty()).then(|| link("Open on GitHub", url))
}

// ---------------------------------------------------------------- requests

/// What the selected requests can do together, then where else to go.
fn request_tools(view: &ViewContext) -> Option<Value> {
    let n = Model::of(view).selected().len();
    let mut items = Vec::new();
    if n > 0 {
        items.push(button(
            &format!("{}…", many("Start", n)),
            does(view, "start"),
        ));
        let drafted = postable(view).len();
        if drafted > 0 {
            items.push(button(&many("Post", drafted), does(view, "post")));
        }
        items.push(button(
            &format!("Milestone of {n}…"),
            does(view, "milestone"),
        ));
        items.push(button(&format!("Labels of {n}…"), does(view, "labels")));
    }
    toolbar(items)
}

/// What the request can do: its draft first, which waits to be posted.
fn request_actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let forms = !others_selected(view);
    let mut items = Vec::new();
    let drafted = s(&r["run"]) == "drafted";
    if drafted {
        let post = json!({ "action": "post", "rows": [r["id"]] });
        items.push(button("Post review", post));
        items.push(button("Edit draft…", edit_request_draft(view, r)));
    }
    if forms && !drafted {
        items.push(button("Start review…", does(view, "start")));
    }
    if !s(&r["run_id"]).is_empty() {
        items.push(if view::shows_status(view, r) {
            button("Review run", does(view, "inspect"))
        } else {
            button("PR status", does(view, "status"))
        });
    }
    if !s(&r["failed_url"]).is_empty() {
        items.push(link("Failing check", s(&r["failed_url"])));
    }
    if forms {
        items.push(button("Set milestone…", does(view, "milestone")));
        items.push(button("Edit labels…", does(view, "labels")));
    }
    if forms && drafted {
        items.push(button("Start review…", does(view, "start")));
    }
    items.extend(github(r));
    items.push(button("Copy branch", does(view, "copy_branch")));
    toolbar(items)
}

fn request_wizard(view: &ViewContext) -> Option<Value> {
    (!gone(view)).then(|| view::request_wizard(view)).flatten()
}

pub(super) fn requests(view: &ViewContext) -> Value {
    let model = Model::of(view);
    page(
        view,
        Phone {
            header: Some(counts_noted(model, &view::REQUEST_RULES)),
            toolbar: request_tools(view),
            main: cards(
                &empty_text(model, "no review requests"),
                "title",
                &[
                    &["ref", "checks", "review", "updated"],
                    &["author", "project", "draft", "milestone"],
                ],
            ),
            detail: Some(selection_note(view, view::request_detail(view))),
            actions: request_actions(view),
            wizard: request_wizard(view),
        },
    )
}

// ---------------------------------------------------------------- runs and drafts

/// `labels` (what is said, the action, the states it is for) for the selected runs in one of
/// those states.
fn selected(view: &ViewContext, labels: &[(&str, &str, &[&str])]) -> Vec<Value> {
    let model = Model::of(view);
    let ids = model.selected();
    let of = |(says, action, states): &(&str, &str, &[&str])| {
        let rows: Vec<&String> = ids
            .iter()
            .filter(|id| {
                let row = model.row(id);
                row.is_some_and(|r| states.contains(&s(&r["state"]).as_str()))
            })
            .collect();
        let act = json!({ "action": action, "rows": rows });
        (!rows.is_empty()).then(|| button(&many(says, rows.len()), act))
    };
    labels.iter().filter_map(of).collect()
}

/// The comments of a run's draft: which are posted, and which are not.
fn comments(r: &Value) -> Option<Value> {
    let list = |cell: &Value| match v(cell) {
        Value::Array(a) => a,
        _ => Vec::new(),
    };
    let included = list(&r["included"]);
    let lines: Vec<String> = list(&r["draft_comments"])
        .iter()
        .map(|c| {
            let mark = if included.contains(c) {
                ""
            } else {
                "**left out** · "
            };
            format!("- {mark}{}", s(c))
        })
        .collect();
    let title = format!("draft comments ({})", lines.len());
    (!lines.is_empty()).then(|| block(Some(&title), markdown(lines.join("\n")), None))
}

pub(super) fn runs(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let mut detail = view::run_detail(model.focused(), view.surface);
    let said = model.focused().and_then(comments);
    if let (Some(said), Some(parts)) = (said, detail["child"]["children"].as_array_mut()) {
        parts.push(said);
    }
    let tools = selected(
        view,
        &[
            ("Post", "post", &["drafted"]),
            ("Cancel", "cancel", &["queued", "running"]),
            ("Retry", "retry", &["failed", "cancelled"]),
            (
                "Delete",
                "delete",
                &["drafted", "posted", "failed", "cancelled"],
            ),
        ],
    );
    page(
        view,
        Phone {
            header: Some(counts_noted(model, &view::RUN_RULES)),
            toolbar: toolbar(tools),
            main: cards(
                &empty_text(model, "no review runs: a review request starts one"),
                "title",
                &[
                    &["ref", "state", "verdict", "when"],
                    &["reason", "author", "project"],
                ],
            ),
            detail: Some(detail),
            actions: view::run_actions(view),
            wizard: view::run_draft_editor(view),
        },
    )
}

pub(super) fn drafts(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let tools = selected(
        view,
        &[
            ("Post", "post", &["drafted"]),
            ("Delete", "delete", &["drafted"]),
        ],
    );
    page(
        view,
        Phone {
            header: Some(counts_noted(model, &view::DRAFT_RULES)),
            toolbar: toolbar(tools),
            main: cards(
                &empty_text(model, view::NO_DRAFTS),
                "title",
                &[&["ref", "verdict", "when"], &["author", "project"]],
            ),
            detail: Some(view::draft_detail(view)),
            actions: view::run_actions(view),
            wizard: view::run_draft_editor(view),
        },
    )
}
