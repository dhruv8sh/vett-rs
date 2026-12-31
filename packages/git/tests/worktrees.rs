//! The worktrees package over real pipes: rows from mocked primitives, actions, both
//! surfaces' trees through the real renderers, and every key.

use serde_json::{Value, json};
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Error, Surface};

const FIX: &str = "/w/fix-login";

#[allow(
    clippy::unnecessary_wraps,
    reason = "the signature the fake host takes"
)]
fn answer(name: &str, _args: &Value) -> Result<Value, Error> {
    Ok(match name {
        "worktree.map" => json!({"items": [
            {
                "path": FIX, "project": "vett", "branch": "vett/fix-login", "head": "0123456789",
                "kind": "task", "task": "fix-login", "task_status": "in_progress",
                "dirty": false, "missing": false, "agents": [{}], "unpushed": 2,
                "pr_number": 7, "pr_state": "open",
            },
            {
                "path": "/w/old", "project": "vett", "head": "abcdef0123", "detached": true,
                "kind": "task", "dirty": null, "missing": false, "agents": [],
                "suggestion": "removable", "suggestion_reason": "merged",
            },
            {
                "path": "/w/gone", "project": "vett", "branch": "vett/gone", "head": "00",
                "kind": "task", "missing": true, "agents": [],
            },
        ]}),
        "worktree.disk_usage" => {
            json!({"items": [{"path": FIX, "total_bytes": 2_097_152, "build_bytes": 512}]})
        }
        _ => json!({}),
    })
}

fn host() -> FakeHost {
    FakeHost::start(vett_pkg_git::package(), answer)
}

fn has(text: &str, wanted: &[&str]) {
    for w in wanted {
        assert!(text.contains(w), "`{w}` not on screen:\n{text}");
    }
}

#[test]
fn rows() {
    let mut host = host();
    let rows = host.source("worktrees");
    let badge = |text: &str, tone: &str| json!({ "text": text, "tone": tone });
    assert_eq!(
        rows[0]["status"],
        json!([
            badge("↑2 unpushed", "warning"),
            badge("in progress", "info"),
            badge("PR #7 open", "success"),
        ])
    );
    // Bytes to sort by, and what is shown.
    assert_eq!(rows[0]["size_text"], "2.0 MB");
    assert_eq!(
        (&rows[0]["agents"], &rows[0]["idle"]),
        (&json!(1), &json!(false))
    );
    assert_eq!(
        (&rows[0]["size"], &rows[0]["build_size"]),
        (&json!(2_097_152), &json!(512))
    );
    assert_eq!(rows[1]["branch"], "detached abcdef01");
    assert_eq!(rows[1]["status"], json!([badge("✓ merged", "success")]));
    assert_eq!(rows[1]["removable"], true);
    assert!(rows[1].get("dirty").is_none(), "unknown stays unknown");
    assert_eq!(rows[2]["kind"], "task (gone)");
    assert_eq!(rows[2]["status"], json!([badge("gone", "danger")]));
    assert_eq!(
        host.take_calls(),
        [
            ("worktree.map".to_owned(), json!({})),
            ("worktree.disk_usage".to_owned(), json!({})),
        ]
    );
}

#[test]
fn rows_without_sizes_when_they_cannot_be_read() {
    let mut host = host();

    host.set_primitives(|name, args| match name {
        "worktree.disk_usage" => Err(Error::failed("unreadable")),
        _ => answer(name, args),
    });
    let rows = host.source("worktrees");
    assert_eq!(rows.len(), 3);
    assert!(rows[0].get("size").is_none());
}

#[test]
fn actions_prune() {
    let mut host = host();
    let screen = Screen::open(&mut host, "worktrees", Surface::Tui);
    host.take_calls();
    let rows = screen.action_input(&[FIX.to_owned(), "/w/old".to_owned()]);
    host.action(
        "worktrees",
        "remove",
        rows,
        json!({"force": false, "delete_branch": true}),
    )
    .unwrap();
    host.action(
        "worktrees",
        "prune",
        Vec::new(),
        json!({"delete_branch": false}),
    )
    .unwrap();
    host.action("worktrees", "prune_suggested", Vec::new(), Value::Null)
        .unwrap();
    let calls: Vec<Value> = host
        .take_calls()
        .into_iter()
        .map(|(name, args)| {
            assert_eq!(name, "worktree.prune");
            args
        })
        .collect();
    assert_eq!(
        calls,
        [
            json!({"only": [FIX, "/w/old"], "force": false, "delete_branch": true}),
            json!({"delete_branch": false}),
            json!({"suggested": true}),
        ]
    );
}

