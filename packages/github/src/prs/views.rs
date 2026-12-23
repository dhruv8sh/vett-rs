//! Both surfaces' views and keys. They differ in the hint lines (terminal) and in the
//! toolbar and buttons (desktop).

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    Model, Page, TabPage, TableOpts, ViewState, block, button, command as cmd, copy, counts,
    detail_open, dismiss, field_spec, form, kv, len, link, merge, nothing, notify, on_row, open,
    open_tab_at, open_url, page, page_commands, paged, pair, prune, run_page_command, s, table,
    text, title, toolbar, v, with_toolbar,
};

const TAB: &str = "prs";

const RULES: [(&str, &str, &str); 5] = [
    ("ci_failing", "CI failing", "danger"),
    ("conflict", "Conflict", "danger"),
    ("changes_requested", "Changes requested", "warning"),
    ("unresolved", "Unresolved threads", "info"),
    ("stale", "Stale", "muted"),
];

/// The detail pane's pages, in order (`state.page` is 1-based).
const PAGES: [&str; 3] = ["Overview", "Checks", "Labels"];

/// Key, command, short name, help.
const ITEM_KEYS: [(&str, &str, &str, &str); 14] = [
    ("o", "open", "open", "open the PR in the browser"),
    (
        "f",
        "failing_check",
        "failing check",
        "open the first failing CI check in the browser",
    ),
    ("c", "comment", "comment", "post a comment on the PR"),
    (
        "y",
        "copy_url",
        "copy url",
        "copy the PR's URL to the clipboard",
    ),
    (
        "s",
        "review",
        "review",
        "start an agent review of the selected PRs",
    ),
    (
        "M",
        "merge",
        "merge",
        "merge the PR (asks first); not for drafts or conflicting PRs",
    ),
    (
        "T",
        "train",
        "merge train",
        "put the selected PRs in the merge train",
    ),
    ("A", "assign", "assign", "add assignees to the selected PRs"),
    (
        "B",
        "board_status",
        "board status",
        "move the PR on its project board",
    ),
    (
        "d",
        "draft",
        "draft",
        "mark the PR as draft, or as ready for review",
    ),
    ("m", "milestone", "milestone", "set the PR's milestone"),
    ("V", "runs", "review runs", "go to the PR's review runs"),
    ("L", "labels", "labels", "add or remove the PR's labels"),
    (
        "I",
        "issue",
        "issue",
        "open a new issue in the PR's repository",
    ),
];

pub(crate) fn commands() -> Vec<Command> {
    let mut inspect = cmd(
        TAB,
        "inspect",
        "enter",
        "inspect",
        "show or hide the PR's details: overview, checks and labels",
        true,
    );
    inspect.keys.push("v".into());
    let mut out = vec![
        inspect,
        cmd(
            TAB,
            "close",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        cmd(
            TAB,
            "toggle_mine",
            "a",
            "mine/all",
            "show only your PRs, or everyone's open PRs in your projects",
            false,
        ),
    ];
    out.extend(
        ITEM_KEYS
            .iter()
            .map(|(key, name, short, help)| cmd(TAB, name, key, short, help, true)),
    );
    out.extend(page_commands(TAB, PAGES.len()));
    out
}

// ---------------------------------------------------------------- rows

fn cell(r: &Value, key: &str) -> String {
    s(&r[key])
}

fn is_empty(r: &Value, key: &str) -> bool {
    vett_ui::empty(&r[key])
}

/// `owner/name#12`.
fn reference(r: &Value) -> String {
    format!("{}#{}", cell(r, "repo"), cell(r, "number"))
}

fn checks_tone(r: &Value) -> Option<&'static str> {
    let ci = cell(r, "ci");
    if v(&r["conflict"]) == true || ci == "failure" {
        Some("danger")
    } else if ci == "pending" {
        Some("warning")
    } else {
        (ci == "success").then_some("success")
    }
}

/// Why `action` does not apply to the row. Keys say the reason instead of acting; the
/// buttons and the detail's key line leave the action out.
fn blocked(r: &Value, action: &str) -> Option<String> {
    match action {
        "merge" if cell(r, "stage") == "draft" => {
            Some("a draft cannot be merged: mark it ready first (d)".into())
        }
        "merge" if v(&r["conflict"]) == true => Some(format!(
            "it conflicts with {}: rebase or merge the base first",
            cell(r, "base")
        )),
        "failing" if is_empty(r, "failed_url") => Some("no failing check with a link".into()),
        "status" if is_empty(r, "status") => Some("it is not on a project board".into()),
        _ => None,
    }
}

