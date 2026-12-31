//! The keys, the same on both surfaces.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, ViewContext};
use vett_ui::{
    Model, ViewState, close, command, copy, detail_open, dismiss, merge, notify, on_phone, on_row,
    on_rows, open, open_tab, open_url, pass, s,
};

use super::{DRAFTS, REQUESTS, RUNS};
use crate::issues::mobile::opened;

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
    let d = |name: &str, key: &str, short: &str, help: &str, on_item: bool| {
        command(DRAFTS, name, key, short, help, on_item).in_context(if on_item {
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
            "inspect",
            "i",
            "inspect",
            "show or hide the run: its verdict, summary and comments",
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
        d(
            "inspect",
            "enter",
            "read",
            "show or hide the whole draft: summary and comments",
            true,
        ),
        d(
            "edit",
            "e",
            "edit",
            "edit the draft: verdict, summary and which comments are posted",
            true,
        ),
        d(
            "post",
            "P",
            "post",
            "post the selected (or highlighted) drafts (asks first)",
            true,
        ),
        d(
            "delete",
            "x",
            "delete",
            "delete the draft and its run; nothing is posted",
            true,
        ),
        d("open", "o", "open", "open the PR in the browser", true),
        d(
            "close",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        d("runs", "J", "runs", "go to the review runs", false),
        d(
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

/// Shows the pane in `status` or run form, or closes it when it already shows that (not on a
/// phone, where it has a button for that).
fn inspect(view: &ViewContext, status: bool) -> Value {
    if on_phone(view) {
        return opened(view, json!({ "status": status }));
    }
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
    open_editor(
        view,
        &r["run_key"],
        &r["run_verdict"],
        &r["run_summary"],
        &r["included"],
    )
}

/// Opens the draft editor on run `r`.
pub(crate) fn edit_run_draft(view: &ViewContext, r: &Value) -> Value {
    open_editor(view, &r["id"], &r["verdict"], &r["summary"], &r["included"])
}

/// The editor belongs to the run it was opened on (`draft_for`): the cursor moving on must
/// not put what was typed on another review.
fn open_editor(
    view: &ViewContext,
    run: &Value,
    verdict: &Value,
    summary: &Value,
    included: &Value,
) -> Value {
    let included = match vett_ui::v(included) {
        Value::Null => json!([]),
        lines => lines,
    };
    let mut out = open(
        view,
        "draft",
        json!({ "verdict": s(verdict), "summary": s(summary), "include": included }),
    );
    out["state"]["draft_for"] = json!(s(run));
    out
}

/// Shows or hides the pane; on a phone it hides with a button.
fn toggle(view: &ViewContext) -> Value {
    if on_phone(view) {
        opened(view, json!({}))
    } else {
        ViewState::of(view).set(json!({ "detail": !detail_open(view) }))
    }
}

/// Whether the draft editor is open on run `r`.
pub(crate) fn editing(view: &ViewContext, r: &Value) -> bool {
    let state = ViewState::of(view);
    state.mode() == Some("draft") && state.str("draft_for") == Some(s(&r["id"]).as_str())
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
        // What was chosen for another start is not for this one.
        "start" => on_rows(view, "request", |_| {
            let values = json!({
                "effort": "", "model": "", "priority": "", "profile": "", "agents": "",
                "force_over_cap": false,
            });
            open(view, "start", values)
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
        "milestone" => on_rows(view, "request", |r| {
            open(
                view,
                "milestone",
                json!({ "milestone": s(&r["milestone"]) }),
            )
        }),
        "labels" => on_rows(view, "request", |_| {
            open(view, "labels", json!({ "add": "", "remove": "" }))
        }),
        "runs" => open_tab("page:github:runs"),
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
    let ended = ["drafted", "posted", "failed", "cancelled"];
    let toggled = || toggle(view);
    Some(match name {
        "inspect" => on_row(view, "run", |_| toggled()),
        "edit" => on_row(view, "run", |r| {
            if s(&r["state"]) == "drafted" && !editing(view, r) {
                return edit_run_draft(view, r);
            }
            toggled()
        }),
        "close" => dismiss(view, detail_open(view)),
        "post" => run_action(view, "post", &["drafted"]),
        "cancel" => run_action(view, "cancel", &["queued", "running"]),
        "delete" => run_action(view, "delete", &ended),
        "retry" => run_action(view, "retry", &["failed", "cancelled"]),
        "discard" => on_row(view, "run", |r| {
            if !editing(view, r) {
                return notify("enter opens the draft first");
            }
            merge(
                json!({ "action": "delete", "rows": [r["id"]] }),
                close(view),
            )
        }),
        "verdict" => on_row(view, "run", |r| {
            if !editing(view, r) {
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
        "requests" => open_tab("page:github:requests"),
        _ => return None,
    })
}

fn drafts(name: &str, view: &ViewContext) -> Option<Value> {
    Some(match name {
        "inspect" => on_row(view, "draft", |_| toggle(view)),
        "edit" => on_row(view, "draft", |r| edit_run_draft(view, r)),
        "post" | "delete" => on_row(view, "draft", |_| json!({ "action": name })),
        "open" => on_row(view, "draft", open_link),
        "close" => dismiss(view, detail_open(view)),
        "runs" => open_tab("page:github:runs"),
        "requests" => open_tab("page:github:requests"),
        _ => return None,
    })
}

pub(crate) fn run(name: &str, view: &ViewContext) -> Option<Value> {
    match view.tab.as_str() {
        REQUESTS => requests(name, view),
        RUNS => runs(name, view),
        DRAFTS => drafts(name, view),
        _ => None,
    }
}
