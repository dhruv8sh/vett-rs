//! The tab: its specification, rows and actions.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{
    column, declared_action, field, label_edit, number_columns, prune, rule, s, typed_number, words,
};

use crate::notes::{Notes, warn};

/// The most `pr.list` answers with.
const LIMIT: usize = 500;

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
    let [number, project] = number_columns();
    let mut updated = column("updated", "updated", Some(8));
    updated["styles"] = json!([style("updated:<14d", "muted", false)]);
    json!({
        "title": "Pull requests",
        "icon": "pr",
        "shortcut": "p",
        "position": 20,
        "surfaces": vett_ui::EVERYWHERE,
        "key": "id",
        "fields": fields,
        "columns": [
            number,
            project,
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
            "status": declared_action("Set board status", "B", "many", false),
            "comment": declared_action("Post comment", "c", "one", false),
            "review": declared_action("Start review", "s", "many", true),
            "merge": declared_action("Merge", "M", "one", false),
            "train": declared_action("Add to the merge train", "T", "many", false),
            "draft": declared_action("Switch draft / ready", "d", "many", false),
            "milestone": declared_action("Set milestone", "m", "many", false),
            "labels": declared_action("Change labels", "L", "many", false),
            "issue": declared_action("Create issue", "I", "one", false),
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

/// The review status; `partly_approved` when someone approved and others are still asked.
fn review_state(review: &Value) -> Value {
    let approved = review["approved_by"].as_array();
    if review["status"] == "pending" && approved.is_some_and(|by| !by.is_empty()) {
        return json!("partly_approved");
    }
    review["status"].clone()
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

pub(crate) fn tag(text: impl Into<String>, tone: &str) -> Value {
    json!({ "text": text.into(), "tone": tone })
}

/// Checks, then reviews, each a tag of one column.
fn needs(conflict: bool, ci: &str, pr: &Value, unresolved: i64) -> Vec<Value> {
    let mut out = Vec::new();
    if conflict {
        out.push(tag("conflict", "danger"));
    }
    match ci {
        "failure" => out.push(tag("✘ CI", "danger")),
        "pending" => out.push(tag("● CI", "warning")),
        "success" => out.push(tag("✔ CI", "success")),
        _ => {}
    }
    let review = &pr["review_status"];
    let changes = needs_action(review, 0);
    if !changes.is_empty() {
        out.push(tag(changes, "warning"));
    }
    if unresolved > 0 {
        out.push(tag(format!("✎ {unresolved}"), "info"));
    }
    if review["status"] == "approved" && unresolved == 0 {
        out.push(tag("✔ approved", "success"));
    }
    out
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

pub(crate) fn id_of(pr: &Value) -> String {
    format!("{}#{}", string(&pr["repo"]), pr["number"])
}

pub(crate) fn row(pr: &Value, names: &HashMap<String, Value>, mine: bool) -> Value {
    let counts = &pr["ci_status"];
    let ci = counts["state"].as_str().unwrap_or("none");
    let conflict = pr["mergeable"] == "conflicting";
    let review = &review_state(&pr["review_status"]);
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
        "needs": tags(&json!(needs(conflict, ci, pr, unresolved))),
        "urgency": urgency(conflict, ci, string(review), unresolved),
        "updated": pr["updated_at"],
        "url": pr["url"],
    }))
}

pub(crate) fn items(list: &Value) -> &[Value] {
    list["items"].as_array().map_or(&[], Vec::as_slice)
}

/// Yours first (only they carry unresolved threads), then everyone else's open PRs in the
/// registered projects.
pub(crate) fn source(host: &Host, notes: &Notes) -> Result<Vec<Value>, Error> {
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
        json!({ "scope": "all", "state": "open", "mine": true, "limit": LIMIT }),
    )?;
    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for pr in items(&mine) {
        seen.insert(id_of(pr));
        rows.push(row(pr, &names, true));
    }
    let all = host.primitive(
        "pr.list",
        json!({ "scope": "all", "state": "open", "limit": LIMIT }),
    )?;
    rows.extend(
        items(&all)
            .iter()
            .filter(|pr| !seen.contains(&id_of(pr)))
            .map(|pr| row(pr, &names, false)),
    );
    let mut missing = Vec::new();
    warn(&mut missing, "pull requests", &mine);
    warn(&mut missing, "pull requests", &all);
    if items(&all).len() >= LIMIT {
        missing.push(format!("only {LIMIT} open pull requests are listed"));
    }
    notes.set(missing);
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
    let name = |r: &Value| format!("{}#{}", s(&r["repo"]), r["number"]);
    vett_ui::each(rows, name, |r| host.primitive(primitive, prune(args(r))))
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
                    "agents": typed_number("agents", &a["agents"])?,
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
            |r| json!({ "repo": r["repo"], "number": r["number"], "kind": "pr", "milestone": a["milestone"] }),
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
