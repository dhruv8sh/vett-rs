//! The tab: its specification, rows, actions and exported functions.

use std::cmp::Reverse;

use crate::workflow;
use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, drafted, field, prune, rule, typed_number, words};

pub(crate) const PRIORITIES: [&str; 4] = ["urgent", "high", "normal", "low"];

pub(crate) const STATUSES: [&str; 7] = [
    "planned",
    "claimed",
    "in_progress",
    "in_review",
    "done",
    "blocked",
    "abandoned",
];

/// 1 (urgent) to 4 (low); an unknown priority counts as normal.
fn rank(priority: &str) -> usize {
    PRIORITIES
        .iter()
        .position(|p| *p == priority)
        .map_or(3, |i| i + 1)
}

/// The priority as a badge, `!!!` (urgent) to `!` (normal); a low one has none.
fn marks(priority: &str) -> Value {
    let (text, tone) = match rank(priority) {
        1 => ("!!!", "danger"),
        2 => ("!!", "warning"),
        3 => ("!", "info"),
        _ => return Value::Null,
    };
    json!({ "text": text, "tone": tone })
}

pub(crate) fn tab() -> Value {
    let none = || json!({});
    let text = || json!({ "text": true });
    let fields = vec![
        // What other tabs name a task by (a build's `task`).
        field("id", "text", none()),
        field("slug", "text", json!({ "text": true, "aliases": ["task"] })),
        field("name", "text", text()),
        field("project", "text", text()),
        field("repo", "text", none()),
        field(
            "status",
            "enum",
            json!({
                "values": STATUSES,
                "is": true,
                "aliases": ["state"],
            }),
        ),
        field(
            "kind",
            "enum",
            json!({ "values": ["dev", "review", "triage", "custom"] }),
        ),
        field(
            "priority",
            "enum",
            json!({ "values": PRIORITIES, "aliases": ["prio"] }),
        ),
        // The workflow it goes through, and whether that waits for a person.
        field("workflow", "text", none()),
        field("needs", "enum", json!({ "values": ["you"] })),
        field("rank", "number", none()),
        // The priority as the table shows it.
        field("marks", "text", none()),
        field("owner", "text", none()),
        field("branch", "text", text()),
        field("base", "text", none()),
        field("worktree", "text", json!({ "sortable": false })),
        field("pr", "number", none()),
        field("issue", "number", none()),
        field("created", "time", none()),
        field("updated", "time", none()),
    ];
    json!({
        "title": "Tasks",
        "icon": "task",
        "shortcut": "t",
        "position": 50,
        "surfaces": vett_ui::EVERYWHERE,
        "key": "id",
        "fields": fields,
        "columns": [
            column("marks", "!", Some(5)),
            column("name", "task", None),
            column("project", "project", None),
            column("status", "state", Some(11)),
            column("workflow", "workflow", Some(20)),
            column("kind", "kind", Some(7)),
            column("branch", "branch", None),
            column("worktree", "worktree", None),
        ],
        "rules": [
            rule("needs_you", "Needs you", "warning", "needs:you"),
            rule("urgent", "Urgent", "danger", "priority:urgent -is:done -is:abandoned"),
            rule("blocked", "Blocked", "warning", "is:blocked"),
            rule("high", "High", "warning", "priority:high -is:done -is:abandoned"),
            rule("stale", "Stale", "muted", "updated:<14d -is:done -is:abandoned"),
        ],
        "actions": {
            "raise": declared_action("Raise priority", "+", "many", false),
            "lower": declared_action("Lower priority", "-", "many", false),
            "status": declared_action("Set status", "S", "many", false),
            "delete": declared_action("Delete task", "x", "one", false),
            "abandon": declared_action("Abandon task", "A", "one", false),
            "create": declared_action("Create task", "n", "any", false),
            "open_pr": declared_action("Open pull request", "p", "one", true),
            "launch": declared_action("Launch agent", "l", "one", false),
            // They need arguments, so no key runs them by itself.
            "approve_workflow": { "label": "Approve workflow", "rows": "one", "confirm": "always" },
            "cancel_workflow": { "label": "Cancel workflow", "rows": "one", "confirm": "always" },
            "answer_step": { "label": "Answer workflow", "rows": "one" },
        },
        "refresh_on": ["task.*", "worktree.*", "pr.created", "pr.merged", "workflow.*"],
        // While a workflow runs, what its step is doing.
        "refresh_every": "5s",
    })
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let tasks = host.primitive("task.list", json!({}))?;
    let runs = workflow::runs(host);
    let mut rows: Vec<Value> = tasks
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            let priority = t["priority"].as_str().unwrap_or("normal");
            let run = runs.iter().find(|r| r["task_id"] == t["id"]);
            prune(json!({
                "id": t["id"],
                "slug": t["slug"],
                "name": t["name"],
                "project": t["project"],
                "repo": t["repo"],
                "status": t["status"],
                "kind": t["kind"],
                "priority": priority,
                "workflow": run.map(workflow::cell),
                "needs": run.filter(|r| workflow::asks(r)).map(|_| "you"),
                "rank": rank(priority),
                "marks": marks(priority),
                "owner": t["owner"],
                "branch": t["branch"],
                "base": t["base"],
                "worktree": t["worktree"],
                "pr": t["pr_number"],
                "issue": t["issue"],
                "created": t["created_at"],
                "updated": t["updated_at"],
            }))
        })
        .collect();
    // Open tasks first, then most urgent, then most recently updated. RFC 3339 times from the daemon sort as text.
    rows.sort_by_cached_key(|r| {
        (
            matches!(string(&r["status"]), "done" | "abandoned"),
            r["rank"].as_u64(),
            Reverse(string(&r["updated"]).to_owned()),
            string(&r["slug"]).to_owned(),
        )
    });
    Ok(rows)
}

