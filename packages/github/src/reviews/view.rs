//! The pages on both surfaces: a table, a detail pane, wizards, and on the desktop buttons.

use serde_json::{Value, json};
use vett_sdk::protocol::{Surface, ViewContext};
use vett_ui::{
    Model, Page, TableOpts, ViewState, block, button, col, counts_noted, detail_open, empty,
    field_spec, fill, form, kv, len, link, markdown, nothing, num, on_phone, page, pair, prune, s,
    table, text, title, toolbar, truthy, v,
};

use super::keys::{edit_request_draft, edit_run_draft, editing, postable, run};
use super::mobile;

const EFFORTS: [&str; 5] = ["", "low", "medium", "high", "max"];
const PRIORITIES: [&str; 5] = ["", "urgent", "high", "normal", "low"];
const VERDICTS: [&str; 2] = ["approve", "request_changes"];

pub(super) const REQUEST_RULES: [(&str, &str, &str); 4] = [
    ("ci_failing", "CI failing", "danger"),
    ("conflict", "Conflict", "danger"),
    ("drafted", "Draft to post", "info"),
    ("needs_review", "Needs review", "warning"),
];

pub(super) const RUN_RULES: [(&str, &str, &str); 3] = [
    ("failed", "Failed", "danger"),
    ("drafted", "Ready to post", "info"),
    ("running", "Running", "warning"),
];

pub(super) const DRAFT_RULES: [(&str, &str, &str); 2] = [
    ("changes", "Requests changes", "warning"),
    ("approves", "Approves", "success"),
];

fn run_tone(state: &str) -> Option<&'static str> {
    match state {
        "failed" => Some("danger"),
        "drafted" => Some("info"),
        "running" | "queued" => Some("warning"),
        "posted" => Some("success"),
        "cancelled" => Some("muted"),
        _ => None,
    }
}

fn ci_tone(ci: &str) -> Option<&'static str> {
    match ci {
        "failure" => Some("danger"),
        "pending" => Some("warning"),
        "success" => Some("success"),
        _ => None,
    }
}

fn verdict_tone(verdict: &str) -> &'static str {
    if verdict == "request_changes" {
        "warning"
    } else {
        "success"
    }
}

fn bold(content: &str) -> Value {
    json!({ "type": "text", "text": content, "bold": true })
}

fn cost(cell: &Value) -> String {
    num(cell).map_or_else(String::new, |c| format!("${c:.2}"))
}

/// A column of parts, each with its size.
fn stacked(parts: Vec<(Value, Value)>) -> Value {
    let (children, sizes) = parts.into_iter().unzip();
    col(children, sizes)
}

fn height(kv: &Value) -> Value {
    let lines = kv["pairs"].as_array().map_or(0, Vec::len);
    len(u16::try_from(lines).unwrap_or(u16::MAX))
}

// ---------------------------------------------------------------- requests

fn status_detail(r: &Value, surface: Surface) -> Value {
    let (ci, stage) = (s(&r["ci"]), s(&r["stage"]));
    let conflict = truthy(&r["conflict"]);
    let pairs = kv(vec![
        pair("author", format!("@{}", s(&r["author"])), None),
        pair(
            "stage",
            stage.clone(),
            (stage == "draft").then_some("muted"),
        ),
        pair(
            "branch",
            format!("{} → {}", s(&r["branch"]), s(&r["base"])),
            None,
        ),
        pair(
            "conflicts",
            if conflict { "merge conflicts" } else { "none" },
            Some(if conflict { "danger" } else { "success" }),
        ),
        pair("CI", ci.clone(), ci_tone(&ci)),
        pair("failing", s(&r["failed"]), Some("danger")),
        pair("reviews", s(&r["review_status"]), None),
        pair("board", s(&r["status"]), None),
        pair("milestone", s(&r["milestone"]), None),
        pair("labels", s(&r["labels"]), None),
        pair("review run", s(&r["review"]), run_tone(&s(&r["run"]))),
    ]);
    let mut parts = vec![(bold(&s(&r["title"])), len(1)), (pairs, fill(1))];
    if surface == Surface::Tui {
        let keys = match s(&r["run"]).as_str() {
            "" => "s start review · o open · m milestone · L labels",
            "drafted" => "enter review run · e edit draft · P post · o open",
            _ => "enter review run · s start review · o open · m milestone · L labels",
        };
        let keys = if empty(&r["failed_url"]) {
            keys.to_owned()
        } else {
            format!("f failing check · {keys}")
        };
        parts.push((text(keys, Some("muted")), len(1)));
    }
    block(
        Some(&format!("PR status: {}", s(&r["pr"]))),
        stacked(parts),
        None,
    )
}

