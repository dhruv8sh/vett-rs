//! The tab: its specification, rows and actions.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, field, prune, rule, s, truthy};

use super::TAB;
use super::store::{Entry, Store, lock};

/// The most pull requests `pr.list` answers with. A longer list is cut off.
const LIMIT: usize = 500;

pub(crate) fn tab() -> Value {
    let plain = |k: &str, kind: &str| field(k, kind, json!({}));
    let text = |k: &str| field(k, "text", json!({ "text": true }));
    let unsortable = |k: &str| field(k, "text", json!({ "sortable": false }));
    let style =
        |when: &str, tone: &str, bold: bool| json!({ "when": when, "tone": tone, "bold": bold });
    let mut state = column("state", "state", Some(30));
    state["styles"] = json!([
        style("is:ready", "success", true),
        style("ci:failure OR is:conflict", "danger", true),
        style("is:unloaded", "muted", false),
        style("is:open", "warning", false),
    ]);
    json!({
        "title": "Merge train",
        "icon": "pr",
        "position": 22,
        "surfaces": vett_ui::EVERYWHERE,
        "key": "id",
        "fields": [
            text("id"),
            text("project"),
            text("repo"),
            plain("number", "number"),
            text("title"),
            field("author", "text", json!({ "aliases": ["by"] })),
            text("branch"),
            plain("base", "text"),
            plain("position", "number"),
            plain("length", "number"),
            unsortable("place"),
            plain("next", "bool"),
            plain("open", "bool"),
            plain("ready", "bool"),
            plain("unloaded", "bool"),
            plain("misplaced", "bool"),
            plain("draft", "bool"),
            plain("conflict", "bool"),
            plain("mergeable", "text"),
            plain("ci", "text"),
            plain("ci_total", "number"),
            plain("ci_pending", "number"),
            unsortable("failed"),
            unsortable("failed_url"),
            plain("review", "text"),
            unsortable("state"),
            unsortable("why"),
            plain("updated", "time"),
            unsortable("url"),
        ],
        "columns": [
            column("place", "#", Some(4)),
            column("id", "pr", Some(24)),
            column("title", "title", None),
            state,
        ],
        "rules": [
            rule("ready", "Ready to merge", "success", "is:next is:ready"),
            rule("misplaced", "Wrong order", "warning", "is:misplaced"),
            rule("ci_failing", "CI failing", "danger", "ci:failure"),
            rule("conflict", "Conflict", "danger", "is:conflict"),
            rule("unloaded", "Not loaded", "muted", "is:unloaded"),
        ],
        "actions": {
            "up": declared_action("Move up", "K", "one", false),
            "down": declared_action("Move down", "J", "one", false),
            "remove": declared_action("Remove from the train", "x", "many", false),
            "merge": declared_action("Merge", "M", "one", true),
        },
        "refresh_on": ["pr.*", "forge.*", "review.posted"],
        "refresh_every": "60s",
    })
}

// ---------------------------------------------------------------- loading

/// The open pull requests of one repository.
#[derive(Debug, Clone)]
struct Open {
    prs: Vec<Value>,
    /// Nothing was cut off: one that is not here is not open.
    complete: bool,
}

impl Open {
    fn get(&self, number: u64) -> Option<&Value> {
        self.prs
            .iter()
            .find(|p| p["number"].as_u64() == Some(number))
    }
}

/// What GitHub last listed, by repository. A change of the order alone does not ask again.
#[derive(Debug, Default)]
pub(crate) struct Listed(Mutex<Last>);

#[derive(Debug, Default)]
struct Last {
    open: HashMap<String, Open>,
    /// The next loading is for a change of the order.
    reuse: bool,
}

/// The repository's open pull requests, or why they are not known.
fn fetch(host: &Host, repo: &str) -> Result<Open, String> {
    // A repository of its own each, so that one failing says nothing about the others.
    let answer = host
        .primitive(
            "pr.list",
            json!({ "scope": "all", "projects": repo, "state": "open", "limit": LIMIT }),
        )
        .map_err(|e| e.message)?;
    // A board that did not load leaves the pull requests as they are.
    let failed = answer["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|w| w["board"] != true);
    if let Some(w) = failed {
        return Err(s(&w["message"]));
    }
    let prs = answer["items"]
        .as_array()
        .ok_or("GitHub's answer has no pull requests")?;
    Ok(Open {
        prs: prs.clone(),
        complete: prs.len() < LIMIT,
    })
}

fn fetch_all(host: &Host, repos: &[&str]) -> Vec<Result<Open, String>> {
    std::thread::scope(|scope| {
        let asked: Vec<_> = repos
            .iter()
            .map(|repo| scope.spawn(move || fetch(host, repo)))
            .collect();
        asked
            .into_iter()
            .map(|t| {
                t.join()
                    .unwrap_or_else(|_| Err("loading it failed".to_owned()))
            })
            .collect()
    })
}

/// The registered projects by repository (`owner/name`).
fn projects(host: &Host) -> HashMap<String, Value> {
    let projects = host
        .primitive("project.list", json!({}))
        .unwrap_or_else(|e| {
            eprintln!("project.list: {e}");
            Value::Null
        });
    projects
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p["repo"].as_str()?.to_owned(), p.clone())))
        .collect()
}

