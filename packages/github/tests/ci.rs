//! The CI page over real pipes: rows, what the detail loads, keys and actions, and widget trees
//! drawn by the real renderers.

use serde_json::{Value, json};
use vett_pkg_github::Ci;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Error, Surface};

const TAB: &str = "ci";
/// Larger than 32 bits, as GitHub's are.
const FAILING: u64 = 50_298_346_094;

fn run(id: u64, repo: &str, branch: &str, status: &str, conclusion: Option<&str>) -> Value {
    let done = status == "completed";
    json!({
        "id": id, "repo": repo, "workflow": "CI", "title": format!("Change {id}"),
        "branch": branch, "event": "pull_request", "head_sha": "8503a336f268f3da",
        "status": status, "conclusion": conclusion, "failed": conclusion == Some("failure"),
        "attempt": 1, "pr": null, "url": format!("https://github.com/{repo}/actions/runs/{id}"),
        "created_at": "2026-12-18T12:00:00Z", "started_at": "2026-12-18T12:00:00Z",
        "updated_at": "2026-12-18T12:04:05Z", "duration_ms": done.then_some(245_000),
    })
}

fn runs() -> Value {
    let mut nightly = run(4, "o/demo", "", "completed", Some("cancelled"));
    nightly["branch"] = Value::Null;
    let mut failing = run(FAILING, "o/demo", "fix/login", "completed", Some("failure"));
    failing["pr"] = json!(12);
    failing["attempt"] = json!(2);
    json!({
        "items": [
            run(9, "o/other", "main", "in_progress", None),
            run(8, "o/demo", "main", "completed", Some("success")),
            // Passed since: run 8.
            run(7, "o/demo", "main", "completed", Some("failure")),
            failing,
            nightly,
        ],
        "warnings": [{ "repo": "o/gone", "kind": "not_found", "message": "no such repository" }],
    })
}

fn job(id: u64, name: &str, conclusion: &str) -> Value {
    let failed = conclusion == "failure";
    json!({
        "id": id, "name": name, "status": "completed", "conclusion": conclusion,
        "failed": failed, "duration_ms": 1000, "url": format!("https://ci/{id}"),
        "steps": [
            { "number": 1, "name": "Set up job", "status": "completed",
              "conclusion": "success", "failed": false },
            { "number": 2, "name": "Run tests", "status": "completed",
              "conclusion": conclusion, "failed": failed },
        ],
    })
}

fn primitives(name: &str, args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "project.list" => json!([
            { "name": "demo", "repo": "o/demo" },
            { "name": "other", "repo": "o/other" },
            { "name": "local", "repo": null },
        ]),
        "ci.runs" => runs(),
        "ci.jobs" if args["run"] == FAILING => json!({ "items": [
            job(1, "lint", "success"),
            job(2, "test linux", "failure"),
            job(3, "test mac", "failure"),
        ] }),
        "ci.jobs" if args["run"] == 7 => json!({ "items": [job(5, "build", "failure")] }),
        "ci.jobs" => json!({ "items": [job(1, "lint", "success")] }),
        "ci.log" if args["job"] == 3 => return Err(Error::new("not_found", "it has expired")),
        "ci.log" => json!({ "text": "assertion failed\nerror: exit 101", "truncated": true }),
        _ => json!({ "ran": name }),
    })
}

fn start() -> FakeHost {
    FakeHost::start(Ci, primitives)
}

fn has(screen: &str, wanted: &[&str]) {
    for w in wanted {
        assert!(screen.contains(w), "`{w}` not on screen:\n{screen}");
    }
}

fn names(host: &mut FakeHost) -> Vec<String> {
    host.take_calls().into_iter().map(|c| c.0).collect()
}

fn open(host: &mut FakeHost, id: u64) -> Screen {
    let mut s = Screen::open(host, TAB, Surface::Tui);
    s.focus(&id.to_string());
    host.take_calls();
    s
}

