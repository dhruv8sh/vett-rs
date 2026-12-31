//! The issues page over a fake host: rows, filters, keys, forms, actions and both surfaces.

use serde_json::{Value, json};
use vett_pkg_github::Issues;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Error, Surface};

const SURFACES: [Surface; 2] = [Surface::Tui, Surface::Gui];
const LOGIN: &str = "o/web#10";
const EPIC: &str = "o/web#20";
const TOKENS: &str = "o/web#11";
const PAGES: &str = "o/api#7";

fn issue(repo: &str, number: u32, title: &str) -> Value {
    json!({
        "repo": repo, "number": number, "title": title, "author": "ann", "assignees": [],
        "state": "open", "labels": [], "milestone": null, "board_status": null,
        "parent": null, "blocked_by": [], "updated_at": "2026-12-18T12:00:00Z",
        "url": format!("https://github.com/{repo}/issues/{number}"),
    })
}

fn login() -> Value {
    let mut i = issue("o/web", 10, "Login page");
    i["assignees"] = json!(["me", "bob"]);
    i["labels"] = json!(["bug", "p1"]);
    i["milestone"] = json!("v1.0");
    i["board_status"] = json!({ "project": "Work", "name": "Todo", "color": "GRAY" });
    i
}

fn graph() -> Value {
    let node = |key: &str, title: &str, status: &str, parent: Value| {
        json!({
            "key": key, "title": title, "state": "open", "status": status, "parent": parent,
            "closing_prs": [],
        })
    };
    let mut tokens = node(TOKENS, "Tokens", "in_progress", Value::Null);
    tokens["closing_prs"] = json!([
        { "number": 30, "title": "Tokens", "state": "open", "url": "u" },
        { "number": 29, "title": "Tokens", "state": "closed", "url": "u" },
    ]);
    json!({
        "nodes": [
            node(LOGIN, "Login page", "blocked", json!(EPIC)),
            tokens,
            node(EPIC, "Accounts", "epic", Value::Null),
            node(PAGES, "Paging", "ready", Value::Null),
        ],
        "ready": [TOKENS, PAGES],
        "blocked": [{ "key": LOGIN, "by": [TOKENS, PAGES] }],
        "critical_paths": [], "cycles": [], "warnings": [],
    })
}

#[allow(clippy::unnecessary_wraps, reason = "what answers a primitive")]
fn answer(name: &str, args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "project.list" => json!([
            { "name": "web", "repo": "o/web" },
            { "name": "api", "repo": "o/api" },
            { "name": "notes", "repo": null },
        ]),
        "issue.list" if args["mine"] == true => json!({ "items": [login()], "warnings": [] }),
        "issue.list" => json!({ "items": [
            login(),
            issue("o/web", 11, "Tokens"),
            issue("o/web", 20, "Accounts"),
            issue("o/api", 7, "Paging"),
        ], "warnings": [] }),
        "issue.graph" => graph(),
        "issue.get" => json!({
            "repo": args["repo"], "number": args["number"], "body": "It **hangs** on submit.",
            "comments": [
                { "author": "bob", "body": "Since v2." },
                { "author": "eve", "body": "Same here." },
            ],
        }),
        "issue.draft" => json!({ "title": "Drafted", "body": "Body" }),
        _ => json!({ "ran": name }),
    })
}

fn host() -> FakeHost {
    FakeHost::start(Issues::default(), answer)
}

fn down(message: &str) -> Error {
    Error::new("unavailable", message)
}

