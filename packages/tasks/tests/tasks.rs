//! The package over a fake host: rows, actions, exports, keys and both surfaces' trees.

#![allow(
    clippy::needless_pass_by_value,
    clippy::unnecessary_wraps,
    clippy::too_many_lines,
    reason = "fixtures read better with owned json! values and the host's signature"
)]

use serde_json::{Value, json};
use vett_pkg_tasks::Tasks;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state, check_package};
use vett_sdk::protocol::{Error, Surface};

fn task(id: &str, slug: &str, status: &str, priority: &str, extra: Value) -> Value {
    let mut t = json!({
        "id": id, "slug": slug, "name": format!("{slug} work"), "project": "vett",
        "repo": "o/vett", "status": status, "kind": "dev", "priority": priority,
        "branch": format!("vett/{slug}"), "base": "main",
        "created_at": "2026-12-01T12:00:00Z", "updated_at": "2026-12-18T12:00:00Z",
    });
    t.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    t
}

fn primitives(name: &str, args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "task.list" => json!([
            task(
                "t2",
                "docs",
                "planned",
                "normal",
                json!({ "pr_number": 12 })
            ),
            task(
                "t1",
                "fix-login",
                "in_progress",
                "urgent",
                json!({ "worktree": "/w/fix-login" })
            ),
            task(
                "t3",
                "older",
                "planned",
                "normal",
                json!({ "updated_at": "2026-12-10T12:00:00Z" })
            ),
        ]),
        "task.launch_plan" => json!({ "mode": "plan", "effort": "high" }),
        "pr.draft" => json!({ "title": "Drafted", "body": "Body" }),
        _ => json!({ "ok": name, "args": args }),
    })
}

fn host() -> FakeHost {
    FakeHost::start(Tasks, primitives)
}

#[test]
fn manifest_and_specification_are_accepted() {
    let mut h = host();
    let m = check_package(
        include_str!("../package.ron"),
        env!("CARGO_PKG_NAME"),
        &mut h,
    );
    assert_eq!(m.exports.len(), 3);
}

#[test]
fn rows_are_ordered_by_urgency_then_age() {
    let mut h = host();
    let rows = h.source("tasks");
    let ids: Vec<&str> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["t1", "t2", "t3"]);
    assert_eq!((&rows[0]["rank"], &rows[1]["pr"]), (&json!(1), &json!(12)));
    assert!(rows[0].get("pr").is_none());
}

#[test]
fn actions_call_the_primitives() {
    let mut h = host();
    let s = Screen::open(&mut h, "tasks", Surface::Tui);
    let rows = s.action_input(&["t1".to_owned()]);
    h.take_calls();
    let cases = [
        (
            "raise",
            Value::Null,
            vec![(
                "task.set_priority",
                json!({ "key": "t1", "priority": "urgent" }),
            )],
        ),
        (
            "lower",
            Value::Null,
            vec![(
                "task.set_priority",
                json!({ "key": "t1", "priority": "high" }),
            )],
        ),
        (
            "status",
            json!({ "status": "blocked" }),
            vec![(
                "task.set_status",
                json!({ "key": "t1", "status": "blocked" }),
            )],
        ),
        (
            "delete",
            Value::Null,
            vec![(
                "task.delete",
                json!({ "key": "t1", "remove_worktree": true }),
            )],
        ),
        (
            "delete",
            json!({ "remove_worktree": false, "delete_branch": true, "force": false }),
            vec![(
                "task.delete",
                json!({ "key": "t1", "remove_worktree": false, "delete_branch": true, "force": false }),
            )],
        ),
        (
            "abandon",
            Value::Null,
            vec![("task.abandon", json!({ "key": "t1" }))],
        ),
        (
            "create",
            json!({ "name": "add search", "project": "vett", "issue": "#4", "base": "", "priority": "normal" }),
            vec![(
                "task.create",
                json!({ "name": "add search", "project": "vett", "issue": 4, "priority": "normal" }),
            )],
        ),
        (
            "open_pr",
            json!({ "title": "", "base": "main", "draft": true }),
            vec![("pr.draft", json!({ "key": "t1", "base": "main" }))],
        ),
        (
            "open_pr",
            json!({ "title": "Mine" }),
            vec![("pr.create", json!({ "key": "t1", "title": "Mine" }))],
        ),
        (
            "launch",
            json!({ "terminal": "kitty", "mode": "auto", "mentions": "@src/lib.rs, a.rs" }),
            vec![
                (
                    "task.launch_plan",
                    json!({ "key": "t1", "mentions": ["src/lib.rs", "a.rs"] }),
                ),
                (
                    "task.record_launch",
                    json!({ "key": "t1", "mode": "auto", "effort": "high", "terminal": "kitty" }),
                ),
            ],
        ),
    ];
    for (action, args, expected) in cases {
        h.action("tasks", action, rows.clone(), args).unwrap();
        let expected: Vec<(String, Value)> = expected
            .into_iter()
            .map(|(n, a)| (n.to_owned(), a))
            .collect();
        assert_eq!(h.take_calls(), expected, "{action}");
    }
    let out = h.action("tasks", "launch", rows, Value::Null).unwrap();
    assert_eq!(out["plan"]["effort"], "high");
}

