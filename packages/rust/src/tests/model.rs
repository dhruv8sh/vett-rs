//! The tab specification, its rows and the action that runs a test again.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::Path;

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui as ui;

use super::config::{self, Report};
use super::junit::{self, Attempt, Case};
use super::view::tone;

/// The most `fs.read` gives.
const MAX_READ: u64 = 8 * 1024 * 1024;
/// More projects than anyone has.
const MOST: u32 = 1000;
/// Passed tests shown per report, slowest first.
pub(super) const SLOWEST: usize = 50;
/// Failed and flaky tests shown per report: every row goes to each frontend.
const MOST_FAILED: usize = 300;
/// Characters kept of a failure's message and of each end of output.
const MESSAGE: usize = 1500;
const OUTPUT: usize = 1500;

pub(super) fn tab() -> Value {
    let f = |key, kind| ui::field(key, kind, json!({}));
    let text = |key| ui::field(key, "text", json!({ "text": true }));
    json!({
        "title": "Tests",
        "surfaces": ui::EVERYWHERE,
        "icon": "check",
        "position": 41,
        "key": "id",
        "fields": [
            ui::field("outcome", "enum", json!({
                "values": ["unreadable", "failed", "flaky", "passed"],
                "is": true,
            })),
            text("test"),
            text("crate"),
            f("binary", "text"),
            text("project"),
            f("profile", "text"),
            ui::field("took", "duration", json!({ "aliases": ["time"] })),
            f("retries", "number"),
            ui::field("written", "time", json!({ "aliases": ["age"] })),
            f("kind", "text"),
            f("message", "text"),
            f("output", "text"),
            f("report", "text"),
            f("cwd", "text"),
            f("runnable", "bool"),
        ],
        "columns": [
            ui::column("outcome", "outcome", Some(10)),
            ui::column("test", "test", None),
            ui::column("crate", "crate", Some(16)),
            ui::column("project", "project", Some(12)),
            ui::column("took", "took", Some(7)),
            ui::column("written", "age", Some(6)),
        ],
        "rules": [
            ui::rule("unreadable", "Unreadable", "danger", "is:unreadable"),
            ui::rule("failed", "Failed", "danger", "is:failed"),
            ui::rule("flaky", "Flaky", "warning", "is:flaky"),
        ],
        "actions": {
            "rerun": ui::declared_action("Run again", "R", "one", true),
        },
        // Nextest has no events: a build of vett's may have run it, or a terminal.
        "refresh_on": ["build.succeeded", "build.failed"],
        "refresh_every": "2m",
    })
}

/// `s` without terminal escape sequences and other control characters.
fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        let c = match c {
            '\u{1b}' => match chars.next() {
                Some('[') => '\u{9b}',
                Some(']' | 'P' | 'X' | '^' | '_') => '\u{9d}',
                // Two characters, or `ESC ( B` with its intermediate ones.
                Some(' '..='/') => {
                    while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
                    chars.next();
                    continue;
                }
                _ => continue,
            },
            c => c,
        };
        match c {
            // Parameters, then one final character.
            '\u{9b}' => {
                while chars.next_if(|c| (' '..='?').contains(c)).is_some() {}
                chars.next_if(|c| ('@'..='~').contains(c));
            }
            // Text up to BEL or ST.
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => {
                // One that never ends is not one: only its start goes.
                let mut rest = chars.clone();
                while let Some(c) = rest.next() {
                    match c {
                        '\u{7}' | '\u{9c}' => {
                            chars = rest;
                            break;
                        }
                        '\u{1b}' => {
                            rest.next_if_eq(&'\\');
                            chars = rest;
                            break;
                        }
                        '\n' => break,
                        _ => {}
                    }
                }
            }
            '\n' | '\t' => out.push(c),
            // Text that reads in another order than it is written.
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// The first `most` characters.
fn start_of(s: &str, most: usize) -> String {
    match s.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_owned(),
    }
}

/// The last `most` characters, from the start of a line where there is one.
fn end_of(s: &str, most: usize) -> String {
    let Some((at, _)) = s.char_indices().rev().nth(most.saturating_sub(1)) else {
        return s.to_owned();
    };
    if at == 0 {
        return s.to_owned();
    }
    let end = &s[at..];
    let line = end.find('\n').map_or(end, |n| &end[n + 1..]);
    format!("…\n{}", if line.is_empty() { end } else { line })
}

