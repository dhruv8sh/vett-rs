//! The tab's specification, its rows and what is shown beside them.
//!
//! The source is not told what the person looks at, so it loads every grouping of every
//! period, and the query picks one: `by:` the grouping, `since:` the period, and `scope:`,
//! which is `all` for rows about all projects together and `project` for those about one.
//! The second kind is what a project focus shows. A row by project is both.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, field, prune, s};

use crate::model::attempt;

pub(crate) const GROUPS: [&str; 4] = ["project", "action", "day", "model"];
/// The shortest first.
pub(crate) const PERIODS: [&str; 4] = ["today", "24h", "7d", "30d"];
pub(crate) const MONTH: &str = "30d";
/// The days of the longest chart.
const DAYS: i64 = 30;

/// What the daemon calls a call without a project or a model.
const NONE: &str = "-";
/// A row with a `project` is hidden by a focus on others; these calls have to be, too.
const NO_PROJECT: &str = "no project";

pub(crate) fn tab() -> Value {
    let text = |k: &str| field(k, "text", json!({ "text": true }));
    let number = |k: &str| field(k, "number", json!({}));
    let one_of = |k: &str, values: Value| field(k, "enum", json!({ "values": values }));
    json!({
        "title": "Costs",
        "position": 11,
        "surfaces": vett_ui::EVERYWHERE,
        "key": "id",
        "fields": [
            one_of("by", json!(GROUPS)),
            one_of("since", json!(PERIODS)),
            field("scope", "tags", json!({ "values": ["all", "project"] })),
            text("project"),
            text("action"),
            text("day"),
            text("model"),
            number("calls"),
            number("cost"),
            field("share", "text", json!({ "sortable": false })),
        ],
        "columns": [
            column("project", "project", None),
            column("action", "action", None),
            column("day", "day", None),
            column("model", "model", None),
            column("calls", "calls", Some(7)),
            column("cost", "cost", Some(10)),
            column("share", "share", Some(6)),
        ],
        "initial_query": "by:action since:7d scope:all",
        "refresh_on": ["cost.*", "project.*", "review.*"],
        // Calls are recorded without an event.
        "refresh_every": "1m",
    })
}

