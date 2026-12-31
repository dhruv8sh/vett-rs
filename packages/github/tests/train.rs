//! The merge train over a fake host and a temporary directory: its order and file, what is
//! ready, its actions and keys, and both surfaces' views.

#![allow(
    clippy::needless_pass_by_value,
    clippy::unnecessary_wraps,
    reason = "fixtures read better with owned json! values and the host's signature"
)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Call, Error, Surface};

/// What GitHub answers, for the test to change.
type Forge = Arc<Mutex<Value>>;

fn pr(repo: &str, n: u64, extra: Value) -> Value {
    let mut pr = json!({
        "repo": repo, "number": n, "title": format!("Change {n}"), "author": "me",
        "state": "open", "draft": false, "head_ref": format!("b{n}"), "base_ref": "main",
        "url": format!("https://github.com/{repo}/pull/{n}"),
        "updated_at": "2026-12-18T12:00:00Z", "mergeable": "mergeable", "labels": [],
        "ci_status": { "state": "success", "total": 3, "pending": 0, "failed": [] },
        "review_status": { "status": "approved", "approved_by": ["alice"] },
    });
    pr.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    pr
}

/// `o/a` with 1, 2 and 3, and `o/b` with 7.
fn forge() -> Forge {
    Arc::new(Mutex::new(json!({
        "o/a": { "items": [
            pr("o/a", 1, json!({})),
            pr("o/a", 2, json!({ "ci_status": { "state": "pending", "total": 3, "pending": 2 } })),
            pr("o/a", 3, json!({ "draft": true })),
        ] },
        "o/b": { "items": [pr("o/b", 7, json!({ "mergeable": "unknown" }))] },
        "merge": { "checks": [{ "name": "checks", "status": "ok", "detail": "3 green" }] },
    })))
}

fn host(dir: &Path, forge: &Forge) -> FakeHost {
    let forge = forge.clone();
    FakeHost::start(
        vett_pkg_github::package_in(Some(dir.to_owned())),
        move |name, args| {
            let forge = forge.lock().unwrap();
            Ok(match name {
                "project.list" => json!([
                    { "repo": "o/a", "name": "a", "default_branch": "main" },
                    { "repo": "o/b", "name": "b", "default_branch": "main" },
                ]),
                "pr.list" => match args["projects"].as_str() {
                    Some(repo) => match forge[repo]["error"].as_str() {
                        Some(why) => return Err(Error::failed(why)),
                        None => forge[repo].clone(),
                    },
                    None => {
                        json!({ "items": [&forge["o/a"]["items"][0], &forge["o/a"]["items"][1]] })
                    }
                },
                "pr.merge" => forge["merge"].clone(),
                "setting.list" => json!({ "settings": [
                    { "key": "pr.merge_method", "value": forge["method"] },
                ] }),
                other => panic!("unexpected primitive {other}"),
            })
        },
    )
}

fn row(id: &str) -> Value {
    let (repo, n) = id.split_once('#').unwrap();
    let url = format!("https://github.com/{repo}/pull/{n}");
    json!({ "id": id, "repo": repo, "number": n.parse::<u64>().unwrap(), "title": format!("Change {n}"), "url": url })
}

/// Puts `ids` in the train as the Pull requests page does, one after the other.
fn add(h: &mut FakeHost, ids: &[&str]) {
    for id in ids {
        h.action("prs", "train", vec![row(id)], Value::Null)
            .unwrap();
    }
    h.take_calls();
}

const ALL: [&str; 4] = ["o/a#1", "o/a#2", "o/a#3", "o/b#7"];

fn ids(h: &mut FakeHost) -> Vec<String> {
    h.source("train")
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect()
}

fn dry(h: &mut FakeHost, tab: &str, action: &str, rows: Vec<Value>) -> Result<Value, Error> {
    h.request(Call::Action {
        tab: tab.into(),
        action: action.into(),
        rows,
        args: Value::Null,
        dry_run: true,
    })
}

fn file(dir: &Path) -> std::path::PathBuf {
    dir.join("train.json")
}

