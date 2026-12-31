//! The dashboard package over real pipes: rows and summary from mocked primitives, actions,
//! both surfaces' trees through the real renderers, and every key.

use serde_json::{Value, json};
use vett_pkg_dashboard::package;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state, check_package};
use vett_sdk::protocol::{Error, Surface};

fn project(id: &str, name: &str, repo: &str) -> Value {
    json!({
        "id": id, "name": name, "repo": repo, "root": format!("/src/{name}"),
        "default_branch": "main", "registered_at": "2026-01-01T00:00:00Z",
    })
}

#[allow(
    clippy::unnecessary_wraps,
    reason = "the signature the fake host takes"
)]
fn answer(name: &str, args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "project.list" => json!([project("p2", "vett", "o/vett"), project("p1", "site", "")]),
        "task.list" => json!([
            {"project": "vett", "status": "blocked"},
            {"project": "vett", "status": "claimed"},
            {"project": "vett", "status": "done"},
        ]),
        "build.list" => json!([{
            "short_id": "b1", "project": "vett", "state": "running", "command": "cargo test",
            "queued_at": "2026-12-19T11:50:00Z",
        }]),
        "review.list" => json!([
            {"short_id": "r1", "project": "vett", "number": 12, "title": "Fix login", "state": "drafted"},
            {"short_id": "r2", "project": "vett", "number": 13, "title": "Old", "state": "posted"},
        ]),
        "event.list" => json!([
            {"at": "2026-12-19T11:00:00Z", "kind": "review.drafted", "project": "p2"},
            {"at": "2026-12-19T11:58:00Z", "kind": "build.failed", "project": "p2"},
        ]),
        "cost.summary" => json!({
            "today_total": {"cost_usd": 2.5}, "week_total": {"cost_usd": 19.0},
            "daily": [{"day": "2026-12-18", "cost_usd": 4.0}, {"day": "2026-12-19", "cost_usd": 2.5}],
            "cap": {"cap_usd": 50.0, "spent_usd": 19.0, "level": "ok"},
        }),
        "system.github_limits" => json!({
            "rest": {"remaining": 4200, "limit": 5000, "low": false, "reset": "2026-12-19T13:00:00Z"},
            "graphql": {"remaining": 4900, "low": false},
        }),
        "system.status" => json!({"version": "0.4.1", "uptime_secs": 60}),
        _ => json!({"called": name, "args": args}),
    })
}

fn host() -> FakeHost {
    FakeHost::start(package(), answer)
}

fn open(host: &mut FakeHost, surface: Surface) -> Screen {
    Screen::open(host, "projects", surface)
}

fn has(text: &str, wanted: &[&str]) {
    for w in wanted {
        assert!(text.contains(w), "`{w}` not on screen:\n{text}");
    }
}

#[test]
fn declaration_is_complete() {
    let mut host = host();
    let manifest = check_package(
        include_str!("../package.ron"),
        env!("CARGO_PKG_NAME"),
        &mut host,
    );
    assert_eq!(manifest.name, "dashboard");
    assert_eq!(manifest.exports, ["register_project", "remove_project"]);
}

#[test]
fn rows_and_summary() {
    let mut host = host();
    let rows = host.source("projects");
    assert_eq!(rows[0]["project"], "site");
    assert_eq!(rows[0]["health"], "idle");
    assert!(rows[0].get("url").is_none(), "no repository, no link");
    let vett = &rows[1];
    assert_eq!(vett["health"], "attention");
    assert_eq!(
        (&vett["tasks"], &vett["planned"], &vett["blocked"]),
        (&json!(2), &json!(1), &json!(1))
    );
    assert_eq!((&vett["builds"], &vett["drafts"]), (&json!(1), &json!(1)));
    assert_eq!(vett["last_activity"], "2026-12-19T11:58:00Z");
    assert_eq!(vett["url"]["uri"], "https://github.com/o/vett");
    assert_eq!(vett["cost_week"], 19.0);
    let calls = host.take_calls();
    assert!(calls.contains(&("review.list".into(), json!({"limit": 200}))));
    assert!(calls.contains(&("event.list".into(), json!({"limit": 500}))));
    assert!(calls.contains(&("cost.summary".into(), json!({"project": "vett"}))));
    assert!(calls.contains(&("project.list".into(), Value::Null)));

    let s = host.summary("projects", &rows);
    assert_eq!(s["totals"]["projects"], 2);
    assert_eq!(s["totals"]["tasks"], 2);
    assert_eq!(s["totals"]["cost_week"], 38.0);
    assert_eq!(
        s["cost"]["daily"][0],
        json!({"day": "2026-12-18", "cost": 4.0})
    );
    assert_eq!(s["events"][0]["kind"], "build.failed");
    assert_eq!(s["events"][0]["project"], "vett");
    assert_eq!(s["reviews"].as_array().map(Vec::len), Some(1));
    assert_eq!(s["github"]["remaining"], 4200);
    assert_eq!(s["daemon"]["version"], "0.4.1");
}

