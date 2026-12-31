//! The tab's specification, rows, summary, actions and exported functions.

use std::collections::HashMap;

use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, field, prune, rule, s};

use crate::view::money;

const ACTIVE_TASK: [&str; 5] = ["planned", "claimed", "in_progress", "in_review", "blocked"];

const SUMMED: [&str; 11] = [
    "tasks",
    "planned",
    "in_progress",
    "in_review",
    "blocked",
    "builds",
    "reviews_queued",
    "reviews_running",
    "drafts",
    "cost_today",
    "cost_week",
];

pub(crate) fn tab() -> Value {
    let text = |k: &str| field(k, "text", json!({ "text": true }));
    let number = |k: &str| field(k, "number", json!({}));
    let mut fields = vec![
        text("project"),
        text("repo"),
        field("url", "text", json!({ "sortable": false })),
        field("root", "text", json!({ "sortable": false })),
        field("branch", "text", json!({})),
        field("registered", "time", json!({})),
        field("last_activity", "time", json!({})),
        field(
            "health",
            "enum",
            json!({ "values": ["attention", "busy", "idle"], "is": true }),
        ),
    ];
    fields.extend(SUMMED.iter().map(|k| number(k)));
    json!({
        "title": "Project List",
        "icon": "home",
        "shortcut": "o",
        "position": 10,
        "surfaces": vett_ui::EVERYWHERE,
        "key": "id",
        "fields": fields,
        "columns": [
            column("project", "project", None),
            column("health", "state", Some(9)),
            column("tasks", "tasks", Some(5)),
            column("in_progress", "doing", Some(5)),
            column("blocked", "blocked", Some(7)),
            column("builds", "builds", Some(6)),
            column("reviews_running", "reviews", Some(7)),
            column("drafts", "drafts", Some(6)),
            column("cost_today", "$ today", Some(8)),
            column("last_activity", "active", Some(6)),
        ],
        "rules": [
            rule("attention", "Needs attention", "danger", "is:attention"),
            rule("drafts", "Drafts to post", "info", "drafts:>0"),
            rule("busy", "Busy", "warning", "is:busy"),
        ],
        "actions": {
            "task": declared_action("New task", "n", "one", false),
            // A form sends the highlighted row along; adding needs none.
            "add": declared_action("Add project", "A", "any", false),
            "remove": declared_action("Remove project", "x", "one", true),
            "sync": declared_action("Sync tasks with pull requests", "S", "one", false),
        },
        "refresh_on": ["project.*", "task.*", "build.*", "review.*", "cost.*", "pr.*"],
        // Cost and the GitHub budget change without events.
        "refresh_every": "1m",
    })
}

/// A project's tasks in words, for a card, which has no heading to say what a number is.
fn work(tasks: u64, blocked: u64) -> String {
    let tasks = match tasks {
        0 => "no tasks".to_owned(),
        1 => "1 task".to_owned(),
        n => format!("{n} tasks"),
    };
    if blocked == 0 {
        return tasks;
    }
    format!("{tasks} · {blocked} blocked")
}

/// A primitive's result, or `None` when it fails: one unavailable source (GitHub down, no
/// cost data yet) must not blank the whole dashboard.
pub(crate) fn attempt(host: &Host, name: &str, args: Value) -> Option<Value> {
    match host.primitive(name, args) {
        Ok(v) => Some(v).filter(|v| !v.is_null()),
        Err(e) => {
            eprintln!("{name}: {e}");
            None
        }
    }
}

fn list(host: &Host, name: &str, args: Value) -> Vec<Value> {
    match attempt(host, name, args) {
        Some(Value::Array(a)) => a,
        _ => Vec::new(),
    }
}

fn open_review(r: &Value) -> bool {
    matches!(r["state"].as_str(), Some("queued" | "running" | "drafted"))
}

type Counts = HashMap<String, HashMap<String, u64>>;

fn bump(counts: &mut Counts, project: &Value, key: &str) {
    if let Some(p) = project.as_str().filter(|p| !p.is_empty()) {
        *counts
            .entry(p.to_owned())
            .or_default()
            .entry(key.to_owned())
            .or_insert(0) += 1;
    }
}

/// How far back events are read, and how many are shown, of all projects and of each.
const EVENTS: u32 = 500;
const RECENT: usize = 12;

pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let mut counts = Counts::new();
    for t in list(host, "task.list", json!({})) {
        let status = t["status"].as_str().unwrap_or("");
        if ACTIVE_TASK.contains(&status) {
            bump(&mut counts, &t["project"], "tasks");
            bump(&mut counts, &t["project"], status);
        }
    }
    // Newest first: the first finished one of a project is its last result.
    let mut results: HashMap<String, bool> = HashMap::new();
    for b in list(host, "build.list", json!({ "all": true, "limit": 200 })) {
        match b["state"].as_str() {
            Some("queued" | "running") => bump(&mut counts, &b["project"], "builds"),
            Some(state @ ("succeeded" | "failed")) => {
                results.entry(s(&b["project"])).or_insert(state == "failed");
            }
            _ => {}
        }
    }
    for r in list(host, "review.list", json!({ "limit": 200 })) {
        if open_review(&r) {
            bump(
                &mut counts,
                &r["project"],
                r["state"].as_str().unwrap_or(""),
            );
        }
    }
    // The newest event per project, by project id.
    let mut last: HashMap<String, Value> = HashMap::new();
    for e in list(host, "event.list", json!({ "limit": EVENTS })) {
        if !e["project"].is_null() {
            last.insert(s(&e["project"]), e["at"].clone());
        }
    }
    let projects = host.primitive("project.list", Value::Null)?;
    let mut rows: Vec<Value> = projects
        .as_array()
        .into_iter()
        .flatten()
        .map(|p| {
            let name = p["name"].as_str().unwrap_or("");
            let c = counts.get(name);
            let n = |k: &str| c.and_then(|c| c.get(k)).copied().unwrap_or(0);
            let health = if n("blocked") > 0 || results.get(name) == Some(&true) {
                "attention"
            } else if n("builds") > 0 || n("running") > 0 || n("in_progress") > 0 {
                "busy"
            } else {
                "idle"
            };
            let repo = p["repo"].as_str().unwrap_or("");
            let url = (!repo.is_empty())
                .then(|| json!({ "label": repo, "uri": format!("https://github.com/{repo}") }));
            let cost = attempt(host, "cost.summary", json!({ "project": name }));
            let spent = |k: &str| {
                cost.as_ref()
                    .map_or_else(|| json!(0), |c| c[k]["cost_usd"].clone())
            };
            prune(json!({
                "id": p["id"],
                "project": name,
                "repo": p["repo"],
                "url": url,
                "root": p["root"],
                "branch": p["default_branch"],
                "registered": p["registered_at"],
                "last_activity": last.get(&s(&p["id"])),
                "health": health,
                "tasks": n("tasks"),
                "planned": n("planned") + n("claimed"),
                "in_progress": n("in_progress"),
                "in_review": n("in_review"),
                "blocked": n("blocked"),
                "builds": n("builds"),
                "reviews_queued": n("queued"),
                "reviews_running": n("running"),
                "drafts": n("drafted"),
                "work": work(n("tasks"), n("blocked")),
                "spent": format!("{} today", money(&spent("today_total"))),
                "cost_today": spent("today_total"),
                "cost_week": spent("week_total"),
            }))
        })
        .collect();
    rows.sort_by_cached_key(|r| s(&r["project"]));
    Ok(rows)
}

fn sum(rows: &[Value], key: &str) -> Value {
    let values = rows.iter().map(|r| &r[key]);
    if values.clone().all(|v| v.is_u64() || v.is_null()) {
        json!(values.filter_map(Value::as_u64).sum::<u64>())
    } else {
        json!(values.filter_map(Value::as_f64).sum::<f64>())
    }
}

