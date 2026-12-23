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
            "title": "Login page", "author": "ann", "assignees": ["me", "bob"], "mine": true,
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
    tui.press(&mut host, "enter");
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
    let tree = host.render(view).to_string();
    assert!(tree.contains("✔ Ready to start"), "{tree}");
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
        assert!(tree.contains("\"Labels of 2 issues\""), "{tree}");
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