#[test]
fn rows_join_the_list_and_the_graph() {
    let mut host = host();
    let rows = host.source("issues");
    assert_eq!(
        rows[0],
        json!({
            "id": LOGIN, "project": "web", "repo": "o/web", "kind": "issue", "number": 10,
            "ref": "#10", "title": "Login page", "author": "ann", "assignees": ["me", "bob"], "mine": true,
            "work": "blocked", "milestone": "v1.0", "labels": ["bug", "p1"], "status": "Todo",
            "parent": 20, "parent_text": "#20 Accounts",
            // One of another repository keeps its name.
            "blocked_by": ["#11", PAGES], "blockers": ["#11 Tokens", "o/api#7 Paging"],
            "updated": "2026-12-18T12:00:00Z", "url": "https://github.com/o/web/issues/10",
        })
    );
    // In no milestone, and started: not ready to start, though the graph lists it as ready.
    assert_eq!(rows[1]["work"], "in_progress");
    assert_eq!(rows[1]["prs"], json!(["#30"]));
    assert_eq!(rows[1]["blocks"], json!(["#10"]));
    assert_eq!(rows[1]["blocking"], json!(["#10 Login page"]));
    assert_eq!(
        (&rows[1]["mine"], rows[1].get("milestone")),
        (&json!(false), None)
    );
    assert_eq!(rows[2]["work"], "epic");
    assert_eq!(rows[3]["work"], "ready");
    assert_eq!(rows[3]["project"], "api");
    assert_eq!(rows[3]["blocking"], json!(["o/web#10 Login page"]));

    let calls = host.take_calls();
    assert_eq!(
        calls[1..],
        [
            (
                "issue.list".to_owned(),
                json!({ "scope": "all", "state": "open", "limit": 500 })
            ),
            (
                "issue.list".to_owned(),
                json!({ "scope": "all", "state": "open", "mine": true, "limit": 500 })
            ),
            ("issue.graph".to_owned(), json!({ "scope": "all" })),
            ("task.list".to_owned(), json!({})),
        ]
    );
}

