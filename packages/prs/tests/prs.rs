//! The package over a fake host: rows, actions, keys and both surfaces' widget trees.

#![allow(
    clippy::needless_pass_by_value,
    clippy::unnecessary_wraps,
    clippy::too_many_lines,
    reason = "fixtures read better with owned json! values and the host's signature"
)]

use serde_json::{Value, json};
use vett_pkg_prs::Prs;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state, check_package};
use vett_sdk::protocol::{Error, Surface};

fn pr(n: u64, title: &str, extra: Value) -> Value {
    let mut pr = json!({
        "repo": "o/vett", "number": n, "title": title, "author": "me", "state": "open",
        "draft": false, "head_ref": format!("vett/b{n}"), "base_ref": "main",
        "url": format!("https://github.com/o/vett/pull/{n}"),
        "updated_at": "2026-12-18T12:00:00Z", "mergeable": "mergeable", "labels": [],
    });
    pr.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    pr
}

fn failing() -> Value {
    pr(
        1,
        "Fix login",
        json!({
            "mergeable": "conflicting",
            "milestone": "v1.0",
            "labels": ["bug"],
            "board_status": { "name": "In progress" },
            "unresolved_threads": 2,
            "review_status": { "status": "changes_requested", "changes_requested_by": ["alice", "bob"] },
            "ci_status": {
                "state": "failure", "total": 3, "pending": 1,
                "failed": [
                    { "name": "lint", "detail": "" },
                    { "name": "test", "detail": "2 failed", "url": "https://ci/2" },
                ],
            },
        }),
    )
}

fn primitives(name: &str, args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "project.list" => json!([{ "repo": "o/vett", "name": "vett" }]),
        "pr.list" if args["mine"] == true => json!({ "items": [failing()] }),
        "pr.list" => json!({ "items": [
            failing(),
            pr(2, "Docs", json!({ "draft": true, "ci_status": { "state": "success" } })),
        ] }),
        _ => json!({ "ok": name }),
    })
}

fn host() -> FakeHost {
    FakeHost::start(Prs, primitives)
}

const ONE: &str = "o/vett#1";
const TWO: &str = "o/vett#2";

#[test]
fn manifest_and_specification_are_accepted() {
    let mut h = host();
    let m = check_package(
        include_str!("../package.ron"),
        env!("CARGO_PKG_NAME"),
        &mut h,
    );
    assert_eq!(m.name, "prs");
}

#[test]
fn rows_say_what_needs_you_and_yours_come_once() {
    let mut h = host();
    let rows = h.source("prs");
    assert_eq!(rows.len(), 2);
    assert_eq!(
        (&rows[0]["id"], &rows[0]["mine"], &rows[1]["mine"]),
        (&json!(ONE), &json!(true), &json!(false))
    );
    assert_eq!(rows[0]["project"], "vett");
    assert_eq!(rows[0]["checks"], "conflict ✘ CI");
    assert_eq!(rows[0]["reviews"], "✘ alice +1, ✎ 2");
    assert_eq!(rows[0]["needs"], "conflict ✘ CI · ✘ alice +1, ✎ 2");
    assert_eq!(rows[0]["urgency"], 4);
    assert_eq!(rows[0]["failed"], "lint\ntest: 2 failed");
    assert_eq!(rows[0]["failed_url"], "https://ci/2");
    assert_eq!(rows[1]["needs"], "✔ CI");
    assert!(rows[1].get("labels").is_none());
    let calls = h.take_calls();
    assert_eq!(
        calls[1],
        (
            "pr.list".to_owned(),
            json!({ "scope": "all", "state": "open", "mine": true, "limit": 500 })
        )
    );
}

