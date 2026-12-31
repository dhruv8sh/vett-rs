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
        "pr.draft" => json!({ "title": "Drafted", "body": "Body" }),
        "task.suggest_base" => json!({
            "base": "release", "reason": "the linked PR targets it", "default_branch": "main",
        }),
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
    ];
    for (action, args, expected) in cases {
        h.action("tasks", action, rows.clone(), args).unwrap();
        let expected: Vec<(String, Value)> = expected
            .into_iter()
            .map(|(n, a)| (n.to_owned(), a))
            .collect();
        assert_eq!(h.take_calls(), expected, "{action}");
    }
    // Only plans: the surface opens the agent, and records it once it opened.
    let args = json!({ "terminal": "kitty", "mode": "auto", "mentions": "@src/lib.rs, a.rs" });
    let out = h.action("tasks", "launch", rows, args).unwrap();
    assert_eq!(
        out["start"],
        json!({ "kind": "agent", "path": "/w/fix-login", "task": "fix-login", "project": "vett",
            "files": ["src/lib.rs", "a.rs"], "mode": "auto", "terminal": "kitty" })
    );
    assert_eq!(h.take_calls(), vec![]);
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
    for w in [
        "fix-login work",
        "in_progress",
        "vett/fix-login",
        "Urgent 1",
    ] {
        assert!(text.contains(w), "`{w}`:\n{text}");
    }
    s.press(&mut h, "enter");
    let text = s.text(&mut h);
    for w in [
        "Task: fix-login work",
        "/w/fix-login",
        "base main",
        "l launch",
    ] {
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
    assert!(launch.get("action").is_none(), "nothing recorded: {launch}");
    assert_eq!(
        launch["launch"],
        json!({ "kind": "agent", "path": "/w/fix-login", "task": "fix-login", "project": "vett" })
    );

    s.press(&mut h, "n");
    assert_eq!(s.state["mode"], "new_task");
    assert!(s.text(&mut h).contains("New task"));
    let progress = s.render(&mut h).to_string();
    assert!(
        progress.contains("asking the agent to choose a base branch"),
        "{progress}"
    );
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
    assert!(s.text(&mut h).contains("Launch fix-login work"));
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
    assert_eq!(e["launch"]["files"], json!(["src/lib.rs"]));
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
    assert!(e["notify"].as_str().unwrap().contains("no worktree"));
    assert!(
        e.get("launch").is_none() && e.get("action").is_none(),
        "{e}"
    );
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
        "Task: fix-login work",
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
            (&Value::Null, &json!("high")),
            "the project's setting, unless one is chosen"
        );
        assert_eq!(done["state"]["mode"], Value::Null, "the form closes");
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
                "pr": "7", "issue": "", "base": "dev",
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
    assert_eq!(values["pr"], "");
}

/// It was taken for a branch named `auto`, which does not exist.
#[test]
fn an_auto_base_is_picked_by_the_agent_first() {
    let mut h = host();
    let s = Screen::open(&mut h, "tasks", Surface::Tui);
    h.take_calls();
    let form = json!({ "name": "fix it", "project": "vett", "issue": "#8", "base": "auto" });
    let value = h.action("tasks", "create", Vec::new(), form).unwrap();
    assert_eq!(
        h.take_calls(),
        [
            (
                "task.suggest_base".to_owned(),
                json!({ "project": "vett", "issue": { "number": 8 } })
            ),
            (
                "task.create".to_owned(),
                json!({ "name": "fix it", "project": "vett", "issue": 8, "base": "release" })
            ),
        ]
    );
    let result = json!({ "action": "create", "ok": true, "value": value });
    assert_eq!(
        h.action_result(s.view(), result)["notify"],
        "task created from release: the linked PR targets it"
    );

    // Without a pick nothing is created.
    h.set_primitives(|name, args| match name {
        "task.suggest_base" => Err(Error::new("dependency_missing", "no claude")),
        other => primitives(other, args),
    });
    let args = json!({ "name": "fix it", "project": "vett", "base": "auto" });
    let e = h.invoke("new_task", args).unwrap_err();
    assert_eq!(e.message, "no claude");
    let made: Vec<String> = h.take_calls().into_iter().map(|c| c.0).collect();
    assert_eq!(made, ["task.suggest_base"]);
}