/// What nextest writes where it has no output.
fn no_output(s: &str) -> bool {
    matches!(
        s,
        "" | "(stdout and stderr are combined)"
            | "(stdout not captured)"
            | "(stderr not captured)"
            | "(process failed to start)"
    )
}

/// The end of both streams, each named when there are two.
fn output(a: &Attempt) -> String {
    let (out, err) = (plain(&a.out), plain(&a.err));
    let (out, err) = (out.trim(), err.trim());
    match (no_output(out), no_output(err)) {
        (true, true) => String::new(),
        (false, true) => end_of(out, 2 * OUTPUT),
        (true, false) => end_of(err, 2 * OUTPUT),
        (false, false) => format!(
            "stdout:\n{}\n\nstderr:\n{}",
            end_of(out, OUTPUT),
            end_of(err, OUTPUT)
        ),
    }
}

fn message(a: &Attempt) -> String {
    let (text, message) = (plain(&a.text), plain(&a.message));
    let text = text.trim();
    start_of(
        if text.is_empty() {
            message.trim()
        } else {
            text
        },
        MESSAGE,
    )
}

/// A test's own name and the modules it is in, for a phone's card: a long path would push the
/// name off it.
fn parted(name: &str) -> (&str, &str) {
    // Nothing after the last `::` of a name with spaces or arguments is sure to be the name.
    match name.rsplit_once("::") {
        Some((module, own)) if !own.is_empty() && !name.contains(char::is_whitespace) => {
            (own, module)
        }
        _ => (name, ""),
    }
}

fn card_outcome(outcome: &str) -> Value {
    json!({ "text": outcome, "tone": tone(outcome) })
}

/// A report in a workspace.
struct Source<'a> {
    project: &'a str,
    /// The workspace's root.
    root: &'a Path,
    report: &'a Report,
}

impl Source<'_> {
    fn path(&self) -> String {
        self.root.join(&self.report.path).display().to_string()
    }

    fn row(&self, case: &Case, written: Option<&str>) -> Value {
        let (outcome, attempt) = match (&case.failed, &case.flaky) {
            (Some(a), _) => ("failed", Some(a)),
            (None, Some(a)) => ("flaky", Some(a)),
            (None, None) => ("passed", None),
        };
        let name = plain(&case.name);
        let binary = plain(&case.binary);
        let krate = binary.split("::").next().unwrap_or_default();
        let (own, module) = parted(&name);
        ui::prune(json!({
            "id": format!("{}#{binary}#{name}", self.path()),
            "outcome": outcome,
            "test": name,
            "crate": krate,
            "binary": binary,
            "project": self.project,
            "profile": self.report.profile,
            "took": case.millis,
            "retries": case.retries,
            "written": written,
            "kind": attempt.map(|a| plain(&a.kind)),
            "message": attempt.map(message),
            "output": attempt.map(output),
            "report": self.path(),
            "cwd": self.root.display().to_string(),
            // A name that had to be cleaned is not the test's.
            "runnable": name == case.name && binary == case.binary && runnable(&name, &binary),
            "card_outcome": card_outcome(outcome),
            "card_name": own,
            "card_from": module,
        }))
    }

    fn rows(&self, text: &str, cut: bool) -> Vec<Value> {
        let read = junit::parse(text);
        let written = read.written.map(|t| t.to_string());
        let (mut bad, mut passed): (Vec<Case>, Vec<Case>) = read
            .cases
            .into_iter()
            .partition(|c| c.failed.is_some() || c.flaky.is_some());
        passed.sort_by_key(|c| Reverse(c.millis));
        passed.truncate(SLOWEST);
        // Failed ones first, so that the flaky ones are left out.
        bad.sort_by_key(|c| c.failed.is_none());
        let more = bad.len().saturating_sub(MOST_FAILED);
        bad.truncate(MOST_FAILED);
        let mut rows: Vec<Value> = bad
            .iter()
            .chain(&passed)
            .map(|c| self.row(c, written.as_deref()))
            .collect();
        let problem = match read.problem {
            _ if cut => Some(
                "The report is larger than the 8 MiB vett reads. Tests after that are not shown."
                    .to_owned(),
            ),
            Some(why) => Some(format!(
                "Only a part of the report could be read: {why}. A run may still be writing it."
            )),
            None if more > 0 => Some(format!(
                "{more} more failed or flaky tests in this report are not shown."
            )),
            None => None,
        };
        rows.extend(problem.map(|p| unreadable(self.project, &self.path(), &p)));
        rows
    }
}

