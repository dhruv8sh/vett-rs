//! The two tab specifications and their rows.

use std::collections::HashMap;

use jiff::Timestamp;
use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{EVERYWHERE, column, declared_action, field, prune, rule, s};

use super::{ITEMS, MILESTONES};
use crate::notes::{Notes, warn};
use crate::tasks::{self, Tasks};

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
        "surfaces": EVERYWHERE,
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
            number("progress"),
            // For a phone's cards, which have no headings.
            field("counts", "text", json!({ "sortable": false })),
            field("due_day", "text", json!({ "sortable": false })),
            field("url", "text", json!({ "sortable": false })),
        ],
        "columns": [
            column("repo", "repo", None),
            column("title", "title", None),
            column("due", "due", Some(10)),
            column("open", "open", Some(5)),
            column("closed", "closed", Some(6)),
            column("progress", "progress", Some(10)),
            column("state", "state", Some(6)),
        ],
        "rules": [
            rule("overdue", "Overdue", "danger", "is:open due:<0s"),
            rule("done", "Ready to close", "success", "is:open open:0 closed:>0"),
        ],
        "actions": {
            // `any`: the wizard's form submits with the highlighted row.
            "new": declared_action("Create milestone", "n", "any", false),
            "edit": declared_action("Edit milestone", "e", "one", false),
            "roll": declared_action("Move open items", "R", "one", true),
            "close": declared_action("Close milestone", "x", "one", true),
            "reopen": declared_action("Reopen milestone", "O", "one", false),
            "issue": declared_action("Create issue", "I", "one", true),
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
        "key": "id",
        "surfaces": EVERYWHERE,
        "fields": [
            field("project", "text", json!({ "text": true })),
            plain("repo"),
            field("kind", "enum", json!({ "values": ["issue", "pr"], "is": true })),
            number("number"),
            field("ref", "text", json!({ "sortable": false })),
            field("title", "text", json!({ "text": true })),
            field("author", "text", json!({ "aliases": ["by"] })),
            field("state", "enum", json!({ "values": ["open", "closed", "merged"], "is": true })),
            field("milestone", "text", json!({ "text": true })),
            field("labels", "tags", json!({ "aliases": ["label"] })),
            plain("status"),
            number("prs"),
            tasks::declared(),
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
            "labels": declared_action("Change labels", "L", "many", false),
            "parent": declared_action("Set parent", "P", "many", false),
            "blocker": declared_action("Save blocker", "B", "one", false),
        },
        "refresh_on": ["forge.*", "issue.*", "pr.*", "task.created", "task.deleted"],
        "refresh_every": "90s",
    })
}

/// Repository to registered project name.
pub(crate) fn project_names(host: &Host) -> Result<HashMap<String, String>, Error> {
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
        return json!({});
    };
    let mut repos: Vec<String> = names.into_keys().collect();
    repos.sort();
    json!({ "repos": repos })
}

fn all_milestones(host: &Host, notes: &mut Vec<String>) -> Result<Vec<Value>, Error> {
    let mut list = host.primitive("milestone.list", json!({}))?;
    warn(notes, "milestones", &list);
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

/// How far a milestone is, in words.
fn counts(m: &Value) -> String {
    let n = |key: &str| m[key].as_f64().unwrap_or(0.0);
    let (open, closed) = (n("open_issues"), n("closed_issues"));
    format!("{open} open, {closed} closed, {}%", n("percent_complete"))
}

/// `due 2026-12-01`, of an RFC 3339 cell.
pub(crate) fn due_day(cell: &Value) -> Option<String> {
    let day: String = s(cell).chars().take(10).collect();
    (!day.is_empty()).then(|| format!("due {day}"))
}

/// The tone of when a milestone is due: past, within a week, within a month, later. A closed
/// one is gray, as its whole row.
/// A query cannot ask for days ahead, so the column cannot declare it. Takes the plain values
/// of a source and the cells of a view.
pub(crate) fn due_tone(due: &Value, state: &Value, now: Timestamp) -> Option<&'static str> {
    const DAY: i64 = 24 * 60 * 60;
    let due: Timestamp = s(due).parse().ok()?;
    if s(state) == "closed" {
        return Some("muted");
    }
    Some(match due.as_second() - now.as_second() {
        left if left < 0 => "danger",
        left if left <= 7 * DAY => "warning",
        left if left <= 30 * DAY => "info",
        _ => "success",
    })
}