#[test]
fn rows_put_the_failures_that_still_stand_first() {
    let mut host = start();
    let rows = host.source(TAB);
    let ids: Vec<&str> = rows.iter().filter_map(|r| r["id"].as_str()).collect();
    assert_eq!(ids, ["50298346094", "9", "8", "7", "4"]);
    let r = &rows[0];
    assert_eq!(
        json!([
            r["project"],
            r["repo"],
            r["workflow"],
            r["branch"],
            r["event"],
            r["title"]
        ]),
        json!([
            "demo",
            "o/demo",
            "CI",
            "fix/login",
            "pull_request",
            "Change 50298346094"
        ])
    );
    assert_eq!(
        json!([r["status"], r["conclusion"], r["took"], r["pr"], r["run"]]),
        json!(["completed", "failure", 245_000, 12, FAILING])
    );
    let states: Vec<&str> = rows.iter().filter_map(|r| r["state"].as_str()).collect();
    assert_eq!(
        states,
        ["failing", "running", "passed", "failing", "cancelled"]
    );
    assert_eq!(rows[1]["result"], "● in progress");
    assert_eq!(rows[3]["latest"], false, "main passed since");
    assert_eq!(rows[4]["branch"], "8503a336", "never empty: `l` names it");

    let calls = host.take_calls();
    assert_eq!(calls[1].0, "ci.runs");
    assert_eq!(calls[1].1, json!({ "scope": "all", "limit": 30 }));
}

#[test]
fn a_project_that_cannot_be_read_is_named_and_hides_no_other() {
    let mut host = start();
    let s = Screen::open(&mut host, TAB, Surface::Tui);
    has(
        &s.text(&mut host),
        &["could not refresh o/gone: no such repository", "fix/login"],
    );
}

#[test]
fn enter_loads_the_failing_jobs_once_and_closes() {
    let mut host = start();
    let mut s = open(&mut host, FAILING);
    s.press(&mut host, "enter");
    assert_eq!(
        host.take_calls(),
        [
            (
                "ci.jobs".to_owned(),
                json!({ "repo": "o/demo", "run": FAILING })
            ),
            (
                "ci.log".to_owned(),
                json!({ "repo": "o/demo", "job": 2, "max": 4096 })
            ),
            (
                "ci.log".to_owned(),
                json!({ "repo": "o/demo", "job": 3, "max": 4096 })
            ),
        ]
    );
    has(
        &s.text(&mut host),
        &[
            "CI · o/demo",
            "failure · attempt 2 · 4m 05s · pull_request · fix/login @ 8503a336 · PR #12",
            "test linux: failure in step: Run tests",
            "assertion failed",
            "error: exit 101",
            "earlier lines are in the browser",
        ],
    );
    s.press(&mut host, "}");
    has(
        &s.text(&mut host),
        &["test mac: failure", "no log: it has expired"],
    );
    s.press(&mut host, "{");
    has(&s.text(&mut host), &["error: exit 101"]);

    s.press(&mut host, "enter");
    assert!(!s.text(&mut host).contains("test linux:"), "closed");
    s.press(&mut host, "enter");
    has(&s.text(&mut host), &["test linux:"]);
    assert_eq!(names(&mut host), [""; 0], "loaded once");

    // Another run is not shown with this one's jobs.
    s.focus("8");
    let text = s.text(&mut host);
    has(&text, &["enter shows its jobs"]);
    assert!(!text.contains("test linux:"), "{text}");
    s.press(&mut host, "enter");
    has(&s.text(&mut host), &["1 job, none failing"]);
    s.press(&mut host, "esc");
    assert_eq!(s.state["detail"], false);
}

#[test]
fn a_run_that_moved_on_loads_again() {
    let mut host = start();
    let mut s = open(&mut host, FAILING);
    s.press(&mut host, "enter");
    s.state["run"]["seen"] = json!("2026-12-18T12:00:00Z");
    has(&s.text(&mut host), &["enter loads it again"]);
    host.take_calls();
    s.press(&mut host, "enter");
    assert_eq!(names(&mut host), ["ci.jobs", "ci.log", "ci.log"]);
    assert!(!s.text(&mut host).contains("enter loads it again"));
}