#[test]
fn terminal_view_and_keys() {
    let mut host = host();
    let mut screen = Screen::open(&mut host, "worktrees", Surface::Tui);
    has(
        &screen.text(&mut host),
        &["(3)", "1 removable", FIX, "Removable 1", "Gone 1"],
    );
    screen.press(&mut host, "enter");
    has(
        &screen.text(&mut host),
        &[
            "Worktree: vett",
            "task (task fix-login)",
            "clean",
            "2.0 MB",
            "t terminal",
        ],
    );
    screen.press(&mut host, "esc");
    assert_eq!(screen.state["detail"], false);

    assert_eq!(
        screen.press(&mut host, "t"),
        json!({"launch": {"kind": "terminal", "path": FIX}})
    );
    assert_eq!(
        screen.press(&mut host, "e"),
        json!({"launch": {"kind": "editor", "path": FIX}})
    );
    assert_eq!(screen.press(&mut host, "i"), json!({"query": "is:idle"}));
    assert_eq!(screen.press(&mut host, "y"), json!({"copy": FIX}));
    // An agent already runs: l asks, l again launches.
    let asked = screen.press(&mut host, "l");
    assert!(asked["notify"].as_str().unwrap().contains("already runs"));
    let launched = screen.press(&mut host, "l");
    assert_eq!(
        launched["launch"],
        json!({"kind": "agent", "path": FIX, "task": "fix-login", "project": "vett"})
    );
    assert!(screen.state.get("confirm_launch").is_none());
    screen.focus("/w/old");
    assert_eq!(
        screen.press(&mut host, "l")["launch"],
        json!({"kind": "agent", "path": "/w/old"})
    );
    screen.focus("/w/gone");
    for key in ["t", "e", "c", "l"] {
        let notice = screen.press(&mut host, key);
        assert!(notice["notify"].as_str().unwrap().contains("missing"));
    }
}

#[test]
fn the_launch_button_asks_when_an_agent_already_runs() {
    let mut host = host();
    let mut screen = Screen::open(&mut host, "worktrees", Surface::Gui);
    for (path, asks) in [(FIX, true), ("/w/old", false)] {
        screen.focus(path);
        let tree = screen.render(&mut host).to_string();
        assert!(tree.contains("Launch agent"), "{tree}");
        assert_eq!(tree.contains("an agent already runs in"), asks, "{path}");
    }
}

#[test]
fn wizards() {
    let mut host = host();
    let mut screen = Screen::open(&mut host, "worktrees", Surface::Tui);
    screen.press(&mut host, "x");
    has(
        &screen.text(&mut host),
        &["Remove /w/fix-login?", "delete the branch too", "force"],
    );
    let sent = screen.submit(&mut host, "remove", json!({"delete_branch": true}));
    assert_eq!(sent.action, "remove");
    assert_eq!(sent.args, json!({"delete_branch": true, "force": false}));
    screen.press(&mut host, "esc");
    assert!(screen.state.get("mode").is_none());

    screen.select(&[FIX, "/w/old"]);
    screen.press(&mut host, "x");
    has(&screen.text(&mut host), &["Remove 2 worktrees?"]);
    screen.press(&mut host, "esc");
    screen.select(&[]);
    screen.focus("/w/gone");
    screen.press(&mut host, "x");
    has(&screen.text(&mut host), &["Clean up /w/gone?"]);
    screen.press(&mut host, "esc");

    screen.press(&mut host, "X");
    has(&screen.text(&mut host), &["Remove idle non-task"]);
    let sent = screen.submit(&mut host, "prune", json!({}));
    assert_eq!(
        (sent.action.as_str(), sent.args),
        ("prune", json!({"delete_branch": false}))
    );
    screen.press(&mut host, "esc");
    screen.press(&mut host, "S");
    has(&screen.text(&mut host), &["Remove the suggested worktree"]);
    let sent = screen.submit(&mut host, "prune_suggested", json!({"delete_branch": true}));
    assert_eq!(
        (sent.action.as_str(), sent.args),
        ("prune_suggested", json!({"delete_branch": true}))
    );
}