#[test]
fn without_the_graph_the_list_still_shows() {
    let mut host = host();
    host.set_primitives(|name, args| match name {
        "issue.graph" => Err(down("rate limited")),
        "issue.list" if args["mine"] == true => Err(down("no login")),
        "issue.list" => {
            let mut blocked = login();
            blocked["blocked_by"] = json!([11]);
            blocked["parent"] = json!(20);
            Ok(json!({ "items": [blocked, issue("o/api", 7, "Paging")], "warnings": [] }))
        }
        _ => answer(name, args),
    });
    let rows = host.source("issues");
    assert_eq!(rows.len(), 2);
    // What the list itself says counts; nothing is called ready without the graph.
    assert_eq!(rows[0]["work"], "blocked");
    assert_eq!(rows[0]["blockers"], json!(["#11"]));
    assert_eq!(rows[0]["parent_text"], "#20");
    assert!(rows[1].get("work").is_none(), "{}", rows[1]);

    let mut s = Screen::open(&mut host, "issues", Surface::Tui);
    let text = s.text(&mut host);
    for w in [
        "Paging",
        "Blocked 1",
        "cannot tell which are yours: no login (and 1 more)",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    s.focus(PAGES);
    s.press(&mut host, "enter");
    let text = s.text(&mut host);
    assert!(text.contains("its blockers could not be loaded"), "{text}");
}

#[test]
fn a_failing_project_hides_no_other() {
    let warning =
        |message: &str| json!([{ "repo": "o/web", "code": "unavailable", "message": message }]);
    let mut host = host();
    host.set_primitives(move |name, args| {
        Ok(match name {
            "issue.list" => {
                json!({ "items": [issue("o/api", 7, "Paging")], "warnings": warning("moved") })
            }
            "issue.graph" => {
                let mut g = graph();
                g["warnings"] = warning("moved");
                g
            }
            _ => return answer(name, args),
        })
    });
    for size in [(160, 48), (80, 24)] {
        let mut s = Screen::open(&mut host, "issues", Surface::Tui);
        s.size = size;
        let text = s.text(&mut host);
        // Said once, not once per request.
        for w in ["Paging", "Ready 1", "no issues of o/web: moved"] {
            assert!(text.contains(w), "`{w}`:\n{text}");
        }
        assert!(!text.contains("more)"), "{text}");
    }
}

#[test]
fn an_empty_page_says_what_to_do() {
    let mut host = host();
    host.set_primitives(|name, args| match name {
        "issue.list" => Ok(json!({ "items": [], "warnings": [] })),
        _ => answer(name, args),
    });
    let mut s = Screen::open(&mut host, "issues", Surface::Tui);
    assert!(s.text(&mut host).contains("no open issues: n creates one"));
    // The first issue needs no row.
    s.press(&mut host, "n");
    let sent = s.submit(&mut host, "new", json!({ "title": "First" }));
    assert_eq!((&sent.args["project"], sent.rows.len()), (&json!("api"), 0));

    host.set_primitives(|name, _| {
        Ok(match name {
            "project.list" => json!([]),
            _ => json!({ "items": [], "warnings": [] }),
        })
    });
    let mut s = Screen::open(&mut host, "issues", Surface::Tui);
    assert!(s.text(&mut host).contains("no GitHub repository yet"));
    let effects = s.press(&mut host, "n");
    assert!(
        effects["notify"]
            .as_str()
            .unwrap()
            .contains("add a project")
    );
}

#[test]
fn the_view_on_both_surfaces() {
    let mut host = host();
    let mut tui = Screen::open(&mut host, "issues", Surface::Tui);
    let text = tui.text(&mut host);
    for w in [
        "Issues (4)",
        "Login page",
        "web",
        "bug, p1",
        "v1.0",
        "me, bob",
        "Todo",
        "#11, o/api#7",
        "Ready 1",
        "Blocked 1",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    tui.press(&mut host, "enter");
    let text = tui.text(&mut host);
    for w in [
        "Issue o/web#10",
        "#20 Accounts",
        "#11 Tokens",
        "o/api#7 Paging",
        "me, bob",
        "blocked by",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    tui.focus(TOKENS);
    let text = tui.text(&mut host);
    for w in [
        "in progress",
        "blocks",
        "#10 Login page",
        "nobody",
        "not on a board",
        "#30",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }

    tui.size = (80, 24);
    let text = tui.text(&mut host);
    assert!(
        text.contains("Login page") && text.contains("Issue o/web#11"),
        "{text}"
    );
    tui.press(&mut host, "esc");
    let text = tui.text(&mut host);
    for w in ["Login page", "web", "#11, o/api"] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }

    let gui = Screen::open(&mut host, "issues", Surface::Gui);
    let tree = gui.render(&mut host).to_string();
    for w in [
        "New issue…",
        "Ready to start",
        "\"Mine\"",
        "Issue o/web#10",
        "Comment…",
        "Assign…",
        "Set milestone…",
        "Edit labels…",
        "Set parent…",
        "Edit blockers…",
        "Copy URL",
        "Open on GitHub",
    ] {
        assert!(tree.contains(w), "`{w}`: {tree}");
    }
}

/// The button of `tree` labelled `label`.
fn widget<'a>(tree: &'a Value, label: &str) -> &'a Value {
    fn find<'a>(v: &'a Value, label: &str) -> Option<&'a Value> {
        match v {
            Value::Object(o) if v["label"] == label && o.contains_key("effect") => Some(v),
            Value::Object(o) => o.values().find_map(|v| find(v, label)),
            Value::Array(a) => a.iter().find_map(|v| find(v, label)),
            _ => None,
        }
    }
    find(tree, label).unwrap_or_else(|| panic!("`{label}`: {tree}"))
}

#[test]
fn quick_filters_change_the_query() {
    let mut host = host();
    let s = Screen::open(&mut host, "issues", Surface::Tui);
    let mut run = |name: &str, query: &str| {
        let mut view = s.view();
        view.model["query"] = json!(query);
        host.command(name, Value::Null, view)["query"].clone()
    };
    for (name, from, to) in [
        ("ready", "", "is:ready"),
        ("ready", "is:ready label:bug", "label:bug"),
        // An issue is never both.
        ("ready", "is:blocked is:mine", "is:ready is:mine"),
        ("blocked", "is:ready \"a  b\"", "is:blocked \"a b\""),
        ("mine", "is:blocked", "is:mine is:blocked"),
        ("mine", "is:mine", ""),
    ] {
        assert_eq!(run(name, from), to, "{name} on `{from}`");
    }

    let mut view = s.view();
    view.model["query"] = json!("is:ready");
    view.model["rows"] = json!([]);
    let tree = host.render(view.clone()).to_string();
    assert!(tree.contains("nothing here is ready to start"), "{tree}");
    view.surface = Surface::Gui;
    let tree = host.render(view);
    // A check box: ticked while it filters, empty while it does not.
    for (label, on) in [
        ("Ready to start", true),
        ("Mine", false),
        ("Blocked", false),
    ] {
        let found = widget(&tree, label);
        assert_eq!(found["checked"], on, "{label}: {found}");
    }
}