/// A file that could not be read, in a row of its own so that it is not silently missing.
fn unreadable(project: &str, path: &str, why: &str) -> Value {
    let name = Path::new(path).file_name().unwrap_or_default();
    json!({
        "id": path,
        "outcome": "unreadable",
        "test": name.to_string_lossy(),
        "project": project,
        "message": plain(why),
        "report": path,
        "runnable": false,
        "card_outcome": card_outcome("unreadable"),
        "card_name": name.to_string_lossy(),
        "card_from": ui::tilde(path),
    })
}

/// A project's `.config/nextest.toml`.
struct Config {
    project: String,
    path: String,
    /// The reports it turns on, or why it cannot be read.
    reports: Result<Vec<Report>, String>,
}

fn hidden(dir: &str) -> bool {
    dir.split('/').any(|part| part.starts_with('.'))
}

fn matches(host: &Host, pattern: &str) -> Result<Vec<Value>, Error> {
    let found = host.primitive("fs.glob", json!({ "pattern": pattern, "max": MOST }))?;
    if found["truncated"] == true {
        eprintln!("the search for {pattern} stopped early");
    }
    Ok(found["matches"].as_array().cloned().unwrap_or_default())
}

fn read(host: &Host, path: &str) -> Result<(String, bool), Error> {
    let file = host.primitive("fs.read", json!({ "path": path, "max_bytes": MAX_READ }))?;
    match file["text"].as_str() {
        Some(text) => Ok((text.to_owned(), file["truncated"] == true)),
        None => Err(Error::failed("it is not text")),
    }
}

fn configs(host: &Host) -> Result<Vec<Config>, Error> {
    let found = matches(host, "**/.config/nextest.toml")?;
    Ok(found
        .iter()
        .filter(|m| {
            // Tool worktrees and caches in hidden directories hold the same files again.
            let relative = ui::s(&m["relative"]);
            !hidden(relative.trim_end_matches(".config/nextest.toml"))
        })
        .map(|m| {
            let path = ui::s(&m["path"]);
            let reports = read(host, &path)
                .map_err(|e| e.message)
                .and_then(|(text, _)| config::reports(&text).map_err(|e| e.to_string()));
            Config {
                project: ui::s(&m["project"]),
                path,
                reports,
            }
        })
        .collect())
}

/// Unreadable, failed, flaky, then passed tests, slowest first.
fn order(rows: &mut [Value]) {
    rows.sort_by_cached_key(|r| {
        let rank = match r["outcome"].as_str() {
            Some("unreadable") => 0,
            Some("failed") => 1,
            Some("flaky") => 2,
            _ => 3,
        };
        let took = if rank == 3 {
            r["took"].as_u64().unwrap_or(0)
        } else {
            0
        };
        let text = |k: &str| ui::s(&r[k]);
        (
            rank,
            Reverse(took),
            text("project"),
            text("binary"),
            text("test"),
        )
    });
}

/// Rows are found by id, and a stress run has each test many times.
fn number_repeats(rows: &mut [Value]) {
    let mut seen: HashMap<String, u32> = HashMap::new();
    for row in rows {
        let id = ui::s(&row["id"]);
        let n = seen.entry(id.clone()).or_default();
        *n += 1;
        if *n > 1 {
            row["id"] = json!(format!("{id}#{n}"));
        }
    }
}

pub(super) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let mut rows = Vec::new();
    for c in configs(host)? {
        let reports = match &c.reports {
            Ok(reports) => reports,
            Err(why) => {
                rows.push(unreadable(&c.project, &c.path, why));
                continue;
            }
        };
        let Some(root) = Path::new(&c.path).parent().and_then(Path::parent) else {
            continue;
        };
        for report in reports {
            let from = Source {
                project: &c.project,
                root,
                report,
            };
            match read(host, &from.path()) {
                Ok((text, cut)) => rows.extend(from.rows(&text, cut)),
                // That profile has not run yet.
                Err(e) if e.code == "not_found" => {}
                Err(e) => rows.push(unreadable(&c.project, &from.path(), &e.message)),
            }
        }
    }
    order(&mut rows);
    number_repeats(&mut rows);
    Ok(rows)
}