#[test]
fn exports_call_the_primitives() {
    let mut h = host();
    h.invoke("new_task", json!({ "name": "n", "project": "vett" }))
        .unwrap();
    h.invoke("suggest_base", json!({ "project": "vett", "issue": 3 }))
        .unwrap();
    h.invoke("sync_tasks", json!({})).unwrap();
    assert_eq!(
        h.take_calls(),
        vec![
            (
                "task.create".to_owned(),
                json!({ "name": "n", "project": "vett" })
            ),
            (
                "task.suggest_base".to_owned(),
                json!({ "project": "vett", "issue": 3 })
            ),
            ("task.sync_prs".to_owned(), json!({})),
        ]
    );
}

#[test]
fn terminal_view_keys_and_wizards() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "tasks", Surface::Tui);
    let text = s.text(&mut h);
    for w in ["fix-login", "in_progress", "vett/fix-login", "Urgent 1"] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    s.press(&mut h, "enter");
    let text = s.text(&mut h);
    for w in ["Task: fix-login", "/w/fix-login", "base main", "l launch"] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }

    assert_eq!(s.press(&mut h, "+")["action"], "raise");
    assert_eq!(s.press(&mut h, "-")["action"], "lower");
    let abandon = s.press(&mut h, "A");
    assert_eq!(
        (&abandon["action"], &abandon["rows"]),
        (&json!("abandon"), &json!(["t1"]))
    );
    assert_eq!(
        s.press(&mut h, "t")["launch"],
        json!({ "kind": "terminal", "path": "/w/fix-login" })
    );
    assert_eq!(
        s.press(&mut h, "e")["launch"],
        json!({ "kind": "editor", "path": "/w/fix-login" })
    );
    assert_eq!(s.press(&mut h, "y")["copy"], "vett/fix-login");
    let launch = s.press(&mut h, "l");
    assert_eq!(launch["args"], json!({ "terminal": "default" }));
    assert_eq!(
        launch["launch"],
        json!({ "kind": "agent", "path": "/w/fix-login", "task": "fix-login" })
    );

    s.press(&mut h, "n");
    assert_eq!(s.state["mode"], "new_task");
    assert!(s.text(&mut h).contains("New task"));
    let done = s.submit(
        &mut h,
        "new_task",
        json!({ "name": "add search", "base": "auto" }),
    );
    assert_eq!(done.action, "create");
    assert_eq!(done.args["project"], "vett");
    assert_eq!(done.args["priority"], "normal");
    s.press(&mut h, "esc");
    assert!(s.state.get("mode").is_none());

    s.press(&mut h, "L");
    assert!(s.text(&mut h).contains("Launch fix-login"));
    let done = s.submit(
        &mut h,
        "launch",
        json!({ "mode": "auto", "effort": "high", "mentions": "@src/lib.rs" }),
    );
    assert_eq!(done.action, "launch");
    let e = s.press(&mut h, "l");
    assert_eq!(
        (&e["launch"]["mode"], &e["launch"]["effort"]),
        (&json!("auto"), &json!("high"))
    );
    assert_eq!(e["args"]["mentions"], json!(["@src/lib.rs"]));
    assert!(s.state.get("mode").is_none(), "launching closes the wizard");

    for (key, form, action) in [
        ("x", "delete", "delete"),
        ("S", "status", "status"),
        ("p", "open_pr", "open_pr"),
    ] {
        s.press(&mut h, key);
        let done = s.submit(&mut h, form, json!({}));
        assert_eq!(
            (done.action.as_str(), &done.rows),
            (action, &vec!["t1".to_owned()])
        );
        s.press(&mut h, "esc");
    }

    // A task with a PR and no worktree.
    s.focus("t2");
    let e = s.press(&mut h, "l");
    assert_eq!(e["action"], "launch");
    assert!(e.get("launch").is_none());
    assert!(
        s.press(&mut h, "t")["notify"]
            .as_str()
            .unwrap()
            .contains("no worktree")
    );
    assert!(
        s.press(&mut h, "p")["notify"]
            .as_str()
            .unwrap()
            .contains("#12")
    );
}