#[test]
fn one_failing_source_does_not_blank_the_dashboard() {
    let mut host = FakeHost::start(package(), |name, args| match name {
        "project.list" => answer(name, args),
        _ => Err(Error::failed("GitHub is down")),
    });
    let mut screen = open(&mut host, Surface::Tui);
    let text = screen.text(&mut host);
    has(
        &text,
        &["vett", "site", "budget unknown", "no activity yet"],
    );
    screen.press(&mut host, "}");
    screen.press(&mut host, "}");
    has(&screen.text(&mut host), &["no agent cost recorded yet"]);
}

#[test]
fn terminal_view_and_keys() {
    let mut host = host();
    let mut screen = open(&mut host, Surface::Tui);
    screen.focus("p2");
    has(
        &screen.text(&mut host),
        &[
            "Projects",
            "0 doing · 0 review · 1 blocked",
            "Cost today",
            "$2.50",
            "cap $50.00",
            "4200",
            "of 5000 requests left",
            "Project List (2)",
            "vett",
            "Activity",
            "build.failed",
        ],
    );
    screen.press(&mut host, "}");
    has(
        &screen.text(&mut host),
        &["build b1", "cargo test", "review #12", "Fix login"],
    );
    screen.press(&mut host, "}");
    has(
        &screen.text(&mut host),
        &["12-18  $4.00", "12-19  $2.50", "this week"],
    );
    screen.press(&mut host, "{");
    screen.press(&mut host, "{");
    assert_eq!(screen.state["page"], 1);
    screen.press(&mut host, "{");
    assert_eq!(screen.state["page"], 3, "the panels wrap");

    assert_eq!(screen.press(&mut host, "esc"), json!({"pass": true}));
    screen.press(&mut host, "enter");
    has(
        &screen.text(&mut host),
        &[
            "Project: vett",
            "/src/vett",
            "1 planned",
            "$2.50 today",
            "Recent",
            "review.drafted",
        ],
    );
    // While a modal is open the panel keys pass on.
    assert_eq!(screen.press(&mut host, "}"), json!({"pass": true}));
    screen.press(&mut host, "esc");
    assert!(!screen.text(&mut host).contains("Project: vett"));

    assert_eq!(
        screen.press(&mut host, "t"),
        json!({"launch": {"kind": "terminal", "path": "/src/vett"}})
    );
    assert_eq!(
        screen.press(&mut host, "e"),
        json!({"launch": {"kind": "editor", "path": "/src/vett"}})
    );
    assert_eq!(
        screen.press(&mut host, "o"),
        json!({"open_url": "https://github.com/o/vett"})
    );
    assert_eq!(screen.press(&mut host, "r"), json!({"refresh": true}));
    assert_eq!(
        screen.press(&mut host, "x"),
        json!({"action": "remove", "rows": ["p2"]})
    );
    assert_eq!(
        screen.press(&mut host, "S"),
        json!({"action": "sync", "rows": ["p2"]})
    );
    screen.focus("p1");
    assert_eq!(
        screen.press(&mut host, "o"),
        json!({"notify": "this project has no GitHub repository"})
    );
}