#[test]
fn rows_say_what_each_waits_for_one_train_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = host(dir.path(), &forge());
    add(&mut h, &["o/a#1", "o/b#7", "o/a#2", "o/a#3"]);
    let rows = h.source("train");
    let calls: Vec<Value> = h
        .take_calls()
        .into_iter()
        .filter(|(name, _)| name == "pr.list")
        .map(|(_, args)| args)
        .collect();
    assert_eq!(calls.len(), 2, "one a repository");
    assert!(
        calls
            .contains(&json!({ "scope": "all", "projects": "o/a", "state": "open", "limit": 500 }))
    );
    let seen: Vec<_> = rows
        .iter()
        .map(|r| {
            (
                r["id"].as_str().unwrap(),
                r["place"].as_str().unwrap(),
                r["state"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        seen,
        [
            ("o/a#1", "next", "✔ ready"),
            ("o/a#2", "2", "● CI"),
            ("o/a#3", "3", "draft"),
            ("o/b#7", "next", "conflicts unknown"),
        ]
    );
    assert_eq!(rows[0]["project"], "a");
    assert_eq!(
        (&rows[0]["ready"], &rows[3]["ready"]),
        (&json!(true), &json!(false))
    );
    assert_eq!(rows[1]["why"], "checks are running (2 of 3)");
}

#[test]
fn every_reason_github_reports_is_shown() {
    let dir = tempfile::tempdir().unwrap();
    let f = forge();
    f.lock().unwrap()["o/a"] = json!({ "items": [
        pr("o/a", 1, json!({
            "draft": true, "mergeable": "conflicting",
            "ci_status": { "state": "failure", "failed": [
                { "name": "lint", "url": null }, { "name": "test", "url": "https://ci/2" },
            ] },
            "review_status": { "status": "changes_requested", "changes_requested_by": ["bob"] },
        })),
        pr("o/a", 2, json!({ "review_status": { "status": "pending", "pending_from": ["cy"] } })),
        // Nothing against it, and nothing for it either.
        pr("o/a", 3, json!({ "ci_status": null, "review_status": null })),
    ] });
    let mut h = host(dir.path(), &f);
    add(&mut h, &["o/a#1", "o/a#2", "o/a#3"]);
    let rows = h.source("train");
    assert_eq!(rows[0]["state"], "draft · conflict · ✘ CI · ✘ review");
    assert_eq!(
        rows[0]["why"],
        "it is a draft; it conflicts with main; failing checks: lint, test; \
         changes requested by bob"
    );
    assert_eq!(rows[0]["failed_url"], "https://ci/2");
    assert_eq!(rows[1]["why"], "it waits for a review by cy");
    assert_eq!(rows[2]["state"], "✔ ready, no checks, no review");
}

#[test]
fn a_wrong_order_in_a_stack_is_a_warning() {
    let dir = tempfile::tempdir().unwrap();
    let f = forge();
    f.lock().unwrap()["o/a"] = json!({ "items": [
        pr("o/a", 1, json!({})),
        pr("o/a", 2, json!({ "base_ref": "b1" })),
        // A fork's `main`: nothing is built on it.
        pr("o/a", 3, json!({ "head_ref": "main" })),
    ] });
    let mut h = host(dir.path(), &f);
    add(&mut h, &["o/a#2"]);
    let rows = h.source("train");
    assert_eq!(rows[0]["state"], "needs #1 first");
    assert_eq!(
        rows[0]["why"],
        "it is built on #1, which is not in the train"
    );
    assert_eq!(rows[0]["ready"], false);
    add(&mut h, &["o/a#1"]);
    let rows = h.source("train");
    assert_eq!(
        rows[0]["why"],
        "it is built on #1, which comes after it here"
    );
    assert_eq!(rows[1]["state"], "✔ ready");
    h.action("train", "up", vec![rows[1].clone()], Value::Null)
        .unwrap();
    let rows = h.source("train");
    assert_eq!(rows[1]["id"], "o/a#2");
    assert_eq!(
        (&rows[1]["misplaced"], &rows[1]["ready"]),
        (&json!(false), &json!(true))
    );

    // The same names, but #1 comes from a fork.
    f.lock().unwrap()["o/a"] = json!({ "items": [
        pr("o/a", 1, json!({ "cross_repository": true })),
        pr("o/a", 2, json!({ "base_ref": "b1" })),
    ] });
    h.action("train", "remove", vec![rows[0].clone()], Value::Null)
        .unwrap();
    // A change of the order shows with the list it had; the next refresh asks again.
    h.source("train");
    let rows = h.source("train");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["state"], "✔ ready");
}

#[test]
fn the_order_changes_within_a_repository_and_survives_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let f = forge();
    {
        let mut h = host(dir.path(), &f);
        add(&mut h, &["o/a#1", "o/b#7", "o/a#2", "o/a#3"]);
        ids(&mut h);
        h.take_calls();
        // Over the other repository's.
        h.action("train", "up", vec![row("o/a#2")], Value::Null)
            .unwrap();
        assert_eq!(ids(&mut h), ["o/a#2", "o/a#1", "o/a#3", "o/b#7"]);
        assert!(
            h.take_calls().iter().all(|(name, _)| name != "pr.list"),
            "moving asks GitHub nothing"
        );
        ids(&mut h);
        assert!(
            h.take_calls().iter().any(|(name, _)| name == "pr.list"),
            "a reload does"
        );
        h.action("train", "down", vec![row("o/a#2")], Value::Null)
            .unwrap();
        h.action("train", "down", vec![row("o/a#2")], Value::Null)
            .unwrap();
        for (id, way) in [("o/a#1", "up"), ("o/a#2", "down"), ("o/b#7", "up")] {
            let e = h.action("train", way, vec![row(id)], Value::Null);
            assert!(e.unwrap_err().message.contains("already"), "{id} {way}");
        }
    }
    let mut h = host(dir.path(), &f);
    assert_eq!(ids(&mut h), ["o/a#1", "o/a#3", "o/a#2", "o/b#7"]);
    h.action(
        "train",
        "remove",
        vec![row("o/a#1"), row("o/b#7")],
        Value::Null,
    )
    .unwrap();
    assert_eq!(ids(&mut h), ["o/a#3", "o/a#2"]);
    let left: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(left, ["train.json"], "nothing half-written stays");
}

