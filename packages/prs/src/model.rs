//! The tab: its specification, rows and actions.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use vett_pkg_ui::{column, declared_action, field, label_edit, prune, rule, words};
use vett_sdk::Host;
use vett_sdk::protocol::Error;

pub(crate) fn tab() -> Value {
    let none = || json!({});
    let text = || json!({ "text": true });
    let unsortable = || json!({ "sortable": false });
    let fields = vec![
        field("id", "text", text()),
        field("project", "text", text()),
        field("repo", "text", text()),
        field("number", "number", none()),
        field("title", "text", text()),
        field("author", "text", json!({ "aliases": ["by"] })),
        field("mine", "bool", none()),
        field(
            "state",
            "enum",
            json!({ "values": ["open", "closed", "merged"] }),
        ),
        field(
            "stage",
            "enum",
            json!({ "values": ["draft", "ready"], "is": true }),
        ),
        field("branch", "text", text()),
        field("base", "text", none()),
        field("milestone", "text", none()),
        field("labels", "tags", json!({ "aliases": ["label"] })),
        field("status", "text", none()),
        field(
            "ci",
            "enum",
            json!({ "values": ["success", "failure", "pending", "none"] }),
        ),
        field("ci_total", "number", none()),
        field("ci_pending", "number", none()),
        field("failed", "text", json!({ "text": true, "sortable": false })),
        field("failed_url", "text", unsortable()),
        field("conflict", "bool", none()),
        field("checks", "text", unsortable()),
        field("review", "text", none()),
        field("changes_by", "tags", none()),
        field("unresolved", "number", none()),
        field("reviews", "text", unsortable()),
        field("needs", "text", unsortable()),
        field("urgency", "number", none()),
        field("updated", "time", none()),
        field("url", "text", unsortable()),
    ];
    let style =
        |when: &str, tone: &str, bold: bool| json!({ "when": when, "tone": tone, "bold": bold });
    let mut needs = column("needs", "needs", Some(28));
    needs["styles"] = json!([
        style("ci:failure OR is:conflict", "danger", true),
        style("review:changes_requested", "warning", true),
        style("unresolved:>0", "info", false),
        style("ci:pending", "warning", false),
        style("review:approved ci:success", "success", false),
    ]);
    let mut updated = column("updated", "updated", Some(8));
    updated["styles"] = json!([style("updated:<14d", "muted", false)]);
    json!({
        "title": "Pull requests",
        "icon": "pr",
        "shortcut": "p",
        "position": 20,
        "key": "id",
        "fields": fields,
        "columns": [
            column("id", "pr", Some(24)),
            column("title", "title", None),
            column("author", "by", Some(12)),
            needs,
            updated,
        ],
        "initial_query": "is:mine sort:urgency-desc",
        "rules": [
            rule("ci_failing", "CI failing", "danger", "ci:failure"),
            rule("conflict", "Conflict", "danger", "is:conflict"),
            rule("changes_requested", "Changes requested", "warning", "review:changes_requested"),
            rule("unresolved", "Unresolved threads", "info", "unresolved:>0"),
            rule("stale", "Stale", "muted", "updated:<14d"),
        ],
        "actions": {
            "assign": declared_action("Assign", "A", "many", false),
            "status": declared_action("Board status", "B", "many", false),
            "comment": declared_action("Comment", "c", "one", false),
            "review": declared_action("Start review", "s", "many", true),
            "merge": declared_action("Merge", "M", "one", false),
            "draft": declared_action("Draft / ready", "d", "many", false),
            "milestone": declared_action("Set milestone", "m", "many", false),
            "labels": declared_action("Edit labels", "L", "many", false),
            "task": declared_action("Task on this PR", "l", "one", false),
            "issue": declared_action("New issue", "I", "one", false),
        },
        "refresh_on": ["pr.*", "forge.*", "review.posted"],
        "refresh_every": "90s",
    })
}

// ---------------------------------------------------------------- rows

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// `conflict ✘ CI`, `● CI`, `✔ CI` or `–`.
fn checks_text(conflict: bool, ci: &str) -> String {
    let mut parts = Vec::new();
    if conflict {
        parts.push("conflict");
    }
    match ci {
        "failure" => parts.push("✘ CI"),
        "pending" => parts.push("● CI"),
        "success" => parts.push("✔ CI"),
        _ => {}
    }
    if parts.is_empty() {
        return "–".into();
    }
    parts.join(" ")
}

/// What needs your action: `✘ alice +1` (changes requested), `✎ 3` (unresolved threads).
fn needs_action(review: &Value, unresolved: i64) -> String {
    let mut parts = Vec::new();
    if let Some(by) = review["changes_requested_by"].as_array()
        && let Some(first) = by.first()
    {
        let more = if by.len() > 1 {
            format!(" +{}", by.len() - 1)
        } else {
            String::new()
        };
        parts.push(format!("✘ {}{more}", string(first)));
    }
    if unresolved > 0 {
        parts.push(format!("✎ {unresolved}"));
    }
    parts.join(", ")
}