/// The cells' colours of a `milestone.list` item, here and on the Releases page: when an open
/// one is due, and all of a closed one gray.
pub(crate) fn styles(m: &Value, now: Timestamp) -> Option<Value> {
    const CELLS: [&str; 11] = [
        "repo", "project", "title", "due", "due_day", "open", "closed", "progress", "state",
        "counts", "ready",
    ];
    if m["state"] == "closed" {
        return Some(CELLS.iter().map(|k| (*k, "muted")).collect());
    }
    let tone = due_tone(&m["due_on"], &m["state"], now)?;
    Some(json!({ "due": tone, "due_day": tone }))
}

pub(crate) fn milestones(host: &Host, notes: &Notes) -> Result<Vec<Value>, Error> {
    let names = project_names(host)?;
    let now = Timestamp::now();
    let mut missing = Vec::new();
    let all = all_milestones(host, &mut missing)?;
    notes.set(missing);
    Ok(all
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
                "progress": m["percent_complete"],
                "counts": counts(m),
                "due_day": due_day(&m["due_on"]),
                "url": m["url"],
                "styles": styles(m, now),
            }))
        })
        .collect())
}

/// `values` unless it is empty.
fn tags(values: Vec<Value>) -> Option<Vec<Value>> {
    (!values.is_empty()).then_some(values)
}

pub(crate) fn items(host: &Host, notes: &Notes) -> Result<Vec<Value>, Error> {
    let names = project_names(host)?;
    let tasks = Tasks::load(host);
    let mut rows = Vec::new();
    let mut missing = Vec::new();
    let all = all_milestones(host, &mut missing)?;
    let mut failure = None;
    let mut answered = false;
    for m in all.iter().filter(|m| m["state"] == "open") {
        let asked = host.primitive(
            "milestone.items",
            json!({ "repo": m["repo"], "number": m["number"] }),
        );
        // One that fails leaves the others' items; that all fail is an error.
        let mut list = match asked {
            Ok(list) => list,
            Err(e) => {
                missing.push(format!(
                    "no items of {} {}: {}",
                    str_of(&m["repo"]),
                    str_of(&m["title"]),
                    e.message
                ));
                failure.get_or_insert(e);
                continue;
            }
        };
        answered = true;
        warn(&mut missing, "items", &list);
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
                "ref": format!("{}#{}", if it["kind"] == "pr" { "PR " } else { "" }, it["number"]),
                "title": it["title"],
                "author": it["author"],
                "state": it["state"],
                "milestone": milestone,
                "labels": tags(it["labels"].as_array().cloned().unwrap_or_default()),
                "status": it["board_status"]["name"],
                "prs": it["linked_prs"].as_array().map_or(0, Vec::len),
                "task": tasks.of(repo, &it["number"]),
                "parent": it["parent"],
                "blocked_by": tags(blockers),
                "updated": it["updated_at"],
                "url": it["url"],
            })));
        }
    }
    match failure {
        Some(e) if !answered => Err(e),
        _ => {
            notes.set(missing);
            Ok(rows)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_due_date_goes_from_green_to_red() {
        let now = "2026-12-19T12:00:00Z".parse().unwrap();
        let tone = |due: &str, state: &str| due_tone(&json!(due), &json!(state), now);
        for (due, wanted) in [
            ("2026-12-19T11:59:00Z", "danger"),
            ("2026-12-19T12:00:00Z", "warning"),
            ("2026-12-26T12:00:00Z", "warning"),
            ("2026-12-26T12:00:01Z", "info"),
            ("2027-01-18T12:00:00Z", "info"),
            ("2027-01-19T12:00:00Z", "success"),
        ] {
            assert_eq!(tone(due, "open"), Some(wanted), "{due}");
        }
        assert_eq!(tone("2000-01-01T00:00:00Z", "closed"), Some("muted"));
        assert_eq!(tone("2026-12-20T12:00:00Z", "closed"), Some("muted"));
        let (due, state) = (
            json!({ "type": "timestamp", "value": "2026-12-20T12:00:00Z" }),
            json!({ "type": "string", "value": "open" }),
        );
        assert_eq!(due_tone(&due, &state, now), Some("warning"));
        assert_eq!(due_tone(&Value::Null, &json!("open"), now), None);
    }
}
