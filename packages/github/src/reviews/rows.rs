//! What each tab's source produces.

use std::collections::HashMap;

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::prune;

use crate::notes::{Notes, warn};

/// How many runs are listed; an older run a request still names is fetched by itself.
const RUN_LIMIT: u32 = 100;
/// The most the daemon lists at once.
const DRAFT_LIMIT: u32 = 500;
const REQUEST_LIMIT: u32 = 500;

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// A list, or nothing when it is empty.
fn some(list: Vec<String>) -> Value {
    if list.is_empty() {
        Value::Null
    } else {
        list.into()
    }
}

/// A draft comment as one line: `path:line severity: body`.
pub(crate) fn comment_line(c: &Value) -> String {
    format!(
        "{}:{} {}: {}",
        text(&c["path"]),
        c["line"].as_u64().unwrap_or(0),
        text(&c["severity"]),
        text(&c["body"])
    )
}

fn draft_comments(run: &Value) -> &[Value] {
    run["draft"]["comments"]
        .as_array()
        .map_or(&[], Vec::as_slice)
}

fn checks(conflict: bool, ci: &str) -> String {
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
        "–".into()
    } else {
        parts.join(" ")
    }
}

/// The run's draft comments, each marked with whether posting it includes it.
fn marked_comments(run: &Value) -> Vec<String> {
    let posted = run["state"] == "posted";
    draft_comments(run)
        .iter()
        .map(|c| {
            let mark = match (c["included"] != false, posted) {
                (true, false) => "will post",
                (false, false) => "skipped",
                (true, true) => "posted",
                (false, true) => "not posted",
            };
            format!("**{mark}** · {}", comment_line(c))
        })
        .collect()
}

/// The draft as it is stored, sent back on post so that a newer, unseen one is refused.
fn draft_json(run: &Value) -> Value {
    if run["draft"].is_object() {
        run["draft"].to_string().into()
    } else {
        Value::Null
    }
}

fn run_list(host: &Host) -> Result<Vec<Value>, Error> {
    let list = host.primitive("review.list", json!({ "limit": RUN_LIMIT }))?;
    Ok(list.as_array().cloned().unwrap_or_default())
}

/// The runs the requests name, by id.
fn runs_of(host: &Host, requests: &[Value]) -> Result<HashMap<String, Value>, Error> {
    let wanted: Vec<&str> = requests
        .iter()
        .filter_map(|r| r["review"]["id"].as_str())
        .collect();
    if wanted.is_empty() {
        return Ok(HashMap::new());
    }
    let mut runs: HashMap<String, Value> = run_list(host)?
        .into_iter()
        .map(|r| (text(&r["id"]).to_owned(), r))
        .collect();
    for id in wanted {
        if !runs.contains_key(id) {
            // A run deleted since the request was listed only loses its detail.
            match host.primitive("review.get", json!({ "key": id })) {
                Ok(run) => {
                    runs.insert(id.to_owned(), run);
                }
                Err(e) if e.code == "closed" => return Err(e),
                Err(e) => eprintln!("review {id}: {e}"),
            }
        }
    }
    Ok(runs)
}

/// The failing checks, one `name: detail` line each, and the first one's link.
fn failed_checks(ci: &Value) -> (Option<String>, Value) {
    let failed = ci["failed"].as_array().map_or(&[][..], Vec::as_slice);
    let lines: Vec<String> = failed
        .iter()
        .map(|c| match text(&c["detail"]) {
            "" => text(&c["name"]).to_owned(),
            detail => format!("{}: {detail}", text(&c["name"])),
        })
        .collect();
    let url = failed
        .iter()
        .map(|c| c["url"].clone())
        .find(|u| !u.is_null())
        .unwrap_or(Value::Null);
    ((!lines.is_empty()).then(|| lines.join("\n")), url)
}

/// The run's draft comments as lines, and the ones posting includes.
fn comment_lines(run: &Value) -> (Vec<String>, Vec<String>) {
    let comments = draft_comments(run);
    let included = comments
        .iter()
        .filter(|c| c["included"] != false)
        .map(comment_line)
        .collect();
    (comments.iter().map(comment_line).collect(), included)
}

