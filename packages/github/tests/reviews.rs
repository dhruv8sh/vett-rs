//! The reviews package over real pipes: rows, actions, keys, and widget trees drawn by the
//! real renderers.

use serde_json::{Value, json};
use vett_pkg_github::{DRAFTS, REQUESTS, RUNS, Reviews};
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Error, Surface};

fn comment(path: &str, line: u32, severity: &str, body: &str, included: bool) -> Value {
    json!({ "path": path, "line": line, "side": "RIGHT", "severity": severity, "body": body,
            "included": included })
}

fn run(id: &str, number: u64, state: &str) -> Value {
    json!({
        "id": id, "short_id": &id[..4], "project": "demo", "project_id": "p1", "repo": "o/demo",
        "number": number, "title": "Fix flaky login", "author": "alice",
        "url": format!("https://github.com/o/demo/pull/{number}"),
        "effort": "high", "model": null, "state": state, "reason": null,
        "queued_at": "2026-12-19T10:00:00Z", "started_at": "2026-12-19T10:01:00Z",
        "finished_at": null, "posted_at": null, "draft": null, "cost_usd": 1.5,
        "guide": { "path": "REVIEW.md" },
    })
}

fn drafted() -> Value {
    let mut r = run("r300aaaa", 5, "drafted");
    r["draft"] = json!({
        "verdict": "request_changes",
        "summary": "Needs a test",
        "comments": [
            comment("a.rs", 3, "major", "x", true),
            comment("b.rs", 9, "nit", "y", false),
        ],
    });
    r
}

fn second_draft() -> Value {
    let mut r = run("r303aaaa", 11, "drafted");
    r["draft"] = json!({ "verdict": "approve", "summary": "Good to go", "comments": [] });
    r
}

fn failed() -> Value {
    let mut r = run("r301aaaa", 6, "failed");
    r["reason"] = json!("agent crashed");
    r
}

fn request(number: u64, run: Option<(&str, &str)>) -> Value {
    json!({
        "project": "demo", "project_id": "p1", "repo": "o/demo", "number": number,
        "title": format!("Change {number}"), "author": "alice",
        "url": format!("https://github.com/o/demo/pull/{number}"),
        "base_ref": "main", "head_ref": format!("feat-{number}"), "head_sha": "abc",
        "updated_at": "2026-12-18T12:00:00Z", "is_draft": false, "milestone": null,
        "labels": ["bug"],
        "review": run.map(|(id, state)| json!({ "id": id, "short_id": &id[..4], "state": state })),
        "mergeable": if number == 5 { "conflicting" } else { "mergeable" },
        "ci_status": if number == 5 {
            json!({ "state": "failure", "failed": [
                { "name": "lint", "detail": "" },
                { "name": "test", "detail": "2 failed", "url": "https://ci/2" },
            ] })
        } else {
            json!({ "state": "success" })
        },
    })
}

#[allow(clippy::unnecessary_wraps, reason = "the fake host's signature")]
fn primitives(name: &str, args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "review.requests" => json!({ "items": [
            request(5, Some(("r300aaaa", "drafted"))),
            request(6, Some(("r301aaaa", "failed"))),
            request(7, None),
            // Older than the list: fetched by itself.
            request(8, Some(("r100aaaa", "posted"))),
        ] }),
        "review.list" => {
            let mut all = vec![
                drafted(),
                failed(),
                run("r302aaaa", 9, "running"),
                second_draft(),
            ];
            match args["state"].as_str() {
                Some(state) => all.retain(|r| r["state"] == state),
                // Too old for the runs' list.
                None => all.truncate(3),
            }
            all.into()
        }
        "review.get" => match args["key"].as_str() {
            Some("r100aaaa") => {
                let mut r = drafted();
                r["state"] = json!("posted");
                r
            }
            _ => drafted(),
        },
        _ => json!({ "ran": name }),
    })
}

fn start() -> FakeHost {
    FakeHost::start(Reviews::default(), primitives)
}

fn has(screen: &str, wanted: &[&str]) {
    for w in wanted {
        assert!(screen.contains(w), "`{w}` not on screen:\n{screen}");
    }
}