#[test]
fn adding_from_the_pull_requests_page() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = host(dir.path(), &forge());
    let mut s = Screen::open(&mut h, "prs", Surface::Tui);
    s.select(&["o/a#2", "o/a#1"]);
    let pressed = s.press(&mut h, "T");
    assert_eq!(pressed["action"], "train");
    let rows = s.action_input(&s.action_rows());
    h.take_calls();
    dry(&mut h, "prs", "train", rows.clone()).unwrap();
    assert!(!file(dir.path()).exists());
    assert_eq!(h.take_calls(), Vec::new());
    h.action("prs", "train", rows.clone(), Value::Null).unwrap();
    let calls = h.take_calls();
    assert_eq!(calls.len(), 1, "only the page is refreshed: {calls:?}");
    assert!(calls[0].1.to_string().contains("train"));
    let e = h.action("prs", "train", rows, Value::Null).unwrap_err();
    assert_eq!(e.message, "already in the merge train");
    assert_eq!(ids(&mut h), ["o/a#1", "o/a#2"]);
}

#[test]
fn a_dry_run_and_loading_write_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let f = forge();
    let mut h = host(dir.path(), &f);
    add(&mut h, &ALL);
    f.lock().unwrap()["o/a"]["items"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    let before = fs::read(file(dir.path())).unwrap();
    let modified = || fs::metadata(file(dir.path())).unwrap().modified().unwrap();
    let then = modified();
    let rows = h.source("train");
    h.summary("train", &rows);
    for (action, id) in [("up", "o/a#3"), ("down", "o/a#2"), ("remove", "o/a#2")] {
        dry(&mut h, "train", action, vec![row(id)]).unwrap();
    }
    assert_eq!(fs::read(file(dir.path())).unwrap(), before);
    assert_eq!(modified(), then);
}