/// The Rust projects without rows: `off` have no report turned on, `waiting` have one that
/// no run has written. `projects` counts the Rust projects.
pub(super) fn summary(host: &Host, rows: &[Value]) -> Result<Value, Error> {
    let names = |found: Vec<Value>| {
        let mut names: Vec<String> = found.iter().map(|m| ui::s(&m["project"])).collect();
        names.dedup();
        names
    };
    // Its workspace need not be at a project's root.
    let mut projects = names(matches(host, "Cargo.toml")?);
    let configs = configs(host)?;
    projects.extend(configs.iter().map(|c| c.project.clone()));
    projects.sort();
    projects.dedup();
    let on = |p: &str| {
        configs
            .iter()
            .any(|c| c.project == p && c.reports.as_ref().is_ok_and(|r| !r.is_empty()))
    };
    let (waiting, off): (Vec<&String>, Vec<&String>) = projects
        .iter()
        .filter(|p| !rows.iter().any(|r| ui::s(&r["project"]) == **p))
        .partition(|p| on(p));
    Ok(json!({ "projects": projects.len(), "off": off, "waiting": waiting }))
}

/// Whether a test of this name and binary can be named on nextest's command line: setup
/// scripts are in reports too, and the binary's id goes into a filter expression.
fn runnable(name: &str, binary: &str) -> bool {
    let id = |c: char| c.is_alphanumeric() || "_-:/.".contains(c);
    !name.is_empty()
        && !name.starts_with('-')
        && binary.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        && binary.chars().all(id)
}

/// The arguments that run one test as its report's run did.
fn command(name: &str, binary: &str, profile: &str) -> Vec<String> {
    let krate = binary.split("::").next().unwrap_or(binary);
    let binary = format!("binary_id(={binary})");
    [
        "cargo",
        "nextest",
        "run",
        "--profile",
        profile,
        "--package",
        krate,
        // The name is exact, and it may be an ignored test that was asked for.
        "--run-ignored",
        "all",
        "-E",
        &binary,
        "--",
        "--exact",
        name,
    ]
    .map(str::to_owned)
    .to_vec()
}

pub(super) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    dry_run: bool,
) -> Result<Value, Error> {
    if action != "rerun" {
        return Err(Error::new(
            "unknown_method",
            format!("no action `{action}`"),
        ));
    }
    let r = rows
        .first()
        .ok_or_else(|| Error::new("bad_request", "no test to run"))?;
    let (name, binary) = (ui::s(&r["test"]), ui::s(&r["binary"]));
    if r["runnable"] != true || !runnable(&name, &binary) {
        return Err(Error::new(
            "bad_request",
            format!("`{name}` is not a test that can be run by its name"),
        ));
    }
    let argv = command(&name, &binary, &ui::s(&r["profile"]));
    let build = host.primitive("build.submit", json!({ "argv": argv, "cwd": r["cwd"] }))?;
    Ok(if dry_run {
        // Shown with the question.
        json!({ "note": "nextest replaces the report: afterwards it holds only this test" })
    } else {
        build
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_sequences_go_and_text_stays() {
        for (from, to) in [
            ("plain\n\ttext é", "plain\n\ttext é"),
            ("\u{1b}[1;31merror\u{1b}[0m: x", "error: x"),
            ("\u{9b}2Kx", "x"),
            ("\u{1b}]8;;https://x\u{7}link\u{1b}]8;;\u{1b}\\!", "link!"),
            ("\u{1b}]0;never ends\nnext", "0;never ends\nnext"),
            ("\u{1b}(Bx\u{1b}=y\u{1b}", "xy"),
            ("50%\r100%\u{8}\u{7}", "50%100%"),
            ("a\u{202e}b", "ab"),
            ("\u{1b}[", ""),
        ] {
            assert_eq!(plain(from), to, "{from:?}");
        }
    }

    #[test]
    fn a_card_is_named_by_the_test_not_its_modules() {
        assert_eq!(parted("a::b::works"), ("works", "a::b"));
        assert_eq!(parted("works"), ("works", ""));
        assert_eq!(parted("case a::b is c::d"), ("case a::b is c::d", ""));
    }

    #[test]
    fn long_text_is_cut_at_the_right_end() {
        assert_eq!(start_of("héllo", 2), "hé…");
        assert_eq!(start_of("hé", 2), "hé");
        assert_eq!(end_of("one\ntwo\nthree", 7), "…\nthree");
        assert_eq!(end_of("ééé", 2), "…\néé");
        assert_eq!(end_of("ééé", 3), "ééé");
        assert_eq!(end_of("", 3), "");
    }

    #[test]
    fn only_names_nextest_takes_run_again() {
        assert!(runnable("a::b", "api"));
        assert!(runnable("it works; $(id)", "api::bin/x-y"));
        assert!(!runnable("--skip", "api"));
        assert!(!runnable("seed", "@setup-script:seed"));
        assert!(!runnable("a", "api) | all("));
    }
}