#[test]
fn keys_open_copy_and_prefill() {
    let mut host = host();
    for surface in SURFACES {
        let mut s = Screen::open(&mut host, "issues", surface);
        let url = "https://github.com/o/web/issues/10";
        assert_eq!(s.press(&mut host, "o"), json!({ "open_url": url }));
        assert_eq!(s.press(&mut host, "y"), json!({ "copy": url }));
        for (key, heading) in [
            ("n", "New issue"),
            ("L", "Labels of o/web#10: bug, p1"),
            ("m", "Milestone of o/web#10"),
            ("A", "Assign o/web#10: me, bob"),
            ("c", "Comment on o/web#10"),
            ("B", "Blockers of o/web#10: #11, o/api#7"),
            ("P", "Parent of o/web#10"),
        ] {
            s.press(&mut host, key);
            let tree = s.render(&mut host).to_string();
            assert!(tree.contains(heading), "{surface:?} {key}: {tree}");
            s.press(&mut host, "esc");
            assert!(s.state.get("mode").is_none());
        }
        // The form is about what it changes: the selection, not the cursor.
        s.select(&[TOKENS]);
        s.press(&mut host, "m");
        let tree = s.render(&mut host).to_string();
        assert!(tree.contains("Milestone of o/web#11"), "{tree}");
        assert_eq!(s.forms["milestone"]["milestone"], "");
        s.select(&[LOGIN, TOKENS]);
        s.press(&mut host, "L");
        let tree = s.render(&mut host).to_string();
        assert!(tree.contains("\"Labels of 2 selected issues\""), "{tree}");
        for key in ["c", "B"] {
            let effects = s.press(&mut host, key);
            let why = effects["notify"].as_str().expect("a notice");
            assert!(why.contains("takes one issue"), "{why}");
        }
    }
    let mut empty = Screen::with_rows(&host, "issues", Surface::Tui, &[]);
    for key in ["o", "y", "L", "m", "A", "c", "B", "P"] {
        let effects = empty.press(&mut host, key);
        assert_eq!(effects["notify"], "no issue selected", "{key}");
    }
}

/// Opens the form of `key` on the first issue, submits `values` and runs what it asks for.
fn drive(host: &mut FakeHost, key: &str, values: Value) -> Vec<(String, Value)> {
    let mut s = Screen::open(host, "issues", Surface::Tui);
    s.press(host, key);
    let form = s.state["mode"].as_str().expect("a form").to_owned();
    let sent = s.submit(host, &form, values);
    let rows = s.action_input(&sent.rows);
    host.take_calls();
    host.action("issues", &sent.action, rows, sent.args)
        .expect("the action");
    host.take_calls()
}

#[test]
fn forms_run_the_primitives() {
    let mut host = host();
    for (key, values, name, args) in [
        (
            "L",
            json!({ "edit": "+p0 -p1" }),
            "forge.edit_labels",
            json!({ "repo": "o/web", "number": 10, "kind": "issue", "add": ["p0"], "remove": ["p1"] }),
        ),
        (
            "m",
            json!({ "milestone": "v2.0" }),
            "forge.set_milestone",
            json!({ "repo": "o/web", "number": 10, "kind": "issue", "milestone": "v2.0" }),
        ),
        (
            "m",
            json!({ "milestone": "" }),
            "forge.set_milestone",
            json!({ "repo": "o/web", "number": 10, "kind": "issue" }),
        ),
        (
            "A",
            json!({ "add": "bob, eve" }),
            "forge.add_assignees",
            json!({ "repo": "o/web", "number": 10, "add": ["bob", "eve"] }),
        ),
        (
            "c",
            json!({ "body": "On it" }),
            "forge.comment",
            json!({ "repo": "o/web", "number": 10, "body": "On it" }),
        ),
        (
            "B",
            json!({ "by": "#12" }),
            "issue.set_blocked_by",
            json!({ "repo": "o/web", "number": 10, "by": 12, "blocked": true }),
        ),
        (
            "P",
            json!({ "parent": "21" }),
            "issue.set_parent",
            json!({ "repo": "o/web", "number": 10, "parent": 21 }),
        ),
        (
            "n",
            json!({ "title": "Logout", "description": "It hangs", "labels": "bug, p1", "milestone": "v1.0" }),
            "issue.create",
            json!({ "project": "web", "title": "Logout", "body": "It hangs", "labels": ["bug", "p1"], "milestone": "v1.0" }),
        ),
        (
            "n",
            json!({ "project": "api", "description": "It hangs" }),
            "issue.draft",
            json!({ "project": "api", "description": "It hangs" }),
        ),
    ] {
        assert_eq!(
            drive(&mut host, key, values),
            [(name.to_owned(), args)],
            "{key}"
        );
    }
    let refused = host.action("issues", "new", vec![], json!({ "project": "web" }));
    assert!(refused.unwrap_err().message.contains("title"));
    assert!(host.action("issues", "nope", vec![], Value::Null).is_err());
}

