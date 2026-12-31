//! The rows, and what the boards are, from GitHub.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{prune, s};

use crate::tasks::Tasks;

/// A GitHub Projects board. Several repositories may share one.
#[derive(Default)]
struct Found {
    /// `owner/number`: numbers are the owner's.
    key: String,
    title: String,
    /// A repository to ask for it with.
    repo: String,
    number: u64,
    /// In the board's order; not known for a board that is not configured.
    statuses: Vec<String>,
    views: Vec<(u64, String)>,
}

/// What the page shows about what went wrong, one line for each repository or board.
#[derive(Default)]
struct Problems {
    lines: Vec<String>,
    about: HashSet<String>,
    first: Option<Error>,
}

impl Problems {
    /// Only the first about each `what`: the others follow from it.
    fn add(&mut self, what: &str, e: Error) {
        if self.about.insert(what.to_owned()) {
            self.lines.push(format!("{what}: {}", e.message));
            self.first.get_or_insert(e);
        }
    }
}

impl Found {
    /// Its views by number, each with a name of its own.
    fn views(&self) -> Vec<(u64, String)> {
        let with_other = |(n, name): &(u64, String)| (name.clone(), format!("view {n}"));
        let names: Vec<_> = self.views.iter().map(with_other).collect();
        let numbers = self.views.iter().map(|v| v.0);
        numbers.zip(labels(&names)).collect()
    }
}

fn items(list: &Value) -> impl Iterator<Item = &Value> {
    list.as_array().into_iter().flatten()
}

fn found<'a>(boards: &'a mut Vec<Found>, repo: &str, number: u64) -> &'a mut Found {
    let owner = repo.split('/').next().unwrap_or(repo);
    let key = format!("{owner}/{number}");
    let at = boards.iter().position(|b| b.key == key);
    let at = at.unwrap_or_else(|| {
        boards.push(Found {
            key,
            repo: repo.to_owned(),
            number,
            ..Found::default()
        });
        boards.len() - 1
    });
    &mut boards[at]
}

/// `names` told apart: one that is empty or used twice says its `other` name too.
fn labels(names: &[(String, String)]) -> Vec<String> {
    let twice = |name: &str| names.iter().filter(|(n, _)| n == name).count() > 1;
    let label = |(name, other): &(String, String)| match name.replace('"', "'") {
        n if n.trim().is_empty() => other.clone(),
        n if twice(name) => format!("{n} ({other})"),
        n => n,
    };
    names.iter().map(label).collect()
}

/// The tone nearest to GitHub's colour `name`.
fn tone(name: &str) -> &'static str {
    match name {
        "GREEN" => "success",
        "YELLOW" | "ORANGE" => "warning",
        "RED" => "danger",
        "BLUE" => "info",
        "PINK" | "PURPLE" => "accent",
        _ => "muted",
    }
}

/// The boards of every registered repository, each with its statuses when it is the
/// configured one; also which board each repository is configured with.
fn boards(
    host: &Host,
    repos: &[(String, Value)],
    problems: &mut Problems,
) -> Result<(Vec<Found>, HashMap<String, String>), Error> {
    let mut boards = Vec::new();
    let list = host.primitive("board.views", json!({}))?;
    for b in items(&list["items"]) {
        let Some(number) = b["board"].as_u64() else {
            continue;
        };
        let board = found(&mut boards, &s(&b["repo"]), number);
        board.title = s(&b["title"]);
        board.views = items(&b["views"])
            .filter_map(|v| Some((v["number"].as_u64()?, s(&v["name"]))))
            .collect();
    }
    for w in items(&list["warnings"]) {
        let hint = match s(&w["hint"]) {
            hint if hint.is_empty() => hint,
            hint => format!(" ({hint})"),
        };
        let message = format!("{}{hint}", s(&w["message"]));
        let code = w["code"].as_str().unwrap_or("failed");
        problems.add(&s(&w["repo"]), Error::new(code, message));
    }
    let mut configured = HashMap::new();
    for (repo, project) in repos {
        match host.primitive("board.get", json!({ "project": project })) {
            Ok(b) if b["configured"] == true => {
                let Some(number) = b["number"].as_u64() else {
                    continue;
                };
                let board = found(&mut boards, repo, number);
                if board.title.is_empty() {
                    board.title = s(&b["title"]);
                }
                board.statuses = items(&b["statuses"]).map(s).collect();
                configured.insert(repo.clone(), board.key.clone());
            }
            Ok(_) => {}
            Err(e) => problems.add(repo, e),
        }
    }
    Ok((boards, configured))
}

