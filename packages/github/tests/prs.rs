//! The package over a fake host: rows, actions, keys and both surfaces' widget trees.

#![allow(
    clippy::needless_pass_by_value,
    clippy::unnecessary_wraps,
    clippy::too_many_lines,
    reason = "fixtures read better with owned json! values and the host's signature"
)]

use serde_json::{Value, json};
use vett_pkg_github::Prs;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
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
    FakeHost::start(Prs::default(), primitives)
}

const ONE: &str = "o/vett#1";
const TWO: &str = "o/vett#2";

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
    assert_eq!(
        rows[0]["needs"],
        json!([
            { "text": "conflict", "tone": "danger" },
            { "text": "✘ CI", "tone": "danger" },
            { "text": "✘ alice +1", "tone": "warning" },
            { "text": "✎ 2", "tone": "info" },
        ])
    );
    assert_eq!(rows[0]["urgency"], 4);
    assert_eq!(rows[0]["failed"], "lint\ntest: 2 failed");
    assert_eq!(rows[0]["failed_url"], "https://ci/2");
    assert_eq!(
        rows[1]["needs"],
        json!([{ "text": "✔ CI", "tone": "success" }])
    );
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

/// The tags of the rules said the same again in a column of their own.
#[test]
fn the_desktop_has_one_column_for_what_a_pull_request_needs() {
    let mut h = host();
    let tree = |s: Surface, h: &mut FakeHost| {
        let screen = Screen::open(h, "prs", s);
        screen.render(h).to_string()
    };
    assert!(tree(Surface::Gui, &mut h).contains(r#""show_tags":false"#));
    assert!(!tree(Surface::Tui, &mut h).contains(r#""show_tags":false"#));
}

#[test]
fn the_desktop_turns_the_views_of_the_detail_with_keys() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "prs", Surface::Gui);
    for (key, page) in [("}", 2), ("}", 3), ("}", 1), ("{", 3)] {
        s.press(&mut h, key);
        assert_eq!(s.state["page"], page, "after `{key}`");
    }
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
    // The keys of its views pass while the detail is closed.
    assert_eq!(s.press(&mut h, "}"), json!({ "pass": true }));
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
        !text.contains("V review runs · M merge"),
        "merge is blocked:\n{text}"
    );
    s.press(&mut h, "}");
    let text = s.text(&mut h);
    for w in [
        "changes_requested",
        "2 unresolved",
        "conflicting",
        "3 total, 1 running",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    s.press(&mut h, "}");
    assert!(s.text(&mut h).contains("v1.0"));
    s.press(&mut h, "}");
    assert_eq!(s.state["page"], 1);
    s.press(&mut h, "{");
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
    assert!(s.text(&mut h).contains("Review 2 selected pull requests"));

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
        "\"checked\":false",
        "\"Mine\"",
        "\"item\":true",
        "Failing check",
        "Set board status…",
        "Open on GitHub",
        "\"primary\"",
        "Overview",
    ] {
        assert!(tree.contains(w), "`{w}` in {tree}");
    }
    assert!(!tree.contains("\"Merge…\""), "blocked: {tree}");
    for key in ["s", "m", "L", "I"] {
        s.press(&mut h, key);
        s.render(&mut h);
        s.press(&mut h, "esc");
    }
    assert_eq!(s.press(&mut h, "}"), json!({ "pass": true }));
    s.focus(TWO);
    let tree = s.render(&mut h).to_string();
    assert!(tree.contains("\"Mark ready\""));
}

#[test]
fn v_goes_to_the_review_runs_of_the_pr() {
    for surface in [Surface::Tui, Surface::Gui] {
        let mut h = host();
        let mut s = Screen::open(&mut h, "prs", surface);
        s.focus(TWO);
        let jump = json!({ "tab": "page:github:runs", "query": "repo:o/vett number:2" });
        assert_eq!(s.press(&mut h, "V")["open_tab"], jump);
        let tree = s.render(&mut h).to_string();
        assert_eq!(tree.contains("Review runs"), surface == Surface::Gui);
    }
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "prs");
}

/// The drop-down of `tree` labelled `label`.
fn menu<'a>(tree: &'a Value, label: &str) -> Option<&'a Value> {
    match tree {
        Value::Object(o) if tree["type"] == "menu" && tree["label"] == label => {
            o.contains_key("items").then_some(tree)
        }
        Value::Object(o) => o.values().find_map(|v| menu(v, label)),
        Value::Array(a) => a.iter().find_map(|v| menu(v, label)),
        _ => None,
    }
}