fn calls(host: &mut FakeHost) -> Vec<(String, Value)> {
    host.take_calls()
}

#[test]
fn rows_carry_the_run_of_each_request() {
    let mut host = start();
    let rows = host.source(REQUESTS);
    assert_eq!(rows[0]["id"], "o/demo#5");
    assert_eq!(rows[0]["checks"], "conflict ✘ CI");
    assert_eq!(rows[0]["review"], "r300 drafted");
    assert_eq!(rows[0]["run_verdict"], "request_changes");
    assert_eq!(
        rows[0]["run_comments"],
        json!([
            "**will post** · a.rs:3 major: x",
            "**skipped** · b.rs:9 nit: y"
        ])
    );
    assert_eq!(rows[1]["run_reason"], "agent crashed");
    assert!(rows[2].get("run").is_none());
    assert_eq!(rows[2]["review"], "");
    assert_eq!(rows[3]["run_comments"][0], "**posted** · a.rs:3 major: x");
    let names: Vec<String> = calls(&mut host).into_iter().map(|c| c.0).collect();
    assert_eq!(names, ["review.requests", "review.list", "review.get"]);

    let runs = host.source(RUNS);
    assert_eq!(runs[0]["comments"], 2);
    assert_eq!(runs[0]["included"], json!(["a.rs:3 major: x"]));
    assert_eq!(runs[0]["note"], "Fix flaky login");
    assert_eq!(runs[0]["when"], "2026-12-19T10:01:00Z");
    assert_eq!(runs[1]["note"], "agent crashed");
    assert_eq!(runs[0]["priority"], "normal");
}

#[test]
fn enter_shows_the_run_in_place_and_v_the_status() {
    let mut host = start();
    let mut s = Screen::open(&mut host, REQUESTS, Surface::Tui);
    let text = s.text(&mut host);
    has(&text, &["Reviews (4)", "o/demo#5", "CI failing 1"]);
    assert!(!text.contains("PR status"), "closed at first:\n{text}");

    s.press(&mut host, "enter");
    let text = s.text(&mut host);
    has(
        &text,
        &[
            "Review r300 · o/demo#5",
            "drafted",
            "request_changes",
            "Needs a test",
            "draft comments (2)",
            "will post",
            "skipped",
            "$1.50",
        ],
    );
    s.press(&mut host, "v");
    has(
        &s.text(&mut host),
        &["PR status: o/demo#5", "merge conflicts", "feat-5 → main"],
    );
    s.press(&mut host, "enter");
    has(&s.text(&mut host), &["Review r300"]);
    s.press(&mut host, "enter");
    assert!(!s.text(&mut host).contains("Review r300 ·"));

    // A failed run shows why; a PR without a run shows its status.
    s.focus("o/demo#6");
    s.press(&mut host, "enter");
    has(&s.text(&mut host), &["agent crashed"]);
    s.focus("o/demo#7");
    has(&s.text(&mut host), &["PR status: o/demo#7"]);
    s.press(&mut host, "enter");
    assert!(!s.text(&mut host).contains("PR status"));
    s.press(&mut host, "v");
    has(&s.text(&mut host), &["PR status: o/demo#7"]);
    s.press(&mut host, "esc");
    assert_eq!(s.state["detail"], false);
}

