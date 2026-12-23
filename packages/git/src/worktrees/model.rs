//! Every worktree of the registered projects: its branch, task, agents, disk use, local
//! changes and whether it can go.

use std::collections::HashMap;

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, field, prune, rule, s};

pub(crate) fn tab() -> Value {
    let plain = |k: &str, kind: &str| field(k, kind, json!({}));
    let text = |k: &str| field(k, "text", json!({ "text": true }));
    json!({
        "title": "Worktrees",
        "icon": "tree",
        "shortcut": "w",
        "position": 70,
        "key": "path",
        "fields": [
            text("project"),
            text("path"),
            text("branch"),
            field("head", "text", json!({ "sortable": false })),
            plain("detached", "bool"),
            plain("kind", "text"),
            text("task"),
            plain("task_status", "text"),
            plain("dirty", "bool"),
            plain("missing", "bool"),
            plain("agents", "number"),
            plain("idle", "bool"),
            plain("removable", "bool"),
            plain("reason", "text"),
            plain("pr", "number"),
            plain("pr_state", "text"),
            plain("unpushed", "number"),
            plain("size", "number"),
            plain("build_size", "number"),
            field("status", "text", json!({ "sortable": false })),
        ],
        "columns": [
            column("project", "project", None),
            column("path", "path", None),
            column("branch", "branch", None),
            column("kind", "kind", Some(12)),
            column("size", "size", Some(8)),
            column("agents", "agents", Some(6)),
            column("status", "status", None),
        ],
        "rules": [
            rule("missing", "Gone", "danger", "is:missing"),
            rule("removable", "Removable", "success", "is:removable"),
            rule("dirty", "Dirty", "warning", "is:dirty"),
            rule("unpushed", "Unpushed", "warning", "unpushed:>0"),
        ],
        "actions": {
            "remove": declared_action("Remove worktrees", "x", "many", false),
            "prune": declared_action("Remove idle worktrees", "X", "any", false),
            "prune_suggested": declared_action("Remove suggested worktrees", "S", "any", false),
        },
        "refresh_on": ["worktree.*", "task.*"],
        // Local changes and unpushed commits have no events.
        "refresh_every": "2m",
    })
}

/// The status column: the removal suggestion, else local changes, unpushed commits, the
/// task's status and its pull request, most important first.
fn status_text(w: &Value) -> String {
    if w["suggestion"] == "removable" {
        let why = w["suggestion_reason"].as_str().unwrap_or("removable");
        return format!("✓ {why}");
    }
    if w["missing"] == true {
        return String::new();
    }
    let mut parts = Vec::new();
    match w["dirty"].as_bool() {
        Some(true) => parts.push("● dirty".to_owned()),
        None => parts.push("? changes unknown".to_owned()),
        Some(false) => {}
    }
    if let Some(n) = w["unpushed"].as_u64().filter(|n| *n > 0) {
        parts.push(format!("↑{n} unpushed"));
    }
    if let Some(status) = w["task_status"].as_str() {
        parts.push(status.to_owned());
    }
    if !w["pr_number"].is_null() {
        parts.push(format!("PR #{} {}", s(&w["pr_number"]), s(&w["pr_state"])));
    }
    parts.join(" · ")
}

fn items(v: &Value) -> &[Value] {
    v["items"].as_array().map_or(&[], Vec::as_slice)
}

/// Disk use by path. Walking every directory can fail on one worktree: rows still show
/// without sizes.
fn sizes(host: &Host) -> HashMap<String, Value> {
    match host.primitive("worktree.disk_usage", json!({})) {
        Ok(usage) => items(&usage)
            .iter()
            .map(|u| (s(&u["path"]), u.clone()))
            .collect(),
        Err(e) => {
            eprintln!("worktree.disk_usage: {e}");
            HashMap::new()
        }
    }
}

pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let by_path = sizes(host);
    let map = host.primitive("worktree.map", json!({}))?;
    Ok(items(&map)
        .iter()
        .map(|w| {
            let size = by_path.get(&s(&w["path"]));
            let agents = w["agents"].as_array().map_or(0, Vec::len);
            let missing = w["missing"] == true;
            let branch = w["branch"].as_str().map_or_else(
                || {
                    let head: String = s(&w["head"]).chars().take(8).collect();
                    format!("detached {head}")
                },
                str::to_owned,
            );
            let kind = if missing {
                format!("{} (gone)", s(&w["kind"]))
            } else {
                s(&w["kind"])
            };
            prune(json!({
                "path": w["path"],
                "project": w["project"],
                "branch": branch,
                "head": w["head"],
                "detached": w["detached"],
                "kind": kind,
                "task": w["task"],
                "task_status": w["task_status"],
                "dirty": w["dirty"],
                "missing": w["missing"],
                "agents": agents,
                "idle": agents == 0,
                "removable": w["suggestion"] == "removable",
                "reason": w["suggestion_reason"],
                "pr": w["pr_number"],
                "pr_state": w["pr_state"],
                "unpushed": w["unpushed"].as_u64().unwrap_or(0),
                "size": size.map(|s| &s["total_bytes"]),
                "build_size": size.map(|s| &s["build_bytes"]),
                "status": status_text(w),
            }))
        })
        .collect())
}

pub(crate) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
    let request = match action {
        "remove" => json!({
            "only": rows.iter().map(|r| r["path"].clone()).collect::<Vec<_>>(),
            "force": args["force"],
            "delete_branch": args["delete_branch"],
        }),
        "prune" => json!({ "only": args["only"], "delete_branch": args["delete_branch"] }),
        "prune_suggested" => json!({
            "suggested": true,
            "only": args["only"],
            "delete_branch": args["delete_branch"],
        }),
        other => return Err(Error::new("unknown_method", format!("no action `{other}`"))),
    };
    host.primitive("worktree.prune", prune(request))
}