#[test]
fn selected_issues_change_together() {
    let mut host = host();
    let s = Screen::open(&mut host, "issues", Surface::Tui);
    let rows = s.action_input(&[LOGIN.to_owned(), PAGES.to_owned()]);
    host.take_calls();
    for action in ["labels", "milestone", "assign", "parent"] {
        host.action(
            "issues",
            action,
            rows.clone(),
            json!({ "parent": 1, "add": "x" }),
        )
        .unwrap();
        let on: Vec<Value> = host
            .take_calls()
            .into_iter()
            .map(|(_, a)| a["repo"].clone())
            .collect();
        assert_eq!(on, ["o/web", "o/api"], "{action}");
    }
}

/// The agent's text is shown and then posted exactly, never posted unseen.
#[test]
fn a_drafted_issue_is_confirmed_before_it_is_opened() {
    let mut host = host();
    let mut s = Screen::open(&mut host, "issues", Surface::Tui);
    s.press(&mut host, "n");
    let mut run = |s: &mut Screen, form: &str, values: Value| {
        let sent = s.submit(&mut host, form, values);
        let rows = s.action_input(&sent.rows);
        host.take_calls();
        let value = host
            .action("issues", &sent.action, rows, sent.args)
            .unwrap();
        let calls = host.take_calls();
        let result = json!({ "action": "new", "ok": true, "value": value });
        let effects = host.action_result(s.view(), result);
        s.apply(&effects);
        (calls, s.text(&mut host))
    };
    let (calls, text) = run(
        &mut s,
        "new",
        json!({ "description": "login breaks", "labels": "bug" }),
    );
    assert_eq!(calls[0].0, "issue.draft");
    for w in ["The drafted issue", "Drafted", "Body", "Create issue"] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    // The cursor moved while the agent wrote: the draft keeps its project.
    s.focus(PAGES);
    let (calls, _) = run(&mut s, "new_confirm", json!({}));
    assert_eq!(
        calls,
        [(
            "issue.create".to_owned(),
            json!({ "project": "web", "title": "Drafted", "body": "Body", "labels": ["bug"] })
        )]
    );
    assert!(s.state.get("mode").is_none(), "{}", s.state);
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "issues");
}