#[test]
fn desktop_view_has_buttons_and_an_open_pane() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "tasks", Surface::Gui);
    let tree = s.render(&mut h).to_string();
    for w in [
        "New task",
        "Launch agent",
        "Terminal",
        "Editor",
        "Raise priority",
        "Delete task…",
        "Task: fix-login",
    ] {
        assert!(tree.contains(w), "`{w}` in {tree}");
    }
    for key in ["n", "L", "x", "S", "p", "esc"] {
        s.press(&mut h, key);
        s.render(&mut h);
    }
    s.focus("t2");
    let tree = s.render(&mut h).to_string();
    assert!(!tree.contains("\"Terminal\""), "no worktree: {tree}");
}

/// Its button only recorded a launch: no agent ever started.
#[test]
fn the_launch_form_starts_the_agent_once_the_launch_is_recorded() {
    let mut h = host();
    for surface in [Surface::Tui, Surface::Gui] {
        let mut s = Screen::open(&mut h, "tasks", surface);
        s.focus("t1");
        s.press(&mut h, "L");
        assert!(s.render(&mut h).to_string().contains("\"Launch agent\""));
        let sent = s.submit(
            &mut h,
            "launch",
            json!({ "prompt": "fix it", "effort": "high" }),
        );
        let rows = s.action_input(&["t1".to_owned()]);
        let value = h.action("tasks", &sent.action, rows, sent.args).unwrap();
        let result = json!({ "action": "launch", "ok": true, "value": value });
        let done = h.action_result(s.view(), result);
        let agent = &done["launch"];
        assert_eq!(agent["kind"], "agent", "{done}");
        assert!(
            agent["path"].is_string() && agent["task"].is_string(),
            "{done}"
        );
        assert_eq!(agent["prompt"], "fix it");
        assert_eq!(
            (&agent["mode"], &agent["effort"]),
            (&json!("plan"), &json!("high"))
        );
        assert_eq!(done["state"]["mode"], Value::Null, "the form closes");
        // The key starts the agent itself, so its result must not start another.
        let rows = s.action_input(&["t1".to_owned()]);
        let value = h.action("tasks", "launch", rows, json!({})).unwrap();
        let result = json!({ "action": "launch", "ok": true, "value": value });
        assert_eq!(h.action_result(s.view(), result), json!({}));
    }
}

/// The agent's text is shown and then posted exactly, never posted unseen.
#[test]
fn a_drafted_pull_request_is_confirmed_before_it_is_opened() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "tasks", Surface::Tui);
    s.focus("t1");
    h.take_calls();
    let rows = s.action_input(&["t1".to_owned()]);
    let value = h
        .action(
            "tasks",
            "open_pr",
            rows,
            json!({ "base": "main", "draft": true }),
        )
        .unwrap();
    let made: Vec<String> = h.take_calls().into_iter().map(|c| c.0).collect();
    assert_eq!(made, ["pr.draft"]);

    let effects = h.action_result(
        s.view(),
        json!({ "action": "open_pr", "ok": true, "value": value }),
    );
    s.apply(&effects);
    let screen = s.text(&mut h);
    for wanted in ["The drafted pull request", "Drafted", "Body"] {
        assert!(screen.contains(wanted), "`{wanted}`:\n{screen}");
    }
    let sent = s.submit(&mut h, "pr_confirm", json!({ "title": "Edited" }));
    let rows = s.action_input(&sent.rows);
    let value = h.action("tasks", &sent.action, rows, sent.args).unwrap();
    assert_eq!(
        h.take_calls(),
        [(
            "pr.create".to_owned(),
            json!({ "key": "t1", "title": "Edited", "body": "Body", "base": "main", "draft": true })
        )]
    );
    let effects = h.action_result(
        s.view(),
        json!({ "action": "open_pr", "ok": true, "value": value }),
    );
    s.apply(&effects);
    assert!(s.state.get("mode").is_none(), "{}", s.state);
}