/// How soon the PR needs you; the default sort.
fn urgency(conflict: bool, ci: &str, review: &str, unresolved: i64) -> u8 {
    if conflict || ci == "failure" {
        4
    } else if review == "changes_requested" {
        3
    } else if unresolved > 0 {
        2
    } else {
        u8::from(ci == "pending")
    }
}

/// Checks, then reviews, in one column.
fn needs_text(conflict: bool, ci: &str, pr: &Value, unresolved: i64) -> String {
    let checks = checks_text(conflict, ci);
    let mut reviews = needs_action(&pr["review_status"], unresolved);
    if reviews.is_empty() && pr["review_status"]["status"] == "approved" {
        reviews = "✔ approved".into();
    }
    if reviews.is_empty() {
        checks
    } else if checks == "–" {
        reviews
    } else {
        format!("{checks} · {reviews}")
    }
}

/// The failing checks, one per line, and the first one's link.
fn failed_text(ci: &Value) -> (Option<String>, Value) {
    let Some(failed) = ci["failed"].as_array().filter(|f| !f.is_empty()) else {
        return (None, Value::Null);
    };
    let lines: Vec<String> = failed
        .iter()
        .map(|c| match string(&c["detail"]) {
            "" => string(&c["name"]).to_owned(),
            detail => format!("{}: {detail}", string(&c["name"])),
        })
        .collect();
    let url = failed
        .iter()
        .map(|c| c["url"].clone())
        .find(|u| !u.is_null())
        .unwrap_or(Value::Null);
    (Some(lines.join("\n")), url)
}

fn tags(list: &Value) -> Value {
    match list.as_array() {
        Some(a) if !a.is_empty() => list.clone(),
        _ => Value::Null,
    }
}

fn id_of(pr: &Value) -> String {
    format!("{}#{}", string(&pr["repo"]), pr["number"])
}

fn row(pr: &Value, names: &HashMap<String, Value>, mine: bool) -> Value {
    let counts = &pr["ci_status"];
    let ci = counts["state"].as_str().unwrap_or("none");
    let conflict = pr["mergeable"] == "conflicting";
    let review = &pr["review_status"]["status"];
    let unresolved = pr["unresolved_threads"].as_i64().unwrap_or(0);
    let (failed, failed_url) = failed_text(counts);
    let or_zero = |v: &Value| if v.is_null() { json!(0) } else { v.clone() };
    prune(json!({
        "id": id_of(pr),
        "project": names.get(string(&pr["repo"])),
        "repo": pr["repo"],
        "number": pr["number"],
        "title": pr["title"],
        "author": pr["author"],
        "mine": mine,
        "state": pr["state"],
        "stage": if pr["draft"] == true { "draft" } else { "ready" },
        "branch": pr["head_ref"],
        "base": pr["base_ref"],
        "milestone": pr["milestone"],
        "labels": tags(&pr["labels"]),
        "status": pr["board_status"]["name"],
        "ci": ci,
        "ci_total": or_zero(&counts["total"]),
        "ci_pending": or_zero(&counts["pending"]),
        "failed": failed,
        "failed_url": failed_url,
        "conflict": conflict,
        "checks": checks_text(conflict, ci),
        "review": review,
        "changes_by": tags(&pr["review_status"]["changes_requested_by"]),
        "unresolved": unresolved,
        "reviews": needs_action(&pr["review_status"], unresolved),
        "needs": needs_text(conflict, ci, pr, unresolved),
        "urgency": urgency(conflict, ci, string(review), unresolved),
        "updated": pr["updated_at"],
        "url": pr["url"],
    }))
}

fn items(list: &Value) -> &[Value] {
    list["items"].as_array().map_or(&[], Vec::as_slice)
}

/// Yours first (only they carry unresolved threads), then everyone else's open PRs in the
/// registered projects.
pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    // `owner/name` to project name, for the `project` field frontends focus on.
    let projects = host.primitive("project.list", json!({}))?;
    let names: HashMap<String, Value> = projects
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["repo"].as_str()?.to_owned(), p["name"].clone())))
        .collect();
    let mine = host.primitive(
        "pr.list",
        json!({ "scope": "all", "state": "open", "mine": true, "limit": 500 }),
    )?;
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for pr in items(&mine) {
        seen.insert(id_of(pr));
        rows.push(row(pr, &names, true));
    }
    let all = host.primitive(
        "pr.list",
        json!({ "scope": "all", "state": "open", "limit": 500 }),
    )?;
    rows.extend(
        items(&all)
            .iter()
            .filter(|pr| !seen.contains(&id_of(pr)))
            .map(|pr| row(pr, &names, false)),
    );
    Ok(rows)
}

// ---------------------------------------------------------------- actions