#[test]
fn actions_call_the_primitives() {
    let mut h = host();
    let s = Screen::open(&mut h, "prs", Surface::Tui);
    h.take_calls();
    let rows =
        |ids: &[&str]| s.action_input(&ids.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
    let cases = [
        (
            "assign",
            json!({ "add": "a, b" }),
            "forge.add_assignees",
            json!({ "repo": "o/vett", "number": 1, "add": ["a", "b"] }),
        ),
        (
            "status",
            json!({ "status": "Done" }),
            "forge.set_status",
            json!({ "repo": "o/vett", "number": 1, "kind": "pr", "status": "Done" }),
        ),
        (
            "comment",
            json!({ "body": "hi" }),
            "forge.comment",
            json!({ "repo": "o/vett", "number": 1, "body": "hi" }),
        ),
        (
            "review",
            json!({ "effort": "high", "model": "", "agents": "2", "force_over_cap": false }),
            "review.start",
            json!({ "prs": [{ "project": "vett", "number": 1 }], "effort": "high", "agents": 2, "force_over_cap": false }),
        ),
        (
            "merge",
            json!({ "method": "rebase", "stack": false, "force": true }),
            "pr.merge",
            json!({ "repo": "o/vett", "number": 1, "method": "rebase", "stack": false, "force": true }),
        ),
        (
            "draft",
            Value::Null,
            "pr.set_draft",
            json!({ "repo": "o/vett", "number": 1, "draft": true }),
        ),
        (
            "milestone",
            json!({ "milestone": "v2" }),
            "forge.set_milestone",
            json!({ "repo": "o/vett", "number": 1, "kind": "pr", "milestone": "v2" }),
        ),
        (
            "labels",
            json!({ "edit": "+p1 -bug next" }),
            "forge.edit_labels",
            json!({ "repo": "o/vett", "number": 1, "kind": "pr", "add": ["p1", "next"], "remove": ["bug"] }),
        ),
        (
            "task",
            Value::Null,
            "task.create",
            json!({ "name": "pr 1 Fix login", "project": "vett", "pr": 1, "base": "main" }),
        ),
        (
            "issue",
            json!({ "title": "Flaky", "body": "", "labels": "bug" }),
            "issue.create",
            json!({ "project": "vett", "title": "Flaky", "labels": ["bug"] }),
        ),
    ];
    for (action, args, primitive, sent) in cases {
        h.action("prs", action, rows(&[ONE]), args).unwrap();
        assert_eq!(
            h.take_calls(),
            vec![(primitive.to_owned(), sent)],
            "{action}"
        );
    }
    let out = h
        .action("prs", "draft", rows(&[ONE, TWO]), Value::Null)
        .unwrap();
    assert_eq!(out.as_array().unwrap().len(), 2);
    assert_eq!(h.take_calls()[1].1["draft"], false);
    assert!(h.action("prs", "nope", vec![], Value::Null).is_err());
}

#[test]
fn terminal_view_pages_and_wizards() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "prs", Surface::Tui);
    let text = s.text(&mut h);
    for w in ["Fix login", "✘ alice", "CI failing 1"] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    // Digits pass to the shell while the detail is closed.
    assert_eq!(s.press(&mut h, "2"), json!({ "pass": true }));
    s.press(&mut h, "v");
    let text = s.text(&mut h);
    for w in [
        "PR o/vett#1",
        "Overview",
        "Checks",
        "Labels",
        "vett/b1 → main",
        "f failing check",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    assert!(
        !text.contains("l task · M merge"),
        "merge is blocked:\n{text}"
    );
    s.press(&mut h, "2");
    let text = s.text(&mut h);
    for w in [
        "changes_requested",
        "2 unresolved",
        "conflicting",
        "3 total, 1 running",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    s.press(&mut h, "]");
    assert!(s.text(&mut h).contains("v1.0"));
    s.press(&mut h, "]");
    assert_eq!(s.state["page"], 1);
    s.press(&mut h, "[");
    assert_eq!(s.state["page"], 3);
    s.press(&mut h, "enter");
    assert_eq!(s.state["detail"], false);

    assert_eq!(
        s.press(&mut h, "o")["open_url"],
        "https://github.com/o/vett/pull/1"
    );
    assert_eq!(s.press(&mut h, "f")["open_url"], "https://ci/2");
    assert_eq!(
        s.press(&mut h, "y")["copy"],
        "https://github.com/o/vett/pull/1"
    );
    let merge = s.press(&mut h, "M");
    assert!(
        merge["notify"]
            .as_str()
            .unwrap()
            .contains("conflicts with main")
    );
    let task = s.press(&mut h, "l");
    assert_eq!(
        (&task["action"], &task["rows"]),
        (&json!("task"), &json!([ONE]))
    );
    assert_eq!(s.press(&mut h, "d")["action"], "draft");

    for (key, form) in [
        ("s", "review"),
        ("m", "milestone"),
        ("L", "labels"),
        ("I", "issue"),
        ("A", "assign"),
        ("B", "status"),
        ("c", "comment"),
    ] {
        s.press(&mut h, key);
        assert_eq!(s.state["mode"], form);
        let done = s.submit(
            &mut h,
            form,
            match form {
                "labels" => json!({ "edit": "+a" }),
                "assign" => json!({ "add": "x" }),
                "comment" => json!({ "body": "x" }),
                "issue" => json!({ "title": "x" }),
                _ => json!({}),
            },
        );
        assert_eq!(
            (done.action.as_str(), &done.rows),
            (form, &vec![ONE.to_owned()])
        );
        s.press(&mut h, "esc");
        assert!(s.state.get("mode").is_none());
    }

    // The draft: ready to merge once it is not a draft, and nothing to open.
    s.focus(TWO);
    assert!(
        s.press(&mut h, "M")["notify"]
            .as_str()
            .unwrap()
            .contains("draft")
    );
    assert!(
        s.press(&mut h, "f")["notify"]
            .as_str()
            .unwrap()
            .contains("no failing check")
    );
    assert!(
        s.press(&mut h, "B")["notify"]
            .as_str()
            .unwrap()
            .contains("board")
    );
    s.select(&[ONE, TWO]);
    s.press(&mut h, "s");
    assert!(s.text(&mut h).contains("Review 2 pull requests"));

    let mut view = s.view();
    view.model["query"] = json!("is:mine sort:urgency-desc");
    let toggled = h.command("toggle_mine", Value::Null, view);
    assert_eq!(toggled, json!({ "query": "sort:urgency-desc" }));
    assert_eq!(
        h.command("toggle_mine", Value::Null, s.view()),
        json!({ "query": "is:mine" })
    );
}

#[test]
fn desktop_view_has_buttons_and_an_open_pane() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "prs", Surface::Gui);
    let tree = s.render(&mut h).to_string();
    for w in [
        "Show mine",
        "Failing check",
        "Board status",
        "Open on GitHub",
        "\"primary\"",
        "Overview",
    ] {
        assert!(tree.contains(w), "`{w}` in {tree}");
    }
    assert!(!tree.contains("\"Merge\""), "blocked: {tree}");
    for key in ["s", "m", "L", "I"] {
        s.press(&mut h, key);
        s.render(&mut h);
        s.press(&mut h, "esc");
    }
    assert_eq!(s.press(&mut h, "2"), json!({ "pass": true }));
    s.focus(TWO);
    let tree = s.render(&mut h).to_string();
    assert!(tree.contains("\"Ready\""));
}

#[test]
fn v_goes_to_the_review_runs_of_the_pr() {
    for surface in [Surface::Tui, Surface::Gui] {
        let mut h = host();
        let mut s = Screen::open(&mut h, "prs", surface);
        s.focus(TWO);
        let jump = json!({ "tab": "page:reviews:runs", "query": "repo:o/vett number:2" });
        assert_eq!(s.press(&mut h, "V")["open_tab"], jump);
        let tree = s.render(&mut h).to_string();
        assert_eq!(tree.contains("Review runs"), surface == Surface::Gui);
    }
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "prs");
}