/// The rows of every board, in the order its columns show them, and the page's extras:
/// `boards`, the `configured` board of each repository, `repos` and `problems`. `chosen`: the
/// view to show of a board, by its key, else its first.
pub(super) fn load(
    host: &Host,
    chosen: &HashMap<String, u64>,
) -> Result<(Vec<Value>, Value), Error> {
    let projects = host.primitive("project.list", Value::Null)?;
    let mut names: HashMap<String, Value> = HashMap::new();
    let mut repos = Vec::new();
    for p in items(&projects) {
        let repo = s(&p["repo"]);
        if !repo.is_empty() && !names.contains_key(&repo) {
            names.insert(repo.clone(), p["name"].clone());
            // Its id: names may repeat.
            let project = if p["id"].is_null() { "name" } else { "id" };
            repos.push((repo, p[project].clone()));
        }
    }
    let mut problems = Problems::default();
    let (boards, configured) = boards(host, &repos, &mut problems)?;
    let titles: Vec<_> = boards
        .iter()
        .map(|b| (b.title.clone(), b.key.clone()))
        .collect();
    let titles = labels(&titles);
    let tasks = Tasks::load(host);

    let (mut rows, mut about, mut read) = (Vec::new(), Vec::new(), 0);
    for (board, label) in boards.iter().zip(&titles) {
        let views = board.views();
        let wanted = chosen.get(&board.key);
        let view = views
            .iter()
            .find(|v| Some(&v.0) == wanted)
            .or(views.first());
        let mut list = Vec::new();
        if let Some((number, _)) = view {
            // Not vett's copy: it would show an item that was just moved where it was.
            let args = json!({
                "repo": board.repo, "board": board.number, "view": number, "refresh": true,
            });
            match host.primitive("board.view_items", args) {
                Ok(found) => {
                    read += 1;
                    list = items(&found["items"]).cloned().collect();
                }
                Err(e) => problems.add(label, e),
            }
        } else {
            read += 1;
        }
        let mut statuses = board.statuses.clone();
        let mut tones = Map::new();
        for i in &list {
            let status = s(&i["status"]["name"]);
            if status.is_empty() {
                continue;
            }
            if !statuses.contains(&status) {
                statuses.push(status.clone());
            }
            tones.insert(status, tone(&s(&i["status"]["color"])).into());
        }
        // Items without a status first, as their column. The sort keeps the view's order.
        list.sort_by_key(|i| {
            let status = s(&i["status"]["name"]);
            statuses.iter().position(|x| *x == status)
        });
        let mut seen = HashSet::new();
        for i in &list {
            let (repo, number) = (s(&i["repo"]), s(&i["number"]));
            if seen.insert((repo.clone(), number.clone())) {
                let id = format!("{}:{repo}#{number}", board.key);
                let task = tasks.of(&repo, &i["number"]);
                rows.push(row(&id, label, names.get(&repo), i, task));
            }
        }
        about.push(json!({
            "key": board.key,
            "label": label,
            "statuses": statuses,
            "tones": tones,
            "view": view.map(|v| v.0),
            "views": views
                .iter()
                .map(|(number, label)| json!({ "number": number, "label": label }))
                .collect::<Vec<_>>(),
        }));
    }
    // Nothing could be read: that is a failure, not an empty board.
    if read == 0
        && let Some(e) = problems.first
    {
        return Err(e);
    }
    let label_of = |key: &String| {
        let at = boards.iter().position(|b| b.key == *key)?;
        titles.get(at).cloned()
    };
    let configured: Map<String, Value> = configured
        .iter()
        .filter_map(|(repo, key)| Some((repo.clone(), label_of(key)?.into())))
        .collect();
    let extras = json!({
        "boards": about,
        "configured": configured,
        "repos": repos.iter().map(|r| &r.0).collect::<Vec<_>>(),
        "problems": problems.lines,
    });
    Ok((rows, extras))
}

fn row(
    id: &str,
    board: &str,
    project: Option<&Value>,
    i: &Value,
    task: Option<&[String]>,
) -> Value {
    let numbers = |list: &Value| {
        let all: Vec<String> = items(list).map(|n| format!("#{n}")).collect();
        (!all.is_empty()).then_some(all)
    };
    let labels = i["labels"].as_array().filter(|l| !l.is_empty());
    prune(json!({
        "id": id,
        "project": project,
        "repo": i["repo"],
        "board": board,
        "number": i["number"],
        "ref": format!("#{}", s(&i["number"])),
        "title": i["title"],
        "status": i["status"]["name"],
        "state": i["state"],
        "priority": i["priority"]["name"],
        "who": i["who"],
        "milestone": i["milestone"],
        "labels": labels,
        "prs": numbers(&i["linked_prs"]),
        "task": task,
        "parent": i["parent"],
        "blocked_by": numbers(&i["blocked_by"]),
        "url": i["url"],
    }))
}