#[test]
fn merged_and_closed_ones_leave_but_unloaded_ones_stay() {
    let dir = tempfile::tempdir().unwrap();
    let f = forge();
    let mut h = host(dir.path(), &f);
    add(&mut h, &ALL);
    // o/a#1 was merged on GitHub; o/b does not load.
    f.lock().unwrap()["o/a"]["items"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    f.lock().unwrap()["o/b"] = json!({ "error": "HTTP 502" });
    let rows = h.source("train");
    assert_eq!(rows.len(), 3);
    assert_eq!(
        (&rows[0]["id"], &rows[0]["place"]),
        (&json!("o/a#2"), &json!("next"))
    );
    assert_eq!(rows[2]["title"], "Change 7", "as it was when added");
    assert_eq!(rows[2]["state"], "not loaded");
    assert_eq!(rows[2]["why"], "GitHub did not answer: HTTP 502");
    // The one that left does not count as a neighbour.
    let e = h.action("train", "up", vec![row("o/a#2")], Value::Null);
    assert!(e.unwrap_err().message.contains("already first"));

    // A warning about the repository, and a list that was cut off.
    f.lock().unwrap()["o/b"] = json!({ "items": [], "warnings": [
        { "repo": "o/b", "code": "unavailable", "message": "rate limited" },
    ] });
    let many: Vec<Value> = (100..600).map(|n| pr("o/a", n, json!({}))).collect();
    f.lock().unwrap()["o/a"] = json!({ "items": many });
    let rows = h.source("train");
    assert_eq!(rows.len(), 4, "{rows:#?}");
    assert!(rows.iter().all(|r| r["unloaded"] == true));
    assert_eq!(rows[3]["why"], "GitHub did not answer: rate limited");

    // Only the board is missing: the list is whole.
    f.lock().unwrap()["o/b"] = json!({ "items": [], "warnings": [
        { "repo": "o/b", "code": "unavailable", "message": "no board", "board": true },
    ] });
    assert_eq!(h.source("train").len(), 3);
}

#[test]
fn a_damaged_file_is_kept_aside_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(file(dir.path()), "{ \"prs\": [").unwrap();
    let mut h = host(dir.path(), &forge());
    let mut s = Screen::open(&mut h, "train", Surface::Tui);
    s.size = (80, 24);
    assert!(s.text(&mut h).contains("could not be read"));
    assert_eq!(
        fs::read_to_string(file(dir.path())).unwrap(),
        "{ \"prs\": ["
    );
    add(&mut h, &["o/a#1"]);
    assert_eq!(ids(&mut h), ["o/a#1"]);
    assert_eq!(
        fs::read_to_string(dir.path().join("train.json.bad")).unwrap(),
        "{ \"prs\": ["
    );
    // What can be read of it stays.
    fs::write(
        file(dir.path()),
        json!({ "prs": [row("o/a#2"), { "repo": 1 }, row("o/a#2")] }).to_string(),
    )
    .unwrap();
    assert_eq!(ids(&mut h), ["o/a#2"]);
}

#[test]
fn merging_takes_the_first_only_and_the_next_moves_up() {
    let dir = tempfile::tempdir().unwrap();
    let f = forge();
    let mut h = host(dir.path(), &f);
    add(&mut h, &ALL);
    let rows = h.source("train");
    h.take_calls();

    // Refused before pr.merge is asked: not the first, or not ready.
    let e = dry(&mut h, "train", "merge", vec![rows[1].clone()]).unwrap_err();
    assert_eq!(e.message, "o/a#1 comes before o/a#2 in the merge train");
    let e = h.action("train", "merge", vec![rows[3].clone()], Value::Null);
    assert!(e.unwrap_err().message.contains("o/b#7 is not ready"));
    assert_eq!(h.take_calls(), Vec::new());

    // The preview, as vett answers it, with what GitHub says now.
    let preview = |status: &str| {
        json!({ "dry_run": true, "preview": { "checks": [
            { "name": "threads", "status": status, "detail": "2 unresolved review thread(s)" },
        ] } })
    };
    f.lock().unwrap()["merge"] = preview("blocked");
    let e = dry(&mut h, "train", "merge", vec![rows[0].clone()]).unwrap_err();
    assert_eq!(
        e.message,
        "o/a#1 cannot be merged yet: threads: 2 unresolved review thread(s)"
    );
    f.lock().unwrap()["merge"] = preview("ok");
    dry(&mut h, "train", "merge", vec![rows[0].clone()]).unwrap();
    assert_eq!(ids(&mut h).len(), 4, "a dry run merges nothing");
    h.take_calls();

    f.lock().unwrap()["merge"] = json!({ "number": 1, "dry_run": false });
    h.action("train", "merge", vec![rows[0].clone()], Value::Null)
        .unwrap();
    assert_eq!(
        h.take_calls(),
        [
            ("setting.list".to_owned(), json!({ "project": "a" })),
            (
                "pr.merge".to_owned(),
                json!({
                    "repo": "o/a", "number": 1, "method": "squash", "stack": false,
                    "force": false,
                })
            )
        ]
    );
    // GitHub may still list it for a moment; what is next shows as GitHub reports it.
    f.lock().unwrap()["o/a"]["items"][1]["mergeable"] = json!("unknown");
    let rows = h.source("train");
    assert_eq!(
        (&rows[0]["id"], &rows[0]["place"]),
        (&json!("o/a#2"), &json!("next"))
    );
    assert_eq!(rows[0]["state"], "● CI · conflicts unknown");
}

