//! The page: its specification, rows and merge.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{column, declared_action, field, merge, prune, rule, s, v};

use super::chain::{Link, Place, places};
use crate::prs::model::{self as prs, id_of, items, tag};

/// The most `pr.list` answers at once.
const PAGE: usize = 500;
/// Each further page makes GitHub list the earlier ones again.
const MAX_PAGES: usize = 10;
/// Deeper pull requests are indented no further.
const MAX_INDENT: usize = 8;

pub(crate) fn tab() -> Value {
    let none = || json!({});
    let text = || json!({ "text": true });
    let unsortable = || json!({ "sortable": false });
    let style =
        |when: &str, tone: &str, bold: bool| json!({ "when": when, "tone": tone, "bold": bold });
    let mut needs = column("needs", "needs", Some(28));
    needs["styles"] = json!([
        style("is:looped OR is:conflict OR ci:failure", "danger", true),
        style("review:changes_requested OR ci:pending", "warning", false),
        style("stage:draft", "muted", false),
        style("review:approved ci:success", "success", false),
    ]);
    json!({
        "title": "Stacks",
        "position": 21,
        "surfaces": vett_ui::EVERYWHERE,
        "key": "id",
        "fields": [
            field("id", "text", text()),
            field("project", "text", text()),
            field("repo", "text", text()),
            field("stack", "text", none()),
            field("number", "number", none()),
            field("title", "text", text()),
            field("chain", "text", unsortable()),
            field("author", "text", json!({ "aliases": ["by"] })),
            field("stage", "enum", json!({ "values": ["draft", "ready"], "is": true })),
            field("branch", "text", text()),
            field("base", "text", none()),
            field("ci", "enum", json!({ "values": ["success", "failure", "pending", "none"] })),
            field("failed", "text", json!({ "text": true, "sortable": false })),
            field("review", "text", none()),
            field("changes_by", "tags", none()),
            field("conflict", "bool", none()),
            field("mergeable", "text", none()),
            field("needs", "text", unsortable()),
            field("level", "number", none()),
            field("below", "tags", none()),
            field("on_top", "number", none()),
            field("looped", "bool", none()),
            field("holds", "bool", none()),
            field("waits", "bool", none()),
            field("why", "text", unsortable()),
            field("no_merge", "text", unsortable()),
            field("same_head", "text", unsortable()),
            field("updated", "time", none()),
            field("url", "text", unsortable()),
        ],
        "columns": [
            column("project", "project", Some(12)),
            column("chain", "stack, bottom first", None),
            needs,
        ],
        "rules": [
            rule("looped", "Loop", "danger", "is:looped"),
            rule("holds", "Holds up", "warning", "is:holds"),
            rule("conflict", "Conflict", "danger", "is:conflict"),
            rule("waits", "Waits", "muted", "is:waits"),
        ],
        "actions": { "merge": declared_action("Merge", "M", "one", false) },
        "refresh_on": ["pr.*", "forge.*", "review.posted"],
        "refresh_every": "90s",
    })
}

// ---------------------------------------------------------------- reading

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or("")
}

/// Every open pull request of the registered projects, and what could not be read.
fn open_prs(host: &Host) -> Result<(Vec<Value>, Vec<String>), Error> {
    let (mut prs, mut seen) = (Vec::new(), HashSet::new());
    let mut problems: Vec<String> = Vec::new();
    for page in 0..MAX_PAGES {
        let mut args = json!({ "scope": "all", "state": "open", "limit": PAGE });
        if page > 0 {
            args["offset"] = json!(page * PAGE);
        }
        let list = match host.primitive("pr.list", args) {
            Ok(list) => list,
            Err(e) if page == 0 => return Err(e),
            Err(e) => {
                problems.push(format!(
                    "only the newest {} pull requests were read: {}",
                    page * PAGE,
                    e.message
                ));
                break;
            }
        };
        for w in list["warnings"].as_array().into_iter().flatten() {
            // Without its board status a pull request is still listed.
            let problem = format!("{}: {}", string(&w["repo"]), string(&w["message"]));
            if w["board"] != true && !problems.contains(&problem) {
                problems.push(problem);
            }
        }
        let got = items(&list);
        // One that was updated while reading can come twice.
        prs.extend(got.iter().filter(|p| seen.insert(id_of(p))).cloned());
        if got.len() < PAGE {
            break;
        }
        if page + 1 == MAX_PAGES {
            problems.push(format!(
                "only the newest {} pull requests were read",
                MAX_PAGES * PAGE
            ));
        }
    }
    Ok((prs, problems))
}