pub(crate) fn source(host: &Host, store: &Store, listed: &Listed) -> Result<Vec<Value>, Error> {
    let entries = store.entries()?;
    let mut repos: Vec<&str> = Vec::new();
    for e in &entries {
        if !repos.contains(&e.repo.as_str()) {
            repos.push(&e.repo);
        }
    }
    if repos.is_empty() {
        store.set_gone(HashSet::new());
        return Ok(Vec::new());
    }

    let mut open: HashMap<&str, Result<Open, String>> = HashMap::new();
    {
        let mut last = lock(&listed.0);
        if std::mem::take(&mut last.reuse) {
            for repo in &repos {
                let known = last.open.get(*repo).filter(|open| {
                    let mut train = entries.iter().filter(|e| e.repo == *repo);
                    train.all(|e| open.get(e.number).is_some())
                });
                if let Some(known) = known {
                    open.insert(repo, Ok(known.clone()));
                }
            }
        }
    }
    let ask: Vec<&str> = repos
        .iter()
        .copied()
        .filter(|r| !open.contains_key(r))
        .collect();
    open.extend(ask.iter().copied().zip(fetch_all(host, &ask)));
    lock(&listed.0).open = open
        .iter()
        .filter_map(|(repo, open)| Some(((*repo).to_owned(), open.clone().ok()?)))
        .collect();

    let projects = projects(host);
    let mut gone = HashSet::new();
    let mut rows = Vec::new();
    for repo in repos {
        let open = &open[repo];
        let project = projects.get(repo).unwrap_or(&Value::Null);
        let train: Vec<&Entry> = entries
            .iter()
            .filter(|e| e.repo == repo)
            .filter(|e| {
                // Merged or closed, unless the list may just not have it.
                let left = matches!(open, Ok(o) if o.complete && o.get(e.number).is_none());
                if left {
                    gone.insert(e.id());
                }
                !left
            })
            .collect();
        for at in 0..train.len() {
            let mut row = match open {
                Err(why) => unloaded(train[at], &format!("GitHub did not answer: {why}")),
                Ok(o) => match o.get(train[at].number) {
                    Some(pr) => {
                        loaded(pr, misplaced(pr, o, &project["default_branch"], &train, at))
                    }
                    None => unloaded(
                        train[at],
                        &format!("it is not among the {LIMIT} open pull requests GitHub listed"),
                    ),
                },
            };
            row["id"] = json!(train[at].id());
            row["repo"] = json!(repo);
            row["project"] = project["name"].clone();
            row["number"] = json!(train[at].number);
            row["position"] = json!(at + 1);
            row["length"] = json!(train.len());
            row["next"] = json!(at == 0);
            row["place"] = if at == 0 {
                json!("next")
            } else {
                json!((at + 1).to_string())
            };
            rows.push(prune(row));
        }
    }
    store.set_gone(gone);
    Ok(rows)
}

// ---------------------------------------------------------------- rows

/// Why a pull request is not ready: for its row, and in full.
struct Wait {
    short: String,
    long: String,
}

fn wait(short: impl Into<String>, long: impl Into<String>) -> Wait {
    Wait {
        short: short.into(),
        long: long.into(),
    }
}

/// A row for one whose state is not known.
fn unloaded(e: &Entry, why: &str) -> Value {
    json!({
        "title": e.title,
        "url": e.url,
        "unloaded": true,
        "ready": false,
        "state": "not loaded",
        "why": why,
    })
}

/// The open pull request `pr` is built on, when the train does not merge that one first.
/// One from the default branch (`main` into `production`, say) is a release: nothing into
/// `main` is built on it.
fn misplaced(
    pr: &Value,
    open: &Open,
    default: &Value,
    train: &[&Entry],
    at: usize,
) -> Option<Wait> {
    if pr["base_ref"] == *default {
        return None;
    }
    let below = open.prs.iter().find(|p| {
        p["number"] != pr["number"]
            && p["head_ref"] == pr["base_ref"]
            // A fork's branch of the same name (`main` into `main`, say): not a stack.
            && p["cross_repository"] != true
            && p["head_ref"] != p["base_ref"]
    })?;
    let n = below["number"].as_u64()?;
    let place = train.iter().position(|e| e.number == n);
    if place.is_some_and(|p| p < at) {
        return None;
    }
    let whose = if place.is_some() {
        "comes after it here"
    } else {
        "is not in the train"
    };
    Some(wait(
        format!("needs #{n} first"),
        format!("it is built on #{n}, which {whose}"),
    ))
}

