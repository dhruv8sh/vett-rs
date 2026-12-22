//! The two tab specifications and their rows.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, field, prune, rule};

use crate::{ITEMS, MILESTONES};

pub(crate) fn tabs() -> Map<String, Value> {
    Map::from_iter([
        (MILESTONES.to_owned(), milestones_spec()),
        (ITEMS.to_owned(), items_spec()),
    ])
}

fn milestones_spec() -> Value {
    let text = || json!({ "text": true });
    let number = |key| field(key, "number", json!({}));
    json!({
        "title": "Milestones",
        "icon": "milestone",
        "shortcut": "m",
        "position": 60,
        "key": "id",
        "fields": [
            field("project", "text", text()),
            field("repo", "text", text()),
            number("number"),
            field("title", "text", text()),
            field("description", "text", json!({ "text": true, "sortable": false })),
            field("due", "time", json!({})),
            field("state", "enum", json!({ "values": ["open", "closed"], "is": true })),
            number("open"),
            number("closed"),
            field("high", "number", json!({ "aliases": ["p0p1"] })),
            number("progress"),
            field("url", "text", json!({ "sortable": false })),
        ],
        "columns": [
            column("repo", "repo", None),
            column("title", "title", None),
            column("due", "due", Some(10)),
            column("open", "open", Some(5)),
            column("high", "p0/p1", Some(5)),
            column("closed", "closed", Some(6)),
            column("progress", "progress", Some(10)),
            column("state", "state", Some(6)),
        ],
        "rules": [
            rule("overdue", "Overdue", "danger", "is:open due:<0s"),
            rule("high_open", "P0/P1 open", "warning", "is:open high:>0"),
            rule("done", "Ready to close", "success", "is:open open:0 closed:>0"),
        ],
        "actions": {
            // `any`: the wizard's form submits with the highlighted row.
            "new": declared_action("New milestone", "n", "any", false),
            "edit": declared_action("Edit", "e", "one", false),
            "roll": declared_action("Roll open items", "R", "one", false),
            "close": declared_action("Close", "x", "one", false),
            "reopen": declared_action("Reopen", "O", "one", false),
            "issue": declared_action("New issue (agent drafts)", "I", "one", true),
        },
        "refresh_on": ["forge.*", "issue.*", "pr.merged"],
        "refresh_every": "90s",
    })
}

fn items_spec() -> Value {
    let plain = |key| field(key, "text", json!({}));
    let number = |key| field(key, "number", json!({}));
    json!({
        "title": "Milestone items",
        "icon": "issue",
        "position": 61,
        "parent": MILESTONES,
        "key": "id",
        "fields": [
            field("project", "text", json!({ "text": true })),
            plain("repo"),
            field("kind", "enum", json!({ "values": ["issue", "pr"], "is": true })),
            number("number"),
            field("title", "text", json!({ "text": true })),
            field("author", "text", json!({ "aliases": ["by"] })),
            field("state", "enum", json!({ "values": ["open", "closed", "merged"], "is": true })),
            field("milestone", "text", json!({ "text": true })),
            field("labels", "tags", json!({ "aliases": ["label"] })),
            plain("status"),
            number("prs"),
            number("parent"),
            field("blocked_by", "tags", json!({})),
            field("updated", "time", json!({})),
            field("url", "text", json!({ "sortable": false })),
        ],
        "columns": [
            column("state", "", Some(6)),
            column("number", "#", Some(6)),
            column("kind", "", Some(5)),
            column("title", "title", None),
            column("status", "status", Some(12)),
            column("labels", "labels", None),
            column("author", "author", None),
            column("updated", "updated", Some(8)),
        ],
        "rules": [
            rule("blocked", "Blocked", "warning", "is:open -no:blocked_by"),
            rule("no_pr", "No PR", "muted", "is:open is:issue prs:0"),
        ],
        "actions": {
            "milestone": declared_action("Set milestone", "m", "many", false),
            "labels": declared_action("Edit labels", "L", "many", false),
            "parent": declared_action("Set parent", "P", "many", false),
            "blocker": declared_action("Add / remove blocker", "B", "one", false),
            "task": declared_action("Start a task", "l", "one", false),
        },
        "refresh_on": ["forge.*", "issue.*", "pr.*"],
        "refresh_every": "90s",
    })
}

/// Repository to registered project name.
fn project_names(host: &Host) -> Result<HashMap<String, String>, Error> {
    let projects = host.primitive("project.list", Value::Null)?;
    Ok(projects
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| {
            Some((
                p["repo"].as_str()?.to_owned(),
                p["name"].as_str()?.to_owned(),
            ))
        })
        .collect())
}

/// What the views need besides the rows: the registered repositories, so the first
/// milestone of one can be created.
pub(crate) fn summary(host: &Host) -> Value {
    let Ok(names) = project_names(host) else {
        return Value::Null;
    };
    let mut repos: Vec<String> = names.into_keys().collect();
    repos.sort();
    json!({ "repos": repos })
}

fn all_milestones(host: &Host) -> Result<Vec<Value>, Error> {
    let mut list = host.primitive("milestone.list", json!({}))?;
    Ok(items_of(&mut list))
}

/// The `items` of a list answer.
fn items_of(list: &mut Value) -> Vec<Value> {
    match list["items"].take() {
        Value::Array(a) => a,
        _ => Vec::new(),
    }
}

fn str_of(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

pub(crate) fn milestones(host: &Host) -> Result<Vec<Value>, Error> {
    let names = project_names(host)?;
    Ok(all_milestones(host)?
        .iter()
        .map(|m| {
            let repo = str_of(&m["repo"]);
            prune(json!({
                "id": format!("{repo}/{}", m["number"]),
                "project": names.get(repo),
                "repo": repo,
                "number": m["number"],
                "title": m["title"],
                "description": m["description"],
                "due": m["due_on"],
                "state": m["state"],
                "open": m["open_issues"],
                "closed": m["closed_issues"],
                "high": m["open_high_priority"],
                "progress": m["percent_complete"],
                "url": m["url"],
            }))
        })
        .collect())
}

/// `values` unless it is empty.
fn tags(values: Vec<Value>) -> Option<Vec<Value>> {
    (!values.is_empty()).then_some(values)
}

pub(crate) fn items(host: &Host) -> Result<Vec<Value>, Error> {
    let names = project_names(host)?;
    let mut rows = Vec::new();
    for m in all_milestones(host)?
        .iter()
        .filter(|m| m["state"] == "open")
    {
        let mut list = host.primitive(
            "milestone.items",
            json!({ "repo": m["repo"], "number": m["number"] }),
        )?;
        for it in items_of(&mut list) {
            let repo = str_of(&it["repo"]);
            let blockers = it["blocked_by"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|b| Value::String(format!("#{b}")))
                .collect();
            let milestone = if it["milestone"].is_null() {
                &m["title"]
            } else {
                &it["milestone"]
            };
            rows.push(prune(json!({
                "id": format!("{repo}#{}", it["number"]),
                "project": names.get(repo),
                "repo": repo,
                "kind": it["kind"],
                "number": it["number"],
                "title": it["title"],
                "author": it["author"],
                "state": it["state"],
                "milestone": milestone,
                "labels": tags(it["labels"].as_array().cloned().unwrap_or_default()),
                "status": it["board_status"]["name"],
                "prs": it["linked_prs"].as_array().map_or(0, Vec::len),
                "parent": it["parent"],
                "blocked_by": tags(blockers),
                "updated": it["updated_at"],
                "url": it["url"],
            })));
        }
    }
    Ok(rows)
}