#[test]
fn wizards_actions_and_results() {
    let mut host = host();
    let mut screen = open(&mut host, Surface::Tui);
    screen.focus("p2");
    screen.press(&mut host, "n");
    has(&screen.text(&mut host), &["New task in vett", "issue #"]);
    let sent = screen.submit(
        &mut host,
        "new_task",
        json!({"name": "landing page", "issue": "#4", "base": ""}),
    );
    assert_eq!(
        (sent.action.as_str(), &sent.rows[..]),
        ("task", &["p2".to_owned()][..])
    );
    host.take_calls();
    host.action(
        "projects",
        &sent.action,
        screen.action_input(&sent.rows),
        sent.args,
    )
    .unwrap();
    assert_eq!(
        host.take_calls(),
        [(
            "task.create".to_owned(),
            json!({"name": "landing page", "project": "vett", "priority": "normal", "issue": 4})
        )]
    );

    let done = host.action_result(screen.view(), json!({"action": "task", "ok": true}));
    assert_eq!(done["refresh"], true);
    screen.apply(&done);
    assert!(screen.state.get("mode").is_none());

    screen.press(&mut host, "A");
    let sent = screen.submit(&mut host, "add_project", json!({"path": "/src/new"}));
    host.action("projects", &sent.action, Vec::new(), sent.args)
        .unwrap();
    assert_eq!(
        host.take_calls(),
        [("project.register".to_owned(), json!({"path": "/src/new"}))]
    );
    assert!(
        host.action("projects", "add", Vec::new(), json!({"path": ""}))
            .is_err()
    );
    let failed = host.action_result(
        screen.view(),
        json!({"action": "add", "ok": false, "error": "not a git repository"}),
    );
    assert_eq!(
        failed,
        json!({"notify": "add failed: not a git repository"})
    );
    assert_eq!(
        host.action_result(
            screen.view(),
            json!({"action": "add", "ok": true, "dry_run": true})
        ),
        json!({})
    );
    screen.press(&mut host, "esc");

    host.take_calls();
    for (action, primitive) in [("remove", "project.remove"), ("sync", "task.sync_prs")] {
        host.action(
            "projects",
            action,
            screen.action_input(&["p2".to_owned()]),
            Value::Null,
        )
        .unwrap();
        assert_eq!(
            host.take_calls(),
            [(primitive.to_owned(), json!({"project": "vett"}))]
        );
    }
    host.invoke("register_project", json!({"path": "/a"}))
        .unwrap();
    host.invoke("remove_project", json!({"project": "a"}))
        .unwrap();
    assert_eq!(
        host.take_calls(),
        [
            ("project.register".to_owned(), json!({"path": "/a"})),
            ("project.remove".to_owned(), json!({"project": "a"})),
        ]
    );
}

#[test]
fn desktop_view() {
    let mut host = host();
    let mut screen = open(&mut host, Surface::Gui);
    screen.focus("p2");
    let tree = screen.render(&mut host).to_string();
    for wanted in [
        "Add project",
        "Refresh",
        "New task",
        "Terminal",
        "Editor",
        "Sync tasks",
        "Repository",
        "Remove project…",
        "\"id\":\"cards\"",
    ] {
        assert!(tree.contains(wanted), "{wanted}: {tree}");
    }
    for key in ["}", "}", "enter", "n", "esc", "A"] {
        screen.press(&mut host, key);
        screen.render(&mut host);
    }
    assert!(screen.render(&mut host).to_string().contains("add_project"));
}

#[test]
fn welcomes_without_projects() {
    let mut host = FakeHost::start(package(), |name, args| match name {
        "project.list" => Ok(json!([])),
        _ => answer(name, args),
    });
    for surface in [Surface::Tui, Surface::Gui] {
        let mut screen = open(&mut host, surface);
        assert!(
            screen
                .render(&mut host)
                .to_string()
                .contains("Welcome to vett")
        );
        screen.press(&mut host, "A");
        assert!(screen.render(&mut host).to_string().contains("add_project"));
        screen.press(&mut host, "esc");
        assert_eq!(
            screen.press(&mut host, "n"),
            json!({"notify": "no project selected"})
        );
        assert_eq!(screen.press(&mut host, "enter"), json!({"pass": true}));
    }
}