#[test]
fn a_failed_merge_leaves_the_train_as_it_was() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = host(dir.path(), &forge());
    add(&mut h, &ALL);
    let rows = h.source("train");
    h.set_primitives(|_, _| Err(Error::new("refused", "not merging o/a#1")));
    let e = h.action("train", "merge", vec![rows[0].clone()], Value::Null);
    assert_eq!(e.unwrap_err().message, "not merging o/a#1");
    let saved = fs::read_to_string(file(dir.path())).unwrap();
    assert_eq!(saved.matches("\"number\"").count(), 4);
}

#[test]
fn keys_and_the_terminal_view() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = host(dir.path(), &forge());
    add(&mut h, &ALL);
    let mut s = Screen::open(&mut h, "train", Surface::Tui);
    s.size = (80, 24);
    let text = s.text(&mut h);
    for w in [
        "✔ o/a#1 is ready: M merges it into main",
        "● o/b#7 is next: GitHub has not worked out",
        "Ready to merge 1",
        "Change 1",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }

    // The first of the highlighted row's train, whichever row that is.
    for id in ["o/a#1", "o/a#3"] {
        s.focus(id);
        let merge = s.press(&mut h, "M");
        assert_eq!(
            (&merge["action"], &merge["rows"]),
            (&json!("merge"), &json!(["o/a#1"]))
        );
    }
    s.focus("o/b#7");
    let merge = s.press(&mut h, "M");
    assert!(merge.get("action").is_none());
    assert!(
        merge["notify"]
            .as_str()
            .unwrap()
            .starts_with("o/b#7 is next, but")
    );

    s.focus("o/a#2");
    // A selection elsewhere does not move.
    s.select(&["o/a#1", "o/a#3"]);
    for (key, action) in [("K", "up"), ("J", "down")] {
        let e = s.press(&mut h, key);
        assert_eq!(
            (&e["action"], &e["rows"]),
            (&json!(action), &json!(["o/a#2"]))
        );
    }
    let e = s.press(&mut h, "x");
    assert_eq!(
        (&e["action"], &e["rows"]),
        (&json!("remove"), &json!(["o/a#1", "o/a#3"]))
    );
    s.select(&[]);
    s.focus("o/a#1");
    assert_eq!(s.press(&mut h, "K")["notify"], "o/a#1 is already first");
    s.focus("o/a#3");
    assert_eq!(s.press(&mut h, "J")["notify"], "o/a#3 is already last");
    let url = "https://github.com/o/a/pull/3";
    assert_eq!(s.press(&mut h, "o")["open_url"], url);
    assert_eq!(s.press(&mut h, "y")["copy"], url);

    s.press(&mut h, "enter");
    let text = s.text(&mut h);
    for w in ["PR o/a#3", "it is a draft", "3 of 3", "b3 → main"] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    s.press(&mut h, "esc");
    assert_eq!(s.state["detail"], false);
    assert_eq!(s.press(&mut h, "esc"), json!({ "pass": true }));
    s.press(&mut h, "v");
    assert_eq!(s.state["detail"], true);
}

#[test]
fn the_desktop_has_buttons_for_what_applies() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = host(dir.path(), &forge());
    let mut s = Screen::open(&mut h, "train", Surface::Gui);
    let tree = s.render(&mut h).to_string();
    assert!(
        tree.contains("T on the Pull requests page adds to it"),
        "{tree}"
    );
    assert!(tree.contains("Add pull requests…"));
    add(&mut h, &ALL);
    s = Screen::open(&mut h, "train", Surface::Gui);
    let tree = s.render(&mut h).to_string();
    assert!(
        tree.contains("Merge #1…") && tree.contains("Move down"),
        "{tree}"
    );
    assert!(!tree.contains("Move up"));
    s.focus("o/b#7");
    let tree = s.render(&mut h).to_string();
    for w in ["Merge #", "Move up", "Move down"] {
        assert!(!tree.contains(w), "`{w}`: {tree}");
    }
}