/// Dollars; four decimals below a cent, so that a small call does not show as nothing.
pub(crate) fn money(usd: f64) -> String {
    if usd > 0.0 && usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

pub(crate) fn percent(part: f64, whole: f64) -> String {
    let share = if whole > 0.0 {
        part / whole * 100.0
    } else {
        0.0
    };
    if share > 0.0 && share < 1.0 {
        "<1%".to_owned()
    } else {
        format!("{share:.0}%")
    }
}

pub(crate) fn digits(n: u64) -> String {
    let plain = n.to_string();
    let mut out = String::new();
    for (i, c) in plain.chars().enumerate() {
        if i > 0 && (plain.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// `1 call`, `1,200 calls`.
pub(crate) fn calls(n: u64) -> String {
    format!("{} {}", digits(n), if n == 1 { "call" } else { "calls" })
}

fn each(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn report(host: &Host, by: &str, since: &str, project: Option<&str>) -> Result<Value, Error> {
    host.primitive(
        "cost.report",
        prune(json!({ "by": by, "since": since, "project": project })),
    )
}

/// The rows of one report; of `project`'s alone when given.
fn rows_of(report: &Value, by: &str, since: &str, project: Option<&str>) -> Vec<Value> {
    let whole = report["total"]["cost_usd"].as_f64().unwrap_or(0.0);
    let mut out: Vec<Value> = each(&report["rows"])
        .iter()
        .map(|r| {
            let key = s(&r["key"]);
            let name = match (by, key.as_str()) {
                ("project", NONE) => NO_PROJECT,
                (_, NONE) => "unknown",
                (_, key) => key,
            };
            let usd = r["cost_usd"].as_f64().unwrap_or(0.0);
            let scope = match (by, project) {
                ("project", _) => json!(["all", "project"]),
                (_, None) => json!(["all"]),
                (_, Some(_)) => json!(["project"]),
            };
            let mut row = json!({
                "id": format!("{since}/{by}/{}/{key}", project.unwrap_or_default()),
                "by": by,
                "since": since,
                "scope": scope,
                "project": project,
                "calls": r["calls"],
                // For a card, which has no heading to say what a number is.
                "count": calls(r["calls"].as_u64().unwrap_or(0)),
                "cost": money(usd),
                "usd": usd,
                "share": percent(usd, whole),
                "input_tokens": r["input_tokens"],
                "output_tokens": r["output_tokens"],
                "cache_read_tokens": r["cache_read_tokens"],
                "cache_write_tokens": r["cache_write_tokens"],
            });
            row[by] = json!(name);
            prune(row)
        })
        .collect();
    // The newest day first; the others come with the highest cost first.
    if by == "day" {
        out.reverse();
    }
    out
}

/// Stands for the rows of `project` that could not be read.
fn unread(by: &str, since: &str, project: &str, error: &Error) -> Value {
    let mut row = json!({
        "id": format!("{since}/{by}/{project}/!"),
        "by": by,
        "since": since,
        "scope": ["project"],
        "project": project,
        "error": error.message,
    });
    row[by] = json!("could not be read");
    row
}

/// The rows of `since` about one project each, by everything but the project.
fn by_project(
    host: &Host,
    since: &str,
    projects: &Value,
    together: &[(&str, Value)],
) -> Vec<Value> {
    let calls = &projects["total"]["calls"];
    let mut out = Vec::new();
    for (by, all) in together {
        let mut rows = Vec::new();
        for p in each(&projects["rows"]) {
            let name = s(&p["key"]);
            if name == NONE {
                continue;
            }
            // The only project there is: all calls are its own.
            if p["calls"] == *calls {
                rows.extend(rows_of(all, by, since, Some(&name)));
                continue;
            }
            match report(host, by, since, Some(&name)) {
                Ok(r) => rows.extend(rows_of(&r, by, since, Some(&name))),
                Err(e) => rows.push(unread(by, since, &name, &e)),
            }
        }
        // With several projects in focus their rows show as one table.
        if *by == "day" {
            rows.sort_by_cached_key(|r| std::cmp::Reverse(s(&r["day"])));
        } else {
            let usd = |r: &Value| r["usd"].as_f64().unwrap_or(0.0);
            rows.sort_by(|a, b| usd(b).total_cmp(&usd(a)));
        }
        out.extend(rows);
    }
    out
}

pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let mut rows = Vec::new();
    for since in PERIODS {
        let projects = report(host, "project", since, None)?;
        rows.extend(rows_of(&projects, "project", since, None));
        let mut together = Vec::new();
        for by in GROUPS.into_iter().filter(|by| *by != "project") {
            let all = report(host, by, since, None)?;
            rows.extend(rows_of(&all, by, since, None));
            together.push((by, all));
        }
        rows.extend(by_project(host, since, &projects, &together));
    }
    Ok(rows)
}

/// What each period cost by project. Every call is in exactly one row by project, so any of
/// them add up; rows of another grouping would count the same calls again.
fn totals(rows: &[Value]) -> Value {
    let mut out: Map<String, Value> = PERIODS
        .map(|p| (p.to_owned(), json!({})))
        .into_iter()
        .collect();
    for r in rows.iter().filter(|r| r["by"] == "project") {
        let Some(period) = out.get_mut(&s(&r["since"])) else {
            continue;
        };
        period[s(&r["project"])] = json!({ "calls": r["calls"], "usd": r["usd"] });
    }
    Value::Object(out)
}

/// The last [`DAYS`] local days up to `today`, oldest first.
fn dates(today: jiff::civil::Date) -> Vec<String> {
    (0..DAYS)
        .rev()
        .filter_map(|back| today.checked_sub(jiff::Span::new().days(back)).ok())
        .map(|d| d.to_string())
        .collect()
}

/// The cost of each of `dates`: of all projects together, and of each. The month's report
/// begins within a day, which is one more than these and left out.
fn daily(rows: &[Value], dates: &[String]) -> Value {
    let mut projects = Map::new();
    let mut unread = BTreeSet::new();
    let mut all = vec![0.0; dates.len()];
    for r in rows
        .iter()
        .filter(|r| r["by"] == "day" && r["since"] == MONTH)
    {
        let project = s(&r["project"]);
        if !r["error"].is_null() {
            unread.insert(project);
            continue;
        }
        let day = s(&r["day"]);
        let Some(at) = dates.iter().position(|d| *d == day) else {
            continue;
        };
        if project.is_empty() {
            all[at] = r["usd"].as_f64().unwrap_or(0.0);
        } else {
            let costs = projects
                .entry(project)
                .or_insert_with(|| json!(vec![0.0; dates.len()]));
            costs[at] = r["usd"].clone();
        }
    }
    json!({ "dates": dates, "all": all, "projects": projects, "unread": unread })
}

pub(crate) fn summary(host: &Host, rows: &[Value]) -> Value {
    let all = attempt(host, "cost.summary", json!({})).unwrap_or_default();
    // The daemon's own day, wherever this runs.
    let today = each(&all["daily"])
        .last()
        .and_then(|d| s(&d["day"]).parse().ok());
    // Only a project's own cap: without one, that of all projects applies.
    let mut caps = Map::new();
    let projects = attempt(host, "project.list", Value::Null).unwrap_or_default();
    for name in each(&projects).iter().filter_map(|p| p["name"].as_str()) {
        match attempt(host, "cost.summary", json!({ "project": name })) {
            Some(own) if own["cap"]["scope"] == "project" => {
                caps.insert(name.to_owned(), own["cap"].clone());
            }
            Some(_) => {}
            None => {
                caps.insert(name.to_owned(), json!({ "unread": true }));
            }
        }
    }
    prune(json!({
        "totals": totals(rows),
        "daily": daily(rows, &today.map(dates).unwrap_or_default()),
        "cap": all["cap"],
        "caps": caps,
        "note": all["note"],
    }))
}