/// The rows, and what could not be read.
pub(crate) fn source(host: &Host) -> Result<(Vec<Value>, Vec<String>), Error> {
    let projects = host.primitive("project.list", json!({}))?;
    let mut names = HashMap::new();
    let mut defaults = HashMap::new();
    for p in projects.as_array().into_iter().flatten() {
        if let Some(repo) = p["repo"].as_str() {
            names.insert(repo.to_owned(), p["name"].clone());
            defaults.insert(repo, string(&p["default_branch"]));
        }
    }
    let (prs, problems) = open_prs(host)?;
    // By project, so that a project's stacks are together.
    let mut repos: BTreeMap<(String, &str), Vec<&Value>> = BTreeMap::new();
    for pr in &prs {
        let repo = string(&pr["repo"]);
        let name = names.get(repo).map_or(repo, string).to_owned();
        repos.entry((name, repo)).or_default().push(pr);
    }
    let mut rows = Vec::new();
    for ((_, repo), prs) in repos {
        let links: Vec<Link<'_>> = prs
            .iter()
            .map(|pr| Link {
                number: pr["number"].as_u64().unwrap_or(0),
                // Nothing here is built on a fork's branch, whatever its name.
                head: if pr["cross_repository"] == true {
                    ""
                } else {
                    string(&pr["head_ref"])
                },
                base: string(&pr["base_ref"]),
            })
            .collect();
        let default = defaults.get(repo).copied().unwrap_or("");
        let places = places(&links, default);
        // The places are only needed by index once more: for what each one lacks.
        let looped: HashSet<usize> = places.iter().filter(|p| p.looped).map(|p| p.at).collect();
        rows.extend(places.iter().map(|p| row(&prs, p, &looped, &names)));
    }
    Ok((rows, problems))
}

// ---------------------------------------------------------------- rows

fn conflicts(pr: &Value) -> bool {
    pr["mergeable"] == "conflicting"
}

/// Why a pull request is not ready, as far as the list says. That GitHub requires more
/// approvals, unresolved threads and blocked issues are only known to `pr.merge`.
fn unready(pr: &Value, looped: bool) -> Vec<String> {
    let mut why = Vec::new();
    if looped {
        why.push("its base leads back to itself".to_owned());
    }
    if pr["draft"] == true {
        why.push("a draft".into());
    }
    if conflicts(pr) {
        why.push(format!("conflicts with {}", string(&pr["base_ref"])));
    }
    match string(&pr["ci_status"]["state"]) {
        "failure" => why.push("CI failing".into()),
        "pending" => why.push("CI running".into()),
        _ => {}
    }
    if pr["review_status"]["status"] == "changes_requested" {
        why.push("changes requested".into());
    }
    why
}

/// Why it cannot be merged with what is below it, however much one insists.
fn no_merge(prs: &[&Value], path: &[usize], looped: &HashSet<usize>) -> Option<String> {
    path.iter().find_map(|i| {
        let pr = prs[*i];
        let n = &pr["number"];
        if looped.contains(i) {
            Some(format!(
                "#{n}'s base leads back to itself: change a base first"
            ))
        } else if pr["draft"] == true {
            Some(format!("#{n} is a draft: mark it ready first"))
        } else if conflicts(pr) {
            Some(format!(
                "#{n} conflicts with {}: rebase or merge the base first",
                string(&pr["base_ref"])
            ))
        } else {
            None
        }
    })
}

/// `└ #12 Title`, two columns further in for each one below.
fn chain_text(pr: &Value, level: usize) -> String {
    let title = format!("#{} {}", pr["number"], string(&pr["title"]));
    match level {
        0 => title,
        n => format!("{}└ {title}", "  ".repeat((n - 1).min(MAX_INDENT))),
    }
}