/// The request's review run, in place.
fn request_run_detail(r: &Value, surface: Surface) -> Value {
    let keys = if s(&r["run"]) == "drafted" {
        "e edit draft · P post · v PR status · J runs · o open"
    } else {
        "v PR status · J runs · o open"
    };
    run_in_full(r, surface, keys)
}

/// A run with its whole draft: the summary and every comment.
fn run_in_full(r: &Value, surface: Surface, keys: &str) -> Value {
    let state = s(&r["run"]);
    let verdict = s(&r["run_verdict"]);
    let pairs = kv(vec![
        pair("state", state.clone(), run_tone(&state)),
        pair("verdict", verdict.clone(), Some(verdict_tone(&verdict))),
        pair("cost", cost(&r["run_cost"]), None),
        pair("reason", s(&r["run_reason"]), Some("danger")),
    ]);
    let size = height(&pairs);
    let mut parts = vec![(bold(&s(&r["title"])), len(1)), (pairs, size)];
    if !empty(&r["run_summary"]) {
        parts.push((
            block(Some("summary"), markdown(s(&r["run_summary"])), None),
            fill(1),
        ));
    }
    let comments: Vec<String> = v(&r["run_comments"])
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| format!("- {}", s(c)))
        .collect();
    if !comments.is_empty() {
        let heading = format!("draft comments ({})", comments.len());
        parts.push((
            block(Some(&heading), markdown(comments.join("\n")), None),
            fill(2),
        ));
    }
    if parts.len() == 2 {
        let waiting = match state.as_str() {
            "queued" => "waiting to start",
            "running" => "the agent is reviewing",
            _ => "no draft",
        };
        parts.push((nothing(waiting), fill(1)));
    }
    if surface == Surface::Tui {
        parts.push((text(keys, Some("muted")), len(1)));
    }
    let heading = format!("Review {} · {}", s(&r["run_id"]), s(&r["pr"]));
    block(Some(&heading), stacked(parts), None)
}

/// Whether the pane shows the status of request `r` and not its run.
pub(super) fn shows_status(view: &ViewContext, r: &Value) -> bool {
    ViewState::of(view).bool("status") == Some(true) || s(&r["run_id"]).is_empty()
}

pub(super) fn request_detail(view: &ViewContext) -> Value {
    let Some(r) = Model::of(view).focused() else {
        return block(Some("PR status"), nothing("no request selected"), None);
    };
    if shows_status(view, r) {
        status_detail(r, view.surface)
    } else {
        request_run_detail(r, view.surface)
    }
}

fn select(key: &str, label: &str, options: &[&str]) -> Value {
    field_spec(key, label, "select", json!({ "options": options }))
}

fn input(key: &str, label: &str) -> Value {
    field_spec(key, label, "text", json!({}))
}

fn start_form(model: Model<'_>) -> Value {
    let n = model.action_rows().len();
    let plural = if n == 1 { "" } else { "s" };
    block(
        Some(&format!("Start {n} review{plural}")),
        form(
            "start",
            vec![
                select("effort", "effort (empty: the project's default)", &EFFORTS),
                input("model", "model"),
                select("priority", "priority", &PRIORITIES),
                input("profile", "profile"),
                input("agents", "agents (split a large diff)"),
                field_spec(
                    "force_over_cap",
                    "start even over the daily cost cap",
                    "check",
                    json!({ "value": false }),
                ),
            ],
            &format!("Start review{plural}"),
            "start",
            None,
        ),
        None,
    )
}

fn milestone_form(model: Model<'_>) -> Value {
    let r = model.target().unwrap_or(&Value::Null);
    block(
        Some(&format!(
            "Milestone of {}",
            model.about(|r| s(&r["pr"]), "pull request")
        )),
        form(
            "milestone",
            vec![field_spec(
                "milestone",
                "milestone (empty: none)",
                "text",
                json!({ "value": s(&r["milestone"]) }),
            )],
            "Set milestone",
            "milestone",
            None,
        ),
        None,
    )
}

fn labels_form(model: Model<'_>) -> Value {
    let of = |r: &Value| format!("{} (now: {})", s(&r["pr"]), s(&r["labels"]));
    block(
        Some(&format!("Labels of {}", model.about(of, "pull request"))),
        form(
            "labels",
            vec![
                input("add", "add (quote one with spaces)"),
                input("remove", "remove (quote one with spaces)"),
            ],
            "Change labels",
            "labels",
            None,
        ),
        None,
    )
}