#[test]
fn p_posts_the_drafted_runs_or_says_why_not() {
    let mut host = start();
    let mut s = Screen::open(&mut host, REQUESTS, Surface::Tui);
    let e = s.press(&mut host, "P");
    assert_eq!(
        (&e["action"], &e["rows"]),
        (&json!("post"), &json!(["o/demo#5"]))
    );

    for (row, why) in [
        ("o/demo#6", "failed: agent crashed"),
        ("o/demo#7", "no review run"),
        ("o/demo#8", "already posted"),
    ] {
        s.focus(row);
        let e = s.press(&mut host, "P");
        assert!(e.get("action").is_none(), "{e}");
        assert!(e["notify"].as_str().unwrap().contains(why), "{e}");
    }

    s.select(&["o/demo#5", "o/demo#7"]);
    let e = s.press(&mut host, "P");
    assert_eq!(e["rows"], json!(["o/demo#5"]));
    assert_eq!(e["notify"], "skipping 1 without a drafted review");
    s.select(&["o/demo#6", "o/demo#7"]);
    let e = s.press(&mut host, "P");
    assert!(
        e["notify"].as_str().unwrap().contains("none of the 2"),
        "{e}"
    );

    calls(&mut host);
    let rows = s.action_input(&["o/demo#5".into(), "o/demo#6".into()]);
    host.action(REQUESTS, "post", rows, Value::Null).unwrap();
    assert_eq!(
        calls(&mut host),
        [(
            "review.post".to_owned(),
            json!({ "key": "r300aaaa", "expected_draft": drafted()["draft"] })
        )]
    );
    let rows = s.action_input(&["o/demo#7".into()]);
    assert!(host.action(REQUESTS, "post", rows, Value::Null).is_err());
}

#[test]
fn request_wizards_submit_the_primitives() {
    let mut host = start();
    let mut s = Screen::open(&mut host, REQUESTS, Surface::Tui);
    s.select(&["o/demo#5", "o/demo#6"]);
    s.press(&mut host, "s");
    has(&s.text(&mut host), &["Start 2 reviews", "effort", "agents"]);
    let sub = s.submit(
        &mut host,
        "start",
        json!({ "effort": "high", "agents": "2" }),
    );
    assert_eq!(sub.action, "start");
    calls(&mut host);
    let rows = s.action_input(&sub.rows);
    host.action(REQUESTS, &sub.action, rows, sub.args).unwrap();
    assert_eq!(
        calls(&mut host),
        [(
            "review.start".to_owned(),
            json!({
                "prs": [{ "project": "demo", "number": 5 }, { "project": "demo", "number": 6 }],
                "effort": "high", "agents": 2, "force_over_cap": false,
            })
        )]
    );

    s.select(&[]);
    s.press(&mut host, "esc");
    s.press(&mut host, "m");
    let sub = s.submit(&mut host, "milestone", json!({ "milestone": "" }));
    let rows = s.action_input(&sub.rows);
    host.action(REQUESTS, &sub.action, rows, sub.args).unwrap();
    assert_eq!(
        calls(&mut host),
        [(
            "forge.set_milestone".to_owned(),
            json!({ "repo": "o/demo", "number": 5, "kind": "pr" })
        )]
    );

    s.press(&mut host, "esc");
    s.press(&mut host, "L");
    let sub = s.submit(
        &mut host,
        "labels",
        json!({ "add": "p1, p2", "remove": "bug" }),
    );
    let rows = s.action_input(&sub.rows);
    host.action(REQUESTS, &sub.action, rows, sub.args).unwrap();
    assert_eq!(
        calls(&mut host),
        [(
            "forge.edit_labels".to_owned(),
            json!({ "repo": "o/demo", "number": 5, "kind": "pr",
                    "add": ["p1", "p2"], "remove": ["bug"] })
        )]
    );
}

#[test]
fn other_request_keys() {
    let mut host = start();
    let mut s = Screen::open(&mut host, REQUESTS, Surface::Tui);
    assert_eq!(
        s.press(&mut host, "o")["open_url"],
        "https://github.com/o/demo/pull/5"
    );
    assert_eq!(s.press(&mut host, "J")["open_tab"], "page:github:runs");
    assert_eq!(s.press(&mut host, "y")["copy"], "feat-5");
    let mut none = Screen::with_rows(&host, REQUESTS, Surface::Tui, &[]);
    assert_eq!(none.press(&mut host, "s")["notify"], "no request selected");
    assert_eq!(none.press(&mut host, "P")["notify"], "no request selected");
    has(&none.text(&mut host), &["no review requests"]);
}

