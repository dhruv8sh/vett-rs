//! The milestones, and what is still open in each.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, field, num, prune, rule, s};

use crate::milestones::{due_day, styles};

pub(crate) fn tab() -> Value {
    let text = |key| field(key, "text", json!({ "text": true }));
    let number = |key| field(key, "number", json!({}));
    json!({
        "title": "Releases",
        "icon": "milestone",
        "position": 62,
        "key": "id",
        "surfaces": vett_ui::EVERYWHERE,
        // A closed milestone can be released too, but nothing says which ones were.
        "initial_query": "is:open",
        "fields": [
            text("project"),
            text("repo"),
            number("number"),
            text("title"),
            field("state", "enum", json!({ "values": ["open", "closed"], "is": true })),
            number("open"),
            number("closed"),
            number("progress"),
            // For a phone's cards, which have no headings.
            field("counts", "text", json!({ "sortable": false })),
            field("due_day", "text", json!({ "sortable": false })),
            field("due", "time", json!({})),
            field("ready", "bool", json!({})),
            field("url", "text", json!({ "sortable": false })),
        ],
        "columns": [
            column("project", "project", None),
            column("title", "title", None),
            column("open", "open", Some(5)),
            column("closed", "closed", Some(6)),
            column("progress", "% done", Some(6)),
            column("due", "due", Some(10)),
            column("ready", "ready", Some(5)),
        ],
        "rules": [
            rule("ready", "Ready", "success", "is:open is:ready"),
            rule("overdue", "Overdue", "danger", "is:open due:<0s"),
        ],
        // The forms say which milestone they are for, so the rows do not matter.
        "actions": {
            "notes": declared_action("Draft notes", "n", "any", false),
            "release": declared_action("Create draft release", "e", "any", true),
            "discard": declared_action("Discard notes", "x", "any", false),
        },
        "refresh_on": ["forge.*", "issue.*", "pr.merged"],
        // Each open milestone is asked for its items.
        "refresh_every": "5m",
    })
}

fn list(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// A count of a row, which may have crossed as a float.
pub(crate) fn count(cell: &Value) -> u64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a count"
    )]
    num(cell).map_or(0, |n| n as u64)
}

/// How far a milestone is, in words.
fn counts(open: u64, closed: u64) -> String {
    format!("{open} open, {closed} closed")
}

pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let milestones = host.primitive("milestone.list", json!({}))?;
    let projects = host.primitive("project.list", Value::Null)?;
    let names: HashMap<&str, &str> = list(&projects)
        .iter()
        .filter_map(|p| Some((p["repo"].as_str()?, p["name"].as_str()?)))
        .collect();
    let now = jiff::Timestamp::now();
    Ok(list(&milestones["items"])
        .iter()
        .map(|m| {
            let repo = m["repo"].as_str().unwrap_or("");
            let (open, closed) = (count(&m["open_issues"]), count(&m["closed_issues"]));
            prune(json!({
                "id": format!("{repo}/{}", m["number"]),
                "project": names.get(repo).unwrap_or(&repo),
                "repo": repo,
                "number": m["number"],
                "title": m["title"],
                "state": m["state"],
                "open": open,
                "closed": closed,
                "progress": m["percent_complete"],
                "counts": counts(open, closed),
                "due_day": due_day(&m["due_on"]),
                "due": m["due_on"],
                // An empty milestone has nothing to release.
                "ready": open == 0 && closed > 0,
                "url": m["url"],
                "styles": styles(m, now),
            }))
        })
        .collect())
}

/// `P0` or `P1`, when an item has that label.
fn priority(item: &Value) -> Option<String> {
    let mut found: Vec<String> = list(&item["labels"])
        .iter()
        .map(|l| s(l).to_ascii_uppercase())
        .filter(|l| l == "P0" || l == "P1")
        .collect();
    found.sort();
    found.into_iter().next()
}

/// The open items of a `milestone.show`, P0 and P1 first.
fn open_items(shown: &Value) -> Vec<Value> {
    let mut items: Vec<Value> = list(&shown["open_items"])
        .iter()
        .map(|i| {
            prune(json!({
                "number": i["number"],
                "title": i["title"],
                "kind": i["kind"],
                "url": i["url"],
                "priority": priority(i),
            }))
        })
        .collect();
    items.sort_by_key(|i| i["priority"].as_str().unwrap_or("P9").to_owned());
    items
}

/// What the views need besides the rows: by row id, the `items` still open or why they
/// could not be read (`failed`), and the repositories without rows (`missing`).
pub(crate) fn summary(host: &Host, rows: &[Value]) -> Value {
    let (mut items, mut failed) = (Map::new(), Map::new());
    for r in rows {
        if s(&r["state"]) != "open" || count(&r["open"]) == 0 {
            continue;
        }
        let asked = json!({ "repo": s(&r["repo"]), "milestone": s(&r["title"]) });
        match host.primitive("milestone.show", asked) {
            Ok(shown) => items.insert(s(&r["id"]), open_items(&shown).into()),
            Err(e) => failed.insert(s(&r["id"]), e.message.into()),
        };
    }
    // The rows cannot say that a repository has none because it could not be read.
    let listed = host.primitive("milestone.list", json!({}));
    let missing: Vec<String> = listed.map_or_else(
        |_| Vec::new(),
        |l| {
            list(&l["warnings"])
                .iter()
                .map(|w| format!("{}: {}", s(&w["repo"]), s(&w["message"])))
                .collect()
        },
    );
    json!({ "items": items, "failed": failed, "missing": missing })
}
