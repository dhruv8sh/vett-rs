//! Every worktree of the registered projects: its branch, task, agents, disk use, local
//! changes and whether it can go.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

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

/// How long measured sizes stand. Measuring walks every directory, which takes far longer
/// than the rest of a refresh.
const SIZES_FOR: Duration = Duration::from_secs(600);

/// Disk use by path, as last measured.
#[derive(Default)]
pub(crate) struct Sizes(Mutex<Measured>);

#[derive(Default)]
struct Measured {
    /// When it was last tried, also when that failed.
    at: Option<Instant>,
    by_path: HashMap<String, Value>,
}

impl Sizes {
    /// The sizes, measured again when they are old. Measuring can fail or take too long: rows
    /// then show the last known sizes, or none.
    fn get(&self, host: &Host) -> HashMap<String, Value> {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if last.at.is_none_or(|at| at.elapsed() >= SIZES_FOR) {
            match host.primitive("worktree.disk_usage", json!({})) {
                Ok(usage) => {
                    last.by_path = items(&usage)
                        .iter()
                        .map(|u| (s(&u["path"]), u.clone()))
                        .collect();
                }
                Err(e) => eprintln!("worktree.disk_usage: {e}"),
            }
            last.at = Some(Instant::now());
        }
        last.by_path.clone()
    }

    /// Lets known sizes stand for the refresh after a removal, so that what went leaves the
    /// screen at once.
    fn keep(&self) {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if last.at.is_some() {
            last.at = Some(Instant::now());
        }
    }
}

pub(crate) fn source(host: &Host, sizes: &Sizes) -> Result<Vec<Value>, Error> {
    let map = host.primitive("worktree.map", json!({}))?;
    let by_path = sizes.get(host);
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

/// The worktrees a clean-up may remove: those of the focused projects, which the form names.
/// `null` without a focus.
fn within(host: &Host, args: &Value) -> Result<Value, Error> {
    let projects: Vec<String> = args["projects"]
        .as_array()
        .map(|a| a.iter().map(s).collect())
        .unwrap_or_default();
    if projects.is_empty() {
        return Ok(args["only"].clone());
    }
    let map = host.primitive(
        "worktree.map",
        json!({ "projects": projects.join(","), "quick": true }),
    )?;
    let paths: Vec<Value> = items(&map).iter().map(|w| w["path"].clone()).collect();
    if paths.is_empty() {
        return Err(nothing_to_remove());
    }
    Ok(Value::Array(paths))
}

fn nothing_to_remove() -> Error {
    Error::failed(
        "there is no worktree to remove: the others are in use, not finished or not safe to remove",
    )
}

fn count(n: usize) -> String {
    format!("{n} worktree{}", if n == 1 { "" } else { "s" })
}

fn list<'a>(report: &'a Value, key: &str) -> &'a [Value] {
    report[key].as_array().map_or(&[], Vec::as_slice)
}

/// The worktrees a removal kept, each with its reason. A clean-up passes over those that do
/// not qualify, so only the ones it could not remove count there.
fn kept(action: &str, report: &Value) -> Vec<String> {
    let skipped = if action == "remove" {
        list(report, "skipped")
    } else {
        &[]
    };
    skipped
        .iter()
        .map(|k| (k, &k["reason"]))
        .chain(list(report, "failed").iter().map(|k| (k, &k["message"])))
        .map(|(k, why)| {
            let path = s(&k["path"]);
            let name = path.rsplit('/').next().unwrap_or_default();
            format!("{name}: {}", s(why))
        })
        .collect()
}

/// Refuses a removal that removes nothing, saying why. In the dry run this comes before the
/// question.
fn check(action: &str, answer: &Value) -> Result<(), Error> {
    let report = if answer["dry_run"] == true {
        &answer["preview"]
    } else {
        answer
    };
    if report["removed"].as_array().is_none_or(|r| !r.is_empty()) {
        return Ok(());
    }
    let kept = kept(action, report);
    if kept.is_empty() {
        return Err(nothing_to_remove());
    }
    let mut why = format!("nothing was removed: {}", kept.join("; "));
    if kept.iter().any(|k| k.contains("active task")) {
        why.push_str(". Finish, abandon or delete the task on the Tasks tab first");
    }
    Err(Error::failed(why))
}

/// What a removal did, for the person: the desktop's own "done" does not say what stayed.
pub(crate) fn said(result: &Value) -> Value {
    let (action, report) = (s(&result["action"]), &result["value"]);
    let Some(removed) = report["removed"]
        .as_array()
        .filter(|_| result["ok"] == true)
    else {
        return json!({});
    };
    let kept = kept(&action, report);
    let mut text = format!("removed {}", count(removed.len()));
    if !kept.is_empty() {
        text = format!("{text}, kept {}: {}", kept.len(), kept.join("; "));
    }
    json!({ "notify": text })
}

pub(crate) fn action(
    host: &Host,
    sizes: &Sizes,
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
        "prune" => json!({ "only": within(host, args)?, "delete_branch": args["delete_branch"] }),
        "prune_suggested" => json!({
            "suggested": true,
            "only": within(host, args)?,
            "delete_branch": args["delete_branch"],
        }),
        other => return Err(Error::new("unknown_method", format!("no action `{other}`"))),
    };
    let answer = host.primitive("worktree.prune", prune(request))?;
    sizes.keep();
    check(action, &answer)?;
    Ok(answer)
}
