//! The milestones package over pipes: declaration, rows, keys, wizards, actions and widget
//! trees on both surfaces.

use serde_json::{Value, json};
use vett_pkg_milestones::Milestones;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state, check_package};
use vett_sdk::protocol::{Error, Surface};

#[allow(clippy::unnecessary_wraps, reason = "what answers a primitive")]
fn answer(name: &str, args: &Value) -> Result<Value, Error> {
    let milestone = |number: u32, title: &str, state: &str, open: u32, closed: u32| {
        json!({
            "repo": "o/demo", "number": number, "title": title, "state": state,
            "open_issues": open, "closed_issues": closed, "open_high_priority": 0,
            "percent_complete": closed * 100 / (open + closed).max(1),
            "url": format!("https://github.com/o/demo/milestone/{title}"),
            "description": null, "due_on": null,
        })
    };
    Ok(match name {
        "project.list" => json!([{ "name": "demo", "repo": "o/demo" }]),
        "milestone.list" => {
            let mut v1 = milestone(1, "v1.0", "open", 3, 1);
            v1["due_on"] = json!("2000-12-01T12:00:00Z");
            v1["description"] = json!("The first release");
            v1["open_high_priority"] = json!(1);
            json!({ "items": [
                v1,
                milestone(2, "v2.0", "open", 0, 2),
                milestone(3, "v0.9", "closed", 0, 5),
            ] })
        }
        "milestone.items" if args["number"] == 1 => json!({ "items": [
            {
                "repo": "o/demo", "kind": "issue", "number": 10, "title": "Crash on start",
                "author": "ann", "state": "open", "milestone": "v1.0",
                "labels": ["bug", "p1"], "board_status": { "name": "In Progress" },
                "linked_prs": [], "parent": null, "blocked_by": [11],
                "updated_at": "2026-12-18T12:00:00Z",
                "url": "https://github.com/o/demo/issues/10",
            },
            {
                "repo": "o/demo", "kind": "pr", "number": 12, "title": "Fix the crash",
                "state": "merged", "milestone": null, "labels": [], "board_status": null,
                "url": "https://github.com/o/demo/pull/12",
            },
        ] }),
        "milestone.items" => json!({ "items": [] }),
        "milestone.next" => json!({ "version": "v2.1.0" }),
        "issue.draft" => json!({ "title": "Drafted", "body": "Body" }),
        _ => json!({ "ran": name }),
    })
}

fn host() -> FakeHost {
    FakeHost::start(Milestones, answer)
}

const SURFACES: [Surface; 2] = [Surface::Tui, Surface::Gui];

#[test]
fn the_manifest_matches_the_package() {
    let mut host = host();
    check_package(
        include_str!("../package.ron"),
        env!("CARGO_PKG_NAME"),
        &mut host,
    );
}

#[test]
fn rows_come_from_the_forge() {
    let mut host = host();
    let rows = host.source("milestones");
    assert_eq!(
        rows[0],
        json!({
            "id": "o/demo/1", "project": "demo", "repo": "o/demo", "number": 1,
            "title": "v1.0", "description": "The first release",
            "due": "2000-12-01T12:00:00Z", "state": "open", "open": 3, "closed": 1, "high": 1,
            "progress": 25, "url": "https://github.com/o/demo/milestone/v1.0",
        })
    );
    host.take_calls();
    let rows = host.source("items");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], "o/demo#10");
    assert_eq!(rows[0]["blocked_by"], json!(["#11"]));
    assert_eq!(rows[0]["status"], "In Progress");
    assert_eq!(rows[0]["prs"], 0);
    // The milestone's title stands in; empty lists and absent values are left out.
    assert_eq!(rows[1]["milestone"], "v1.0");
    assert!(rows[1].get("labels").is_none() && rows[1].get("parent").is_none());
    let asked: Vec<_> = host
        .take_calls()
        .into_iter()
        .filter(|c| c.0 == "milestone.items")
        .map(|c| c.1)
        .collect();
    // Only open milestones are asked for their items.
    assert_eq!(
        asked,
        vec![
            json!({ "repo": "o/demo", "number": 1 }),
            json!({ "repo": "o/demo", "number": 2 }),
        ]
    );
}