/// The detail's key line: only what applies to `r`.
fn key_line(r: &Value) -> String {
    [
        ("o", "open", ""),
        ("f", "failing check", "failing"),
        ("c", "comment", ""),
        ("s", "review", ""),
        ("V", "review runs", ""),
        ("M", "merge", "merge"),
        ("T", "merge train", ""),
        ("d", "draft/ready", ""),
        ("A", "assign", ""),
        ("B", "board status", "status"),
        ("m", "milestone", ""),
        ("L", "labels", ""),
        ("I", "issue", ""),
    ]
    .iter()
    .filter(|(_, _, action)| blocked(r, action).is_none())
    .map(|(key, what, _)| format!("{key} {what}"))
    .collect::<Vec<_>>()
    .join(" · ")
}

// ---------------------------------------------------------------- detail

fn overview(r: &Value) -> Value {
    let ci_failed = cell(r, "ci") == "failure";
    let author = if v(&r["mine"]) == true {
        format!("{} (you)", cell(r, "author"))
    } else {
        cell(r, "author")
    };
    kv(vec![
        pair("title", cell(r, "title"), ci_failed.then_some("danger")),
        pair(
            "branch",
            format!("{} → {}", cell(r, "branch"), cell(r, "base")),
            None,
        ),
        pair(
            "stage",
            cell(r, "stage"),
            (cell(r, "stage") == "draft").then_some("muted"),
        ),
        pair(
            "status",
            if is_empty(r, "status") {
                "- (not on a board)".into()
            } else {
                cell(r, "status")
            },
            None,
        ),
        pair("author", author, None),
        pair("needs", cell(r, "needs"), checks_tone(r)),
        pair("url", cell(r, "url"), None),
    ])
}

fn threads(r: &Value) -> f64 {
    vett_ui::num(&r["unresolved"]).unwrap_or(0.0)
}

fn checks(r: &Value) -> Value {
    let review = cell(r, "review");
    let failing = !is_empty(r, "failed");
    let conflict = v(&r["conflict"]) == true;
    kv(vec![
        pair("checks", cell(r, "checks"), checks_tone(r)),
        pair(
            "runs",
            format!(
                "{} total, {} running",
                cell(r, "ci_total"),
                cell(r, "ci_pending")
            ),
            None,
        ),
        pair(
            "failing",
            if failing {
                cell(r, "failed")
            } else {
                "none".into()
            },
            failing.then_some("danger"),
        ),
        pair(
            "conflicts",
            if conflict {
                "conflicting: rebase or merge the base"
            } else {
                "none"
            },
            conflict.then_some("danger"),
        ),
        pair(
            "review",
            review.clone(),
            match review.as_str() {
                "changes_requested" => Some("warning"),
                "approved" => Some("success"),
                _ => None,
            },
        ),
        pair("changes by", cell(r, "changes_by"), Some("warning")),
        pair(
            "threads",
            if threads(r) > 0.0 {
                format!("{} unresolved", cell(r, "unresolved"))
            } else {
                String::new()
            },
            Some("info"),
        ),
    ])
}

fn labels(r: &Value) -> Value {
    let or_none = |key| {
        if is_empty(r, key) {
            "none".into()
        } else {
            cell(r, key)
        }
    };
    kv(vec![
        pair("labels", or_none("labels"), None),
        pair("milestone", or_none("milestone"), None),
    ])
}

fn detail(view: &ViewContext) -> Value {
    let Some(r) = Model::of(view).focused() else {
        return block(
            Some("Pull request"),
            nothing("no pull request selected"),
            None,
        );
    };
    let failing = cell(r, "ci") == "failure" || v(&r["conflict"]) == true;
    let mut pages: Vec<TabPage> = PAGES
        .iter()
        .map(|t| TabPage::new(*t, Value::Null))
        .collect();
    pages[1].badge = if failing {
        Some("!".into())
    } else {
        (threads(r) > 0.0).then(|| cell(r, "unresolved"))
    };
    pages[1].tone = if failing {
        Some("danger".into())
    } else {
        (cell(r, "review") == "changes_requested").then(|| "warning".into())
    };
    let selected = ViewState::of(view).int("page").unwrap_or(1);
    let body = paged(pages, selected, "page", |i| match i {
        0 => overview(r),
        1 => checks(r),
        _ => labels(r),
    });
    let body = if view.surface == Surface::Gui {
        body
    } else {
        vett_ui::col(
            vec![
                body,
                text(format!("[ ] or 1-3 pages · {}", key_line(r)), Some("muted")),
            ],
            vec![vett_ui::fill(1), len(2)],
        )
    };
    block(Some(&format!("PR {}", reference(r))), body, None)
}

// ---------------------------------------------------------------- wizards

pub(crate) fn assign_fields() -> Vec<Value> {
    let required = json!({ "required": true });
    vec![field_spec(
        "add",
        "logins (space separated)",
        "text",
        required,
    )]
}