#[test]
fn enter_opens_the_issue_and_closes_it() {
    let mut host = host();
    for surface in SURFACES {
        // The desktop's pane is open from the start: `enter` fills it and does not close it.
        let mut s = Screen::open(&mut host, "issues", surface);
        host.take_calls();
        s.press(&mut host, "enter");
        assert_eq!(
            host.take_calls(),
            [(
                "issue.get".to_owned(),
                json!({ "repo": "o/web", "number": 10 })
            )]
        );
        let tree = s.render(&mut host).to_string();
        for w in ["It **hangs** on submit.", "bob", "Since v2.", "Same here."] {
            assert!(tree.contains(w), "{surface:?} `{w}`: {tree}");
        }
        // Another issue does not show this one's text.
        s.focus(TOKENS);
        let tree = s.render(&mut host).to_string();
        // (The desktop's buttons carry the state, so only what is drawn counts.)
        assert!(
            !tree.contains(r#""type":"markdown""#) && tree.contains("Issue o/web#11"),
            "{surface:?}: {tree}"
        );
        s.focus(LOGIN);
        s.press(&mut host, "enter");
        assert_eq!(s.state["detail"], false);
        assert_eq!(host.take_calls(), [], "closing asks for nothing");
        // Opened again, it is as it is now.
        s.press(&mut host, "enter");
        assert_eq!(host.take_calls().len(), 1);
        s.press(&mut host, "esc");
        assert_eq!(s.state["detail"], false);
    }
    let mut s = Screen::open(&mut host, "issues", Surface::Tui);
    s.press(&mut host, "enter");
    let text = s.text(&mut host);
    for w in ["blocked by", "Description", "on submit.", "Since v2."] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
}

#[test]
fn the_desktop_opens_the_issue_with_a_button() {
    let mut host = host();
    let mut s = Screen::open(&mut host, "issues", Surface::Gui);
    assert!(s.render(&mut host).to_string().contains("Show description"));
    let rows = s.action_input(&[LOGIN.to_owned()]);
    let value = host.action("issues", "details", rows, Value::Null).unwrap();
    let result = json!({ "action": "details", "ok": true, "dry_run": false, "value": value });
    let effects = host.action_result(s.view(), result);
    s.apply(&effects);
    let tree = s.render(&mut host).to_string();
    assert!(tree.contains("on submit.") && !tree.contains("Show description"));
}

#[test]
fn an_issue_that_cannot_be_read_says_why() {
    let mut host = host();
    let mut s = Screen::open(&mut host, "issues", Surface::Tui);
    host.set_primitives(|_, _| Err(down("GitHub is down")));
    s.press(&mut host, "enter");
    let text = s.text(&mut host);
    assert!(
        text.contains("could not read the issue") && text.contains("Login page"),
        "{text}"
    );
}

#[test]
fn a_long_issue_keeps_its_latest_comments_in_a_small_state() {
    let mut host = host();
    let mut s = Screen::open(&mut host, "issues", Surface::Tui);
    host.set_primitives(|_, _| {
        let comments: Vec<Value> = (0..40)
            .map(|i| json!({ "author": format!("user{i}"), "body": "é".repeat(5000) }))
            .collect();
        Ok(json!({ "body": "é".repeat(50_000), "comments": comments }))
    });
    s.press(&mut host, "enter");
    assert!(s.state.to_string().chars().count() < 14_000);
    let tree = s.render(&mut host).to_string();
    assert!(tree.contains("user39") && !tree.contains("user0\""));
    assert!(tree.contains("earlier: o opens the issue") && tree.contains("Long text is cut"));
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
fn drop_downs_filter_and_group() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "issues", Surface::Gui);
    let used = s.extras["filters"].clone();
    for (label, field, word) in [
        ("Assignee", "assignees", "assignee"),
        ("Author", "author", "author"),
        ("Label", "labels", "label"),
        ("Milestone", "milestone", "milestone"),
        ("Status", "status", "status"),
    ] {
        let tree = s.render(&mut h);
        let Some(first) = used[field][0].as_str() else {
            assert!(menu(&tree, label).is_none(), "nothing to choose: {label}");
            continue;
        };
        let query = pick(&tree, label, first)["query"].to_string();
        assert!(query.contains(&format!("{word}:")), "{label}: {query}");
    }
    assert!(used["labels"][0].is_string(), "{used}");
    assert_eq!(
        pick(&s.render(&mut h), "Group by", "Work")["query"],
        "group:work"
    );
    assert_eq!(
        pick(&s.render(&mut h), "Sort", "Recently updated")["query"],
        "sort:updated-desc"
    );
    s.query = "is:ready by:ann".into();
    assert_eq!(
        pick(&s.render(&mut h), "Author", "Any")["query"],
        "is:ready"
    );
}