#[test]
fn milestones_views_on_both_surfaces() {
    let mut host = host();
    let tui = Screen::open(&mut host, "milestones", Surface::Tui);
    let screen = tui.text(&mut host);
    for wanted in [
        "Milestones (3)",
        "v1.0",
        "Overdue 1",
        "o/demo · v1.0",
        "2000-12-01",
        "The first release",
        "25%",
        " open ",
        " closed ",
        " overdue ",
        " progress ",
        "█",
    ] {
        assert!(screen.contains(wanted), "`{wanted}`:\n{screen}");
    }

    let gui = Screen::open(&mut host, "milestones", Surface::Gui);
    let tree = gui.render(&mut host).to_string();
    for wanted in ["New milestone", "New issue", "Close", "Open on GitHub"] {
        assert!(tree.contains(wanted), "`{wanted}`: {tree}");
    }
    assert!(tree.contains(r#""type":"progress""#));
    // The switcher of the tab goes there.
    assert!(!tree.contains(r#""label":"Items""#), "{tree}");

    for surface in SURFACES {
        let mut v = Screen::open(&mut host, "milestones", surface);
        // The pane starts open; `i` hides and shows it, `esc` closes it.
        for (key, shown) in [("i", false), ("i", true), ("esc", false), ("i", true)] {
            v.press(&mut host, key);
            let tree = v.render(&mut host).to_string();
            assert_eq!(tree.contains("o/demo · v1.0"), shown, "{surface:?} {key}");
        }
        for (key, heading) in [
            ("n", "New milestone"),
            ("e", "Edit v1.0 in o/demo"),
            ("R", "Roll the open items of v1.0 into"),
            ("x", "Close v1.0: 3 open"),
            ("I", "New issue in v1.0"),
        ] {
            v.press(&mut host, key);
            let tree = v.render(&mut host).to_string();
            assert!(tree.contains(heading), "{surface:?} {key}: {tree}");
            v.press(&mut host, "esc");
        }
    }
}

#[test]
fn milestone_keys() {
    let mut host = host();
    let mut v = Screen::open(&mut host, "milestones", Surface::Tui);
    assert_eq!(
        v.press(&mut host, "enter"),
        json!({
            "open_tab": "page:milestones:items",
            "notify": "items of v1.0: filter with milestone:v1.0",
        })
    );
    assert_eq!(
        v.press(&mut host, "o"),
        json!({ "open_url": "https://github.com/o/demo/milestone/v1.0" })
    );
    assert_eq!(v.press(&mut host, "O")["notify"], "v1.0 is already open");
    v.focus("o/demo/3");
    let reopen = v.press(&mut host, "O");
    assert_eq!(
        (&reopen["action"], &reopen["rows"]),
        (&json!("reopen"), &json!(["o/demo/3"]))
    );
    assert_eq!(v.press(&mut host, "x")["notify"], "v0.9 is already closed");
    v.focus("o/demo/2");
    assert_eq!(
        v.press(&mut host, "R")["notify"],
        "v2.0 has no open items to move"
    );

    let mut empty = Screen::with_rows(&host, "milestones", Surface::Tui, &[]);
    for key in ["enter", "o", "e", "R", "x", "O", "I"] {
        assert_eq!(
            empty.press(&mut host, key)["notify"],
            "no milestone selected",
            "{key}"
        );
    }
    // A new milestone needs no row.
    empty.press(&mut host, "n");
    assert!(empty.text(&mut host).contains("New milestone"));
}

/// Opens the wizard `key` on `row`, submits `values` and runs the action it asks for.
fn drive(
    host: &mut FakeHost,
    tab: &str,
    row: &str,
    key: &str,
    values: Value,
) -> (String, Vec<(String, Value)>) {
    let mut v = Screen::open(host, tab, Surface::Tui);
    v.focus(row);
    v.press(host, key);
    let form = v.state["mode"].as_str().expect("a wizard").to_owned();
    let sent = v.submit(host, &form, values);
    assert_eq!(sent.rows, vec![row.to_owned()]);
    let rows = v.action_input(&sent.rows);
    host.take_calls();
    host.action(tab, &sent.action, rows, sent.args)
        .expect("the action");
    (sent.action, host.take_calls())
}

#[test]
fn milestone_wizards_run_the_primitives() {
    let mut host = host();
    let mut run = |key, values| drive(&mut host, "milestones", "o/demo/1", key, values);
    let one = |name: &str, args: Value| vec![(name.to_owned(), args)];

    let (action, calls) = run("n", json!({ "due_on": "2027-01-31" }));
    assert_eq!(action, "new");
    assert_eq!(
        calls,
        vec![
            (
                "milestone.next".into(),
                json!({ "repo": "o/demo", "bump": "minor" })
            ),
            (
                "milestone.create".into(),
                json!({ "repo": "o/demo", "title": "v2.1.0", "due_on": "2027-01-31T12:00:00Z" })
            ),
        ]
    );
    let (_, calls) = run("n", json!({ "title": "v3.0" }));
    assert_eq!(
        calls,
        one(
            "milestone.create",
            json!({ "repo": "o/demo", "title": "v3.0" })
        )
    );
    let (_, calls) = run("e", json!({ "title": "v1.1" }));
    assert_eq!(
        calls,
        one(
            "milestone.edit",
            json!({
                "repo": "o/demo", "milestone": "v1.0", "title": "v1.1",
                "description": "The first release", "due_on": "2000-12-01T12:00:00Z",
                "clear_due": false,
            })
        )
    );
    let (_, calls) = run("R", json!({}));
    assert_eq!(
        calls,
        one(
            "milestone.roll",
            json!({ "repo": "o/demo", "from": "v1.0", "to": "v2.0" })
        )
    );
    let (_, calls) = run("x", json!({ "roll_to": "v2.0" }));
    assert_eq!(
        calls,
        one(
            "milestone.close",
            json!({ "repo": "o/demo", "milestone": "v1.0", "roll_to": "v2.0", "force": false })
        )
    );
    let (_, calls) = run(
        "I",
        json!({ "description": "login breaks", "labels": "bug, p1" }),
    );
    assert_eq!(
        calls,
        vec![(
            "issue.draft".into(),
            json!({ "project": "demo", "description": "login breaks", "milestone": "v1.0" })
        ),]
    );

    host.take_calls();
    let rows = vec![json!({ "repo": "o/demo", "title": "v0.9" })];
    host.action("milestones", "reopen", rows, Value::Null)
        .unwrap();
    assert_eq!(
        host.take_calls(),
        one(
            "milestone.reopen",
            json!({ "repo": "o/demo", "milestone": "v0.9" })
        )
    );
}

#[test]
fn item_views_on_both_surfaces() {
    let mut host = host();
    let mut tui = Screen::open(&mut host, "items", Surface::Tui);
    let screen = tui.text(&mut host);
    for wanted in [
        "Milestone items (2)",
        "Crash on start",
        "In Progress",
        "bug, p1",
        "Blocked 1",
    ] {
        assert!(screen.contains(wanted), "`{wanted}`:\n{screen}");
    }
    assert!(!screen.contains("Issue o/demo#10"));
    tui.press(&mut host, "enter");
    let screen = tui.text(&mut host);
    for wanted in ["Issue o/demo#10", "@ann", "#11"] {
        assert!(screen.contains(wanted), "`{wanted}`:\n{screen}");
    }

    let mut gui = Screen::open(&mut host, "items", Surface::Gui);
    let tree = gui.render(&mut host).to_string();
    for wanted in ["Issue o/demo#10", "Task", "Labels"] {
        assert!(tree.contains(wanted), "`{wanted}`: {tree}");
    }
    assert!(!tree.contains(r#""label":"Milestones""#), "{tree}");
    // A pull request has no task button.
    gui.focus("o/demo#12");
    let tree = gui.render(&mut host).to_string();
    assert!(!tree.contains(r#""label":"Task""#), "{tree}");

    for surface in SURFACES {
        let mut v = Screen::open(&mut host, "items", surface);
        for (key, heading) in [
            ("l", "Task for o/demo#10"),
            ("m", "Milestone of o/demo#10"),
            ("L", "Labels of o/demo#10: bug, p1"),
            ("P", "Parent of o/demo#10"),
            ("B", "Blockers of o/demo#10: #11"),
        ] {
            v.press(&mut host, key);
            let tree = v.render(&mut host).to_string();
            assert!(tree.contains(heading), "{surface:?} {key}: {tree}");
            v.press(&mut host, "esc");
            assert!(v.state.get("mode").is_none());
        }
    }

    let mut v = Screen::open(&mut host, "items", Surface::Tui);
    assert_eq!(
        v.press(&mut host, "M"),
        json!({ "open_tab": "page:milestones:milestones" })
    );
    assert_eq!(
        v.press(&mut host, "o"),
        json!({ "open_url": "https://github.com/o/demo/issues/10" })
    );
    v.focus("o/demo#12");
    for (key, what) in [("l", "tasks"), ("P", "parents"), ("B", "blockers")] {
        assert_eq!(
            v.press(&mut host, key)["notify"],
            format!("only issues have {what}")
        );
    }
}

#[test]
fn item_wizards_run_the_primitives() {
    let mut host = host();
    let mut run = |key, values| drive(&mut host, "items", "o/demo#10", key, values).1;
    let one = |name: &str, args: Value| vec![(name.to_owned(), args)];
    assert_eq!(
        run("m", json!({ "milestone": "v2.0" })),
        one(
            "forge.set_milestone",
            json!({ "repo": "o/demo", "number": 10, "kind": "issue", "milestone": "v2.0" })
        )
    );
    // An empty milestone clears it.
    assert_eq!(
        run("m", json!({ "milestone": "" })),
        one(
            "forge.set_milestone",
            json!({ "repo": "o/demo", "number": 10, "kind": "issue" })
        )
    );
    assert_eq!(
        run("L", json!({ "edit": "+p0 -p1" })),
        one(
            "forge.edit_labels",
            json!({
                "repo": "o/demo", "number": 10, "kind": "issue",
                "add": ["p0"], "remove": ["p1"],
            })
        )
    );
    assert_eq!(
        run("P", json!({ "parent": "#20" })),
        one(
            "issue.set_parent",
            json!({ "repo": "o/demo", "number": 10, "parent": 20 })
        )
    );
    assert_eq!(
        run("B", json!({ "by": "11", "blocked": false })),
        one(
            "issue.set_blocked_by",
            json!({ "repo": "o/demo", "number": 10, "by": 11, "blocked": false })
        )
    );
    assert_eq!(
        run("l", json!({})),
        one(
            "task.create",
            json!({
                "name": "issue 10 Crash on start", "project": "demo", "issue": 10,
                "base": "auto", "priority": "normal",
            })
        )
    );
}

#[test]
fn exported_functions() {
    let mut host = host();
    host.invoke(
        "new_milestone",
        json!({ "repo": "o/demo", "bump": "major" }),
    )
    .unwrap();
    host.invoke(
        "new_issue",
        json!({ "project": "demo", "title": "t", "body": "b" }),
    )
    .unwrap();
    host.invoke(
        "draft_issue",
        json!({ "project": "demo", "description": "d" }),
    )
    .unwrap();
    let names: Vec<_> = host.take_calls().into_iter().map(|c| c.0).collect();
    assert_eq!(
        names,
        [
            "milestone.next",
            "milestone.create",
            "issue.create",
            "issue.draft",
        ]
    );
    // A dry run has no draft to show, and opens nothing.
    host.set_primitives(|_, _| Ok(json!({ "dry_run": true })));
    let out = host
        .invoke(
            "draft_issue",
            json!({ "project": "demo", "description": "d" }),
        )
        .unwrap();
    assert_eq!(out, json!({ "dry_run": true }));
    assert_eq!(host.take_calls().len(), 1);
}

/// The agent's text is shown and then posted exactly, never posted unseen.
#[test]
fn a_drafted_issue_is_confirmed_before_it_is_opened() {
    let mut host = host();
    let mut v = Screen::open(&mut host, "milestones", Surface::Tui);
    v.focus("o/demo/1");
    v.press(&mut host, "I");
    let sent = v.submit(&mut host, "issue", json!({ "description": "login breaks" }));
    host.take_calls();
    let rows = v.action_input(&sent.rows);
    let value = host
        .action("milestones", &sent.action, rows, sent.args)
        .unwrap();
    let made: Vec<String> = host.take_calls().into_iter().map(|c| c.0).collect();
    assert_eq!(made, ["issue.draft"]);

    let effects = host.action_result(
        v.view(),
        json!({ "action": "issue", "ok": true, "value": value }),
    );
    v.apply(&effects);
    let screen = v.text(&mut host);
    for wanted in ["The drafted issue", "Drafted", "Body", "Open issue"] {
        assert!(screen.contains(wanted), "`{wanted}`:\n{screen}");
    }

    // The cursor moved while the agent wrote: the draft keeps its milestone.
    v.focus("o/demo/2");
    let sent = v.submit(&mut host, "issue_confirm", json!({}));
    let rows = v.action_input(&sent.rows);
    let value = host
        .action("milestones", &sent.action, rows, sent.args)
        .unwrap();
    assert_eq!(
        host.take_calls(),
        [(
            "issue.create".to_owned(),
            json!({ "project": "demo", "title": "Drafted", "body": "Body", "milestone": "v1.0" })
        )]
    );
    let effects = host.action_result(
        v.view(),
        json!({ "action": "issue", "ok": true, "value": value }),
    );
    v.apply(&effects);
    assert!(v.state.get("mode").is_none(), "{}", v.state);
    assert!(v.state.get("draft").is_none(), "{}", v.state);
}

#[test]
fn the_first_milestone_can_be_created_from_an_empty_tab() {
    let mut host = FakeHost::start(Milestones, |name, _| {
        Ok(match name {
            "project.list" => json!([{ "name": "demo", "repo": "o/demo" }]),
            _ => json!({ "items": [] }),
        })
    });
    let mut s = Screen::open(&mut host, "milestones", Surface::Tui);
    s.press(&mut host, "n");
    let done = s.submit(&mut host, "new", json!({ "title": "v1.0" }));
    assert_eq!(done.args["repo"], "o/demo");
}

#[test]
fn every_state_draws_on_both_surfaces() {
    for page in ["milestones", "items"] {
        check_every_state(&mut host(), page);
    }
}