#[test]
fn e_edits_the_draft_of_a_request_in_place() {
    for surface in [Surface::Tui, Surface::Gui] {
        let mut host = start();
        let mut s = Screen::open(&mut host, REQUESTS, surface);
        for (row, why) in [("o/demo#6", "is failed"), ("o/demo#7", "no review run")] {
            s.focus(row);
            let e = s.press(&mut host, "e");
            assert!(e["notify"].as_str().unwrap().contains(why), "{e}");
        }
        s.focus("o/demo#5");
        s.press(&mut host, "e");
        has(
            &s.render(&mut host).to_string(),
            &["Draft of r300", "a.rs:3 major: x", "Save draft"],
        );
        let sub = s.submit(
            &mut host,
            "draft",
            json!({ "summary": "Looks fine", "include": ["b.rs:9 nit: y"] }),
        );
        assert_eq!(sub.args["for"], "r300aaaa");

        // The cursor moving on closes the editor rather than retargeting it.
        s.focus("o/demo#6");
        assert!(!s.render(&mut host).to_string().contains("Save draft"));

        calls(&mut host);
        let rows = s.action_input(&["o/demo#6".into()]);
        host.action(REQUESTS, &sub.action, rows, sub.args).unwrap();
        let made = calls(&mut host);
        assert_eq!(made[0].1["key"], "r300aaaa");
        assert_eq!(made[1].0, "review.edit_draft");
        assert_eq!(made[1].1["key"], "r300aaaa");
        assert_eq!(made[1].1["summary"], "Looks fine");
        assert_eq!(made[1].1["comments"][0]["included"], false);
        assert_eq!(made[1].1["comments"][1]["included"], true);
    }
}

#[test]
fn the_status_pane_names_failing_checks_and_f_opens_one() {
    for surface in [Surface::Tui, Surface::Gui] {
        let mut host = start();
        let mut s = Screen::open(&mut host, REQUESTS, surface);
        s.press(&mut host, "v");
        let tree = s.render(&mut host).to_string();
        has(&tree, &["lint", "test: 2 failed"]);
        assert_eq!(tree.contains("Failing check"), surface == Surface::Gui);
        assert_eq!(s.press(&mut host, "f")["open_url"], "https://ci/2");
        s.focus("o/demo#6");
        let e = s.press(&mut host, "f");
        assert!(e["notify"].as_str().unwrap().contains("no failing"), "{e}");
    }
}

#[test]
fn run_keys_and_the_draft_editor() {
    let mut host = start();
    let mut s = Screen::open(&mut host, RUNS, Surface::Tui);
    has(
        &s.text(&mut host),
        &[
            "Review runs (3)",
            "r300",
            "drafted",
            "Ready to post 1",
            "Failed 1",
        ],
    );
    let e = s.press(&mut host, "P");
    assert_eq!(
        (&e["action"], &e["rows"]),
        (&json!("post"), &json!(["r300aaaa"]))
    );
    assert_eq!(s.press(&mut host, "x")["action"], "delete");
    assert_eq!(s.press(&mut host, "c")["notify"], "review r300 is drafted");
    assert_eq!(s.press(&mut host, "R")["notify"], "review r300 is drafted");
    assert_eq!(
        s.press(&mut host, "v")["notify"],
        "enter opens the draft first"
    );
    // `d` alone must not delete a run from the list.
    assert_eq!(
        s.press(&mut host, "d"),
        json!({ "notify": "enter opens the draft first" })
    );
    assert_eq!(s.press(&mut host, "K")["open_tab"], "page:github:requests");

    s.press(&mut host, "enter");
    assert_eq!(s.state["mode"], "draft");
    has(
        &s.text(&mut host),
        &["Draft of r300", "verdict", "a.rs:3 major: x", "Save draft"],
    );
    s.press(&mut host, "v");
    assert_eq!(s.forms["draft"]["verdict"], "approve");
    let sub = s.submit(
        &mut host,
        "draft",
        json!({ "summary": "", "include": ["b.rs:9 nit: y"] }),
    );
    assert_eq!((sub.action.as_str(), sub.rows.len()), ("edit_draft", 1));
    calls(&mut host);
    let rows = s.action_input(&sub.rows);
    host.action(RUNS, &sub.action, rows, sub.args).unwrap();
    let made = calls(&mut host);
    assert_eq!(
        made[0],
        ("review.get".to_owned(), json!({ "key": "r300aaaa" }))
    );
    assert_eq!(made[1].0, "review.edit_draft");
    assert_eq!(made[1].1["verdict"], "approve");
    assert_eq!(made[1].1["summary"], "");
    assert_eq!(made[1].1["comments"][0]["included"], false);
    assert_eq!(made[1].1["comments"][1]["included"], true);

    let e = s.press(&mut host, "d");
    assert_eq!(e["action"], "delete");
    assert!(s.state.get("mode").is_none());

    s.focus("r301aaaa");
    assert_eq!(s.press(&mut host, "R")["action"], "retry");
    s.press(&mut host, "enter");
    has(&s.text(&mut host), &["Review r301", "agent crashed"]);
    s.focus("r302aaaa");
    assert_eq!(s.press(&mut host, "c")["action"], "cancel");
}

