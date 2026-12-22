//! What the tabs' actions and the exported functions run.

use serde_json::{Map, Value, json};
use vett_pkg_ui::{drafted, label_edit, prune, words};
use vett_sdk::Host;
use vett_sdk::protocol::Error;

use crate::{ITEMS, MILESTONES, unknown};

/// Runs primitive `name`; arguments that are `null` are not given.
fn call(host: &Host, name: &str, args: Value) -> Result<Value, Error> {
    host.primitive(name, prune(args))
}

/// Form values arrive as text: `""` is absent, numbers may be text (`#12`), label lists
/// may be `a, b` text, `edit = "+a -b"` adds and removes, and `due_on` may be a bare day.
fn given(args: &Value) -> Result<Value, Error> {
    let mut out: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
    out.retain(|_, v| v != "" && !v.is_null());
    for key in ["by", "parent", "number"] {
        let Some(Value::String(s)) = out.get(key) else {
            continue;
        };
        let trimmed = s.trim();
        // Not a number must not read as "none": that would clear a parent.
        let n: u64 = trimmed
            .strip_prefix('#')
            .unwrap_or(trimmed)
            .parse()
            .map_err(|_| Error::new("bad_request", format!("`{key}`: `{s}` is not a number")))?;
        out.insert(key.into(), n.into());
    }
    for key in ["add", "remove", "labels", "only"] {
        if let Some(Value::String(s)) = out.get(key) {
            let list = json!(words(s));
            out.insert(key.into(), list);
        }
    }
    if let Some(Value::String(edit)) = out.get("edit") {
        let (add, remove) = label_edit(edit);
        out.remove("edit");
        for (key, more) in [("add", add), ("remove", remove)] {
            let mut list = out
                .get(key)
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            list.extend(more.into_iter().map(Value::String));
            if list.is_empty() {
                out.remove(key);
            } else {
                out.insert(key.into(), list.into());
            }
        }
    }
    if let Some(Value::String(day)) = out.get("due_on")
        && day.len() == 10
    {
        let at = format!("{day}T12:00:00Z");
        out.insert("due_on".into(), at.into());
    }
    Ok(Value::Object(out))
}

/// The row an action on one row takes.
fn one(rows: &[Value]) -> Result<&Value, Error> {
    rows.first()
        .ok_or_else(|| Error::new("bad_request", "no row selected"))
}