/// What the views need besides the rows: the registered projects, so a task can be
/// created for one that has none yet.
pub(crate) fn summary(host: &Host) -> Value {
    let projects = host.primitive("project.list", json!({}));
    let names = projects.ok().and_then(|projects| {
        let names = projects.as_array()?.iter().map(|p| p["name"].clone());
        Some(names.filter(Value::is_string).collect::<Vec<_>>())
    });
    prune(json!({ "projects": names, "workflows": workflow::by_task(host) }))
}

/// Form values arrive as text: `""` means not given.
fn given(args: &Value) -> Value {
    let mut out = args.as_object().cloned().unwrap_or_default();
    out.retain(|_, v| !v.is_null() && v != "");
    Value::Object(out)
}

/// The fields `task.create` takes, from a command's or action's arguments.
fn create_args(a: &Value) -> Value {
    prune(json!({
        "name": a["name"],
        "project": a["project"],
        "kind": a["kind"],
        "base": a["base"],
        "priority": a["priority"],
        "issue": a["issue"],
        "pr": a["pr"],
        "adopt_pr": a["adopt_pr"],
        "owned_paths": a["owned_paths"],
    }))
}

/// Calls `primitive` once per row.
fn each(
    host: &Host,
    rows: &[Value],
    primitive: &str,
    args: impl Fn(&Value) -> Value,
) -> Result<Value, Error> {
    let name = |r: &Value| string(&r["name"]).to_owned();
    vett_ui::each(rows, name, |r| host.primitive(primitive, prune(args(r))))
}

fn first<'a>(rows: &'a [Value], action: &str) -> Result<&'a Value, Error> {
    rows.first()
        .ok_or_else(|| Error::new("bad_request", format!("`{action}` needs a task")))
}

/// Moves each task `by` places down the priorities (negative: up), clamped.
fn set_priority(host: &Host, rows: &[Value], by: isize) -> Result<Value, Error> {
    each(host, rows, "task.set_priority", |r| {
        let at = rank(string(&r["priority"])).saturating_add_signed(by);
        json!({ "key": r["id"], "priority": PRIORITIES[at.clamp(1, PRIORITIES.len()) - 1] })
    })
}

/// With a title: pushes the branch and opens the pull request. Without one the agent
/// drafts the title and body and nothing is opened, so the text can be read first (see
/// [`vett_ui::drafted`]).
fn open_pr(host: &Host, r: &Value, a: &Value) -> Result<Value, Error> {
    // A confirmed draft says which task it was written for; the cursor may have moved.
    let a = match &a["for"] {
        target @ Value::Object(_) => vett_ui::merge(a.clone(), target.clone()),
        _ => a.clone(),
    };
    let key = if a["key"].is_null() {
        &r["id"]
    } else {
        &a["key"]
    };
    if a["title"].is_null() {
        let d = host.primitive(
            "pr.draft",
            prune(json!({ "key": key, "base": a["base"], "model": a["model"], "effort": a["effort"] })),
        )?;
        if d["dry_run"] == true {
            return Ok(json!({ "dry_run": true }));
        }
        let target = prune(json!({
            "key": key,
            "base": a["base"],
            "draft": a["draft"],
            "milestone": a["milestone"],
            "labels": a["labels"],
        }));
        return Ok(drafted(&d["title"], &d["body"], target));
    }
    host.primitive(
        "pr.create",
        prune(json!({
            "key": key,
            "title": a["title"],
            "body": a["body"],
            "base": a["base"],
            "draft": a["draft"],
            "milestone": a["milestone"],
            "labels": a["labels"],
        })),
    )
}