fn link_to(r: &Value) -> Option<Value> {
    let url = s(&r["url"]);
    (!url.is_empty()).then(|| link(s(&r["pr"]), url))
}

fn request_actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let wizard = |label: &str, name: &str| button(label, run(name, view).unwrap_or_default());
    let mut items = vec![wizard("Start review…", "start")];
    if s(&r["run"]) == "drafted" {
        items.push(button("Edit draft…", edit_request_draft(view, r)));
    }
    let drafted = postable(view);
    if !drafted.is_empty() {
        let label = match drafted.len() {
            1 => "Post review".to_owned(),
            n => format!("Post {n} reviews"),
        };
        items.push(button(&label, json!({ "action": "post", "rows": drafted })));
    }
    items.push(wizard("Set milestone…", "milestone"));
    items.push(wizard("Edit labels…", "labels"));
    let failing = s(&r["failed_url"]);
    if !failing.is_empty() {
        items.push(link("Failing check", failing));
    }
    items.extend(link_to(r));
    toolbar(items)
}

fn table_of(view: &ViewContext, none: &str, beside: &[&str]) -> Value {
    let model = Model::of(view);
    let opts = TableOpts {
        align: (view.surface == Surface::Gui).then_some("left"),
        columns: vett_ui::beside_detail(view, detail_open(view), beside),
        ..TableOpts::default()
    };
    let none = vett_ui::empty_text(model, none);
    block(Some(&title(model, model.query())), table(&none, opts), None)
}

/// The layout both pages share.
fn layout(view: &ViewContext, mut page_of: Page) -> Value {
    let model = Model::of(view);
    if view.surface == Surface::Tui {
        page_of.actions = None;
        page_of.item_hints = Some(model.focused().is_some());
    }
    prune(page(page_of))
}

/// The open form.
pub(super) fn request_wizard(view: &ViewContext) -> Option<Value> {
    let model = Model::of(view);
    let focused = model.focused().unwrap_or(&Value::Null);
    let state = ViewState::of(view);
    match state.mode() {
        Some("draft") => state
            .str("draft_for")
            .and_then(|key| request_draft_editor(focused, key)),
        Some("start") => Some(start_form(model)),
        Some("milestone") => Some(milestone_form(model)),
        Some("labels") => Some(labels_form(model)),
        _ => None,
    }
}

pub(crate) fn requests(view: &ViewContext) -> Value {
    if on_phone(view) {
        return mobile::requests(view);
    }
    let model = Model::of(view);
    layout(
        view,
        Page {
            header: Some(counts_noted(model, &REQUEST_RULES)),
            main: table_of(
                view,
                "no review requests: J shows your review runs",
                &["pr", "title"],
            ),
            actions: request_actions(view),
            detail: detail_open(view).then(|| request_detail(view)),
            wizard: request_wizard(view),
            ..Page::default()
        },
    )
}

// ---------------------------------------------------------------- runs

pub(super) fn run_detail(r: Option<&Value>, surface: Surface) -> Value {
    let Some(r) = r else {
        return block(Some("Run"), nothing("no run selected"), None);
    };
    let (state, verdict) = (s(&r["state"]), s(&r["verdict"]));
    let author = if empty(&r["author"]) {
        String::new()
    } else {
        format!("@{}", s(&r["author"]))
    };
    let pairs = kv(vec![
        pair("pr", s(&r["pr"]), None),
        pair("author", author, None),
        pair("state", state.clone(), run_tone(&state)),
        pair("reason", s(&r["reason"]), Some("danger")),
        pair("effort", s(&r["effort"]), None),
        pair("model", s(&r["model"]), None),
        pair("priority", s(&r["priority"]), None),
        pair("guide", s(&r["guide"]), None),
        pair("verdict", verdict.clone(), Some(verdict_tone(&verdict))),
        pair("comments", s(&r["comments"]), None),
        pair("cost", cost(&r["cost"]), None),
    ]);
    let mut parts = vec![(bold(&s(&r["title"])), len(1)), (pairs, fill(1))];
    if !empty(&r["summary"]) {
        parts.push((
            block(Some("summary"), markdown(s(&r["summary"])), None),
            len(6),
        ));
    }
    if surface == Surface::Tui {
        let keys = match state.as_str() {
            "drafted" => "enter edit the draft · P post · o open · x delete",
            "running" | "queued" => "c cancel · o open",
            _ => "o open · R retry · x delete",
        };
        parts.push((text(keys, Some("muted")), len(1)));
    }
    block(
        Some(&format!("Review {}", s(&r["short_id"]))),
        stacked(parts),
        None,
    )
}