fn each(rows: &[Value], f: impl FnMut(&Value) -> Result<Value, Error>) -> Result<Value, Error> {
    rows.iter()
        .map(f)
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

/// The row's project, or its repository when it has none.
fn project_of(row: &Value) -> &Value {
    if row["project"].is_null() {
        &row["repo"]
    } else {
        &row["project"]
    }
}

fn create_issue(host: &Host, a: &Value) -> Result<Value, Error> {
    call(
        host,
        "issue.create",
        json!({
            "project": a["project"],
            "title": a["title"],
            "body": a["body"],
            "milestone": a["milestone"],
            "labels": a["labels"],
            "status": a["status"],
            "parent": a["parent"],
            "blocked_by": a["blocked_by"],
        }),
    )
}

/// Opens the issue when it has a title; else the agent drafts one from `description` and
/// nothing is opened, so the text can be read first (see [`vett_pkg_ui::drafted`]).
fn draft_or_create(host: &Host, a: &Value) -> Result<Value, Error> {
    if !a["title"].is_null() {
        return create_issue(
            host,
            &json!({
                "project": a["project"],
                "title": a["title"],
                "body": a["body"],
                "milestone": a["milestone"],
                "labels": a["labels"],
                "status": a["status"],
            }),
        );
    }
    let draft = call(
        host,
        "issue.draft",
        json!({
            "project": a["project"],
            "description": a["description"],
            "milestone": a["milestone"],
            "model": a["model"],
            "effort": a["effort"],
        }),
    )?;
    if draft["dry_run"] == true {
        return Ok(json!({ "dry_run": true }));
    }
    let target = prune(json!({
        "project": a["project"],
        "milestone": a["milestone"],
        "labels": a["labels"],
        "status": a["status"],
    }));
    Ok(drafted(&draft["title"], &draft["body"], target))
}

fn new_milestone(host: &Host, a: &Value) -> Result<Value, Error> {
    let mut title = a["title"].clone();
    if title.is_null() {
        let next = call(
            host,
            "milestone.next",
            json!({ "repo": a["repo"], "bump": a["bump"] }),
        )?;
        title = next["version"].clone();
    }
    call(
        host,
        "milestone.create",
        json!({
            "repo": a["repo"],
            "title": title,
            "description": a["description"],
            "due_on": a["due_on"],
        }),
    )
}

pub(crate) fn run(
    host: &Host,
    tab: &str,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
    let a = given(args)?;
    let ran = match tab {
        MILESTONES => milestone_action(host, action, rows, a),
        ITEMS => item_action(host, action, rows, &a),
        _ => None,
    };
    ran.unwrap_or_else(|| Err(unknown(format!("no action `{action}` on `{tab}`"))))
}

/// `None`: the tab has no such action.
fn milestone_action(
    host: &Host,
    action: &str,
    rows: &[Value],
    a: Value,
) -> Option<Result<Value, Error>> {
    let row = || one(rows);
    Some(match action {
        "new" => new_milestone(host, &a),
        "edit" => row().and_then(|r| {
            call(
                host,
                "milestone.edit",
                json!({
                    "repo": r["repo"],
                    "milestone": r["title"],
                    "title": a["title"],
                    "description": a["description"],
                    "due_on": a["due_on"],
                    "clear_due": a["clear_due"],
                }),
            )
        }),
        "roll" => row().and_then(|r| {
            call(
                host,
                "milestone.roll",
                json!({ "repo": r["repo"], "from": r["title"], "to": a["to"], "only": a["only"] }),
            )
        }),
        "close" => row().and_then(|r| {
            call(
                host,
                "milestone.close",
                json!({
                    "repo": r["repo"],
                    "milestone": r["title"],
                    "roll_to": a["roll_to"],
                    "force": a["force"],
                }),
            )
        }),
        "reopen" => row().and_then(|r| {
            call(
                host,
                "milestone.reopen",
                json!({ "repo": r["repo"], "milestone": r["title"] }),
            )
        }),
        "issue" => row().and_then(|r| {
            // A confirmed draft says what it was written for; the cursor may have moved.
            let target = if a["for"].is_object() {
                a["for"].clone()
            } else {
                json!({ "project": project_of(r), "milestone": r["title"] })
            };
            draft_or_create(host, &vett_pkg_ui::merge(a, target))
        }),
        _ => return None,
    })
}

/// `None`: the tab has no such action.
fn item_action(
    host: &Host,
    action: &str,
    rows: &[Value],
    a: &Value,
) -> Option<Result<Value, Error>> {
    let row = || one(rows);
    Some(match action {
        "milestone" => each(rows, |r| {
            call(
                host,
                "forge.set_milestone",
                json!({
                    "repo": r["repo"],
                    "number": r["number"],
                    "kind": r["kind"],
                    "milestone": a["milestone"],
                }),
            )
        }),
        "labels" => each(rows, |r| {
            call(
                host,
                "forge.edit_labels",
                json!({
                    "repo": r["repo"],
                    "number": r["number"],
                    "kind": r["kind"],
                    "add": a["add"],
                    "remove": a["remove"],
                }),
            )
        }),
        "parent" => each(rows, |r| {
            call(
                host,
                "issue.set_parent",
                json!({ "repo": r["repo"], "number": r["number"], "parent": a["parent"] }),
            )
        }),
        "blocker" => row().and_then(|r| {
            let blocked = if a["blocked"].is_null() {
                Value::Bool(true)
            } else {
                a["blocked"].clone()
            };
            call(
                host,
                "issue.set_blocked_by",
                json!({ "repo": r["repo"], "number": r["number"], "by": a["by"], "blocked": blocked }),
            )
        }),
        "task" => row().and_then(|r| {
            let name = if a["name"].is_null() {
                Value::String(format!(
                    "issue {} {}",
                    r["number"],
                    r["title"].as_str().unwrap_or("")
                ))
            } else {
                a["name"].clone()
            };
            call(
                host,
                "task.create",
                json!({
                    "name": name,
                    "project": project_of(r),
                    "issue": r["number"],
                    "base": a["base"],
                    "priority": a["priority"],
                }),
            )
        }),
        _ => return None,
    })
}

/// The exported functions: `new_milestone` (`{repo, bump}` or a `title`), `new_issue`
/// (`{project, title, body}`) and `draft_issue` (the agent drafts it from `description`; without
/// a `title` it answers the draft and opens nothing).
pub(crate) fn invoke(host: &Host, function: &str, args: &Value) -> Result<Value, Error> {
    match function {
        "new_milestone" => new_milestone(host, args),
        "new_issue" => create_issue(host, args),
        "draft_issue" => draft_or_create(host, args),
        _ => Err(unknown(format!("no function `{function}`"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_text_becomes_typed_arguments() {
        let got = given(&json!({
            "parent": "#20", "by": "11", "title": "", "labels": "a, b", "edit": "+p0 -p1 x",
            "add": "z", "due_on": "2027-01-31", "blocked": false,
        }))
        .unwrap();
        assert_eq!(
            got,
            json!({
                "parent": 20, "by": 11, "labels": ["a", "b"], "add": ["z", "p0", "x"],
                "remove": ["p1"], "due_on": "2027-01-31T12:00:00Z", "blocked": false,
            })
        );
        assert_eq!(given(&Value::Null).unwrap(), json!({}));
        assert_eq!(
            given(&json!({ "parent": "abc" })).unwrap_err().code,
            "bad_request"
        );
        assert_eq!(given(&json!({ "edit": " " })).unwrap(), json!({}));
    }
}