/// The agent session for the task `r` with the launch form's `values`: the surface opens it as
/// the daemon plans it (the issue, the profile, the settings) and then records it.
pub(crate) fn agent(r: &Value, values: &Value) -> Value {
    // A row's cells may carry their types.
    let cell = |key: &str| Some(vett_ui::s(&r[key])).filter(|s| !s.is_empty());
    let typed = |key: &str| values[key].as_str().filter(|s| !s.is_empty());
    let files: Vec<String> = words(values["mentions"].as_str().unwrap_or(""))
        .iter()
        .map(|w| w.strip_prefix('@').unwrap_or(w).to_owned())
        .collect();
    prune(json!({
        "kind": "agent",
        "path": cell("worktree"),
        "task": cell("slug"),
        "project": cell("project"),
        "prompt": typed("prompt"),
        "files": (!files.is_empty()).then_some(files),
        "mode": typed("mode"),
        "effort": typed("effort"),
        "model": typed("model"),
        "terminal": typed("terminal"),
    }))
}

/// The launch form's submit. A form cannot open the agent itself: `views::launched` does,
/// with this.
fn launch(r: &Value, a: &Value) -> Result<Value, Error> {
    if vett_ui::empty(&r["worktree"]) {
        let why = format!("{} has no worktree", string(&r["name"]));
        return Err(Error::new("invalid", why));
    }
    Ok(json!({ "start": agent(r, a) }))
}

pub(crate) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
    // A phone's form says which task it is for: the rows may be a selection made before.
    let named = args["key"]
        .is_string()
        .then(|| [json!({ "id": args["key"] })]);
    let rows = named.as_ref().map_or(rows, |r| &r[..]);
    match action {
        "raise" => set_priority(host, rows, -1),
        "lower" => set_priority(host, rows, 1),
        "status" => each(
            host,
            rows,
            "task.set_status",
            |r| json!({ "key": r["id"], "status": args["status"] }),
        ),
        "delete" => {
            let r = first(rows, action)?;
            let remove_worktree = if args["remove_worktree"].is_null() {
                json!(true)
            } else {
                args["remove_worktree"].clone()
            };
            host.primitive(
                "task.delete",
                prune(json!({
                    "key": r["id"],
                    "remove_worktree": remove_worktree,
                    "delete_branch": args["delete_branch"],
                    "force": args["force"],
                })),
            )
        }
        "abandon" => {
            let r = first(rows, action)?;
            host.primitive(
                "task.abandon",
                prune(json!({
                    "key": r["id"],
                    "remove_worktree": args["remove_worktree"],
                    "force": args["force"],
                })),
            )
        }
        "create" => {
            let mut a = given(args);
            for key in ["issue", "pr"] {
                a[key] = typed_number(key, &a[key])?;
            }
            vett_ui::create_task(host, create_args(&a))
        }
        "open_pr" => open_pr(host, first(rows, action)?, &given(args)),
        "launch" => launch(first(rows, action)?, &given(args)),
        "approve_workflow" | "cancel_workflow" | "answer_step" => {
            workflow::act(host, action, &given(args))
        }
        other => Err(Error::new("unknown_method", format!("no action `{other}`"))),
    }
}

/// The exported functions (`vett run new_task '{"name":"fix login","project":"vett"}'`).
pub(crate) fn invoke(host: &Host, function: &str, a: &Value) -> Result<Value, Error> {
    match function {
        "new_task" => vett_ui::create_task(host, create_args(a)),
        // Asks the helper agent which branch a new task should start from.
        "suggest_base" => host.primitive(
            "task.suggest_base",
            prune(json!({
                "project": a["project"],
                "issue": a["issue"],
                "model": a["model"],
                "effort": a["effort"],
            })),
        ),
        // Moves tasks along as their pull requests open, merge or close.
        "sync_tasks" => host.primitive("task.sync_prs", prune(json!({ "project": a["project"] }))),
        other => Err(Error::new(
            "unknown_method",
            format!("no function `{other}`"),
        )),
    }
}