#[test]
fn run_actions_and_exports_call_the_primitives() {
    let mut host = start();
    let s = Screen::open(&mut host, RUNS, Surface::Tui);
    calls(&mut host);
    let rows = s.action_input(&["r300aaaa".into()]);
    for (action, args) in [
        ("post", json!({ "allow_stale": true })),
        ("cancel", Value::Null),
        ("delete", Value::Null),
        ("retry", Value::Null),
    ] {
        host.action(RUNS, action, rows.clone(), args).unwrap();
    }
    assert_eq!(
        calls(&mut host),
        [
            (
                "review.post".to_owned(),
                json!({ "key": "r300aaaa", "allow_stale": true, "expected_draft": drafted()["draft"] })
            ),
            ("review.cancel".to_owned(), json!({ "key": "r300aaaa" })),
            ("review.delete".to_owned(), json!({ "key": "r300aaaa" })),
            (
                "review.start".to_owned(),
                json!({ "prs": [{ "project": "demo", "number": 5 }], "effort": "high" })
            ),
        ]
    );
    host.invoke(
        "start_reviews",
        json!({ "pending": true, "project": "demo" }),
    )
    .unwrap();
    host.invoke(
        "set_review_guide",
        json!({ "project": "demo", "never": true }),
    )
    .unwrap();
    host.invoke("forget_review_guide", json!({ "project": "demo" }))
        .unwrap();
    assert_eq!(
        calls(&mut host),
        [
            (
                "review.start".to_owned(),
                json!({ "pending": true, "project": "demo" })
            ),
            (
                "review.set_guide".to_owned(),
                json!({ "project": "demo", "choice": { "mode": "never" } })
            ),
            (
                "review.forget_guide".to_owned(),
                json!({ "project": "demo" })
            ),
        ]
    );
}

fn buttons(tree: &Value) -> Vec<String> {
    let mut out = Vec::new();
    match tree {
        Value::Object(m) => {
            if tree["type"] == "button" {
                out.push(tree["label"].as_str().unwrap().to_owned());
            }
            m.values().for_each(|c| out.extend(buttons(c)));
        }
        Value::Array(a) => a.iter().for_each(|c| out.extend(buttons(c))),
        _ => {}
    }
    out
}

#[test]
fn the_desktop_opens_the_pane_and_offers_post_for_a_draft() {
    let mut host = start();
    let mut s = Screen::open(&mut host, REQUESTS, Surface::Gui);
    let tree = s.render(&mut host);
    let json = tree.to_string();
    assert!(json.contains("Review r300 · o/demo#5"), "{json}");
    assert_eq!(
        buttons(&tree),
        [
            "Start review…",
            "Edit draft…",
            "Post review",
            "Set milestone…",
            "Edit labels…"
        ]
    );
    s.press(&mut host, "v");
    assert!(
        s.render(&mut host)
            .to_string()
            .contains("PR status: o/demo#5")
    );
    s.press(&mut host, "v");
    assert!(!s.render(&mut host).to_string().contains("PR status"));

    s.state = json!({});
    s.focus("o/demo#7");
    let tree = s.render(&mut host);
    assert!(tree.to_string().contains("PR status: o/demo#7"));
    assert!(!buttons(&tree).contains(&"Post review".to_owned()));
    for mode in ["start", "milestone", "labels"] {
        s.state = json!({ "mode": mode });
        s.render(&mut host);
    }

    let mut runs = Screen::open(&mut host, RUNS, Surface::Gui);
    assert_eq!(
        buttons(&runs.render(&mut host)),
        ["Edit draft…", "Post review", "Delete draft"]
    );
    runs.press(&mut host, "enter");
    assert!(runs.render(&mut host).to_string().contains("Save draft"));
    runs.press(&mut host, "esc");
    runs.focus("r302aaaa");
    assert_eq!(buttons(&runs.render(&mut host)), ["Cancel review"]);
}

