//! The tab: its specification, rows and actions, and what the detail pane loads.

use std::collections::{HashMap, HashSet};

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, field, prune, rule, s};

/// Runs asked of each repository.
const RUNS: u64 = 30;
/// Failing jobs shown of a run, each with its log. The view's state holds them.
pub(crate) const JOBS: usize = 3;
/// Bytes kept of each log.
const LOG: u64 = 4096;

pub(crate) fn tab() -> Value {
    let text = |k: &str| field(k, "text", json!({ "text": true }));
    let plain = |k: &str, kind: &str| field(k, kind, json!({}));
    let mut result = column("result", "result", Some(13));
    let style = |when: &str, tone: &str| json!({ "when": when, "tone": tone });
    result["styles"] = json!([
        style("is:failing", "danger"),
        style("is:running", "warning"),
        style("is:queued", "warning"),
        style("is:passed", "success"),
        style("is:cancelled", "muted"),
        style("is:other", "muted"),
    ]);
    json!({
        "title": "CI",
        "position": 23,
        "surfaces": vett_ui::EVERYWHERE,
        "key": "id",
        "fields": [
            plain("id", "text"),
            text("project"),
            text("repo"),
            plain("run", "number"),
            text("workflow"),
            text("branch"),
            plain("event", "text"),
            text("title"),
            field("state", "enum", json!({
                "values": ["failing", "running", "queued", "passed", "cancelled", "other"],
                "is": true,
            })),
            plain("status", "text"),
            plain("conclusion", "text"),
            field("result", "text", json!({ "sortable": false })),
            plain("latest", "bool"),
            plain("attempt", "number"),
            plain("pr", "number"),
            plain("took", "duration"),
            plain("started", "time"),
            plain("updated", "time"),
            field("sha", "text", json!({ "sortable": false })),
            field("url", "text", json!({ "sortable": false })),
        ],
        "columns": [
            result,
            column("project", "project", Some(12)),
            column("workflow", "workflow", Some(16)),
            column("branch", "branch", Some(22)),
            column("title", "title", None),
            column("event", "event", Some(12)),
            column("took", "took", Some(8)),
            column("started", "started", Some(8)),
        ],
        "rules": [
            // An older failure of a workflow that has run since on that branch is history.
            rule("failing", "Failing", "danger", "is:failing is:latest"),
            rule("running", "Running", "warning", "is:running"),
        ],
        "actions": {
            "rerun": declared_action("Re-run failed jobs", "R", "many", true),
            "details": declared_action("Show failing jobs", "enter", "one", false),
        },
        "refresh_every": "90s",
    })
}

// ---------------------------------------------------------------- rows

fn runs(host: &Host) -> Result<Value, Error> {
    host.primitive("ci.runs", json!({ "scope": "all", "limit": RUNS }))
}

fn items(list: &Value) -> &[Value] {
    list["items"].as_array().map_or(&[], Vec::as_slice)
}

fn state(run: &Value) -> &'static str {
    if run["failed"] == true {
        return "failing";
    }
    match (run["status"].as_str(), run["conclusion"].as_str()) {
        (Some("completed"), Some("success")) => "passed",
        (Some("completed"), Some("cancelled")) => "cancelled",
        (Some("completed"), _) => "other",
        (Some("in_progress"), _) => "running",
        _ => "queued",
    }
}

/// `✘ timed out`, `● in progress`, `✔ success`.
fn result(state: &str, run: &Value) -> String {
    let mark = match state {
        "failing" => "✘",
        "running" => "●",
        "queued" => "○",
        "passed" => "✔",
        _ => "–",
    };
    let word = if run["status"] == "completed" {
        &run["conclusion"]
    } else {
        &run["status"]
    };
    format!("{mark} {}", s(word).replace('_', " "))
}

/// The branch, else the commit: a task started from the row needs a name.
fn branch(run: &Value) -> String {
    match run["branch"].as_str() {
        Some(branch) => branch.to_owned(),
        None => short(&run["head_sha"]),
    }
}

fn short(sha: &Value) -> String {
    s(sha).chars().take(8).collect()
}

/// The newest failures nothing has run after first, then the rest, newest first.
pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let projects = host.primitive("project.list", json!({}))?;
    let names: HashMap<String, Value> = projects
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["repo"].as_str()?.to_owned(), p["name"].clone())))
        .collect();
    let list = runs(host)?;
    let mut seen = HashSet::new();
    let mut rows: Vec<Value> = items(&list)
        .iter()
        .map(|run| {
            let repo = s(&run["repo"]);
            let (workflow, branch) = (s(&run["workflow"]), branch(run));
            let state = state(run);
            // They come newest first.
            let latest = seen.insert((repo.clone(), workflow.clone(), branch.clone()));
            prune(json!({
                "id": s(&run["id"]),
                "project": names.get(&repo),
                "repo": repo,
                "run": run["id"],
                "workflow": workflow,
                "branch": branch,
                "event": run["event"],
                "title": run["title"],
                "state": state,
                "status": run["status"],
                "conclusion": run["conclusion"],
                "result": result(state, run),
                "latest": latest,
                "attempt": run["attempt"],
                "pr": run["pr"],
                "took": run["duration_ms"],
                "started": run["started_at"],
                "updated": run["updated_at"],
                "sha": short(&run["head_sha"]),
                "url": run["url"],
            }))
        })
        .collect();
    rows.sort_by_key(|r| !(r["state"] == "failing" && r["latest"] == true));
    Ok(rows)
}