pub(crate) fn comment_fields() -> Vec<Value> {
    let required = json!({ "required": true });
    vec![field_spec("body", "comment (markdown)", "text", required)]
}

#[allow(clippy::too_many_lines, reason = "one arm per wizard")]
fn wizard(view: &ViewContext) -> Option<Value> {
    let model = Model::of(view);
    let r = model.focused()?;
    let n = model.action_rows().len();
    let none = || json!({});
    let required = || json!({ "required": true });
    let check = || json!({ "value": false });
    let text_field = |key: &str, label: &str, opts: Value| field_spec(key, label, "text", opts);
    let boxed = |title: String, id: &str, fields: Vec<Value>, label: &str, tone: Option<&str>| {
        block(Some(&title), form(id, fields, label, id, None), tone)
    };
    let many = |verb: &str| {
        if n > 1 {
            format!("{verb} {n} pull requests")
        } else {
            format!("{verb} {}", reference(r))
        }
    };
    Some(match ViewState::of(view).mode()? {
        "review" => boxed(
            many("Review"),
            "review",
            vec![
                field_spec(
                    "effort",
                    "effort",
                    "select",
                    json!({ "options": ["medium", "low", "high", "max"], "value": "medium" }),
                ),
                text_field("model", "model (empty: default)", none()),
                field_spec(
                    "priority",
                    "priority",
                    "select",
                    json!({ "options": ["normal", "high", "low"], "value": "normal" }),
                ),
                text_field("agents", "agents (how many; empty: the profile's)", none()),
                field_spec(
                    "force_over_cap",
                    "start even over the cost cap",
                    "check",
                    check(),
                ),
            ],
            if n > 1 {
                "Start reviews"
            } else {
                "Start review"
            },
            None,
        ),
        "merge" => boxed(
            format!("Merge {}?", reference(r)),
            "merge",
            vec![
                field_spec(
                    "method",
                    "method",
                    "select",
                    json!({ "options": ["squash", "merge", "rebase"], "value": "squash" }),
                ),
                field_spec("stack", "merge the stack below it too", "check", check()),
                field_spec("force", "merge despite failing checks", "check", check()),
            ],
            "Merge",
            Some("warning"),
        ),
        "milestone" => boxed(
            format!("Milestone of {}", reference(r)),
            "milestone",
            vec![text_field(
                "milestone",
                "milestone (title)",
                json!({ "value": cell(r, "milestone") }),
            )],
            "Set milestone",
            None,
        ),
        "labels" => {
            let now = if is_empty(r, "labels") {
                "none".into()
            } else {
                cell(r, "labels")
            };
            boxed(
                format!("Labels of {} (now: {now})", reference(r)),
                "labels",
                vec![text_field("edit", "+add -remove", required())],
                "Change labels",
                None,
            )
        }
        "assign" => boxed(many("Assign"), "assign", assign_fields(), "Assign", None),
        "status" => boxed(
            format!(
                "Board status of {} (now: {})",
                reference(r),
                cell(r, "status")
            ),
            "status",
            vec![text_field(
                "status",
                "status (a column of the board)",
                json!({ "required": true, "value": cell(r, "status") }),
            )],
            "Set status",
            None,
        ),
        "comment" => boxed(
            format!("Comment on {}", reference(r)),
            "comment",
            comment_fields(),
            "Post comment",
            None,
        ),
        "issue" => boxed(
            format!("New issue in {}", cell(r, "repo")),
            "issue",
            vec![
                text_field("title", "title", required()),
                text_field("body", "body", none()),
                text_field("labels", "labels (space separated)", none()),
                text_field(
                    "milestone",
                    "milestone",
                    json!({ "value": cell(r, "milestone") }),
                ),
            ],
            "Create issue",
            None,
        ),
        _ => return None,
    })
}

// ---------------------------------------------------------------- pages

/// The query with `is:mine` added, or removed when it is there.
fn toggled_mine(query: &str) -> String {
    let q = if query.contains("is:mine") {
        query.replace("is:mine", "")
    } else {
        format!("is:mine {query}")
    };
    q.trim().to_owned()
}