/// A run that drafted after the row was drawn is not posted unseen.
#[test]
fn a_draft_that_was_not_shown_is_not_posted() {
    let mut host = start();
    let s = Screen::open(&mut host, RUNS, Surface::Tui);
    calls(&mut host);
    let rows = s.action_input(&["r302aaaa".into()]);
    let e = host.action(RUNS, "post", rows, Value::Null).unwrap_err();
    assert!(e.message.contains("no draft of it was shown"), "{e}");
    assert_eq!(calls(&mut host), []);
}

#[test]
fn every_state_draws_on_both_surfaces() {
    for page in [REQUESTS, RUNS, DRAFTS] {
        check_every_state(&mut FakeHost::start(Reviews::default(), primitives), page);
    }
}

#[test]
fn drafts_lists_only_what_waits_to_be_posted() {
    let mut host = start();
    let rows = host.source(DRAFTS);
    assert_eq!(
        calls(&mut host),
        [(
            "review.list".to_owned(),
            json!({ "state": "drafted", "limit": 500 })
        )]
    );
    let ids: Vec<_> = rows.iter().map(|r| &r["id"]).collect();
    assert_eq!(
        ids,
        ["r300aaaa", "r303aaaa"],
        "also one too old for the runs"
    );
    assert_eq!(rows[0]["posting"], "1 of 2");
    assert_eq!(rows[1]["posting"], "none");

    let s = Screen::open(&mut host, DRAFTS, Surface::Tui);
    has(
        &s.text(&mut host),
        &["Drafts (2)", "o/demo#5", "request_changes", "1 of 2"],
    );
    let mut none = Screen::with_rows(&host, DRAFTS, Surface::Tui, &[]);
    has(&none.text(&mut host), &["no drafts to post"]);
    assert_eq!(none.press(&mut host, "P")["notify"], "no draft selected");
}

#[test]
fn a_draft_is_read_in_full_beside_the_list() {
    for surface in [Surface::Tui, Surface::Gui] {
        let mut host = start();
        let mut s = Screen::open(&mut host, DRAFTS, surface);
        if surface == Surface::Tui {
            assert!(!s.render(&mut host).to_string().contains("Review r300"));
            s.press(&mut host, "enter");
        }
        has(
            &s.render(&mut host).to_string(),
            &[
                "Review r300 · o/demo#5",
                "Needs a test",
                "**will post** · a.rs:3 major: x",
                "**skipped** · b.rs:9 nit: y",
            ],
        );
        s.press(&mut host, "enter");
        assert!(!s.render(&mut host).to_string().contains("Review r300"));
    }
}