/// What GitHub reports against merging `pr`, most important first.
fn waits(pr: &Value) -> Vec<Wait> {
    let mut out = Vec::new();
    if pr["draft"] == true {
        out.push(wait("draft", "it is a draft"));
    }
    if pr["mergeable"] == "conflicting" {
        out.push(wait(
            "conflict",
            format!("it conflicts with {}", s(&pr["base_ref"])),
        ));
    }
    let ci = &pr["ci_status"];
    match ci["state"].as_str() {
        Some("failure") => {
            let failed = ci["failed"].as_array();
            let names: Vec<String> = failed
                .into_iter()
                .flatten()
                .map(|c| s(&c["name"]))
                .collect();
            let long = if names.is_empty() {
                "its checks fail".to_owned()
            } else {
                format!("failing checks: {}", names.join(", "))
            };
            out.push(wait("✘ CI", long));
        }
        Some("pending") => out.push(wait(
            "● CI",
            format!(
                "checks are running ({} of {})",
                s(&ci["pending"]),
                s(&ci["total"])
            ),
        )),
        _ => {}
    }
    let review = &pr["review_status"];
    let by = |key: &str| match s(&review[key]) {
        who if who.is_empty() => "a reviewer".to_owned(),
        who => who,
    };
    match review["status"].as_str() {
        Some("changes_requested") => out.push(wait(
            "✘ review",
            format!("changes requested by {}", by("changes_requested_by")),
        )),
        Some("pending") => out.push(wait(
            "waits for review",
            format!("it waits for a review by {}", by("pending_from")),
        )),
        _ => {}
    }
    // Also just after a merge, until GitHub has looked at the new base.
    if pr["mergeable"] != "mergeable" && pr["mergeable"] != "conflicting" {
        out.push(wait(
            "conflicts unknown",
            "GitHub has not worked out yet whether it merges cleanly",
        ));
    }
    out
}

fn loaded(pr: &Value, misplaced: Option<Wait>) -> Value {
    let wrong_order = misplaced.is_some();
    let waits: Vec<Wait> = misplaced.into_iter().chain(waits(pr)).collect();
    let ci = pr["ci_status"]["state"].as_str();
    let review = pr["review_status"]["status"].as_str();
    let state = if waits.is_empty() {
        let mut state = "✔ ready".to_owned();
        if ci.is_none() {
            state.push_str(", no checks");
        }
        if review != Some("approved") {
            state.push_str(", no review");
        }
        state
    } else {
        let short: Vec<&str> = waits.iter().map(|w| w.short.as_str()).collect();
        short.join(" · ")
    };
    let why: Vec<&str> = waits.iter().map(|w| w.long.as_str()).collect();
    let failed = pr["ci_status"]["failed"].as_array();
    let failed: Vec<&Value> = failed.into_iter().flatten().collect();
    let names: Vec<String> = failed.iter().map(|c| s(&c["name"])).collect();
    let url = failed.iter().map(|c| &c["url"]).find(|u| u.is_string());
    json!({
        "title": pr["title"],
        "author": pr["author"],
        "branch": pr["head_ref"],
        "base": pr["base_ref"],
        "open": true,
        "ready": waits.is_empty(),
        "misplaced": wrong_order,
        "draft": pr["draft"],
        "conflict": pr["mergeable"] == "conflicting",
        "mergeable": pr["mergeable"],
        "ci": ci.unwrap_or("none"),
        "ci_total": pr["ci_status"]["total"],
        "ci_pending": pr["ci_status"]["pending"],
        "failed": (!names.is_empty()).then(|| names.join("\n")),
        "failed_url": url,
        "review": review.unwrap_or("none"),
        "state": state,
        "why": why.join("; "),
        "updated": pr["updated_at"],
        "url": pr["url"],
    })
}

/// The first pull request of each train, whatever the query hides.
pub(crate) fn summary(rows: &[Value], damaged: bool) -> Value {
    let next: Vec<Value> = rows
        .iter()
        .filter(|r| truthy(&r["next"]))
        .map(|r| {
            json!({
                "id": s(&r["id"]),
                "repo": s(&r["repo"]),
                "number": s(&r["number"]),
                "base": s(&r["base"]),
                "ready": truthy(&r["ready"]),
                "why": s(&r["why"]),
            })
        })
        .collect();
    json!({ "next": next, "damaged": damaged })
}

// ---------------------------------------------------------------- actions

fn needs_pr(action: &str) -> Error {
    Error::new("bad_request", format!("`{action}` needs a pull request"))
}

