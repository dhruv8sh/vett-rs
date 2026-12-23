//! The tab: its specification, rows, actions and exported functions.

use std::cmp::Reverse;

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, drafted, field, prune, rule, words};

pub(crate) const PRIORITIES: [&str; 4] = ["urgent", "high", "normal", "low"];

/// 1 (urgent) to 4 (low); an unknown priority counts as normal.
fn rank(priority: &str) -> usize {
    PRIORITIES
        .iter()
        .position(|p| *p == priority)
        .map_or(3, |i| i + 1)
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
                "values": ["planned", "claimed", "in_progress", "in_review", "done", "blocked", "abandoned"],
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
        field("rank", "number", none()),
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
        "key": "id",
        "fields": fields,
        "columns": [
            column("priority", "!", Some(6)),
            column("slug", "task", None),
            column("project", "project", None),
            column("status", "state", Some(11)),
            column("kind", "kind", Some(7)),
            column("branch", "branch", None),
            column("worktree", "worktree", None),
        ],
        "rules": [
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
            "launch": declared_action("Launch agent", "l", "one", true),
        },
        "refresh_on": ["task.*", "worktree.*", "pr.created", "pr.merged"],
    })
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let tasks = host.primitive("task.list", json!({}))?;
    let mut rows: Vec<Value> = tasks
        .as_array()
        .into_iter()
        .flatten()
        .map(|t| {
            let priority = t["priority"].as_str().unwrap_or("normal");
            prune(json!({
                "id": t["id"],
                "slug": t["slug"],
                "name": t["name"],
                "project": t["project"],
                "repo": t["repo"],
                "status": t["status"],
                "kind": t["kind"],
                "priority": priority,
                "rank": rank(priority),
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
    let Ok(projects) = host.primitive("project.list", json!({})) else {
        return Value::Null;
    };
    let Some(projects) = projects.as_array() else {
        return Value::Null;
    };
    let names: Vec<&Value> = projects
        .iter()
        .map(|p| &p["name"])
        .filter(|n| n.is_string())
        .collect();
    json!({ "projects": names })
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

/// An issue or pull request number typed as `#12` or `12`; anything else is dropped.
fn number(v: &Value) -> Value {
    match v {
        Value::String(s) => {
            let s = s.trim();
            s.strip_prefix('#')
                .unwrap_or(s)
                .parse::<u64>()
                .map_or(Value::Null, Value::from)
        }
        other => other.clone(),
    }
}

/// Calls `primitive` once per row.
fn each(
    host: &Host,
    rows: &[Value],
    primitive: &str,
    args: impl Fn(&Value) -> Value,
) -> Result<Value, Error> {
    rows.iter()
        .map(|r| host.primitive(primitive, prune(args(r))))
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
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

/// What the task's session runs as, recorded as launched. The surface opens the terminal
/// with the returned plan (`args.terminal` names it).
fn launch(host: &Host, r: &Value, a: &Value) -> Result<Value, Error> {
    let mentions = match &a["mentions"] {
        Value::String(s) => json!(
            words(s)
                .iter()
                .map(|w| w.strip_prefix('@').unwrap_or(w))
                .collect::<Vec<_>>()
        ),
        other => other.clone(),
    };
    let plan = host.primitive(
        "task.launch_plan",
        prune(json!({
            "key": r["id"],
            "mentions": mentions,
            "profile": a["profile"],
            "persona": a["persona"],
            "model": a["model"],
            "effort": a["effort"],
            "permission_mode": a["permission_mode"],
            "context": a["context"],
        })),
    )?;
    let or_plan = |key: &str| {
        if a[key].is_null() {
            plan[key].clone()
        } else {
            a[key].clone()
        }
    };
    let task = host.primitive(
        "task.record_launch",
        prune(json!({
            "key": r["id"],
            "mode": or_plan("mode"),
            "effort": or_plan("effort"),
            "terminal": if a["terminal"].is_null() { json!("default") } else { a["terminal"].clone() },
            "launcher": a["launcher"],
        })),
    )?;
    // The form cannot open the agent itself: `views::launched` does, with this.
    let start =
        (a["start"] == true && r["worktree"].as_str().is_some_and(|w| !w.is_empty())).then(|| {
            json!({
                "kind": "agent",
                "path": r["worktree"],
                "task": r["slug"],
                "prompt": a["prompt"],
                "mode": a["mode"],
                "effort": a["effort"],
                "model": a["model"],
            })
        });
    Ok(prune(json!({ "plan": plan, "task": task, "start": start })))
}

pub(crate) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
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
                a[key] = number(&a[key]);
            }
            host.primitive("task.create", create_args(&a))
        }
        "open_pr" => open_pr(host, first(rows, action)?, &given(args)),
        "launch" => launch(host, first(rows, action)?, &given(args)),
        other => Err(Error::new("unknown_method", format!("no action `{other}`"))),
    }
}

/// The exported functions (`vett run new_task '{"name":"fix login","project":"vett"}'`).
pub(crate) fn invoke(host: &Host, function: &str, a: &Value) -> Result<Value, Error> {
    match function {
        "new_task" => host.primitive("task.create", create_args(a)),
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