#[test]
fn finished_tasks_come_after_open_ones() {
    let mut h = FakeHost::start(Tasks, |name, args| match name {
        "task.list" => Ok(json!([
            task("d", "shipped", "done", "urgent", json!({})),
            task("a", "dropped", "abandoned", "urgent", json!({})),
            task("p", "later", "planned", "low", json!({})),
        ])),
        _ => primitives(name, args),
    });
    let ids: Vec<Value> = h.source("tasks").iter().map(|r| r["id"].clone()).collect();
    assert_eq!(ids[0], "p");
}

#[test]
fn v_goes_to_the_pull_request_of_a_task() {
    for surface in [Surface::Tui, Surface::Gui] {
        let mut h = host();
        let mut s = Screen::open(&mut h, "tasks", surface);
        s.focus("t1");
        let none = s.press(&mut h, "V");
        assert!(none.get("open_tab").is_none(), "{none}");
        assert!(none["notify"].as_str().unwrap().contains("no pull request"));
        s.focus("t2");
        let jump = json!({ "tab": "page:github:prs", "query": "repo:o/vett number:12" });
        assert_eq!(s.press(&mut h, "V")["open_tab"], jump);
        let tree = s.render(&mut h).to_string();
        assert_eq!(
            tree.contains("\"Go to pull request\""),
            surface == Surface::Gui
        );
    }
}

/// A build's row jumps here with `id:…`, so `id` must be a field the query knows.
#[test]
fn tasks_can_be_queried_by_id() {
    let h = host();
    let fields = h.declaration().tabs["tasks"]["fields"].as_array().unwrap();
    assert!(fields.iter().any(|f| f["key"] == "id"));
}

#[test]
fn a_first_task_can_be_created_from_an_empty_tab() {
    let mut h = FakeHost::start(Tasks, |name, _| {
        Ok(match name {
            "project.list" => json!([{ "name": "vett" }]),
            _ => json!([]),
        })
    });
    let mut s = Screen::open(&mut h, "tasks", Surface::Tui);
    s.press(&mut h, "n");
    let done = s.submit(&mut h, "new_task", json!({ "name": "first" }));
    assert_eq!(done.args["project"], "vett");
}

#[test]
fn a_new_task_without_any_project_says_how_to_add_one() {
    let mut h = FakeHost::start(Tasks, |_, _| Ok(json!([])));
    let mut s = Screen::open(&mut h, "tasks", Surface::Tui);
    let effect = s.press(&mut h, "n");
    assert!(
        effect["notify"]
            .as_str()
            .unwrap()
            .contains("vett project add")
    );
    assert!(s.state.get("mode").is_none());
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "tasks");
}

#[test]
fn a_task_starts_from_a_row_of_github() {
    let mut h = host();
    let mut from = |name: &str, row: Value| {
        let s = Screen::open(&mut h, "tasks", Surface::Tui);
        let args = json!({
            "title": "Fix it",
            "from": {
                "package": "github", "tab": "github:x", "context": "row",
                "focused": row, "selected": [], "query": "", "projects": [],
            },
        });
        h.command(name, args, s.view())["form"].clone()
    };
    let pr = json!({ "id": "a", "project": "web", "number": 7, "base": "dev", "kind": "pr" });
    for name in ["new_from_pr", "new_from_issue"] {
        assert_eq!(
            from(name, pr.clone()),
            json!({ "id": "new_task", "values": {
                "name": "Fix it", "project": "web", "priority": "normal", "kind": "dev",
                "pr": "7", "base": "dev",
            }}),
            "{name}"
        );
    }
    let issue = json!({ "id": "a", "project": "web", "number": 8, "kind": "issue" });
    let values = from("new_from_issue", issue)["values"].clone();
    assert_eq!(
        (&values["issue"], &values["base"]),
        (&json!("8"), &json!("auto"))
    );
    assert_eq!(values["pr"], Value::Null);
}