/// What is not per project: totals, cost by day, the build and review queues, recent
/// activity, the GitHub budget and the daemon.
pub(crate) fn summary(host: &Host, rows: &[Value]) -> Value {
    let names: HashMap<String, Value> = rows
        .iter()
        .map(|r| (s(&r["id"]), r["project"].clone()))
        .collect();
    let mut totals = Map::new();
    totals.insert("projects".into(), json!(rows.len()));
    for k in SUMMED {
        totals.insert(k.into(), sum(rows, k));
    }

    let cost = attempt(host, "cost.summary", json!({})).map(|c| {
        let daily = c["daily"].as_array().map_or(&[][..], Vec::as_slice);
        let daily: Vec<Value> = daily
            .iter()
            .skip(daily.len().saturating_sub(7))
            .map(|d| json!({ "day": d["day"], "cost": d["cost_usd"] }))
            .collect();
        json!({
            "today": c["today_total"]["cost_usd"],
            "week": c["week_total"]["cost_usd"],
            "cap": c["cap"]["cap_usd"],
            "spent": c["cap"]["spent_usd"],
            "level": c["cap"]["level"],
            "daily": daily,
        })
    });

    let builds: Vec<Value> = list(host, "build.list", json!({}))
        .iter()
        .map(|b| {
            let since = if b["started_at"].is_null() {
                &b["queued_at"]
            } else {
                &b["started_at"]
            };
            json!({
                "id": b["short_id"],
                "project": s(&b["project"]),
                "state": b["state"],
                "command": b["command"],
                "since": since,
                "waiting": b["waiting"],
            })
        })
        .collect();
    let reviews: Vec<Value> = list(host, "review.list", json!({ "limit": 200 }))
        .iter()
        .filter(|r| open_review(r))
        .map(|r| {
            json!({
                "id": r["short_id"], "project": r["project"], "number": r["number"],
                "title": r["title"], "state": r["state"],
            })
        })
        .collect();
    let events: Vec<Value> = list(host, "event.list", json!({ "limit": EVENTS }))
        .iter()
        .rev()
        .map(|e| {
            json!({ "at": e["at"], "kind": e["kind"], "project": names.get(&s(&e["project"])) })
        })
        .collect();
    // A quiet project's last events are not among the newest of all.
    let mut recent: HashMap<&str, Vec<&Value>> = HashMap::new();
    for e in &events {
        if let Some(project) = e["project"].as_str() {
            let its = recent.entry(project).or_default();
            if its.len() < RECENT {
                its.push(e);
            }
        }
    }

    let github = attempt(host, "system.github_limits", json!({})).map(|g| {
        let (rest, graphql) = (&g["rest"], &g["graphql"]);
        json!({
            "remaining": rest["remaining"],
            "limit": rest["limit"],
            "low": rest["low"] == true || graphql["low"] == true,
            "graphql_remaining": graphql["remaining"],
            "reset": rest["reset"],
        })
    });
    let daemon = attempt(host, "system.status", Value::Null)
        .map(|s| json!({ "version": s["version"], "uptime_secs": s["uptime_secs"] }));

    prune(json!({
        "totals": totals,
        "cost": cost,
        "builds": builds,
        "reviews": reviews,
        "events": events[..events.len().min(RECENT)],
        "recent": recent,
        "github": github,
        "daemon": daemon,
    }))
}

/// A form's values: `""` is "not given".
fn given(args: &Value) -> Map<String, Value> {
    args.as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| *v != "")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn first(rows: &[Value]) -> Result<&Value, Error> {
    rows.first()
        .ok_or_else(|| Error::new("bad_request", "no project selected"))
}

pub(crate) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
    let mut a = given(args);
    let mut take = |k: &str| a.remove(k).unwrap_or(Value::Null);
    match action {
        "task" => {
            let issue = vett_ui::typed_number("issue", &take("issue"))?;
            // A phone's form names it: the rows may be a selection made before.
            let project = match take("project") {
                Value::Null => first(rows)?["project"].clone(),
                named => named,
            };
            vett_ui::create_task(
                host,
                prune(json!({
                    "name": take("name"),
                    "project": project,
                    "base": take("base"),
                    "priority": take("priority"),
                    "issue": issue,
                })),
            )
        }
        "add" => {
            let path = take("path");
            if path.is_null() {
                return Err(Error::failed("give the path of a git repository"));
            }
            host.primitive("project.register", json!({ "path": path }))
        }
        "remove" => host.primitive(
            "project.remove",
            json!({ "project": first(rows)?["project"] }),
        ),
        "sync" => host.primitive(
            "task.sync_prs",
            json!({ "project": first(rows)?["project"] }),
        ),
        other => Err(Error::new("unknown_method", format!("no action `{other}`"))),
    }
}

pub(crate) fn invoke(host: &Host, function: &str, args: &Value) -> Result<Value, Error> {
    match function {
        // `vett run register_project --arg path=/abs/path/to/repo`.
        "register_project" => {
            host.primitive("project.register", prune(json!({ "path": args["path"] })))
        }
        "remove_project" => host.primitive(
            "project.remove",
            prune(json!({ "project": args["project"] })),
        ),
        other => Err(Error::new(
            "unknown_method",
            format!("no function `{other}`"),
        )),
    }
}