/// The draft editor of a request's run. It shows only on the request it was opened on.
fn request_draft_editor(r: &Value, run_key: &str) -> Option<Value> {
    (s(&r["run_key"]) == run_key && s(&r["run"]) == "drafted").then(|| {
        let run = json!({
            "short_id": r["run_id"],
            "pr": r["pr"],
            "verdict": r["run_verdict"],
            "summary": r["run_summary"],
            "draft_comments": r["draft_comments"],
            "included": r["included"],
        });
        draft_editor(&run, run_key)
    })
}

/// The draft editor of the highlighted run, while it is open on that run.
pub(super) fn run_draft_editor(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused().filter(|r| editing(view, r))?;
    Some(draft_editor(r, &s(&r["id"])))
}

/// The draft editor: verdict, summary, and which comments are posted. Its save names the
/// run: the cursor may have moved since it opened.
fn draft_editor(r: &Value, run_key: &str) -> Value {
    let list = |cell: &Value| match v(cell) {
        Value::Array(a) => a,
        _ => Vec::new(),
    };
    let comments = list(&r["draft_comments"]);
    let mut fields = vec![
        field_spec(
            "verdict",
            "verdict",
            "select",
            json!({ "options": VERDICTS, "value": s(&r["verdict"]) }),
        ),
        field_spec(
            "summary",
            "summary",
            "area",
            json!({ "value": s(&r["summary"]) }),
        ),
    ];
    if !comments.is_empty() {
        fields.push(field_spec(
            "include",
            "comments to post",
            "multi",
            json!({ "options": comments, "value": list(&r["included"]) }),
        ));
    }
    block(
        Some(&format!("Draft of {} · {}", s(&r["short_id"]), s(&r["pr"]))),
        form(
            "draft",
            fields,
            "Save draft",
            "edit_draft",
            Some(json!({ "for": run_key })),
        ),
        Some("info"),
    )
}

pub(super) fn run_actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let state = s(&r["state"]);
    let act =
        |label: &str, action: &str| button(label, json!({ "action": action, "rows": [r["id"]] }));
    let mut items = Vec::new();
    if state == "drafted" {
        items.push(button("Edit draft…", edit_run_draft(view, r)));
        items.push(act("Post review", "post"));
    }
    if matches!(state.as_str(), "queued" | "running") {
        items.push(act("Cancel review", "cancel"));
    }
    if matches!(state.as_str(), "failed" | "cancelled") {
        items.push(act("Retry review", "retry"));
    }
    if !matches!(state.as_str(), "queued" | "running") {
        let label = if state == "drafted" {
            "Delete draft"
        } else {
            "Delete run"
        };
        items.push(act(label, "delete"));
    }
    items.extend(link_to(r));
    toolbar(items)
}

pub(crate) fn runs(view: &ViewContext) -> Value {
    if on_phone(view) {
        return mobile::runs(view);
    }
    let model = Model::of(view);
    let focused = model.focused();
    let wizard = run_draft_editor(view);
    layout(
        view,
        Page {
            header: Some(counts_noted(model, &RUN_RULES)),
            main: table_of(
                view,
                "no review runs: s on a request starts one",
                &["pr", "state"],
            ),
            actions: run_actions(view),
            detail: detail_open(view).then(|| run_detail(focused, view.surface)),
            wizard,
            ..Page::default()
        },
    )
}

// ---------------------------------------------------------------- drafts

pub(super) fn draft_detail(view: &ViewContext) -> Value {
    let Some(r) = Model::of(view).focused() else {
        return block(Some("Draft"), nothing("no draft selected"), None);
    };
    let run = json!({
        "title": r["title"],
        "pr": r["pr"],
        "run": r["state"],
        "run_id": r["short_id"],
        "run_verdict": r["verdict"],
        "run_summary": r["summary"],
        "run_comments": r["marked_comments"],
        "run_cost": r["cost"],
    });
    run_in_full(
        &run,
        view.surface,
        "e edit · P post · x delete · o open · J runs",
    )
}

/// What the page without drafts says.
pub(super) const NO_DRAFTS: &str = "no drafts to post: a review waits here once its agent is done";

pub(crate) fn drafts(view: &ViewContext) -> Value {
    if on_phone(view) {
        return mobile::drafts(view);
    }
    let model = Model::of(view);
    layout(
        view,
        Page {
            header: Some(counts_noted(model, &DRAFT_RULES)),
            main: table_of(view, NO_DRAFTS, &["pr", "verdict"]),
            actions: run_actions(view),
            detail: detail_open(view).then(|| draft_detail(view)),
            wizard: run_draft_editor(view),
            ..Page::default()
        },
    )
}