fn request_row(r: &Value, run: Option<&Value>) -> Value {
    let pr = format!("{}#{}", text(&r["repo"]), r["number"]);
    let ci = r["ci_status"]["state"].as_str().unwrap_or("none");
    let conflict = r["mergeable"] == "conflicting";
    let draft = r["is_draft"] == true;
    let labels: Vec<String> = r["labels"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|l| l.as_str().map(str::to_owned))
        .collect();
    let review = &r["review"];
    let run = run.unwrap_or(&Value::Null);
    let state = run["state"].as_str().or_else(|| review["state"].as_str());
    let short = review["short_id"].as_str();
    let (lines, included) = comment_lines(run);
    let (failed, failed_url) = failed_checks(&r["ci_status"]);
    prune(json!({
        "id": pr,
        "pr": pr,
        "project": r["project"],
        "repo": r["repo"],
        "number": r["number"],
        "ref": format!("#{}", r["number"]),
        "title": r["title"],
        "author": r["author"],
        "stage": if draft { "draft" } else { "ready" },
        "draft": if draft { "draft" } else { "" },
        "branch": r["head_ref"],
        "base": r["base_ref"],
        "head_sha": r["head_sha"],
        "milestone": r["milestone"],
        "labels": some(labels),
        "status": r["board_status"]["name"],
        "ci": ci,
        "conflict": conflict,
        "checks": checks(conflict, ci),
        "failed": failed,
        "failed_url": failed_url,
        "review_status": r["review_status"]["status"],
        "run": state,
        "run_id": short,
        "run_key": review["id"],
        "review": short.map_or_else(String::new, |s| format!("{s} {}", state.unwrap_or(""))),
        "run_verdict": run["draft"]["verdict"],
        "run_summary": run["draft"]["summary"],
        "run_comments": some(marked_comments(run)),
        "draft_comments": some(lines),
        "included": some(included),
        "run_cost": run["cost_usd"],
        "run_reason": run["reason"],
        "draft_json": draft_json(run),
        "updated": r["updated_at"],
        "url": r["url"],
    }))
}

/// That a list of `rows` was cut off at `limit`, when it may have been.
fn cut_off(rows: &[Value], limit: u32, what: &str) -> Option<String> {
    let full = u32::try_from(rows.len()).is_ok_and(|n| n >= limit);
    full.then(|| format!("only the latest {limit} {what} are listed"))
}

pub(crate) fn requests(host: &Host, notes: &Notes) -> Result<Vec<Value>, Error> {
    let list = host.primitive("review.requests", json!({ "limit": REQUEST_LIMIT }))?;
    let items = list["items"].as_array().map_or(&[][..], Vec::as_slice);
    let mut missing = Vec::new();
    warn(&mut missing, "review requests", &list);
    missing.extend(cut_off(items, REQUEST_LIMIT, "requests"));
    notes.set(missing);
    let runs = runs_of(host, items)?;
    Ok(items
        .iter()
        .map(|r| {
            let run = r["review"]["id"].as_str().and_then(|id| runs.get(id));
            request_row(r, run)
        })
        .collect())
}

fn run_row(r: &Value) -> Value {
    let comments = draft_comments(r);
    let (lines, included) = comment_lines(r);
    let when = ["posted_at", "finished_at", "started_at", "queued_at"]
        .iter()
        .map(|k| &r[*k])
        .find(|v| !v.is_null());
    prune(json!({
        "id": r["id"],
        "short_id": r["short_id"],
        "pr": format!("{}#{}", text(&r["repo"]), r["number"]),
        "project": r["project"],
        "repo": r["repo"],
        "number": r["number"],
        "ref": format!("#{}", r["number"]),
        "title": r["title"],
        "author": r["author"],
        "state": r["state"],
        "effort": r["effort"],
        "model": r["model"],
        "priority": r["priority"].as_str().unwrap_or("normal"),
        "guide": r["guide"]["path"],
        "verdict": r["draft"]["verdict"],
        "summary": r["draft"]["summary"],
        "draft_comments": some(lines),
        "included": some(included),
        "comments": comments.len(),
        "cost": r["cost_usd"],
        "reason": r["reason"],
        "note": if r["reason"].is_null() { &r["title"] } else { &r["reason"] },
        "queued": r["queued_at"],
        "when": when,
        "draft_json": draft_json(r),
        "url": r["url"],
    }))
}

pub(crate) fn runs(host: &Host, notes: &Notes) -> Result<Vec<Value>, Error> {
    let runs = run_list(host)?;
    notes.set(cut_off(&runs, RUN_LIMIT, "runs").into_iter().collect());
    Ok(runs.iter().map(run_row).collect())
}

/// Every run waiting to be posted, also those too old for the runs' list.
pub(crate) fn drafts(host: &Host, notes: &Notes) -> Result<Vec<Value>, Error> {
    let list = host.primitive(
        "review.list",
        json!({ "state": "drafted", "limit": DRAFT_LIMIT }),
    )?;
    let drafts = list.as_array().map_or(&[][..], Vec::as_slice);
    let cut = cut_off(drafts, DRAFT_LIMIT, "drafts");
    notes.set(cut.into_iter().collect());
    Ok(drafts.iter().map(draft_row).collect())
}

/// The run's row, with what posting it sends.
fn draft_row(run: &Value) -> Value {
    let mut row = run_row(run);
    let (all, included) = comment_lines(run);
    row["posting"] = if all.is_empty() {
        "none".into()
    } else {
        format!("{} of {}", included.len(), all.len()).into()
    };
    let marked = marked_comments(run);
    if !marked.is_empty() {
        row["marked_comments"] = marked.into();
    }
    row
}