/// Everything that is not as it should be, each a tag of one column.
fn needs(pr: &Value, base: &Value, looped: bool, holds: bool, waits: bool) -> Vec<Value> {
    let mut out = Vec::new();
    let mut add = |when: bool, text: &str, tone: &str| {
        if when {
            out.push(tag(text, tone));
        }
    };
    add(looped, "loop", "danger");
    add(holds, "holds up", "warning");
    add(waits, "waits", "muted");
    add(pr["draft"] == true, "draft", "muted");
    out.extend(base["needs"].as_array().into_iter().flatten().cloned());
    if !conflicts(pr) && pr["mergeable"] != "mergeable" {
        out.push(tag("? conflicts", "muted"));
    }
    if pr["review_status"]["status"] == "pending" {
        out.push(tag("review asked", "info"));
    }
    out
}

fn row(
    prs: &[&Value],
    place: &Place,
    looped: &HashSet<usize>,
    names: &HashMap<String, Value>,
) -> Value {
    let pr = prs[place.at];
    let mut path = place.below.clone();
    path.push(place.at);
    let holder = path
        .iter()
        .find(|i| !unready(prs[**i], looped.contains(*i)).is_empty());
    let why = holder.map(|i| {
        let why = unready(prs[*i], looped.contains(i)).join(", ");
        if *i == place.at {
            why
        } else {
            format!("#{} ({why})", prs[*i]["number"])
        }
    });
    let below: Vec<String> = place
        .below
        .iter()
        .map(|i| format!("#{}", prs[*i]["number"]))
        .collect();
    let same: Vec<String> = place.same_head.iter().map(|n| format!("#{n}")).collect();
    // The same words as the Pull requests page has.
    let base = prs::row(pr, names, false);
    let holds = holder == Some(&place.at);
    let waits = holder.is_some_and(|i| *i != place.at);
    let needs = needs(pr, &base, place.looped, holds, waits);
    let mut out = json!({
        "stack": id_of(prs[path[0]]),
        "chain": chain_text(pr, place.below.len()),
        "mergeable": pr["mergeable"].as_str().filter(|m| !m.is_empty()).unwrap_or("unknown"),
        "needs": (!needs.is_empty()).then_some(needs),
        "level": place.below.len(),
        "below": (!below.is_empty()).then_some(below),
        "on_top": place.on_top,
        "looped": place.looped,
        "holds": holds,
        "waits": waits,
        "why": why,
        "no_merge": no_merge(prs, &path, looped),
        "same_head": (!same.is_empty()).then(|| same.join(", ")),
    });
    for key in [
        "id",
        "project",
        "repo",
        "number",
        "title",
        "author",
        "stage",
        "branch",
        "base",
        "ci",
        "failed",
        "review",
        "changes_by",
        "conflict",
        "updated",
        "url",
    ] {
        out[key] = base[key].clone();
    }
    prune(out)
}

// ---------------------------------------------------------------- merging

/// The numbers `pr.merge` checked, one for each open pull request it would merge.
fn checked(answer: &Value) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for check in answer["preview"]["checks"].as_array().into_iter().flatten() {
        let n = format!("#{}", check["pr"]);
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

/// The pull requests the page shows as merged with `r`, bottom first.
pub(crate) fn batch(r: &Value) -> Vec<String> {
    let mut out: Vec<String> = match v(&r["below"]) {
        Value::Array(a) => a.iter().map(s).collect(),
        _ => Vec::new(),
    };
    out.push(format!("#{}", s(&r["number"])));
    out
}

pub(crate) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    args: &Value,
    dry_run: bool,
) -> Result<Value, Error> {
    if action != "merge" {
        return Err(Error::new(
            "unknown_method",
            format!("no action `{action}`"),
        ));
    }
    let args = match args {
        Value::Object(_) => merge(args.clone(), json!({ "stack": true })),
        _ => json!({ "stack": true }),
    };
    let answer = prs::action(host, "merge", rows, &args)?;
    // `pr.merge` finds the stack again on GitHub. The person is asked about the one they saw.
    if dry_run && let Some(r) = rows.first() {
        let (found, shown) = (checked(&answer), batch(r));
        if !found.is_empty() && found != shown {
            return Err(Error::new(
                "conflict",
                format!(
                    "GitHub would merge {}, but this page shows {}: refresh (r). If it stays so, \
                     a branch of the same name (a fork's, say) is in the way",
                    found.join(", "),
                    shown.join(", ")
                ),
            ));
        }
    }
    Ok(answer)
}