#[test]
fn every_order_and_grouping_offered_is_one_of_the_page() {
    let mut h = host();
    let spec = h.declaration().tabs["issues"].clone();
    let fields = spec["fields"].as_array().unwrap();
    let s = Screen::open(&mut h, "issues", Surface::Gui);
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

/// What a tap on the card of `id` does.
fn tap_card(s: &mut Screen, host: &mut FakeHost, id: &str) {
    s.focus(id);
    s.press(host, "enter");
}

#[test]
fn a_phone_opens_an_issue_and_goes_back() {
    let mut host = host();
    let mut s = Screen::open(&mut host, "issues", Surface::Mobile);
    let list = s.render(&mut host).to_string();
    assert!(
        list.contains(r#""type":"cards""#) && list.contains(r#""ref""#),
        "{list}"
    );
    assert!(!list.contains("Issue o/web#10"), "{list}");
    tap_card(&mut s, &mut host, LOGIN);
    let detail = s.render(&mut host).to_string();
    for w in ["Issue o/web#10", "#11 Tokens", "on submit.", "Since v2."] {
        assert!(detail.contains(w), "`{w}`: {detail}");
    }
    assert!(!detail.contains(r#""type":"cards""#), "{detail}");
    let url = "https://github.com/o/web/issues/10";
    assert_eq!(s.tap(&mut host, "Copy URL"), json!({ "copy": url }));
    s.tap(&mut host, "Back");
    assert!(
        s.render(&mut host)
            .to_string()
            .contains(r#""type":"cards""#)
    );
    // The same card opens again: a tap never closes.
    for _ in 0..2 {
        tap_card(&mut s, &mut host, LOGIN);
        assert_eq!(s.state["detail"], true);
    }
}

#[test]
fn a_phone_filters_and_says_what_to_untick() {
    let mut host = host();
    let mut s = Screen::open(&mut host, "issues", Surface::Mobile);
    for (label, query) in [
        ("Mine", "is:mine"),
        ("Ready to start", "is:ready"),
        ("Blocked", "is:blocked"),
        ("Recently updated", "sort:updated-desc"),
        ("bug", "label:bug"),
    ] {
        assert_eq!(s.tap(&mut host, label)["query"], query, "{label}");
    }
    s.query = "is:mine by:nobody".into();
    let tree = s.render(&mut host).to_string();
    assert!(tree.contains("untick Mine for everyone's"), "{tree}");
}

#[test]
fn a_phone_makes_and_comments_with_the_same_actions() {
    let mut host = host();
    let mut s = Screen::open(&mut host, "issues", Surface::Mobile);
    s.tap(&mut host, "New issue…");
    let sent = s.submit(&mut host, "new", json!({ "description": "login breaks" }));
    let rows = s.action_input(&sent.rows);
    host.take_calls();
    let value = host.action("issues", "new", rows, sent.args).unwrap();
    assert_eq!(host.take_calls()[0].0, "issue.draft");
    let result = json!({ "action": "new", "ok": true, "value": value });
    let effects = host.action_result(s.view(), result);
    s.apply(&effects);
    let tree = s.render(&mut host).to_string();
    assert!(tree.contains("The drafted issue") && tree.contains("Body"));
    assert!(!tree.contains("fill\":2"), "it scrolls as a whole: {tree}");
    let sent = s.submit(&mut host, "new_confirm", json!({}));
    assert_eq!(
        (sent.action.as_str(), &sent.args["body"]),
        ("new", &json!("Body"))
    );
    s.tap(&mut host, "Back");

    tap_card(&mut s, &mut host, LOGIN);
    s.tap(&mut host, "Comment…");
    let sent = s.submit(&mut host, "comment", json!({ "body": "On it" }));
    assert_eq!(
        (sent.action.as_str(), &sent.rows[..]),
        ("comment", &[LOGIN.to_owned()][..])
    );
    s.tap(&mut host, "Back");
    assert_eq!(s.state["detail"], true, "back to the issue");
    for (label, heading) in [
        ("Assign…", "Assign o/web#10"),
        ("Set milestone…", "Milestone of o/web#10"),
        ("Edit labels…", "Labels of o/web#10"),
        ("Set parent…", "Parent of o/web#10"),
        ("Edit blockers…", "Blockers of o/web#10"),
    ] {
        s.tap(&mut host, label);
        let tree = s.render(&mut host).to_string();
        assert!(tree.contains(heading), "{label}: {tree}");
        s.tap(&mut host, "Back");
    }
}

#[test]
fn a_phone_never_acts_on_an_issue_that_does_not_show() {
    let mut host = host();
    let mut s = Screen::open(&mut host, "issues", Surface::Mobile);
    // Its issue was closed elsewhere: the highlight is on the next one, the page on the list.
    tap_card(&mut s, &mut host, LOGIN);
    s.tap(&mut host, "Comment…");
    s.focus(TOKENS);
    let tree = s.render(&mut host).to_string();
    assert!(
        tree.contains(r#""type":"cards""#) && !tree.contains("Comment on"),
        "{tree}"
    );
    tap_card(&mut s, &mut host, TOKENS);
    let tree = s.render(&mut host).to_string();
    assert!(
        tree.contains("Issue o/web#11") && !tree.contains("Comment on"),
        "{tree}"
    );

    // Forms go to the selection, so they are over the list and not in another's detail.
    s.select(&[LOGIN, PAGES]);
    let tree = s.render(&mut host).to_string();
    assert!(
        tree.contains("2 selected in the list") && !tree.contains("Edit labels…"),
        "{tree}"
    );
    s.tap(&mut host, "Back");
    s.tap(&mut host, "Labels of 2…");
    assert!(
        s.render(&mut host)
            .to_string()
            .contains("Labels of 2 selected issues")
    );
    assert_eq!(
        s.submit(&mut host, "labels", json!({ "edit": "+x" }))
            .rows
            .len(),
        2
    );
}

/// The text came after they had gone back: the list stays.
#[test]
fn late_text_does_not_reopen_an_issue_on_a_phone() {
    let mut host = host();
    let mut s = Screen::open(&mut host, "issues", Surface::Mobile);
    s.focus(LOGIN);
    let value = json!({ "id": LOGIN, "body": "late" });
    let result = json!({ "action": "details", "ok": true, "value": value });
    let effects = host.action_result(s.view(), result);
    s.apply(&effects);
    assert!(
        s.render(&mut host)
            .to_string()
            .contains(r#""type":"cards""#)
    );
}

#[test]
fn an_issue_leads_to_its_tasks() {
    let mut host = FakeHost::start(Issues::default(), |name, args| match name {
        "task.list" => Ok(json!([
            { "slug": "login", "repo": "o/web", "issue": 10 },
            { "slug": "login-again", "repo": "o/web", "issue": 10 },
            { "slug": "paging", "repo": "o/api", "issue": 7 },
            { "slug": "other", "repo": "o/web", "issue": null },
        ])),
        _ => answer(name, args),
    });
    let rows = host.source("issues");
    assert_eq!(rows[0]["task"], json!(["login", "login-again"]));
    assert!(rows[1].get("task").is_none());
    let jump = |query: &str| json!({ "tab": "page:tasks:tasks", "query": query });
    for surface in SURFACES {
        let mut s = Screen::open(&mut host, "issues", surface);
        s.focus(TOKENS);
        let none = s.press(&mut host, "V");
        assert!(none["notify"].as_str().unwrap().contains("no task"));
        s.focus(LOGIN);
        let to = s.press(&mut host, "V");
        assert_eq!(to["open_tab"], jump("repo:o/web issue:10"));
        if surface == Surface::Gui {
            let to = s.tap(&mut host, "Go to 2 tasks");
            assert_eq!(to["open_tab"], jump("repo:o/web issue:10"));
            s.focus(PAGES);
            let to = s.tap(&mut host, "Go to task");
            assert_eq!(to["open_tab"], jump("repo:o/api issue:7"));
        }
    }
}

#[test]
fn a_closed_issue_that_was_asked_for_can_be_opened_on_github() {
    let mut host = host();
    let url = "https://github.com/o/web/issues/5";
    for surface in SURFACES {
        let mut s = Screen::open(&mut host, "issues", surface);
        s.query = "repo:o/web number:5".into();
        let tree = s.render(&mut host).to_string();
        assert!(
            tree.contains("o/web#5 is not among the open issues"),
            "{tree}"
        );
        assert_eq!(s.press(&mut host, "o")["open_url"], url);
        assert_eq!(tree.contains(url), surface == Surface::Gui);
        s.query = "repo:o/web number:10".into();
        assert!(!s.render(&mut host).to_string().contains("not among"));
    }
}
