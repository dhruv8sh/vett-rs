//! The tab: its specification, rows and actions.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, field, merge, prune, rule};

use crate::notes::warn;
use crate::tasks::{self, Tasks};
use crate::{issue_text, milestones, prs};

/// The most `issue.list` answers.
const LIMIT: usize = 500;

pub(crate) fn tab() -> Value {
    let plain = |key| field(key, "text", json!({}));
    let text = |key| field(key, "text", json!({ "text": true }));
    let tags = |key| field(key, "tags", json!({}));
    let unsortable = |key, kind| field(key, kind, json!({ "sortable": false }));
    json!({
        "title": "Issues",
        "icon": "issue",
        "position": 35,
        "key": "id",
        "surfaces": vett_ui::EVERYWHERE,
        "fields": [
            text("id"),
            text("project"),
            plain("repo"),
            field("kind", "enum", json!({ "values": ["issue"], "is": true })),
            field("number", "number", json!({})),
            unsortable("ref", "text"),
            text("title"),
            field("author", "text", json!({ "aliases": ["by"] })),
            field("assignees", "tags", json!({ "aliases": ["assignee"] })),
            field("mine", "bool", json!({})),
            field(
                "work",
                "enum",
                json!({ "values": ["ready", "in_progress", "epic", "blocked"], "is": true }),
            ),
            text("milestone"),
            field("labels", "tags", json!({ "aliases": ["label"] })),
            plain("status"),
            field("parent", "number", json!({})),
            unsortable("parent_text", "text"),
            tags("blocked_by"),
            unsortable("blockers", "tags"),
            tags("blocks"),
            unsortable("blocking", "tags"),
            tags("prs"),
            tasks::declared(),
            field("updated", "time", json!({})),
            unsortable("url", "text"),
        ],
        "columns": [
            column("number", "#", Some(6)),
            column("title", "title", None),
            column("project", "project", Some(12)),
            column("labels", "labels", Some(16)),
            column("milestone", "milestone", Some(10)),
            column("assignees", "assignees", Some(12)),
            column("status", "status", Some(12)),
            column("blocked_by", "blocked by", Some(12)),
            column("updated", "updated", Some(8)),
        ],
        "rules": [
            rule("blocked", "Blocked", "warning", "is:blocked"),
            rule("ready", "Ready", "success", "is:ready"),
        ],
        "actions": {
            "details": declared_action("Show description", "enter", "one", false),
            "labels": declared_action("Change labels", "L", "many", false),
            "milestone": declared_action("Set milestone", "m", "many", false),
            "assign": declared_action("Assign", "A", "many", false),
            "comment": declared_action("Post comment", "c", "one", false),
            "blocker": declared_action("Save blocker", "B", "one", false),
            "parent": declared_action("Set parent", "P", "many", false),
            // `any`: the form submits with the highlighted row, if there is one.
            "new": declared_action("Create issue", "n", "any", true),
        },
        "refresh_on": ["forge.*", "issue.*", "pr.*", "task.created", "task.deleted"],
        "refresh_every": "90s",
    })
}

// ---------------------------------------------------------------- rows

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

/// `values` unless it is empty.
fn tags(values: &[String]) -> Option<&[String]> {
    (!values.is_empty()).then_some(values)
}

/// `owner/name#12` as `#12` beside an issue of the same repository.
fn short<'a>(key: &'a str, repo: &str) -> &'a str {
    key.strip_prefix(repo)
        .filter(|rest| rest.starts_with('#'))
        .unwrap_or(key)
}

/// `issue.graph` by issue key.
struct Graph<'a> {
    nodes: HashMap<&'a str, &'a Value>,
    ready: HashSet<&'a str>,
    /// Open blockers.
    blocked: HashMap<&'a str, Vec<&'a str>>,
    /// Open issues that wait for it.
    blocks: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Graph<'a> {
    fn new(graph: &'a Value) -> Self {
        let mut blocked = HashMap::new();
        let mut blocks: HashMap<&str, Vec<&str>> = HashMap::new();
        for b in array(&graph["blocked"]) {
            let key = string(&b["key"]);
            let by: Vec<&str> = array(&b["by"]).iter().map(string).collect();
            for blocker in &by {
                blocks.entry(blocker).or_default().push(key);
            }
            blocked.insert(key, by);
        }
        Self {
            nodes: array(&graph["nodes"])
                .iter()
                .map(|n| (string(&n["key"]), n))
                .collect(),
            ready: array(&graph["ready"]).iter().map(string).collect(),
            blocked,
            blocks,
        }
    }

    /// `#12 Its title`.
    fn named(&self, key: &str, repo: &str) -> String {
        let title = self.nodes.get(key).map_or("", |n| string(&n["title"]));
        format!("{} {title}", short(key, repo))
            .trim_end()
            .to_owned()
    }
}