/// Nothing but the person's key merges: no events are heard, and loading only reads.
#[test]
fn vett_never_merges_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = host(dir.path(), &forge());
    add(&mut h, &ALL);
    assert_eq!(h.declaration().events, Vec::<String>::new());
    assert_eq!(
        h.declaration().tabs["train"]["actions"]["merge"]["confirm"],
        "always"
    );
    let mut s = Screen::open(&mut h, "train", Surface::Tui);
    s.render(&mut h);
    s.press(&mut h, "M");
    assert!(h.take_calls().iter().all(|(name, _)| name != "pr.merge"));
}

#[test]
fn every_state_draws_on_both_surfaces() {
    let dir = tempfile::tempdir().unwrap();
    let f = forge();
    let mut h = host(dir.path(), &f);
    add(&mut h, &ALL);
    check_every_state(&mut h, "train");
    f.lock().unwrap()["o/a"] = json!({ "error": "HTTP 502" });
    check_every_state(&mut h, "train");
}

#[test]
fn a_phone_orders_the_train_and_asks_before_merging() {
    let dir = tempfile::tempdir().unwrap();
    let mut h = host(dir.path(), &forge());
    let s = Screen::open(&mut h, "train", Surface::Mobile);
    let empty = s.render(&mut h).to_string();
    assert!(
        empty.contains("train is empty") && !empty.contains("T on"),
        "{empty}"
    );
    add(&mut h, &ALL);
    let mut s = Screen::open(&mut h, "train", Surface::Mobile);
    let list = s.render(&mut h).to_string();
    assert!(list.contains("o/a#1 is ready to merge into main"), "{list}");
    let jump = s.tap(&mut h, "Add pull requests…");
    assert_eq!(jump["open_tab"], "page:github:prs");

    s.focus("o/a#2");
    s.press(&mut h, "enter");
    let detail = s.render(&mut h).to_string();
    for w in ["o/a#2", "Change 2", "2 of 3", "checks are running"] {
        assert!(detail.contains(w), "`{w}` in {detail}");
    }
    h.take_calls();
    // Only asks: the action is always confirmed.
    assert_eq!(
        s.tap(&mut h, "Merge #1…"),
        json!({ "action": "merge", "rows": ["o/a#1"] })
    );
    assert_eq!(h.take_calls(), []);
    // The open one, whatever is selected.
    s.select(&["o/a#1"]);
    for (label, action) in [
        ("Move up", "up"),
        ("Move down", "down"),
        ("Remove from the train", "remove"),
    ] {
        let sent = s.tap(&mut h, label);
        assert_eq!(sent, json!({ "action": action, "rows": ["o/a#2"] }));
    }
    assert_eq!(
        s.tap(&mut h, "Copy URL")["copy"],
        "https://github.com/o/a/pull/2"
    );
    s.tap(&mut h, "Back");
    assert_eq!(
        s.tap(&mut h, "Remove from the train (1)"),
        json!({ "action": "remove" })
    );
    s.select(&[]);
    assert_eq!(s.render(&mut h).to_string(), list);
}

/// A release pull request (`main` into `production`) is not under everything that goes into
/// `main`.
#[test]
fn an_open_release_pull_request_blocks_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let f = forge();
    let mut h = host(dir.path(), &f);
    add(&mut h, &ALL);
    let release = pr(
        "o/a",
        9,
        json!({ "head_ref": "main", "base_ref": "production" }),
    );
    let mut state = f.lock().unwrap();
    state["o/a"]["items"].as_array_mut().unwrap().push(release);
    drop(state);
    let rows = h.source("train");
    assert_eq!(rows[0]["id"], "o/a#1");
    assert_eq!(
        (&rows[0]["ready"], &rows[0]["misplaced"]),
        (&json!(true), &json!(false))
    );
}

#[test]
fn the_train_merges_as_the_project_is_set_to() {
    let dir = tempfile::tempdir().unwrap();
    let f = forge();
    let mut h = host(dir.path(), &f);
    add(&mut h, &ALL);
    f.lock().unwrap()["method"] = json!("rebase");
    let rows = h.source("train");
    h.take_calls();
    h.action("train", "merge", rows[..1].to_vec(), json!({}))
        .unwrap();
    let calls = h.take_calls();
    let merge = calls.iter().find(|(name, _)| name == "pr.merge").unwrap();
    assert_eq!(merge.1["method"], "rebase");
}