#[test]
fn priority_is_shown_as_a_coloured_badge() {
    let mut h = host();
    h.set_primitives(|name, _| {
        Ok(match name {
            "task.list" => ["urgent", "high", "normal", "low"]
                .iter()
                .map(|p| task(p, p, "planned", p, json!({})))
                .collect(),
            _ => json!([]),
        })
    });
    let rows = h.source("tasks");
    let marks: Vec<_> = rows.iter().map(|r| r["marks"].clone()).collect();
    assert_eq!(
        marks,
        [
            json!({ "text": "!!!", "tone": "danger" }),
            json!({ "text": "!!", "tone": "warning" }),
            json!({ "text": "!", "tone": "info" }),
            Value::Null,
        ]
    );
}

fn on_phone(h: &mut FakeHost) -> Screen {
    let mut s = Screen::open(h, "tasks", Surface::Mobile);
    s.focus("t1");
    s
}

#[test]
fn a_phone_shows_cards_then_one_task() {
    let mut h = host();
    let mut s = on_phone(&mut h);
    let list = s.render(&mut h).to_string();
    for w in [
        r#""title":"name""#,
        r#"["marks","priority","updated"]"#,
        "New task…",
    ] {
        assert!(list.contains(w), "`{w}` in {list}");
    }
    // A tap on a card runs this command.
    s.press(&mut h, "enter");
    let one = s.render(&mut h).to_string();
    assert!(one.contains("Task: fix-login work") && !one.contains(r#""type":"cards""#));
    for w in ["Launch", "Terminal", "Editor", "Go to pull request"] {
        assert!(!one.contains(w), "`{w}` in {one}");
    }
    assert_eq!(
        s.tap(&mut h, "Raise priority"),
        json!({ "action": "raise", "rows": ["t1"] })
    );
    assert_eq!(s.tap(&mut h, "Copy branch")["copy"], "vett/fix-login");
    assert_eq!(s.tap(&mut h, "Abandon task")["action"], "abandon");
    s.tap(&mut h, "Back");
    let back = s.render(&mut h).to_string();
    assert!(back.contains(r#""type":"cards""#) && !back.contains("Task: fix-login work"));

    s.focus("t2");
    s.press(&mut h, "enter");
    let jump = json!({ "tab": "page:github:prs", "query": "repo:o/vett number:12" });
    assert_eq!(s.tap(&mut h, "Go to pull request")["open_tab"], jump);
}

#[test]
fn a_phone_creates_a_task_and_opens_nothing() {
    let mut h = host();
    let mut s = on_phone(&mut h);
    s.tap(&mut h, "New task…");
    let form = json!({ "name": "add search", "base": "auto" });
    let sent = s.submit(&mut h, "new_task", form);
    assert_eq!(sent.args["project"], "vett");
    let value = h
        .action("tasks", &sent.action, Vec::new(), sent.args)
        .unwrap();
    let done = h.action_result(
        s.view(),
        json!({ "action": "create", "ok": true, "value": value }),
    );
    let says = "task created from release: the linked PR targets it";
    assert_eq!(done, json!({ "notify": says }));

    // What would open a window on the computer says so.
    for key in ["l", "L", "t", "e"] {
        let effects = s.press(&mut h, key);
        assert!(effects["launch"].is_null(), "{effects}");
        assert!(
            effects["notify"].to_string().contains("computer"),
            "{effects}"
        );
    }
    let value = json!({ "start": { "kind": "agent" } });
    let launched = json!({ "action": "launch", "ok": true, "value": value });
    let effects = h.action_result(s.view(), launched);
    assert!(effects["launch"].is_null(), "{effects}");
}

#[test]
fn a_phone_starts_a_task_from_a_row_of_github() {
    let mut h = host();
    let mut s = on_phone(&mut h);
    let row = json!({ "id": "a", "project": "web", "number": 7, "base": "dev", "kind": "pr" });
    let args = json!({
        "title": "pr 7 Fix it",
        "from": {
            "package": "github", "tab": "github:prs", "context": "row",
            "focused": row, "selected": [], "query": "", "projects": [],
        },
    });
    let effects = h.command("new_from_pr", args, s.view());
    s.apply(&effects);
    s.render(&mut h);
    let sent = s.submit(&mut h, "new_task", json!({}));
    let of = |k: &str| sent.args[k].clone();
    assert_eq!(
        [of("name"), of("project"), of("pr"), of("base")],
        ["pr 7 Fix it", "web", "7", "dev"]
    );
    s.tap(&mut h, "Back");
    assert!(s.render(&mut h).to_string().contains(r#""type":"cards""#));
}

#[test]
fn a_phone_deletes_the_task_it_shows_and_goes_back() {
    let mut h = host();
    let mut s = on_phone(&mut h);
    s.press(&mut h, "enter");
    // Selected before, and out of sight now.
    s.select(&["t3"]);
    s.tap(&mut h, "Delete task…");
    assert!(
        s.render(&mut h)
            .to_string()
            .contains("Delete fix-login work?")
    );
    let sent = s.submit(&mut h, "delete", json!({ "force": true }));
    h.take_calls();
    let rows = s.action_input(&sent.rows);
    let value = h.action("tasks", &sent.action, rows, sent.args).unwrap();
    assert_eq!(
        h.take_calls(),
        [(
            "task.delete".to_owned(),
            json!({ "key": "t1", "remove_worktree": true, "delete_branch": false, "force": true })
        )]
    );
    let failed = json!({ "action": "delete", "ok": false, "error": "it has changes" });
    assert_eq!(h.action_result(s.view(), failed), json!({}));
    let done = h.action_result(
        s.view(),
        json!({ "action": "delete", "ok": true, "value": value }),
    );
    s.apply(&done);
    assert!(s.render(&mut h).to_string().contains(r#""type":"cards""#));
}

#[test]
fn a_phone_sets_the_status_of_the_selected_tasks() {
    let mut h = host();
    let mut s = on_phone(&mut h);
    s.select(&["t2", "t3"]);
    // Without rows of its own an action takes the selection.
    assert_eq!(
        s.tap(&mut h, "Raise priority"),
        json!({ "action": "raise" })
    );
    s.tap(&mut h, "Set status…");
    assert!(
        s.render(&mut h)
            .to_string()
            .contains("Status of 2 selected")
    );
    let sent = s.submit(&mut h, "status", json!({ "status": "done" }));
    h.take_calls();
    let rows = s.action_input(&sent.rows);
    h.action("tasks", &sent.action, rows, sent.args).unwrap();
    let keys: Vec<Value> = h
        .take_calls()
        .into_iter()
        .map(|c| c.1["key"].clone())
        .collect();
    assert_eq!(keys, ["t2", "t3"]);
}

#[test]
fn a_phone_filters_and_opens_a_pull_request() {
    let mut h = host();
    let mut s = on_phone(&mut h);
    assert_eq!(s.tap(&mut h, "In review")["query"], "status:in_review");
    assert_eq!(s.tap(&mut h, "Urgent")["query"], "priority:urgent");
    s.press(&mut h, "enter");
    s.tap(&mut h, "Open pull request…");
    let sent = s.submit(&mut h, "open_pr", json!({}));
    let rows = s.action_input(&sent.rows);
    let value = h.action("tasks", &sent.action, rows, sent.args).unwrap();
    let drafted = json!({ "action": "open_pr", "ok": true, "value": value });
    let effects = h.action_result(s.view(), drafted);
    s.apply(&effects);
    let tree = s.render(&mut h).to_string();
    assert!(
        tree.contains("The drafted pull request") && tree.contains("Body"),
        "{tree}"
    );
    h.take_calls();
    let sent = s.submit(&mut h, "pr_confirm", json!({}));
    let rows = s.action_input(&sent.rows);
    h.action("tasks", &sent.action, rows, sent.args).unwrap();
    let (name, args) = h.take_calls().remove(0);
    assert_eq!(
        (name.as_str(), &args["key"], &args["body"]),
        ("pr.create", &json!("t1"), &json!("Body"))
    );
}

#[test]
fn an_empty_phone_names_no_keys() {
    let mut h = FakeHost::start(Tasks, |_, _| Ok(json!([])));
    let mut s = Screen::open(&mut h, "tasks", Surface::Mobile);
    let tree = s.render(&mut h).to_string();
    assert!(tree.contains("no tasks yet") && !tree.contains("creates one"));
    let effect = s.tap(&mut h, "New task…");
    assert!(effect["notify"].to_string().contains("no projects yet"));
}

fn with_run(run: Value) -> FakeHost {
    FakeHost::start(Tasks, move |name: &str, args: &Value| {
        if name == "workflow.progress" {
            return Ok(json!([run]));
        }
        primitives(name, args)
    })
}

fn waiting() -> Value {
    json!({
        "run": "r1", "task": "fix-login", "task_id": "t1", "project": "vett",
        "state": "waiting", "held": false, "cost_usd": 0.5, "done": 1,
        "steps": [
            { "id": "fix", "title": "Fix it", "kind": "agent", "state": "passed" },
            { "id": "ok", "title": "Push", "kind": "approval", "state": "waiting",
              "asks": "Push the branch and open a pull request",
              "then": ["vett pr create fix-login --yes"] },
        ],
    })
}

#[test]
fn a_task_shows_its_workflow_and_its_approval_is_a_popup() {
    let mut h = with_run(waiting());
    let rows = h.source("tasks");
    assert_eq!(
        rows[0]["workflow"],
        json!({ "text": "1/2 waits: Push", "tone": "warning" })
    );
    assert_eq!(rows[0]["needs"], "you");
    assert!(rows[1].get("workflow").is_none());

    let mut s = Screen::open(&mut h, "tasks", Surface::Tui);
    s.focus("t1");
    s.press(&mut h, "enter");
    let text = s.text(&mut h);
    assert!(
        text.contains("Workflow: 1/2") && text.contains("? Push"),
        "{text}"
    );
    s.press(&mut h, "w");
    assert!(s.text(&mut h).contains("vett pr create fix-login --yes"));
    assert!(
        s.text(&mut h)
            .contains("Push the branch and open a pull request")
    );
    h.take_calls();
    s.submit(&mut h, "answer", json!({ "answer": "approve" }));
    let rows = s.action_input(&["t1".to_owned()]);
    let given = |answer: &str| json!({ "run": "r1", "node": "ok", "answer": answer });
    for (answer, call) in [
        (
            "approve",
            json!({ "key": "r1", "do": "pass_node", "node": "ok" }),
        ),
        (
            "cancel the workflow",
            json!({ "key": "r1", "do": "cancel" }),
        ),
    ] {
        h.take_calls();
        h.action("tasks", "answer_step", rows.clone(), given(answer))
            .unwrap();
        assert_eq!(h.take_calls(), [("workflow.act".to_owned(), call)]);
    }
}

#[test]
fn a_step_at_work_shows_its_latest_line_also_on_a_phone() {
    let mut run = waiting();
    run["state"] = json!("running");
    run["steps"][1] = json!({ "id": "t", "title": "Test", "kind": "check", "state": "running",
        "live": { "seconds": 125, "latest": "test 3 of 7" },
        "sent_back": { "to": "Fix it", "rounds": 1, "times": 3 } });
    let mut h = with_run(run);
    for surface in [Surface::Tui, Surface::Mobile] {
        let mut s = Screen::open(&mut h, "tasks", surface);
        s.focus("t1");
        s.press(&mut h, "enter");
        let shown = s.render(&mut h).to_string();
        for w in [
            "test 3 of 7",
            "running for 2m",
            "sent back to Fix it 1 of 3",
        ] {
            assert!(shown.contains(w), "`{w}` in {shown}");
        }
        assert!(!shown.contains("Approve"));
    }
}

#[test]
fn a_phone_sees_an_approval_but_does_not_answer_it() {
    let mut h = with_run(waiting());
    let mut s = on_phone(&mut h);
    s.press(&mut h, "enter");
    let one = s.render(&mut h).to_string();
    assert!(one.contains("Push the branch"), "{one}");
    assert!(!one.contains("Approve") && !one.contains("Cancel workflow"));
}

#[test]
fn a_task_leads_to_its_issue() {
    let mut h = FakeHost::start(Tasks, |name, args| match name {
        "task.list" => Ok(json!([
            task("t1", "with", "planned", "normal", json!({ "issue": 7 })),
            task(
                "t2",
                "without",
                "planned",
                "normal",
                json!({ "issue": null })
            ),
        ])),
        _ => primitives(name, args),
    });
    let jump = json!({ "tab": "page:github:issues", "query": "repo:o/vett number:7" });
    for surface in [Surface::Tui, Surface::Gui] {
        let mut s = Screen::open(&mut h, "tasks", surface);
        s.focus("t2");
        let none = s.press(&mut h, "I");
        assert!(none["notify"].as_str().unwrap().contains("no issue"));
        assert!(!s.render(&mut h).to_string().contains("\"Go to issue\""));
        s.focus("t1");
        assert_eq!(s.press(&mut h, "I")["open_tab"], jump);
        if surface == Surface::Gui {
            assert_eq!(s.tap(&mut h, "Go to issue")["open_tab"], jump);
        }
    }
    let mut s = on_phone(&mut h);
    s.focus("t1");
    s.press(&mut h, "enter");
    assert_eq!(s.tap(&mut h, "Go to issue")["open_tab"], jump);
}

#[test]
fn a_form_forgets_what_was_typed_for_another_task() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "tasks", Surface::Tui);
    s.press(&mut h, "L");
    s.submit(&mut h, "launch", json!({ "prompt": "left over" }));
    s.press(&mut h, "esc");
    s.focus("t3");
    s.press(&mut h, "L");
    assert_eq!(s.submit(&mut h, "launch", json!({})).args["prompt"], "");
}

#[test]
fn an_issue_that_is_not_a_number_is_refused() {
    let mut h = host();
    let args = json!({ "name": "x", "project": "vett", "issue": "twelve" });
    let e = h.action("tasks", "create", vec![], args).unwrap_err();
    assert!(
        e.message.contains("issue") && e.message.contains("twelve"),
        "{e}"
    );
    assert!(h.take_calls().iter().all(|(name, _)| name != "task.create"));
}

#[test]
fn a_task_started_from_a_ci_run_has_its_pull_request() {
    let mut h = host();
    let s = Screen::open(&mut h, "tasks", Surface::Tui);
    let args = json!({
        "title": "fix/login",
        "from": {
            "package": "github", "tab": "github:ci", "context": "row",
            "focused": { "id": "9", "project": "vett", "run": 9, "pr": 12 },
            "selected": [], "query": "", "projects": [],
        },
    });
    let form = h.command("new_from_pr", args, s.view())["form"].clone();
    assert_eq!(form["values"]["pr"], "12");
}

#[test]
fn several_selected_tasks_get_one_status_and_no_other_form() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "tasks", Surface::Tui);
    s.select(&["t2", "t3"]);
    let refused = s.press(&mut h, "x");
    let why = refused["notify"].as_str().unwrap();
    assert!(why.contains("takes one task"), "{why}");
    s.press(&mut h, "S");
    assert!(s.text(&mut h).contains("Status of 2 selected tasks"));
    let sent = s.submit(&mut h, "status", json!({ "status": "done" }));
    assert_eq!(sent.rows, ["t2", "t3"]);
}