#[test]
fn desktop_view() {
    let mut host = host();
    let mut screen = Screen::open(&mut host, "worktrees", Surface::Gui);
    let tree = screen.render(&mut host).to_string();
    // The detail pane starts open on the desktop.
    for wanted in [
        "\"Idle\"",
        "\"checked\":false",
        "Remove idle…",
        "Remove suggested…",
        "Launch agent",
        "Terminal",
        "Editor",
        "Remove worktree…",
        "Worktree: vett",
    ] {
        assert!(tree.contains(wanted), "{wanted}: {tree}");
    }
    assert!(!tree.contains("t terminal"));
    assert!(tree.contains(r#""show_tags":false"#), "{tree}");
    screen.press(&mut host, "enter");
    assert!(
        !screen
            .render(&mut host)
            .to_string()
            .contains("Worktree: vett")
    );
    for key in ["enter", "x", "esc", "X", "esc", "S", "i", "esc"] {
        screen.press(&mut host, key);
        screen.render(&mut host);
    }
    screen.focus("/w/gone");
    let tree = screen.render(&mut host).to_string();
    assert!(!tree.contains("Launch agent") && tree.contains("Clean up…"));
}

#[test]
fn v_goes_to_the_task_of_a_worktree() {
    for surface in [Surface::Tui, Surface::Gui] {
        let mut host = host();
        let mut screen = Screen::open(&mut host, "worktrees", surface);
        screen.focus(FIX);
        assert_eq!(
            screen.press(&mut host, "V")["open_tab"],
            json!({"tab": "page:tasks:tasks", "query": "slug:fix-login"})
        );
        let tree = screen.render(&mut host).to_string();
        assert_eq!(tree.contains("\"Go to task\""), surface == Surface::Gui);
        screen.focus("/w/old");
        let none = screen.press(&mut host, "V");
        assert!(none["notify"].as_str().unwrap().contains("no task"));
    }
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "worktrees");
}

/// A `worktree.prune` report.
fn report(removed: &[&str], skipped: &[(&str, &str)], failed: &[(&str, &str)]) -> Value {
    let skipped: Vec<_> = skipped
        .iter()
        .map(|(path, why)| json!({ "path": path, "reason": why }))
        .collect();
    let failed: Vec<_> = failed
        .iter()
        .map(|(path, why)| json!({ "path": path, "message": why }))
        .collect();
    json!({ "removed": removed, "skipped": skipped, "failed": failed })
}

#[test]
fn removing_nothing_is_an_error_that_says_why() {
    let kept = report(&[], &[(FIX, "active task fix-login")], &[]);
    // Live, and as the dry run answers, which comes before the question.
    for answered in [
        kept.clone(),
        json!({ "dry_run": true, "preview": kept.clone() }),
    ] {
        let mut host = host();
        host.set_primitives(move |name, args| match name {
            "worktree.prune" => Ok(answered.clone()),
            _ => answer(name, args),
        });
        let rows = Screen::open(&mut host, "worktrees", Surface::Tui).action_input(&[FIX.into()]);
        let e = host
            .action("worktrees", "remove", rows, json!({}))
            .unwrap_err();
        for wanted in ["nothing was removed", "fix-login", "active task", "Tasks"] {
            assert!(e.message.contains(wanted), "`{wanted}`: {}", e.message);
        }
        for bulk in ["prune", "prune_suggested"] {
            let e = host
                .action("worktrees", bulk, Vec::new(), json!({}))
                .unwrap_err();
            assert!(e.message.contains("no worktree to remove"), "{}", e.message);
        }
    }
}

#[test]
fn a_removal_says_what_went_and_what_stayed() {
    let mut host = host();
    let screen = Screen::open(&mut host, "worktrees", Surface::Gui);
    let mut said = |action: &str, value: Value| {
        let result = json!({ "action": action, "ok": true, "value": value });
        host.action_result(screen.view(), result)["notify"].clone()
    };
    let some = report(&["/w/old"], &[(FIX, "local changes")], &[]);
    assert_eq!(
        said("remove", some.clone()),
        "removed 1 worktree, kept 1: fix-login: local changes"
    );
    // Those a clean-up leaves alone are no news, but one it could not remove is.
    assert_eq!(said("prune", some), "removed 1 worktree");
    let failed = report(&["/w/old", "/w/gone"], &[], &[(FIX, "in use")]);
    assert_eq!(
        said("prune", failed),
        "removed 2 worktrees, kept 1: fix-login: in use"
    );
}

#[test]
fn clean_ups_stay_within_the_focused_projects() {
    let mut host = host();
    let mut screen = Screen::open(&mut host, "worktrees", Surface::Tui);
    for (key, form) in [("X", "prune"), ("S", "prune_suggested")] {
        screen.press(&mut host, key);
        let mut view = screen.view();
        view.model["focus"] = json!(["vett", "web"]);
        let tree = host.render(view).to_string();
        assert!(
            tree.contains(r#""projects":["vett","web"]"#),
            "{form}: {tree}"
        );
        assert!(tree.contains("in vett, web"), "{form}: {tree}");
        screen.press(&mut host, "esc");
        host.take_calls();
        let args = json!({ "projects": ["vett", "web"], "delete_branch": false });
        host.action("worktrees", form, Vec::new(), args).unwrap();
        let calls = host.take_calls();
        assert_eq!(
            calls[0],
            (
                "worktree.map".to_owned(),
                json!({ "projects": "vett,web", "quick": true })
            )
        );
        assert_eq!(calls[1].1["only"], json!([FIX, "/w/old", "/w/gone"]));
    }
}

#[test]
fn a_refresh_does_not_measure_the_sizes_again() {
    let mut host = host();
    host.source("worktrees");
    host.take_calls();
    let rows = host.source("worktrees");
    assert_eq!(rows[0]["size"], 2_097_152);
    assert_eq!(
        host.take_calls(),
        [("worktree.map".to_owned(), json!({}))],
        "a removed worktree must not stay on screen while sizes are read"
    );
}

#[test]
fn a_phone_shows_worktrees_as_cards_and_goes_back_from_one() {
    let mut host = host();
    let home = std::env::var("HOME").unwrap();
    let map = json!({ "items": [{
        "path": format!("{home}/w/a"), "project": "vett", "branch": "a", "head": "00",
        "kind": "main", "dirty": false, "missing": false, "agents": [{}, {}],
    }] });
    host.set_primitives(move |name, args| match name {
        "worktree.map" => Ok(map.clone()),
        _ => answer(name, args),
    });
    let rows = host.source("worktrees");
    let card = ["card_state", "card_agents", "card_path"].map(|k| &rows[0][k]);
    let clean = json!([{ "text": "clean", "tone": "success" }]);
    assert_eq!(card, [&clean, &json!("2 agents"), &json!("~/w/a")]);
    let mut screen = Screen::open(&mut host, "worktrees", Surface::Mobile);
    assert!(screen.render(&mut host).to_string().contains("\"cards\""));
    // As a tap on the card does.
    screen.press(&mut host, "enter");
    let shown = screen.render(&mut host).to_string();
    assert!(
        shown.contains("\"~/w/a\"") && !shown.contains("\"cards\""),
        "{shown}"
    );
    assert_eq!(
        screen.tap(&mut host, "Copy path"),
        json!({ "copy": format!("{home}/w/a") })
    );
    screen.tap(&mut host, "Back");
    assert!(screen.render(&mut host).to_string().contains("\"cards\""));
}

#[test]
fn a_phone_removes_a_worktree_and_returns_to_the_list() {
    let mut host = host();
    let mut screen = Screen::open(&mut host, "worktrees", Surface::Mobile);
    screen.focus(FIX);
    screen.press(&mut host, "enter");
    assert_eq!(
        screen.tap(&mut host, "Go to task")["open_tab"]["query"],
        "slug:fix-login"
    );
    screen.tap(&mut host, "Remove worktree…");
    let form = screen.render(&mut host).to_string();
    assert!(form.contains("Remove /w/fix-login?"), "{form}");
    let sent = screen.submit(&mut host, "remove", json!({ "delete_branch": true }));
    assert_eq!(
        (sent.action.as_str(), &sent.rows[..]),
        ("remove", &[FIX.to_owned()][..])
    );
    host.take_calls();
    let rows = screen.action_input(&sent.rows);
    host.action("worktrees", "remove", rows, sent.args).unwrap();
    assert_eq!(
        host.take_calls(),
        [(
            "worktree.prune".to_owned(),
            json!({ "only": [FIX], "force": false, "delete_branch": true })
        )]
    );
    let result = json!({ "action": "remove", "ok": true, "value": report(&[FIX], &[], &[]) });
    let done = host.action_result(screen.view(), result);
    assert_eq!(done["notify"], "removed 1 worktree");
    screen.apply(&done);
    assert!(screen.render(&mut host).to_string().contains("\"cards\""));
}

#[test]
fn a_phone_says_when_a_removal_is_not_for_the_worktree_shown() {
    let mut host = host();
    let mut screen = Screen::open(&mut host, "worktrees", Surface::Mobile);
    screen.select(&["/w/old"]);
    screen.focus(FIX);
    screen.press(&mut host, "enter");
    screen.tap(&mut host, "Remove 1 selected…");
    let form = screen.render(&mut host).to_string();
    assert!(form.contains("Remove /w/old?"), "{form}");
    assert!(!form.contains("fix-login"), "{form}");
    let sent = screen.submit(&mut host, "remove", json!({}));
    assert_eq!(sent.rows, ["/w/old"]);
}

#[test]
fn a_phone_filters_and_cleans_up_from_the_list() {
    let mut host = host();
    let mut screen = Screen::open(&mut host, "worktrees", Surface::Mobile);
    assert_eq!(screen.tap(&mut host, "Idle"), json!({ "query": "is:idle" }));
    for (button, form) in [
        ("Remove idle…", "prune"),
        ("Remove suggested…", "prune_suggested"),
    ] {
        screen.tap(&mut host, button);
        assert_eq!(screen.submit(&mut host, form, json!({})).action, form);
        screen.tap(&mut host, "Back");
    }
}