#[test]
fn jobs_or_logs_that_cannot_be_read_say_why() {
    let mut host = start();
    let mut s = open(&mut host, FAILING);
    host.set_primitives(|name, args| match name {
        "ci.log" => Err(Error::new("timeout", "GitHub is slow")),
        _ => primitives(name, args),
    });
    s.press(&mut host, "enter");
    has(&s.text(&mut host), &["no log: GitHub is slow"]);
    assert_eq!(
        names(&mut host),
        ["ci.jobs", "ci.log"],
        "the next log is not tried"
    );

    let mut s = open(&mut host, FAILING);
    host.set_primitives(|name, args| match name {
        "ci.jobs" => Err(Error::new("unavailable", "GitHub is down")),
        _ => primitives(name, args),
    });
    s.press(&mut host, "enter");
    has(
        &s.text(&mut host),
        &["could not read the jobs: GitHub is down"],
    );
    host.set_primitives(primitives);
    s.press(&mut host, "enter");
    has(&s.text(&mut host), &["error: exit 101"]);
}

#[test]
fn what_the_detail_keeps_is_small() {
    let mut host = start();
    let mut s = open(&mut host, FAILING);
    host.set_primitives(|name, _| {
        Ok(match name {
            "ci.jobs" => {
                let jobs: Vec<Value> = (0..40).map(|i| job(i, "t", "failure")).collect();
                json!({ "items": jobs })
            }
            _ => json!({ "text": "x".repeat(4096), "truncated": true }),
        })
    });
    s.press(&mut host, "enter");
    assert_eq!(names(&mut host).len(), 4, "the jobs and three logs");
    assert!(s.state.to_string().len() < 14_000);
    has(&s.text(&mut host), &["3 of 40 failing jobs"]);
}

#[test]
fn keys_open_copy_and_filter() {
    let mut host = start();
    let mut s = open(&mut host, FAILING);
    let url = "https://github.com/o/demo/actions/runs/50298346094";
    assert_eq!(s.press(&mut host, "o")["open_url"], url);
    assert_eq!(s.press(&mut host, "y")["copy"], url);
    let to_pr = s.press(&mut host, "V");
    let jump = json!({ "tab": "page:github:prs", "query": "repo:o/demo number:12" });
    assert_eq!(to_pr["open_tab"], jump);
    assert_eq!(s.press(&mut host, "f")["query"], "is:failing");
    s.focus("8");
    let none = s.press(&mut host, "V");
    assert_eq!(none["notify"], "the run has no open pull request");

    let mut view = s.view();
    view.model["query"] = json!("is:failing project:demo");
    let all = host.command("failing", Value::Null, view);
    assert_eq!(all, json!({ "query": "project:demo" }));
}

#[test]
fn rerun_takes_only_runs_with_failed_jobs() {
    let mut host = start();
    let mut s = open(&mut host, FAILING);
    let effects = s.press(&mut host, "R");
    assert_eq!(effects["action"], "rerun");
    assert_eq!(effects["rows"], json!(["50298346094"]));
    assert_eq!(names(&mut host), [""; 0], "nothing runs before the answer");
    let spec = &host.declaration().tabs[TAB]["actions"]["rerun"];
    assert_eq!(spec["confirm"], "always");

    s.focus("8");
    let refused = s.press(&mut host, "R");
    assert_eq!(refused["notify"], "cannot re-run CI: it has no failed job");
    s.focus("9");
    let refused = s.press(&mut host, "R");
    assert!(refused["notify"].as_str().unwrap().contains("not ended"));

    // Of a selection, those that can.
    let ids = ["50298346094", "8", "4"].map(String::from);
    let rows = s.action_input(&ids);
    host.action(TAB, "rerun", rows, Value::Null).unwrap();
    assert_eq!(
        host.take_calls(),
        [
            (
                "ci.rerun_failed".to_owned(),
                json!({ "repo": "o/demo", "run": FAILING })
            ),
            (
                "ci.rerun_failed".to_owned(),
                json!({ "repo": "o/demo", "run": 4 })
            ),
        ]
    );
    let rows = s.action_input(&["8".to_owned()]);
    let err = host.action(TAB, "rerun", rows, Value::Null).unwrap_err();
    assert_eq!(err.code, "bad_request");
    assert_eq!(names(&mut host), [""; 0]);
}