/// What picking `item` of the drop-down `label` does.
fn pick(tree: &Value, label: &str, item: &str) -> Value {
    let menu = menu(tree, label).unwrap_or_else(|| panic!("no `{label}` in {tree}"));
    let items = menu["items"].as_array().unwrap();
    let found = items.iter().find(|i| i["label"] == item);
    found.unwrap_or_else(|| panic!("no `{item}` in {menu}"))["effect"].clone()
}

#[test]
fn an_approval_with_others_still_asked_is_its_own_review_state() {
    let mut h = FakeHost::start(Prs::default(), |name, _| {
        let with = |n, review| pr(n, "x", json!({ "review_status": review }));
        Ok(match name {
            "project.list" => json!([{ "repo": "o/vett", "name": "vett" }]),
            _ => json!({ "items": [
                with(1, json!({ "status": "approved", "approved_by": ["a"], "pending_from": [] })),
                with(2, json!({ "status": "pending", "approved_by": ["a"], "pending_from": ["b"] })),
                with(3, json!({ "status": "pending", "approved_by": [], "pending_from": ["b"] })),
                with(4, json!({ "status": "pending" })),
            ] }),
        })
    });
    let rows = h.source("prs");
    let states: Vec<_> = rows.iter().map(|r| r["review"].as_str().unwrap()).collect();
    assert_eq!(
        states,
        ["approved", "partly_approved", "pending", "pending"]
    );
    let tree = Screen::open(&mut h, "prs", Surface::Gui).render(&mut h);
    assert_eq!(
        pick(&tree, "Review", "Approved, waiting for others")["query"],
        "review:partly_approved"
    );
}

#[test]
fn drop_downs_filter_and_group() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "prs", Surface::Gui);
    // As the page starts, with a pull request hidden by the filter.
    let e = |s: &Screen, h: &mut FakeHost, label: &str, item: &str| pick(&s.render(h), label, item);
    s.query = "is:mine".into();
    assert_eq!(
        e(&s, &mut h, "Checks", "Passing"),
        json!({ "query": "is:mine ci:success" }),
        "a value of a row not shown"
    );
    s.query = "ci:failure labels:bug".into();
    let tree = s.render(&mut h);
    assert_eq!(menu(&tree, "Checks").unwrap()["value"], "Failing");
    assert_eq!(menu(&tree, "Label").unwrap()["value"], "bug");
    assert_eq!(
        pick(&tree, "Review", "Changes requested")["query"],
        "ci:failure labels:bug review:changes_requested"
    );
    assert_eq!(pick(&tree, "Label", "Any")["query"], "ci:failure");

    s.query = "is:mine".into();
    let set = e(&s, &mut h, "Group by", "Author");
    assert_eq!(set["query"], "is:mine group:author");
    s.apply(&set);
    s.query = "is:mine group:author".into();
    assert_eq!(e(&s, &mut h, "Group by", "None")["query"], "is:mine");
    // The page starts with a sort: a pick replaces it.
    s.query = "is:mine sort:urgency-desc".into();
    let tree = s.render(&mut h);
    assert_eq!(menu(&tree, "Sort").unwrap()["value"], "Most urgent");
    assert_eq!(
        pick(&tree, "Sort", "Title")["query"],
        "is:mine sort:title-asc"
    );
    // Typed: theirs to remove.
    s.query = "group:project".into();
    let e = e(&s, &mut h, "Group by", "Checks");
    assert_eq!(
        e,
        json!({ "notify": "remove group:project from the filter text first" })
    );

    let tui = Screen::open(&mut h, "prs", Surface::Tui);
    assert!(menu(&tui.render(&mut h), "Group by").is_none());
}

#[test]
fn every_order_and_grouping_offered_is_one_of_the_page() {
    let mut h = host();
    let spec = h.declaration().tabs["prs"].clone();
    let fields = spec["fields"].as_array().unwrap();
    let s = Screen::open(&mut h, "prs", Surface::Gui);
    let tree = s.render(&mut h);
    for (label, word) in [("Sort", "sort:"), ("Group by", "group:")] {
        for item in &menu(&tree, label).unwrap()["items"].as_array().unwrap()[1..] {
            let query = item["effect"]["query"].as_str().unwrap();
            let key = query.split(word).nth(1).unwrap();
            let key = key.trim_end_matches("-asc").trim_end_matches("-desc");
            let field = fields.iter().find(|f| f["key"] == key);
            let field = field.unwrap_or_else(|| panic!("no field `{key}`"));
            assert!(word != "sort:" || field["sortable"] != false, "{key}");
        }
    }
}