#[test]
fn keys_and_buttons_of_a_draft() {
    let mut host = start();
    let mut s = Screen::open(&mut host, DRAFTS, Surface::Tui);
    for (key, action) in [("P", "post"), ("x", "delete")] {
        let e = s.press(&mut host, key);
        assert_eq!(
            (&e["action"], &e["rows"]),
            (&json!(action), &json!(["r300aaaa"]))
        );
    }
    assert_eq!(
        s.press(&mut host, "o")["open_url"],
        "https://github.com/o/demo/pull/5"
    );
    assert_eq!(s.press(&mut host, "J")["open_tab"], "page:github:runs");
    assert_eq!(s.press(&mut host, "K")["open_tab"], "page:github:requests");

    calls(&mut host);
    let rows = s.action_input(&["r300aaaa".into(), "r303aaaa".into()]);
    host.action(DRAFTS, "post", rows.clone(), Value::Null)
        .unwrap();
    host.action(DRAFTS, "delete", rows, Value::Null).unwrap();
    assert_eq!(
        calls(&mut host),
        [
            (
                "review.post".to_owned(),
                json!({ "key": "r300aaaa", "expected_draft": drafted()["draft"] })
            ),
            (
                "review.post".to_owned(),
                json!({ "key": "r303aaaa", "expected_draft": second_draft()["draft"] })
            ),
            ("review.delete".to_owned(), json!({ "key": "r300aaaa" })),
            ("review.delete".to_owned(), json!({ "key": "r303aaaa" })),
        ]
    );

    let gui = Screen::open(&mut host, DRAFTS, Surface::Gui);
    assert_eq!(
        buttons(&gui.render(&mut host)),
        ["Edit draft…", "Post review", "Delete draft"]
    );
}

/// What is typed for one review never reaches another: once a draft is posted its row goes,
/// and the cursor is on the next one.
#[test]
fn the_draft_editor_stays_with_its_run() {
    for (page, key, other) in [(DRAFTS, "e", "r303aaaa"), (RUNS, "enter", "r301aaaa")] {
        for surface in [Surface::Tui, Surface::Gui] {
            let mut host = start();
            let mut s = Screen::open(&mut host, page, surface);
            s.press(&mut host, key);
            has(
                &s.render(&mut host).to_string(),
                &["Draft of r300", "a.rs:3 major: x", "Save draft"],
            );
            let sub = s.submit(&mut host, "draft", json!({ "summary": "Looks fine" }));
            s.focus(other);
            let tree = s.render(&mut host).to_string();
            assert!(!tree.contains("Save draft"), "{page}: {tree}");

            calls(&mut host);
            let rows = s.action_input(&[other.into()]);
            host.action(page, &sub.action, rows, sub.args).unwrap();
            let made = calls(&mut host);
            assert_eq!(made[1].0, "review.edit_draft");
            assert_eq!(made[1].1["key"], "r300aaaa", "{page}");
            assert_eq!(made[1].1["summary"], "Looks fine");
        }
    }
}