/// The repositories whose runs could not be read, and why. vett answers it from what it
/// read for the rows a moment ago.
pub(crate) fn summary(host: &Host) -> Value {
    let problems: Vec<String> = runs(host)
        .ok()
        .iter()
        .flat_map(|list| list["warnings"].as_array().into_iter().flatten())
        .map(|w| format!("{}: {}", s(&w["repo"]), s(&w["message"])))
        .collect();
    json!({ "problems": problems })
}

// ---------------------------------------------------------------- detail

/// A row's number (a cell, or the plain value) for a primitive.
fn number(cell: &Value) -> Result<u64, Error> {
    s(cell)
        .parse()
        .map_err(|_| Error::new("bad_request", "the row has no run"))
}

/// The end of `job`'s log, or why there is none.
fn log(host: &Host, repo: &str, job: &Value) -> (Value, bool) {
    let args = json!({ "repo": repo, "job": job["id"], "max": LOG });
    match host.primitive("ci.log", args) {
        Ok(log) => (json!({ "log": log["text"], "cut": log["truncated"] }), true),
        // Only this job has none; anything else would fail for the next one too.
        Err(e) => (json!({ "error": e.message }), e.code == "not_found"),
    }
}

/// What the detail pane shows of run `r`, small enough for the view's state: how many jobs
/// there are, and the first failing ones with their failing step and the end of their log.
/// `id` and `seen` say which run it is, and as of when.
pub(crate) fn details(host: &Host, r: &Value) -> Result<Value, Error> {
    let repo = s(&r["repo"]);
    let mut out = json!({ "id": s(&r["id"]), "seen": s(&r["updated"]) });
    let args = json!({ "repo": repo, "run": number(&r["run"])? });
    let list = match host.primitive("ci.jobs", args) {
        Ok(list) => list,
        Err(e) => {
            out["error"] = json!(e.message);
            return Ok(out);
        }
    };
    let jobs = items(&list);
    let failing: Vec<&Value> = jobs.iter().filter(|j| j["failed"] == true).collect();
    let mut readable = true;
    let mut shown = Vec::new();
    for job in failing.iter().take(JOBS) {
        let step = job["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["failed"] == true);
        let end = if readable {
            let (end, more) = log(host, &repo, job);
            readable = more;
            end
        } else {
            json!({ "error": "not read" })
        };
        let about = json!({
            "name": job["name"],
            "step": step.map(|s| s["name"].clone()),
            "result": s(&job["conclusion"]).replace('_', " "),
            "url": job["url"],
        });
        shown.push(prune(vett_ui::merge(about, end)));
    }
    let ended = jobs.iter().filter(|j| j["status"] == "completed").count();
    out["jobs"] = json!(jobs.len());
    out["going"] = json!(jobs.len() - ended);
    out["failed"] = json!(failing.len());
    out["failing"] = json!(shown);
    Ok(out)
}

// ---------------------------------------------------------------- actions

/// Why run `r` has no failed jobs to run again.
pub(crate) fn no_rerun(r: &Value) -> Option<&'static str> {
    match s(&r["state"]).as_str() {
        "failing" | "cancelled" => None,
        "running" | "queued" => Some("it has not ended: its failed jobs can run again after that"),
        _ => Some("it has no failed job"),
    }
}

pub(crate) fn action(host: &Host, action: &str, rows: &[Value]) -> Result<Value, Error> {
    match action {
        "details" => match rows.first() {
            Some(r) => details(host, r),
            None => Err(Error::new("bad_request", "`details` needs a run")),
        },
        "rerun" => {
            // Of a selection, those that have failed jobs.
            let runs: Vec<&Value> = rows.iter().filter(|r| no_rerun(r).is_none()).collect();
            if runs.is_empty() {
                return Err(Error::new(
                    "bad_request",
                    "none of these runs has failed jobs to run again",
                ));
            }
            let name = |r: &Value| format!("{} run {}", s(&r["repo"]), s(&r["run"]));
            vett_ui::each(runs, name, |r| {
                let args = json!({ "repo": r["repo"], "run": number(&r["run"])? });
                host.primitive("ci.rerun_failed", args)
            })
        }
        other => Err(Error::new("unknown_method", format!("no action `{other}`"))),
    }
}