#[test]
fn a_narrow_terminal_stacks_the_side_panel_and_keeps_the_key_columns() {
    let mut host = host();
    let screen = open(&mut host, Surface::Tui);
    let mut at = |width: f32| {
        let mut view = screen.view();
        view.size.width = width;
        host.render(view).to_string()
    };
    let narrow = at(80.0);
    assert!(narrow.contains(r#""dir":"v""#), "{narrow}");
    assert!(!narrow.contains("drafts\",\"cost_today"), "{narrow}");
    assert!(
        narrow.contains("reviews_running\",\"cost_today"),
        "{narrow}"
    );
    let wide = at(160.0);
    assert!(wide.contains(r#""dir":"h""#), "{wide}");
    assert!(!wide.contains("reviews_running\",\"cost_today"), "{wide}");
}

/// The health of a project whose builds, newest first, are in `states`.
fn health(states: &'static [&'static str]) -> (Value, Value) {
    let mut host = FakeHost::start(package(), move |name, args| match name {
        "project.list" => Ok(json!([project("p1", "site", "")])),
        "build.list" => {
            let unfinished = |s: &&&str| matches!(**s, "queued" | "running");
            let all = args["all"] == json!(true);
            let shown = states.iter().filter(|s| all || unfinished(s));
            let build = |s: &&str| json!({ "short_id": "b", "project": "site", "state": s });
            Ok(shown.map(build).collect())
        }
        "task.list" | "review.list" | "event.list" => Ok(json!([])),
        _ => answer(name, args),
    });
    let rows = host.source("projects");
    (rows[0]["health"].clone(), rows[0]["builds"].clone())
}

#[test]
fn a_project_whose_last_build_failed_needs_attention() {
    for (states, wanted, active) in [
        (&["failed", "succeeded"][..], "attention", 0),
        (&["succeeded", "failed"], "idle", 0),
        // What has not finished, or was stopped, says nothing about the last result.
        (&["running", "cancelled", "failed"], "attention", 1),
        (&["queued", "succeeded", "failed"], "busy", 1),
        (&["cancelled"], "idle", 0),
        (&[], "idle", 0),
    ] {
        let (health, builds) = health(states);
        assert_eq!(health, wanted, "{states:?}");
        assert_eq!(builds.as_u64().unwrap_or(0), active, "{states:?}");
    }
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "projects");
}

#[test]
fn the_desktop_draws_the_cards_and_the_cost_of_each_day() {
    let mut host = host();
    let mut screen = open(&mut host, Surface::Gui);
    let texts = |s: &Screen, h: &mut FakeHost, id: &str| -> Vec<String> {
        s.texts(h, id).into_iter().map(|t| t.0).collect()
    };
    let cards = texts(&screen, &mut host, "cards");
    for wanted in ["Projects", "Cost today", "$2.50", "4200"] {
        assert!(cards.iter().any(|t| t == wanted), "`{wanted}`: {cards:?}");
    }
    let tree = screen.render(&mut host).to_string();
    assert!(!tree.contains(r#""id":"cost""#), "only on its page");
    screen.state = json!({ "page": 3 });
    assert!(
        screen
            .render(&mut host)
            .to_string()
            .contains(r#""id":"cost""#)
    );
    let cost = texts(&screen, &mut host, "cost");
    // The highest day has its amount.
    assert_eq!(cost, ["12-18", "$4.00", "12-19"]);
}

#[test]
fn an_auto_base_is_picked_by_the_agent_first() {
    let mut host = host();
    let screen = open(&mut host, Surface::Tui);
    host.set_primitives(|name, _| {
        Ok(match name {
            "task.suggest_base" => json!({ "base": "release", "reason": "it says so" }),
            _ => json!({ "slug": "x" }),
        })
    });
    host.take_calls();
    let rows = screen.action_input(&["p2".to_owned()]);
    let form = json!({ "name": "x", "base": "auto", "issue": "" });
    let value = host.action("projects", "task", rows, form).unwrap();
    assert_eq!(
        host.take_calls(),
        [
            ("task.suggest_base".to_owned(), json!({ "project": "vett" })),
            (
                "task.create".to_owned(),
                json!({ "name": "x", "project": "vett", "base": "release" })
            ),
        ]
    );
    let result = json!({ "action": "task", "ok": true, "value": value });
    let done = host.action_result(screen.view(), result);
    assert_eq!(done["notify"], "task created from release: it says so");
}

#[test]
fn a_phone_shows_the_numbers_projects_and_panels() {
    let mut host = host();
    let mut screen = open(&mut host, Surface::Mobile);
    let tree = screen.render(&mut host).to_string();
    has(
        &tree,
        &[
            "\"id\":\"cards\"",
            r#""title":"project""#,
            r#"["health","work"]"#,
            "Activity",
            "Queue",
            "Cost",
        ],
    );
    let row = &host.source("projects")[1];
    assert_eq!(
        (&row["work"], &row["spent"]),
        (&json!("2 tasks · 1 blocked"), &json!("$2.50 today"))
    );
    let numbers: Vec<String> = screen
        .texts(&mut host, "cards")
        .into_iter()
        .map(|t| t.0)
        .collect();
    let numbers = numbers.join("\n");
    has(
        &numbers,
        &["Cost today", "$2.50", "4200", "blocked", "cap $50.00"],
    );

    // The titles of the pages set this.
    for (page, wanted) in [
        (2, &["build.failed"][..]),
        (3, &["running  ", "cargo test", "Fix login"]),
        (4, &["this week", r#""id":"cost""#]),
    ] {
        screen.state = json!({ "page": page });
        let tree = screen.render(&mut host).to_string();
        has(&tree, wanted);
        assert!(!tree.contains(r#""type":"list""#), "a list cuts: {tree}");
    }
}

#[test]
fn a_phone_works_on_one_project() {
    let mut host = host();
    let mut screen = open(&mut host, Surface::Mobile);
    screen.focus("p2");
    screen.press(&mut host, "enter");
    let tree = screen.render(&mut host).to_string();
    has(&tree, &["Project: vett", "https://github.com/o/vett"]);
    assert!(!tree.contains("Terminal") && !tree.contains("Editor"));
    let action = |name: &str| json!({ "action": name, "rows": ["p2"] });
    assert_eq!(screen.tap(&mut host, "Sync tasks"), action("sync"));
    assert_eq!(screen.tap(&mut host, "Remove project…"), action("remove"));

    // The task goes to the project shown, not to one selected before.
    screen.select(&["p1"]);
    screen.tap(&mut host, "New task…");
    let form = json!({ "name": "landing page", "base": "auto" });
    let sent = screen.submit(&mut host, "new_task", form);
    host.set_primitives(|name, args| match name {
        "task.suggest_base" => Ok(json!({ "base": "release" })),
        _ => answer(name, args),
    });
    host.take_calls();
    let rows = screen.action_input(&sent.rows);
    let value = host
        .action("projects", &sent.action, rows, sent.args)
        .unwrap();
    assert_eq!(
        host.take_calls()[1],
        (
            "task.create".to_owned(),
            json!({ "name": "landing page", "project": "vett", "priority": "normal", "base": "release" })
        )
    );
    let result = json!({ "action": "task", "ok": true, "value": value });
    let done = host.action_result(screen.view(), result);
    assert!(done["launch"].is_null(), "{done}");
    screen.apply(&done);
    has(&screen.render(&mut host).to_string(), &["Project: vett"]);

    let removed = json!({ "action": "remove", "ok": true });
    let done = host.action_result(screen.view(), removed);
    screen.apply(&done);
    has(
        &screen.render(&mut host).to_string(),
        &[r#""type":"cards""#],
    );
    for key in ["t", "e"] {
        let effects = screen.press(&mut host, key);
        assert!(effects["launch"].is_null(), "{effects}");
    }
}

#[test]
fn a_phone_without_projects_adds_one() {
    let mut host = FakeHost::start(package(), |name, args| match name {
        "project.list" => Ok(json!([])),
        _ => answer(name, args),
    });
    let mut screen = open(&mut host, Surface::Mobile);
    let tree = screen.render(&mut host).to_string();
    has(&tree, &["Welcome to vett", "Tap **Add project**"]);
    assert!(!tree.contains("Press"), "{tree}");
    screen.tap(&mut host, "Add project…");
    let sent = screen.submit(&mut host, "add_project", json!({ "path": "/src/new" }));
    assert_eq!(sent.action, "add");
    screen.tap(&mut host, "Back");
    has(&screen.render(&mut host).to_string(), &["Welcome to vett"]);
}

#[test]
fn a_reached_cap_is_red_and_a_quiet_project_keeps_its_events() {
    let mut host = FakeHost::start(package(), |name, args| match name {
        "cost.summary" => {
            let mut cost = answer(name, args)?;
            cost["cap"]["level"] = json!("reached");
            Ok(cost)
        }
        "event.list" => {
            let event = |kind: &str, project: &str| json!({ "at": "2026-12-19T11:00:00Z", "kind": kind, "project": project });
            let mut events = vec![event("task.created", "p1")];
            events.extend((0..20).map(|_| event("build.started", "p2")));
            Ok(events.into())
        }
        _ => answer(name, args),
    });
    let rows = host.source("projects");
    let summary = host.summary("projects", &rows);
    assert_eq!(summary["events"].as_array().unwrap().len(), 12);
    assert_eq!(summary["recent"]["site"][0]["kind"], "task.created");
    assert_eq!(summary["cost"]["level"], "reached");
}

#[test]
fn an_issue_that_is_not_a_number_is_refused() {
    let mut host = host();
    let rows = host.source("projects");
    let args = json!({ "name": "x", "issue": "twelve" });
    let e = host.action("projects", "task", rows, args).unwrap_err();
    assert!(e.message.contains("twelve"), "{e}");
}