#[test]
fn a_phone_reads_edits_and_posts_a_draft() {
    for (page, row, open) in [
        (DRAFTS, "r300aaaa", "enter"),
        (RUNS, "r300aaaa", "i"),
        (REQUESTS, "o/demo#5", "enter"),
    ] {
        let mut host = start();
        let mut s = Screen::open(&mut host, page, Surface::Mobile);
        let list = s.render(&mut host).to_string();
        has(&list, &[r#""type":"cards""#, r#""ref""#]);
        assert!(!list.contains("Needs a test") && !list.contains("Post review"));
        s.press(&mut host, open);
        let detail = s.render(&mut host).to_string();
        // Nothing is posted that was not to be read here.
        has(
            &detail,
            &["Needs a test", "a.rs:3 major: x", "b.rs:9 nit: y"],
        );

        s.tap(&mut host, "Edit draft…");
        has(&s.render(&mut host).to_string(), &["Draft of r300"]);
        let sent = s.submit(
            &mut host,
            "draft",
            json!({ "summary": "Looks fine", "include": ["b.rs:9 nit: y"] }),
        );
        calls(&mut host);
        let rows = s.action_input(&sent.rows);
        host.action(page, &sent.action, rows, sent.args).unwrap();
        let made = calls(&mut host);
        assert_eq!(
            (made[1].0.as_str(), &made[1].1["summary"]),
            ("review.edit_draft", &json!("Looks fine"))
        );
        s.tap(&mut host, "Back");

        // The same action as the key's, which vett confirms.
        let e = s.tap(&mut host, "Post review");
        assert_eq!(e, json!({ "action": "post", "rows": [row] }), "{page}");
        let rows = s.action_input(&[row.to_owned()]);
        host.action(page, "post", rows, Value::Null).unwrap();
        assert_eq!(
            calls(&mut host),
            [(
                "review.post".to_owned(),
                json!({ "key": "r300aaaa", "expected_draft": drafted()["draft"] })
            )]
        );
        s.tap(&mut host, "Back");
        has(&s.render(&mut host).to_string(), &[r#""type":"cards""#]);
    }
}

/// A posted draft leaves the page: the next one does not take its place under the finger.
#[test]
fn a_phone_is_back_on_the_list_once_a_draft_is_gone() {
    let mut host = start();
    let mut s = Screen::open(&mut host, DRAFTS, Surface::Mobile);
    s.press(&mut host, "enter");
    s.focus("r303aaaa");
    let tree = s.render(&mut host).to_string();
    assert!(!tree.contains("Post review"), "{tree}");
    s.press(&mut host, "enter");
    has(&s.render(&mut host).to_string(), &["Good to go"]);
}

#[test]
fn a_phone_has_a_button_for_each_thing_a_request_can_do() {
    let mut host = start();
    let mut s = Screen::open(&mut host, REQUESTS, Surface::Mobile);
    s.press(&mut host, "enter");
    s.tap(&mut host, "PR status");
    has(
        &s.render(&mut host).to_string(),
        &["PR status: o/demo#5", "test: 2 failed", "https://ci/2"],
    );
    s.tap(&mut host, "Review run");
    has(
        &s.render(&mut host).to_string(),
        &["Review r300 · o/demo#5"],
    );
    assert_eq!(s.tap(&mut host, "Copy branch"), json!({ "copy": "feat-5" }));
    for (label, form) in [
        ("Start review…", "start"),
        ("Set milestone…", "milestone"),
        ("Edit labels…", "labels"),
    ] {
        s.tap(&mut host, label);
        let sent = s.submit(&mut host, form, json!({}));
        assert_eq!(sent.rows, ["o/demo#5"], "{label}");
        s.tap(&mut host, "Back");
    }
    s.tap(&mut host, "Back");

    s.select(&["o/demo#5", "o/demo#7"]);
    let e = s.tap(&mut host, "Post 1 review");
    assert_eq!(
        (&e["action"], &e["rows"]),
        (&json!("post"), &json!(["o/demo#5"]))
    );
    s.tap(&mut host, "Milestone of 2…");
    has(
        &s.render(&mut host).to_string(),
        &["Milestone of 2 selected pull requests"],
    );
    s.tap(&mut host, "Back");
    s.tap(&mut host, "Start 2 reviews…");
    has(&s.render(&mut host).to_string(), &["Start 2 reviews"]);
}

#[test]
fn a_phone_cancels_retries_and_deletes_runs() {
    let mut host = start();
    let mut s = Screen::open(&mut host, RUNS, Surface::Mobile);
    for (row, label, action) in [
        ("r300aaaa", "Delete draft", "delete"),
        ("r301aaaa", "Retry review", "retry"),
        ("r301aaaa", "Delete run", "delete"),
        ("r302aaaa", "Cancel review", "cancel"),
    ] {
        s.focus(row);
        s.press(&mut host, "i");
        let e = s.tap(&mut host, label);
        assert_eq!(e, json!({ "action": action, "rows": [row] }), "{label}");
        s.tap(&mut host, "Back");
    }
    s.select(&["r300aaaa", "r301aaaa", "r302aaaa"]);
    for (label, rows) in [
        ("Post 1 review", json!(["r300aaaa"])),
        ("Delete 2 reviews", json!(["r300aaaa", "r301aaaa"])),
    ] {
        assert_eq!(s.tap(&mut host, label)["rows"], rows, "{label}");
    }
}

#[test]
fn requests_that_could_not_be_read_are_named() {
    let mut host = FakeHost::start(Reviews::default(), |name, args| {
        let mut out = primitives(name, args)?;
        if name == "review.requests" {
            out["warnings"] = json!([{ "repo": "o/gone", "message": "no access" }]);
        }
        Ok(out)
    });
    let s = Screen::open(&mut host, REQUESTS, Surface::Tui);
    has(
        &s.text(&mut host),
        &["no review requests of o/gone: no access"],
    );
}