#[test]
fn the_desktop_loads_the_jobs_with_a_button() {
    let mut host = start();
    let mut s = Screen::open(&mut host, TAB, Surface::Gui);
    let tree = s.render(&mut host).to_string();
    has(
        &tree,
        &[
            "Show failing jobs",
            "Re-run failed jobs",
            "Go to pull request",
        ],
    );
    let rows = s.action_input(&[FAILING.to_string()]);
    let value = host.action(TAB, "details", rows, Value::Null).unwrap();
    let result = json!({ "action": "details", "ok": true, "dry_run": false, "value": value });
    let effects = host.action_result(s.view(), result);
    s.apply(&effects);
    let tree = s.render(&mut host).to_string();
    has(&tree, &["test linux", "error: exit 101"]);
    assert!(!tree.contains("Show failing jobs"), "they are shown");
}

#[test]
fn empty_pages_say_what_to_do() {
    let mut host = start();
    let s = Screen::with_rows(&host, TAB, Surface::Tui, &[]);
    has(
        &s.text(&mut host),
        &["no workflow runs: push a branch of a project that uses GitHub Actions"],
    );
}

#[test]
fn every_state_draws() {
    check_every_state(&mut start(), TAB);
}

#[test]
fn a_narrow_terminal_keeps_what_matters() {
    let mut host = start();
    let mut s = open(&mut host, FAILING);
    s.size = (80, 24);
    s.press(&mut host, "enter");
    has(
        &s.text(&mut host),
        &["✘ failure", "demo", "fix/login", "error: exit 101"],
    );
}

#[test]
fn a_phone_shows_the_failing_jobs_of_a_run() {
    let mut host = start();
    let mut s = Screen::open(&mut host, TAB, Surface::Mobile);
    let list = s.render(&mut host).to_string();
    has(&list, &[r#""type":"cards""#, "could not refresh o/gone"]);
    assert_eq!(s.tap(&mut host, "Failing")["query"], "is:failing");

    s.focus(&FAILING.to_string());
    s.press(&mut host, "enter");
    let jobs = s.render(&mut host).to_string();
    // The names of three jobs are wider than a phone; each job says its own.
    has(
        &jobs,
        &[
            "PR #12",
            "Job 1",
            "Job 2",
            "test linux: failure",
            "exit 101",
        ],
    );
    s.state["page"] = json!(2);
    has(
        &s.render(&mut host).to_string(),
        &["no log: it has expired"],
    );

    let rerun = s.tap(&mut host, "Re-run failed jobs…");
    let sent = json!({ "action": "rerun", "rows": [FAILING.to_string()] });
    assert_eq!(rerun, sent, "always confirmed");
    let jump = s.tap(&mut host, "Go to pull request");
    assert_eq!(jump["open_tab"]["query"], "repo:o/demo number:12");
    let url = "https://github.com/o/demo/actions/runs/50298346094";
    assert_eq!(s.tap(&mut host, "Copy URL")["copy"], url);

    s.state["run"]["seen"] = json!("2026-12-18T12:00:00Z");
    has(
        &s.render(&mut host).to_string(),
        &["show its jobs again", "Show failing jobs"],
    );
    assert_eq!(s.tap(&mut host, "Show failing jobs")["action"], "details");
    s.tap(&mut host, "Back");
    assert_eq!(s.render(&mut host).to_string(), list);

    s.select(&["50298346094", "4"]);
    let rerun = s.tap(&mut host, "Re-run failed jobs… (2)");
    assert_eq!(rerun, json!({ "action": "rerun" }), "of the selected");
}

/// A text such as `enter loads it` or `o opens` is of no use without keys.
#[test]
fn a_phone_names_no_keys() {
    let mut host = start();
    host.set_primitives(|name, args| match name {
        "ci.jobs" => Ok(json!({ "items": [] })),
        _ => primitives(name, args),
    });
    let mut s = Screen::open(&mut host, TAB, Surface::Mobile);
    s.state = json!({ "detail": true });
    let before = s.render(&mut host).to_string();
    has(&before, &["not loaded yet"]);
    s.press(&mut host, "enter");
    let none = s.render(&mut host).to_string();
    has(&none, &["the run on GitHub says why"]);
    s = Screen::open(&mut host, TAB, Surface::Mobile);
    s.query = "is:failing branch:nowhere".into();
    let empty = s.render(&mut host).to_string();
    has(&empty, &["untick Failing"]);
    for tree in [before, none, empty] {
        for key in ["enter ", "o opens", "(f:"] {
            assert!(!tree.contains(key), "`{key}` in {tree}");
        }
    }
}