/// Puts the pull requests of the Pull requests page at the end of their trains, the oldest
/// first.
pub(crate) fn add(
    host: &Host,
    store: &Store,
    rows: &[Value],
    dry_run: bool,
) -> Result<Value, Error> {
    let mut new: Vec<Entry> = rows.iter().filter_map(Entry::of).collect();
    if new.is_empty() {
        return Err(needs_pr("train"));
    }
    new.sort_by_key(|e| e.number);
    let added = store.edit(dry_run, |all| {
        new.retain(|e| all.iter().all(|had| had.id() != e.id()));
        if new.is_empty() {
            return Err(Error::new("conflict", "already in the merge train"));
        }
        let ids: Vec<String> = new.iter().map(Entry::id).collect();
        all.extend(new);
        Ok(ids)
    })?;
    if !dry_run && let Err(e) = host.invalidate(TAB) {
        eprintln!("the merge train is not refreshed: {e}");
    }
    Ok(json!({ "added": added, "dry_run": dry_run }))
}

/// Swaps `pr` with its neighbour in the same train.
fn shift(all: &mut [Entry], pr: &Entry, up: bool) -> Result<(), Error> {
    let train: Vec<usize> = (0..all.len()).filter(|i| all[*i].repo == pr.repo).collect();
    let at = train
        .iter()
        .position(|i| all[*i].number == pr.number)
        .ok_or_else(|| left(pr))?;
    let to = if up { at.checked_sub(1) } else { Some(at + 1) };
    let to = to.and_then(|to| train.get(to)).ok_or_else(|| {
        let end = if up { "first" } else { "last" };
        Error::new("conflict", format!("{} is already {end}", pr.id()))
    })?;
    all.swap(train[at], *to);
    Ok(())
}

fn left(pr: &Entry) -> Error {
    Error::new(
        "conflict",
        format!("{} is not in the merge train any more", pr.id()),
    )
}

/// Merges the first of a train. Its dry run is refused with GitHub's reasons when it cannot
/// be merged, so the person is asked only about what will work.
fn merge(host: &Host, store: &Store, row: &Value, dry_run: bool) -> Result<Value, Error> {
    let pr = Entry::of(row).ok_or_else(|| needs_pr("merge"))?;
    let id = pr.id();
    // Only checks: nothing is saved before the merge.
    store.edit(true, |all| match all.iter().find(|e| e.repo == pr.repo) {
        Some(first) if first.number == pr.number => Ok(()),
        Some(first) => Err(Error::new(
            "conflict",
            format!("{} comes before {id} in the merge train", first.id()),
        )),
        None => Err(left(&pr)),
    })?;
    if !truthy(&row["ready"]) {
        return Err(Error::new(
            "conflict",
            format!("{id} is not ready: {}", s(&row["why"])),
        ));
    }
    let answer = host.primitive(
        "pr.merge",
        json!({
            "repo": pr.repo,
            "number": pr.number,
            "method": crate::merge_method::of(host, &row["project"]),
            "stack": false,
            "force": false,
        }),
    )?;
    if dry_run || answer["dry_run"] == true {
        let blocked: Vec<String> = answer["preview"]["checks"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|c| c["status"] == "blocked")
            .map(|c| format!("{}: {}", s(&c["name"]), s(&c["detail"])))
            .collect();
        if !blocked.is_empty() {
            return Err(Error::new(
                "conflict",
                format!("{id} cannot be merged yet: {}", blocked.join("; ")),
            ));
        }
        return Ok(answer);
    }
    // Merged is merged: when this cannot be saved, it leaves with the list of open ones.
    let saved = store.edit(false, |all| {
        all.retain(|e| e.id() != id);
        Ok(())
    });
    if let Err(e) = saved {
        eprintln!("{id} is merged, but still in the merge train: {e}");
    }
    Ok(answer)
}

pub(crate) fn action(
    host: &Host,
    store: &Store,
    listed: &Listed,
    action: &str,
    rows: &[Value],
    dry_run: bool,
) -> Result<Value, Error> {
    let prs: Vec<Entry> = rows.iter().filter_map(Entry::of).collect();
    let first = prs.first().ok_or_else(|| needs_pr(action))?;
    match action {
        "merge" => return merge(host, store, &rows[0], dry_run),
        "up" | "down" => store.edit(dry_run, |all| shift(all, first, action == "up"))?,
        "remove" => store.edit(dry_run, |all| {
            all.retain(|e| prs.iter().all(|pr| pr.id() != e.id()));
            Ok(())
        })?,
        other => return Err(Error::new("unknown_method", format!("no action `{other}`"))),
    }
    if !dry_run {
        lock(&listed.0).reuse = true;
    }
    let ids: Vec<String> = prs.iter().map(Entry::id).collect();
    Ok(json!({ "changed": ids, "dry_run": dry_run }))
}