fn phone(h: &mut FakeHost) -> Screen {
    Screen::open(h, "prs", Surface::Mobile)
}

/// Taps the card of `id`, as the app does: highlights it and runs the click command.
fn tap_card(s: &mut Screen, h: &mut FakeHost, id: &str) {
    s.focus(id);
    s.press(h, "enter");
}

#[test]
fn a_phone_lists_cards_and_opens_one() {
    let mut h = host();
    let mut s = phone(&mut h);
    let list = s.render(&mut h).to_string();
    assert!(list.contains(r#""type":"cards""#), "{list}");
    assert!(!list.contains("Comment…"), "{list}");
    tap_card(&mut s, &mut h, ONE);
    let detail = s.render(&mut h).to_string();
    for w in ["o/vett#1", "Fix login", "vett/b1 → main", "Failing check"] {
        assert!(detail.contains(w), "`{w}` in {detail}");
    }
    assert!(!detail.contains("cards"), "{detail}");
    assert!(!detail.contains("Merge…"), "it conflicts: {detail}");
    // Tapping a view's title sets its number.
    assert!(detail.contains(r#""select":{"state_key":"page"}"#));
    s.state["page"] = json!(2);
    assert!(s.render(&mut h).to_string().contains("2 unresolved"));
    s.tap(&mut h, "Back");
    let back = s.render(&mut h).to_string();
    assert!(
        back.contains(r#""type":"cards""#) && !back.contains("Overview"),
        "{back}"
    );
}

#[test]
fn a_phone_filters_with_its_toolbar() {
    let mut h = host();
    let mut s = phone(&mut h);
    assert_eq!(s.tap(&mut h, "Mine"), json!({ "query": "is:mine" }));
    s.query = "is:mine".into();
    let tree = s.render(&mut h);
    assert_eq!(
        pick(&tree, "Checks", "Passing")["query"],
        "is:mine ci:success"
    );
    assert_eq!(
        pick(&tree, "Sort", "Title")["query"],
        "is:mine sort:title-asc"
    );
    s.query = "is:mine ci:success".into();
    let none = s.render(&mut h).to_string();
    assert!(none.contains("untick Mine"), "{none}");
}

#[test]
fn a_phone_submits_the_forms_of_the_open_pull_request() {
    let mut h = FakeHost::start(Prs::default(), |name, args| {
        Ok(match name {
            "pr.list" if args["mine"] != true => json!({ "items": [
                failing(), pr(3, "Fine", json!({})),
            ] }),
            _ => primitives(name, args)?,
        })
    });
    let three = "o/vett#3";
    let mut s = phone(&mut h);
    tap_card(&mut s, &mut h, three);
    s.tap(&mut h, "Comment…");
    let done = s.submit(&mut h, "comment", json!({ "body": "nice" }));
    assert_eq!(
        (done.action.as_str(), done.rows, &done.args["body"]),
        ("comment", vec![three.to_owned()], &json!("nice"))
    );
    s.tap(&mut h, "Back");
    assert!(s.state.get("mode").is_none());
    assert_eq!(s.state["detail"], true, "back to the pull request");

    s.tap(&mut h, "Merge…");
    let form = s.render(&mut h).to_string();
    assert!(form.contains("Merge o/vett#3?"), "{form}");
    let done = s.submit(&mut h, "merge", json!({ "force": true }));
    assert_eq!(done.rows, [three]);
    assert_eq!(
        done.args,
        json!({ "method": "squash", "stack": false, "force": true })
    );
    // What was ticked is not kept for the next one.
    s.tap(&mut h, "Back");
    s.tap(&mut h, "Merge…");
    assert_eq!(
        s.submit(&mut h, "merge", json!({})).args["force"],
        json!(false)
    );
}

#[test]
fn a_phone_has_a_button_for_every_command_of_a_pull_request() {
    let mut h = host();
    let mut s = phone(&mut h);
    tap_card(&mut s, &mut h, ONE);
    for (label, mode) in [
        ("Review…", "review"),
        ("Comment…", "comment"),
        ("Assign…", "assign"),
        ("Set board status…", "status"),
        ("Set milestone…", "milestone"),
        ("Edit labels…", "labels"),
        ("New issue…", "issue"),
    ] {
        s.tap(&mut h, label);
        assert_eq!(s.state["mode"], mode);
        s.tap(&mut h, "Back");
    }
    for (label, action) in [
        ("Add to the merge train", "train"),
        ("Convert to draft", "draft"),
    ] {
        let sent = s.tap(&mut h, label);
        assert_eq!(sent, json!({ "action": action, "rows": [ONE] }));
    }
    let url = "https://github.com/o/vett/pull/1";
    assert_eq!(s.tap(&mut h, "Copy URL")["copy"], url);
    let runs = json!({ "tab": "page:github:runs", "query": "repo:o/vett number:1" });
    assert_eq!(s.tap(&mut h, "Review runs")["open_tab"], runs);
}

#[test]
fn a_phone_acts_on_the_selected_from_the_list_only() {
    let mut h = host();
    let mut s = phone(&mut h);
    s.select(&[ONE, TWO]);
    s.tap(&mut h, "Edit labels… (2)");
    let form = s.render(&mut h).to_string();
    assert!(
        form.contains("Labels of 2 selected pull requests"),
        "{form}"
    );
    let done = s.submit(&mut h, "labels", json!({ "edit": "+a" }));
    assert_eq!(done.rows, [ONE, TWO]);
    s.tap(&mut h, "Back");
    assert_eq!(
        s.tap(&mut h, "Add to the merge train (2)")["action"],
        "train"
    );

    // One is selected and another is highlighted: the form names the one it changes.
    s.select(&[TWO]);
    s.focus(ONE);
    s.tap(&mut h, "Edit labels… (1)");
    assert!(
        s.render(&mut h)
            .to_string()
            .contains("Labels of o/vett#2 (now")
    );
    s.tap(&mut h, "Back");

    // The form of the open one would change the selected one.
    tap_card(&mut s, &mut h, ONE);
    let refused = s.tap(&mut h, "Comment…");
    assert!(refused["notify"].as_str().unwrap().contains("others"));
    assert!(s.state.get("mode").is_none());
}

#[test]
fn what_the_list_lacks_is_said_and_a_form_starts_as_the_project_is_set_to() {
    let mut h = FakeHost::start(Prs::default(), |name, args| match name {
        "pr.list" => {
            let mut list = json!({ "items": [pr(3, "Fine", json!({}))] });
            list["warnings"] = json!([{ "repo": "o/gone", "message": "no such repository" }]);
            Ok(list)
        }
        "setting.list" => Ok(json!({ "settings": [
            { "key": "pr.merge_method", "value": "rebase" },
        ] })),
        _ => primitives(name, args),
    });
    let mut s = Screen::open(&mut h, "prs", Surface::Tui);
    let text = s.text(&mut h);
    assert!(
        text.contains("no pull requests of o/gone: no such repository"),
        "{text}"
    );
    s.press(&mut h, "M");
    assert_eq!(
        s.submit(&mut h, "merge", json!({})).args,
        json!({ "method": "rebase", "stack": false, "force": false })
    );
}

#[test]
fn typed_values_are_not_dropped() {
    let mut h = host();
    let rows = h.source("prs");
    let e = h
        .action("prs", "review", rows.clone(), json!({ "agents": "two" }))
        .unwrap_err();
    assert!(e.message.contains("agents"), "{e}");
    h.take_calls();
    let input = rows[..1].to_vec();
    h.action(
        "prs",
        "milestone",
        input.clone(),
        json!({ "milestone": "" }),
    )
    .unwrap();
    h.action(
        "prs",
        "labels",
        input,
        json!({ "edit": "+\"good first issue\" -bug" }),
    )
    .unwrap();
    let calls = h.take_calls();
    assert!(
        calls[0].1.get("milestone").is_none(),
        "empty clears it: {:?}",
        calls[0]
    );
    assert_eq!(
        (&calls[1].1["add"], &calls[1].1["remove"]),
        (&json!(["good first issue"]), &json!(["bug"]))
    );
}

#[test]
fn a_bulk_action_that_fails_says_what_it_changed() {
    let mut h = FakeHost::start(Prs::default(), |name, args| {
        if name == "forge.add_assignees" && args["number"] == 2 {
            return Err(Error::failed("no such user"));
        }
        primitives(name, args)
    });
    let rows = h.source("prs");
    let e = h
        .action("prs", "assign", rows, json!({ "add": "ann" }))
        .unwrap_err();
    assert_eq!(
        e.message,
        "o/vett#2: no such user (1 of 2 were done before it)"
    );
}