/// What the highlighted pull request can do (desktop).
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let state = ViewState::of(view);
    let opens = |label: &str, mode: &str| button(label, state.set(json!({ "mode": mode })));
    let runs =
        |label: &str, action: &str| button(label, json!({ "action": action, "rows": [r["id"]] }));
    let mut items = vec![
        merge(
            opens("Start review…", "review"),
            json!({ "variant": "primary" }),
        ),
        opens("Comment…", "comment"),
        button("Review runs", review_runs(r)),
    ];
    if !is_empty(r, "failed_url") {
        items.push(link("Failing check", cell(r, "failed_url")));
    }
    if blocked(r, "merge").is_none() {
        items.push(opens("Merge…", "merge"));
    }
    items.push(runs("Add to the merge train", "train"));
    let ready = if cell(r, "stage") == "draft" {
        "Mark ready"
    } else {
        "Convert to draft"
    };
    items.push(runs(ready, "draft"));
    items.push(opens("Assign…", "assign"));
    if blocked(r, "status").is_none() {
        items.push(opens("Set board status…", "status"));
    }
    items.push(opens("Set milestone…", "milestone"));
    items.push(opens("Edit labels…", "labels"));
    items.push(opens("New issue…", "issue"));
    items.push(link("Open on GitHub", cell(r, "url")));
    toolbar(items)
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let mine = model.query().contains("is:mine");
    // Showing only yours, the author column says nothing.
    let opts = TableOpts {
        columns: mine.then(|| {
            ["id", "title", "needs", "updated"]
                .map(String::from)
                .to_vec()
        }),
        align: Some("left"),
        ..TableOpts::default()
    };
    let empty = if mine {
        "no open pull requests of yours (a: everyone's)"
    } else {
        "no open pull requests"
    };
    let body = page(Page {
        header: Some(counts(model, &RULES)),
        main: block(Some(&title(model, model.query())), table(empty, opts), None),
        detail: detail_open(view).then(|| detail(view)),
        actions: gui.then(|| actions(view)).flatten(),
        wizard: wizard(view),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    });
    let top = gui
        .then(|| {
            let label = if mine { "Show everyone's" } else { "Show mine" };
            toolbar(vec![button(
                label,
                json!({ "query": toggled_mine(model.query()) }),
            )])
        })
        .flatten();
    prune(with_toolbar(top, body))
}

// ---------------------------------------------------------------- keys

/// The Review runs tab, showing this PR's runs.
fn review_runs(r: &Value) -> Value {
    let query = format!("repo:{} number:{}", cell(r, "repo"), cell(r, "number"));
    open_tab_at("page:github:runs", &query)
}

/// Opens wizard `mode` on the highlighted PR.
fn opener(view: &ViewContext, mode: &str, values: impl FnOnce(&Value) -> Value) -> Value {
    on_row(view, "pull request", |r| open(view, mode, values(r)))
}

/// `then` unless `action` is blocked for the highlighted PR.
fn guarded(view: &ViewContext, action: &str, then: impl FnOnce(&Value) -> Value) -> Value {
    on_row(view, "pull request", |r| match blocked(r, action) {
        Some(why) => notify(format!("{}: {why}", reference(r))),
        None => then(r),
    })
}

pub(crate) fn command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    // The terminal pages the detail with keys; the desktop's page titles are clickable.
    let paging = view.surface == Surface::Tui && detail_open(view);
    if let Some(effects) = run_page_command(view, name, PAGES.len(), "page", paging) {
        return Ok(prune(effects));
    }
    let none = || json!({});
    let on_pr = |f: &dyn Fn(&Value) -> Value| on_row(view, "pull request", f);
    Ok(prune(match name {
        "inspect" => ViewState::of(view).set(json!({ "detail": !detail_open(view) })),
        "close" => dismiss(view, detail_open(view)),
        "toggle_mine" => json!({ "query": toggled_mine(Model::of(view).query()) }),
        "open" => on_pr(&|r| open_url(&cell(r, "url"))),
        "runs" => on_pr(&review_runs),
        "failing_check" => guarded(view, "failing", |r| open_url(&cell(r, "failed_url"))),
        "comment" => opener(view, "comment", |_| none()),
        "copy_url" => on_pr(&|r| copy(&cell(r, "url"))),
        "review" => opener(
            view,
            "review",
            |_| json!({ "effort": "medium", "priority": "normal" }),
        ),
        "merge" => guarded(view, "merge", |_| {
            open(view, "merge", json!({ "method": "squash" }))
        }),
        "assign" => opener(view, "assign", |_| none()),
        "board_status" => guarded(view, "status", |r| {
            open(view, "status", json!({ "status": cell(r, "status") }))
        }),
        "draft" | "train" => {
            let model = Model::of(view);
            if model.focused().is_none() && model.selected().is_empty() {
                notify("nothing selected")
            } else {
                json!({ "action": name })
            }
        }
        "milestone" => opener(
            view,
            "milestone",
            |r| json!({ "milestone": cell(r, "milestone") }),
        ),
        "labels" => opener(view, "labels", |_| none()),
        "issue" => opener(
            view,
            "issue",
            |r| json!({ "milestone": cell(r, "milestone") }),
        ),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    }))
}