/// Form values arrive as text: `""` means not given.
fn given(args: &Value) -> Value {
    let mut out = args.as_object().cloned().unwrap_or_default();
    out.retain(|_, v| !v.is_null() && v != "");
    Value::Object(out)
}

/// Text as a list of words; anything else as it is.
fn word_list(v: &Value) -> Value {
    match v {
        Value::String(s) => json!(words(s)),
        other => other.clone(),
    }
}

fn label_args(a: &Value) -> (Value, Value) {
    let (mut add, mut remove) = (word_list(&a["add"]), word_list(&a["remove"]));
    if let Some(edit) = a["edit"].as_str() {
        let (more, less) = label_edit(edit);
        for (list, extra) in [(&mut add, more), (&mut remove, less)] {
            let mut all = list.as_array().cloned().unwrap_or_default();
            all.extend(extra.into_iter().map(Value::String));
            *list = Value::Array(all);
        }
    }
    (add, remove)
}

/// A count typed into a form; anything that is not a number is dropped.
fn number(v: &Value) -> Value {
    match v {
        Value::String(s) => {
            let s = s.trim();
            s.parse::<i64>()
                .map(Value::from)
                .ok()
                .or_else(|| s.parse::<f64>().ok().map(Value::from))
                .unwrap_or(Value::Null)
        }
        other => other.clone(),
    }
}

fn project_of(r: &Value) -> Value {
    if r["project"].is_null() {
        r["repo"].clone()
    } else {
        r["project"].clone()
    }
}

/// Calls `primitive` once per row, leaving out what is not given.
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
        .ok_or_else(|| Error::new("bad_request", format!("`{action}` needs a pull request")))
}

#[allow(clippy::too_many_lines, reason = "one arm per case")]
pub(crate) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
    let raw = Value::Object(args.as_object().cloned().unwrap_or_else(Map::new));
    let a = given(args);
    let one = |primitive: &str, args: Value| host.primitive(primitive, prune(args));
    match action {
        "assign" => {
            let add = match word_list(&a["add"]) {
                Value::Null => json!([]),
                add => add,
            };
            each(
                host,
                rows,
                "forge.add_assignees",
                |r| json!({ "repo": r["repo"], "number": r["number"], "add": add }),
            )
        }
        "status" => each(
            host,
            rows,
            "forge.set_status",
            |r| json!({ "repo": r["repo"], "number": r["number"], "kind": "pr", "status": a["status"] }),
        ),
        "comment" => {
            let r = first(rows, action)?;
            one(
                "forge.comment",
                json!({ "repo": r["repo"], "number": r["number"], "body": a["body"] }),
            )
        }
        "review" => {
            let prs: Vec<Value> = rows
                .iter()
                .map(|r| json!({ "project": project_of(r), "number": r["number"] }))
                .collect();
            one(
                "review.start",
                json!({
                    "prs": prs,
                    "effort": a["effort"],
                    "model": a["model"],
                    "priority": a["priority"],
                    "profile": a["profile"],
                    "agents": number(&a["agents"]),
                    "force_over_cap": a["force_over_cap"],
                }),
            )
        }
        "merge" => {
            let r = first(rows, action)?;
            one(
                "pr.merge",
                json!({
                    "repo": r["repo"],
                    "number": r["number"],
                    "method": a["method"],
                    "stack": a["stack"],
                    "force": a["force"],
                }),
            )
        }
        "draft" => each(host, rows, "pr.set_draft", |r| {
            let draft = if raw["draft"].is_null() {
                json!(r["stage"] != "draft")
            } else {
                raw["draft"].clone()
            };
            json!({ "repo": r["repo"], "number": r["number"], "draft": draft })
        }),
        "milestone" => each(
            host,
            rows,
            "forge.set_milestone",
            |r| json!({ "repo": r["repo"], "number": r["number"], "kind": "pr", "milestone": raw["milestone"] }),
        ),
        "labels" => {
            let (add, remove) = label_args(&a);
            each(
                host,
                rows,
                "forge.edit_labels",
                |r| json!({ "repo": r["repo"], "number": r["number"], "kind": "pr", "add": add, "remove": remove }),
            )
        }
        "task" => {
            let r = first(rows, action)?;
            let name = if a["name"].is_null() {
                json!(format!(
                    "pr {} {}",
                    r["number"],
                    r["title"].as_str().unwrap_or("")
                ))
            } else {
                a["name"].clone()
            };
            one(
                "task.create",
                json!({
                    "name": name,
                    "project": project_of(r),
                    "pr": r["number"],
                    "base": r["base"],
                    "priority": a["priority"],
                }),
            )
        }
        "issue" => {
            let r = first(rows, action)?;
            one(
                "issue.create",
                json!({
                    "project": project_of(r),
                    "title": a["title"],
                    "body": a["body"],
                    "labels": word_list(&a["labels"]),
                    "milestone": a["milestone"],
                }),
            )
        }
        other => Err(Error::new("unknown_method", format!("no action `{other}`"))),
    }
}
