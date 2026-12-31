//! The pages' specifications.

use serde_json::{Map, Value, json};
use vett_ui::{EVERYWHERE, column, declared_action, field, rule};

use super::{DRAFTS, REQUESTS, RUNS};

const RUN_STATES: [&str; 6] = [
    "queued",
    "running",
    "drafted",
    "posted",
    "failed",
    "cancelled",
];

fn text(key: &str) -> Value {
    field(key, "text", json!({}))
}

fn searched(key: &str) -> Value {
    field(key, "text", json!({ "text": true }))
}

fn unsorted(key: &str) -> Value {
    field(key, "text", json!({ "sortable": false }))
}

fn requests() -> Value {
    json!({
        "title": "Reviews",
        "icon": "review",
        "shortcut": "r",
        "position": 30,
        "key": "id",
        "surfaces": EVERYWHERE,
        "fields": [
            searched("pr"),
            searched("project"),
            text("repo"),
            field("number", "number", json!({})),
            unsorted("ref"),
            searched("title"),
            field("author", "text", json!({ "text": true, "aliases": ["by"] })),
            field("stage", "enum", json!({ "values": ["draft", "ready"], "is": true })),
            unsorted("draft"),
            text("branch"),
            text("base"),
            unsorted("head_sha"),
            text("milestone"),
            field("labels", "tags", json!({ "aliases": ["label"] })),
            text("status"),
            field("ci", "enum", json!({ "values": ["success", "failure", "pending", "none"] })),
            field("conflict", "bool", json!({})),
            unsorted("checks"),
            unsorted("failed"),
            unsorted("failed_url"),
            text("review_status"),
            field("run", "enum", json!({ "values": RUN_STATES })),
            text("run_id"),
            unsorted("run_key"),
            unsorted("review"),
            unsorted("run_verdict"),
            unsorted("run_summary"),
            field("run_comments", "tags", json!({ "sortable": false })),
            field("draft_comments", "tags", json!({ "sortable": false })),
            field("included", "tags", json!({ "sortable": false })),
            field("run_cost", "number", json!({})),
            unsorted("run_reason"),
            unsorted("draft_json"),
            field("updated", "time", json!({ "aliases": ["age"] })),
            unsorted("url"),
        ],
        "columns": [
            column("pr", "PR", Some(22)),
            column("title", "title", None),
            column("status", "status", Some(12)),
            column("checks", "checks", Some(13)),
            column("author", "author", Some(14)),
            column("updated", "age", Some(5)),
            column("draft", "draft", Some(5)),
            column("review", "review", Some(18)),
        ],
        "rules": [
            rule("ci_failing", "CI failing", "danger", "ci:failure"),
            rule("conflict", "Conflict", "danger", "is:conflict"),
            rule("drafted", "Draft to post", "info", "run:drafted"),
            rule("needs_review", "Needs review", "warning", "no:run is:ready"),
        ],
        "actions": {
            "start": declared_action("Start reviews", "s", "many", true),
            "post": declared_action("Post review", "P", "many", false),
            // The draft editor's save, for the run named by `args.for`.
            "edit_draft": declared_action("Save draft", "w", "any", false),
            "milestone": declared_action("Set milestone", "m", "many", false),
            "labels": declared_action("Change labels", "L", "many", false),
        },
        "refresh_on": ["review.*", "forge.*"],
        "refresh_every": "90s",
    })
}

fn runs() -> Value {
    json!({
        "title": "Review runs",
        "icon": "agent",
        "position": 31,
        "key": "id",
        "surfaces": EVERYWHERE,
        "fields": [
            text("short_id"),
            searched("pr"),
            searched("project"),
            text("repo"),
            field("number", "number", json!({})),
            unsorted("ref"),
            searched("title"),
            field("author", "text", json!({ "aliases": ["by"] })),
            field("state", "enum", json!({ "values": RUN_STATES, "is": true })),
            text("effort"),
            text("model"),
            field("priority", "enum", json!({ "values": ["urgent", "high", "normal", "low"] })),
            text("guide"),
            text("verdict"),
            field("comments", "number", json!({})),
            field("summary", "text", json!({ "text": true, "sortable": false })),
            field("draft_comments", "tags", json!({})),
            field("included", "tags", json!({})),
            field("cost", "number", json!({})),
            searched("reason"),
            unsorted("note"),
            unsorted("draft_json"),
            field("queued", "time", json!({})),
            field("when", "time", json!({ "aliases": ["age"] })),
            unsorted("url"),
        ],
        "columns": [
            column("short_id", "id", Some(8)),
            column("pr", "PR", Some(22)),
            column("state", "state", Some(9)),
            column("effort", "effort", Some(6)),
            column("guide", "guide", Some(16)),
            column("when", "age", Some(5)),
            column("cost", "cost", Some(6)),
            column("note", "title / reason", None),
        ],
        "rules": [
            rule("failed", "Failed", "danger", "is:failed"),
            rule("drafted", "Ready to post", "info", "is:drafted"),
            rule("running", "Running", "warning", "is:running"),
        ],
        "actions": {
            "post": declared_action("Post review", "P", "many", false),
            "cancel": declared_action("Cancel review", "c", "many", false),
            "delete": declared_action("Delete run", "x", "many", false),
            // The draft editor's save: verdict, summary and which comments are included
            // (`include`: the comment lines, as in `draft_comments`).
            "edit_draft": declared_action("Save draft", "w", "one", false),
            "retry": declared_action("Retry review", "R", "many", true),
        },
        "refresh_on": ["review.*"],
    })
}

fn drafts() -> Value {
    json!({
        "title": "Drafts",
        "icon": "review",
        "position": 32,
        "key": "id",
        "surfaces": EVERYWHERE,
        "fields": [
            text("short_id"),
            searched("pr"),
            searched("project"),
            text("repo"),
            field("number", "number", json!({})),
            unsorted("ref"),
            searched("title"),
            field("author", "text", json!({ "aliases": ["by"] })),
            text("state"),
            text("effort"),
            text("model"),
            text("guide"),
            field("verdict", "enum", json!({ "values": ["approve", "request_changes"] })),
            field("comments", "number", json!({})),
            unsorted("posting"),
            field("summary", "text", json!({ "text": true, "sortable": false })),
            field("draft_comments", "tags", json!({ "sortable": false })),
            field("included", "tags", json!({ "sortable": false })),
            field("marked_comments", "tags", json!({ "sortable": false })),
            field("cost", "number", json!({})),
            unsorted("draft_json"),
            field("when", "time", json!({ "aliases": ["age"] })),
            unsorted("url"),
        ],
        "columns": [
            column("pr", "PR", Some(22)),
            column("title", "title", None),
            column("author", "author", Some(14)),
            column("verdict", "verdict", Some(15)),
            column("posting", "comments", Some(8)),
            column("when", "age", Some(5)),
            column("cost", "cost", Some(6)),
        ],
        "rules": [
            rule("changes", "Requests changes", "warning", "verdict:request_changes"),
            rule("approves", "Approves", "success", "verdict:approve"),
        ],
        "actions": {
            "post": declared_action("Post review", "P", "many", false),
            "delete": declared_action("Delete draft", "x", "many", false),
            // The draft editor's save, for the run named by `args.for`.
            "edit_draft": declared_action("Save draft", "w", "any", false),
        },
        "refresh_on": ["review.*"],
    })
}

pub(crate) fn tabs() -> Map<String, Value> {
    Map::from_iter([
        (REQUESTS.to_owned(), requests()),
        (RUNS.to_owned(), runs()),
        (DRAFTS.to_owned(), drafts()),
    ])
}