fn row(
    it: &Value,
    names: &HashMap<String, String>,
    mine: bool,
    graph: &Graph<'_>,
    tasks: &Tasks,
) -> Value {
    let repo = string(&it["repo"]);
    let key = format!("{repo}#{}", it["number"]);
    let id = key.as_str();
    let node = graph.nodes.get(id).copied().unwrap_or(&Value::Null);
    let blocker_keys: Vec<String> = match graph.blocked.get(id) {
        Some(by) => by.iter().map(|b| (*b).to_owned()).collect(),
        None if node.is_null() => array(&it["blocked_by"])
            .iter()
            .map(|n| format!("{repo}#{n}"))
            .collect(),
        None => Vec::new(),
    };
    let work = if !blocker_keys.is_empty() {
        Some("blocked")
    } else if node["status"] == "in_progress" {
        // The graph counts these as ready too, but someone started them.
        Some("in_progress")
    } else if graph.ready.contains(id) {
        Some("ready")
    } else {
        node["status"].as_str().filter(|s| *s == "epic")
    };
    let parent = match node["parent"].as_str() {
        Some(key) => Some(key.to_owned()),
        None => it["parent"].as_u64().map(|n| format!("{repo}#{n}")),
    };
    let numbers = |keys: &[String]| -> Vec<String> {
        keys.iter().map(|k| short(k, repo).to_owned()).collect()
    };
    let titled =
        |keys: &[String]| -> Vec<String> { keys.iter().map(|k| graph.named(k, repo)).collect() };
    let blocks: Vec<String> = graph.blocks.get(id).map_or_else(Vec::new, |keys| {
        keys.iter().map(|k| (*k).to_owned()).collect()
    });
    let prs: Vec<String> = array(&node["closing_prs"])
        .iter()
        .filter(|p| p["state"] == "open")
        .map(|p| format!("#{}", p["number"]))
        .collect();
    let list = |v: &Value| (!array(v).is_empty()).then(|| v.clone());
    prune(json!({
        "id": id,
        "project": names.get(repo),
        "repo": repo,
        "kind": "issue",
        "number": it["number"],
        "ref": format!("#{}", it["number"]),
        "title": it["title"],
        "author": it["author"],
        "assignees": list(&it["assignees"]),
        "mine": mine,
        "work": work,
        "milestone": it["milestone"],
        "labels": list(&it["labels"]),
        "status": it["board_status"]["name"],
        // The form sets a parent in the same repository only.
        "parent": parent
            .as_deref()
            .and_then(|p| short(p, repo).strip_prefix('#'))
            .and_then(|n| n.parse::<u64>().ok()),
        "parent_text": parent.as_deref().map(|p| graph.named(p, repo)),
        "blocked_by": tags(&numbers(&blocker_keys)),
        "blockers": tags(&titled(&blocker_keys)),
        "blocks": tags(&numbers(&blocks)),
        "blocking": tags(&titled(&blocks)),
        "prs": tags(&prs),
        "task": tasks.of(repo, &it["number"]),
        "updated": it["updated_at"],
        "url": it["url"],
    }))
}

/// The open issues, latest change first, and what could not be loaded, in words. Only the list
/// has to work: without the graph the rows just say less.
pub(crate) fn source(host: &Host) -> Result<(Vec<Value>, Vec<String>), Error> {
    let names = milestones::project_names(host)?;
    let args = |mine: bool| json!({ "scope": "all", "state": "open", "mine": mine.then_some(true), "limit": LIMIT });
    let all = host.primitive("issue.list", prune(args(false)))?;
    let issues = array(&all["items"]);
    let mut notes: Vec<String> = Vec::new();
    warn(&mut notes, "issues", &all);
    if issues.is_empty() {
        return Ok((Vec::new(), notes));
    }

    let mine = host.primitive("issue.list", prune(args(true)));
    let graph = host.primitive("issue.graph", json!({ "scope": "all" }));
    // A repository that failed above fails here too: once is enough.
    let failed: HashSet<&str> = array(&all["warnings"])
        .iter()
        .filter(|w| w["board"] != true)
        .map(|w| string(&w["repo"]))
        .collect();
    let others = |answer: &Value| {
        let left: Vec<&Value> = array(&answer["warnings"])
            .iter()
            .filter(|w| w["board"] != true && !failed.contains(string(&w["repo"])))
            .collect();
        json!({ "warnings": left })
    };
    match &mine {
        Ok(mine) => warn(&mut notes, "assignments", &others(mine)),
        Err(e) => notes.push(format!("cannot tell which are yours: {}", e.message)),
    }
    match &graph {
        Ok(graph) => warn(&mut notes, "blockers", &others(graph)),
        Err(e) => notes.push(format!("no blockers, parents or ready: {}", e.message)),
    }
    if issues.len() >= LIMIT {
        notes.push(format!("only the {LIMIT} latest changed are listed"));
    }

    let (mine, graph) = (mine.unwrap_or_default(), graph.unwrap_or_default());
    let id = |it: &Value| format!("{}#{}", string(&it["repo"]), it["number"]);
    let mine: HashSet<String> = array(&mine["items"]).iter().map(id).collect();
    let graph = Graph::new(&graph);
    let tasks = Tasks::load(host);
    let rows = issues
        .iter()
        .map(|it| row(it, &names, mine.contains(&id(it)), &graph, &tasks))
        .collect();
    Ok((rows, notes))
}

// ---------------------------------------------------------------- actions

/// Opens the issue, with what it is about as its text, or drafts one from that when it has
/// no title.
fn new_issue(host: &Host, args: &Value) -> Result<Value, Error> {
    let mut a = milestones::given(args)?;
    if a["for"].is_object() {
        // A confirmed draft says what it was written for.
        let target = a["for"].clone();
        a = merge(a, target);
    }
    if a["title"].is_null() && a["description"].is_null() {
        return Err(Error::new(
            "bad_request",
            "give the issue a title, or say what it is about",
        ));
    }
    if a["body"].is_null() {
        a["body"] = a["description"].clone();
    }
    milestones::draft_or_create(host, &a)
}

pub(crate) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
    match action {
        "new" => new_issue(host, args),
        issue_text::ACTION => match rows.first() {
            Some(r) => issue_text::load(host, r),
            None => Err(Error::new("bad_request", "no issue to show")),
        },
        "assign" | "comment" => prs::action(host, action, rows, args),
        _ => {
            let a = milestones::given(args)?;
            milestones::item_action(host, action, rows, &a).unwrap_or_else(|| {
                Err(Error::new(
                    "unknown_method",
                    format!("no action `{action}`"),
                ))
            })
        }
    }
}
