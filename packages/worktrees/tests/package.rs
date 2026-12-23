//! The worktrees package over real pipes: rows from mocked primitives, actions, both
//! surfaces' trees through the real renderers, and every key.

use serde_json::{Value, json};
use vett_pkg_testkit::{FakeHost, Screen, check_every_state, check_package};
use vett_pkg_worktrees::Worktrees;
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
    FakeHost::start(Worktrees, answer)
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
    assert_eq!(manifest.name, "worktrees");
}

#[test]
fn rows() {
    let mut host = host();
    let rows = host.source("worktrees");
    assert_eq!(rows[0]["status"], "↑2 unpushed · in_progress · PR #7 open");
    assert_eq!(
        (&rows[0]["agents"], &rows[0]["idle"]),
        (&json!(1), &json!(false))
    );
    assert_eq!(
        (&rows[0]["size"], &rows[0]["build_size"]),
        (&json!(2_097_152), &json!(512))
    );
    assert_eq!(rows[1]["branch"], "detached abcdef01");
    assert_eq!(rows[1]["status"], "✓ merged");
    assert_eq!(rows[1]["removable"], true);
    assert!(rows[1].get("dirty").is_none(), "unknown stays unknown");
    assert_eq!(rows[2]["kind"], "task (gone)");
    assert_eq!(rows[2]["status"], "");
    assert_eq!(
        host.take_calls(),
        [
            ("worktree.disk_usage".to_owned(), json!({})),
            ("worktree.map".to_owned(), json!({})),
        ]
    );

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
            "2.0M",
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
        json!({"kind": "agent", "path": FIX, "task": "fix-login"})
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
    has(&screen.text(&mut host), &["Remove the 1 suggested"]);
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
        "Idle only",
        "Prune idle…",
        "Remove suggested…",
        "Launch agent",
        "Terminal",
        "Editor",
        "Remove…",
        "Worktree: vett",
    ] {
        assert!(tree.contains(wanted), "{wanted}: {tree}");
    }
    assert!(!tree.contains("t terminal"));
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
    assert!(!tree.contains("Launch agent") && tree.contains("Remove…"));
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
        assert_eq!(tree.contains("\"Task\""), surface == Surface::Gui);
        screen.focus("/w/old");
        let none = screen.press(&mut host, "V");
        assert!(none["notify"].as_str().unwrap().contains("no task"));
    }
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "worktrees");
}
