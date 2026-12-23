//! The keys, the same on both surfaces.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, ViewContext};
use vett_ui::{
    Model, ViewState, close, command, copy, detail_open, dismiss, merge, notify, on_row, open,
    open_tab, open_url, pass, s,
};

use crate::{REQUESTS, RUNS};

#[allow(clippy::too_many_lines, reason = "a table of keys")]
pub(crate) fn commands() -> Vec<Command> {
    let r = |name: &str, key: &str, short: &str, help: &str, on_item: bool| {
        command(REQUESTS, name, key, short, help, on_item)
    };
    let n = |name: &str, key: &str, short: &str, help: &str, on_item: bool| {
        command(RUNS, name, key, short, help, on_item).in_context(if on_item {
            "run"
        } else {
            "runs"
        })
    };
    let delete = n(
        "delete",
        "x",
        "delete",
        "delete the run from the list",
        true,
    );
    vec![
        r(
            "inspect",
            "enter",
            "inspect",
            "show or hide the PR's review run (its status when there is none)",
            true,
        ),
        r(
            "status",
            "v",
            "status",
            "show or hide the PR's status: conflicts, CI checks and reviews",
            true,
        ),
        r(
            "close",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        r(
            "start",
            "s",
            "review",
            "start reviews of the selected (or highlighted) requests",
            true,
        ),
        r(
            "post",
            "P",
            "post",
            "post the drafted reviews of the selected (or highlighted) requests (asks first)",
            true,
        ),
        r("open", "o", "open", "open the PR in the browser", true),
        r(
            "failing_check",
            "f",
            "failing check",
            "open the first failing CI check in the browser",
            true,
        ),
        r(
            "edit",
            "e",
            "edit draft",
            "edit the drafted review: verdict, summary and which comments are posted",
            true,
        ),
        r(
            "milestone",
            "m",
            "milestone",
            "set the PR's milestone",
            true,
        ),
        r(
            "labels",
            "L",
            "labels",
            "add or remove the PR's labels",
            true,
        ),
        r("runs", "J", "runs", "go to the review runs", false),
        r(
            "copy_branch",
            "y",
            "copy branch",
            "copy the PR's branch name",
            true,
        ),
        n(
            "edit",
            "enter",
            "edit",
            "edit the draft of a drafted run, or inspect a run",
            true,
        ),
        n(
            "close",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        n(
            "post",
            "P",
            "post",
            "post the selected (or highlighted) drafted runs (asks first)",
            true,
        ),
        n("cancel", "c", "cancel", "cancel the highlighted run", true),
        delete,
        n(
            "retry",
            "R",
            "retry",
            "retry the failed or cancelled run (asks first)",
            true,
        ),
        n(
            "discard",
            "d",
            "discard",
            "in the draft editor: discard the draft and delete the run",
            true,
        ),
        n(
            "verdict",
            "v",
            "verdict",
            "in the draft editor: switch to the next verdict",
            true,
        ),
        n("open", "o", "open", "open the PR in the browser", true),
        n(
            "requests",
            "K",
            "requests",
            "go to the review requests",
            false,
        ),
    ]
}

fn open_link(row: &Value) -> Value {
    let url = s(&row["url"]);
    if url.is_empty() {
        notify(format!("no link for {}", s(&row["pr"])))
    } else {
        open_url(&url)
    }
}

/// Shows the pane in `status` or run form, or closes it when it already shows that.
fn inspect(view: &ViewContext, status: bool) -> Value {
    let state = ViewState::of(view);
    let has_run = Model::of(view)
        .focused()
        .is_some_and(|r| !s(&r["run_id"]).is_empty());
    let showing_status = state.bool("status") == Some(true) || !has_run;
    let shows_it = if status {
        showing_status
    } else {
        // Without a run the status is all there is to show.
        !(showing_status && has_run)
    };
    let open = detail_open(view);
    if open && shows_it {
        state.set(json!({ "detail": false, "status": false }))
    } else {
        state.set(json!({ "detail": true, "status": status }))
    }
}

/// The rows `P` posts: the action rows whose run is drafted. Rows outside the window are
/// left to the action to check.
pub(crate) fn postable(view: &ViewContext) -> Vec<String> {
    let model = Model::of(view);
    model
        .action_rows()
        .into_iter()
        .filter(|id| model.row(id).is_none_or(|r| s(&r["run"]) == "drafted"))
        .collect()
}

fn why_nothing_to_post(view: &ViewContext) -> String {
    let model = Model::of(view);
    let ids = model.action_rows();
    let [id] = ids.as_slice() else {
        if ids.is_empty() {
            return "no request selected".into();
        }
        return format!(
            "nothing to post: none of the {} selected PRs has a drafted review",
            ids.len()
        );
    };
    let row = model.row(id).unwrap_or(&Value::Null);
    let (pr, run, short) = (s(&row["pr"]), s(&row["run"]), s(&row["run_id"]));
    match run.as_str() {
        "" => format!("nothing to post: {pr} has no review run (s starts one)"),
        "queued" | "running" => format!("nothing to post yet: review {short} of {pr} is {run}"),
        "posted" => format!("nothing to post: review {short} of {pr} is already posted"),
        "failed" => format!(
            "nothing to post: review {short} of {pr} failed: {}",
            s(&row["run_reason"])
        ),
        other => format!("nothing to post: review {short} of {pr} is {other}"),
    }
}

fn post_requests(view: &ViewContext) -> Value {
    let rows = postable(view);
    if rows.is_empty() {
        return notify(why_nothing_to_post(view));
    }
    let skipped = Model::of(view).action_rows().len() - rows.len();
    let effect = json!({ "action": "post", "rows": rows });
    match skipped {
        0 => effect,
        n => merge(
            effect,
            notify(format!("skipping {n} without a drafted review")),
        ),
    }
}

/// Opens the draft editor on the highlighted request's drafted run.
pub(crate) fn edit_request_draft(view: &ViewContext, r: &Value) -> Value {
    if s(&r["run"]) != "drafted" {
        let pr = s(&r["pr"]);
        return notify(match s(&r["run"]).as_str() {
            "" => format!("{pr} has no review run (s starts one)"),
            state => format!("no draft to edit: the review of {pr} is {state}"),
        });
    }
    let included = vett_ui::v(&r["included"]);
    let included = if included.is_null() {
        json!([])
    } else {
        included
    };
    let mut out = open(
        view,
        "draft",
        json!({
            "verdict": s(&r["run_verdict"]),
            "summary": s(&r["run_summary"]),
            "include": included,
        }),
    );
    out["state"]["draft_for"] = json!(s(&r["run_key"]));
    out
}

fn requests(name: &str, view: &ViewContext) -> Option<Value> {
    Some(match name {
        "inspect" => inspect(view, false),
        "status" => inspect(view, true),
        "close" if detail_open(view) || ViewState::of(view).mode().is_some() => merge(
            close(view),
            json!({ "state": ViewState::of(view).with(json!({ "detail": false }), &["mode", "status", "draft_for"]) }),
        ),
        "close" => pass(),
        "start" => on_row(view, "request", |_| {
            open(view, "start", json!({ "force_over_cap": false }))
        }),
        "post" => post_requests(view),
        "open" => on_row(view, "request", open_link),
        "failing_check" => on_row(view, "request", |r| {
            let url = s(&r["failed_url"]);
            if url.is_empty() {
                notify(format!("{}: no failing check with a link", s(&r["pr"])))
            } else {
                open_url(&url)
            }
        }),
        "edit" => on_row(view, "request", |r| edit_request_draft(view, r)),
        "milestone" => on_row(view, "request", |r| {
            open(
                view,
                "milestone",
                json!({ "milestone": s(&r["milestone"]) }),
            )
        }),
        "labels" => on_row(view, "request", |_| open(view, "labels", json!({}))),
        "runs" => open_tab("page:reviews:runs"),
        "copy_branch" => on_row(view, "request", |r| copy(&s(&r["branch"]))),
        _ => return None,
    })
}

/// `action` on the highlighted run when its state is one of `states`; a selection is left
/// to the daemon to judge.
fn run_action(view: &ViewContext, action: &str, states: &[&str]) -> Value {
    on_row(view, "run", |r| {
        let state = s(&r["state"]);
        if Model::of(view).selected().is_empty() && !states.contains(&state.as_str()) {
            return notify(format!("review {} is {state}", s(&r["short_id"])));
        }
        json!({ "action": action })
    })
}

fn runs(name: &str, view: &ViewContext) -> Option<Value> {
    let state = ViewState::of(view);
    let drafting = state.mode() == Some("draft");
    let ended = ["drafted", "posted", "failed", "cancelled"];
    Some(match name {
        "edit" => on_row(view, "run", |r| {
            if s(&r["state"]) == "drafted" && !drafting {
                let included = vett_ui::v(&r["included"]);
                let included = if included.is_null() {
                    json!([])
                } else {
                    included
                };
                return open(
                    view,
                    "draft",
                    json!({
                        "verdict": s(&r["verdict"]),
                        "summary": s(&r["summary"]),
                        "include": included,
                    }),
                );
            }
            state.set(json!({ "detail": !detail_open(view) }))
        }),
        "close" => dismiss(view, detail_open(view)),
        "post" => run_action(view, "post", &["drafted"]),
        "cancel" => run_action(view, "cancel", &["queued", "running"]),
        "delete" => run_action(view, "delete", &ended),
        "retry" => run_action(view, "retry", &["failed", "cancelled"]),
        "discard" => on_row(view, "run", |r| {
            if !drafting {
                return notify("enter opens the draft first");
            }
            merge(
                json!({ "action": "delete", "rows": [r["id"]] }),
                close(view),
            )
        }),
        "verdict" => on_row(view, "run", |r| {
            if !drafting {
                return notify("enter opens the draft first");
            }
            let current = state.form("draft")["verdict"]
                .as_str()
                .map_or_else(|| s(&r["verdict"]), str::to_owned);
            let next = if current == "approve" {
                "request_changes"
            } else {
                "approve"
            };
            json!({ "form": { "id": "draft", "values": { "verdict": next } } })
        }),
        "open" => on_row(view, "run", open_link),
        "requests" => open_tab("page:reviews:requests"),
        _ => return None,
    })
}

pub(crate) fn run(name: &str, view: &ViewContext) -> Option<Value> {
    match view.tab.as_str() {
        REQUESTS => requests(name, view),
        RUNS => runs(name, view),
        _ => None,
    }
}
