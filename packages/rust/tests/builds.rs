use serde_json::{Value, json};
use vett_pkg_rust::Builds;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state, effects_are_known};
use vett_sdk::protocol::Surface;

fn build(id: &str, state: &str, extra: Value) -> Value {
    let base = json!({
        "id": id,
        "short_id": &id[..3],
        "state": state,
        "project": "vett",
        "command": "cargo test",
        "cwd": "/src/vett",
        "priority": "normal",
        "requested_by": "me",
        "queued_at": "2026-12-19T10:00:00Z",
    });
    vett_ui::merge(base, extra)
}

fn host() -> FakeHost {
    FakeHost::start(Builds, |name, _args| {
        Ok(match name {
            "build.list" => json!([
                build(
                    "b01-failed",
                    "failed",
                    json!({ "ran_on": "big-box", "exit_code": 101, "reason": "tests failed" })
                ),
                build(
                    "b02-ok",
                    "succeeded",
                    json!({
                        "target": "big-box",
                        "started_at": "2026-12-19T10:00:00Z",
                        "finished_at": "2026-12-19T10:01:23Z",
                    })
                ),
                build("b03-run", "running", json!({ "task": "fix" })),
            ]),
            _ => json!({ "ok": name }),
        })
    })
}

#[test]
fn rows_carry_place_duration_and_note() {
    let mut h = host();
    let rows = h.source("builds");
    assert_eq!(
        h.take_calls(),
        [("build.list".into(), json!({ "all": true, "limit": 200 }))]
    );
    assert_eq!(rows[0]["where"], "big-box");
    assert_eq!(rows[0]["note"], "tests failed");
    assert_eq!(rows[0]["active"], false);
    assert_eq!(rows[1]["took"], 83_000);
    assert_eq!(rows[1]["when"], "2026-12-19T10:01:23Z");
    assert_eq!(rows[2]["where"], "local");
    assert_eq!(rows[2]["active"], true);
    assert!(rows[2].get("took").is_none());
}

#[test]
fn terminal_view_and_keys() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "builds", Surface::Tui);
    let text = s.text(&mut h);
    for w in [
        "(3)",
        "cargo test",
        "big-box",
        "tests failed",
        "Failed 1",
        "Running 1",
    ] {
        assert!(text.contains(w), "{w}:\n{text}");
    }
    assert!(!text.contains("Build b01"), "detail starts closed");
    s.press(&mut h, "enter");
    let text = s.text(&mut h);
    for w in [
        "Build b01 (failed)",
        "failed (exit 101)",
        " command ",
        "R run again",
    ] {
        assert!(text.contains(w), "{w}:\n{text}");
    }
    s.press(&mut h, "esc");
    assert!(!s.text(&mut h).contains("Build b01"));

    assert!(
        s.press(&mut h, "c")["notify"]
            .as_str()
            .unwrap()
            .contains("already failed")
    );
    assert!(
        s.press(&mut h, "f")["notify"]
            .as_str()
            .unwrap()
            .contains("only a succeeded remote build")
    );
    assert!(
        s.press(&mut h, "t")["notify"]
            .as_str()
            .unwrap()
            .contains("did not run here")
    );
    assert_eq!(
        s.press(&mut h, "R"),
        json!({ "action": "rerun", "rows": ["b01-failed"] })
    );
    assert_eq!(s.press(&mut h, "y"), json!({ "copy": "cargo test" }));

    s.focus("b03-run");
    assert_eq!(
        s.press(&mut h, "t"),
        json!({ "launch": { "kind": "terminal", "path": "/src/vett" } })
    );
    assert!(
        s.press(&mut h, "f")["notify"]
            .as_str()
            .unwrap()
            .contains("ran locally")
    );
}

#[test]
fn wizards_submit_their_actions() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "builds", Surface::Tui);
    s.focus("b03-run");
    s.press(&mut h, "c");
    assert!(s.text(&mut h).contains("Cancel build b03?"));
    let e = s.submit(&mut h, "cancel", json!({ "reason": "stuck" }));
    assert_eq!(
        (e.action.as_str(), e.args),
        ("cancel", json!({ "reason": "stuck" }))
    );
    assert_eq!(e.rows, ["b03-run"]);

    s.press(&mut h, "esc");
    s.focus("b02-ok");
    s.press(&mut h, "f");
    assert!(s.text(&mut h).contains("Fetch files from build b02"));
    let e = s.submit(&mut h, "fetch", json!({ "paths": "target/app" }));
    assert_eq!(e.action, "fetch");
    assert_eq!(
        e.args,
        json!({ "destination": "/src/vett", "paths": "target/app" })
    );
}

#[test]
fn actions_call_primitives() {
    let mut h = host();
    let s = Screen::open(&mut h, "builds", Surface::Tui);
    h.take_calls();
    let rows = s.action_input(&["b02-ok".into(), "b03-run".into()]);
    h.action("builds", "cancel", rows.clone(), json!({ "reason": "" }))
        .unwrap();
    assert_eq!(
        h.take_calls(),
        [
            ("build.cancel".into(), json!({ "key": "b02-ok" })),
            ("build.cancel".into(), json!({ "key": "b03-run" })),
        ]
    );
    let out = h
        .action("builds", "rerun", rows.clone(), Value::Null)
        .unwrap();
    assert_eq!(out.as_array().unwrap().len(), 2);
    let calls = h.take_calls();
    assert_eq!(
        calls[1],
        (
            "build.submit".into(),
            json!({ "command": "cargo test", "cwd": "/src/vett", "priority": "normal", "task": "fix" })
        )
    );
    h.action(
        "builds",
        "fetch",
        rows,
        json!({ "destination": "/d", "paths": "a, b c" }),
    )
    .unwrap();
    assert_eq!(
        h.take_calls(),
        [(
            "build.fetch".into(),
            json!({ "key": "b02-ok", "destination": "/d", "paths": ["a", "b", "c"] })
        )]
    );
    h.invoke(
        "submit_build",
        json!({ "command": "make", "cwd": "/x", "local": true, "other": 1 }),
    )
    .unwrap();
    assert_eq!(
        h.take_calls(),
        [(
            "build.submit".into(),
            json!({ "command": "make", "cwd": "/x", "local": true })
        )]
    );
}

fn labels(tree: &Value, out: &mut Vec<String>) {
    match tree {
        Value::Object(m) => {
            if m.get("type").is_some_and(|t| t == "button") {
                out.push(tree["label"].as_str().unwrap().to_owned());
                effects_are_known(&tree["effect"]);
            }
            m.values().for_each(|v| labels(v, out));
        }
        Value::Array(a) => a.iter().for_each(|v| labels(v, out)),
        _ => {}
    }
}

#[test]
fn desktop_view_has_buttons_and_an_open_pane() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "builds", Surface::Gui);
    let mut buttons = Vec::new();
    let tree = s.render(&mut h);
    labels(&tree, &mut buttons);
    assert_eq!(buttons, ["New build…", "Run again", "Copy command"]);
    assert!(tree.to_string().contains("Build b01 (failed)"));

    s.focus("b02-ok");
    buttons.clear();
    labels(&s.render(&mut h), &mut buttons);
    assert_eq!(
        buttons,
        ["New build…", "Run again", "Fetch files…", "Copy command"]
    );

    s.focus("b03-run");
    buttons.clear();
    labels(&s.render(&mut h), &mut buttons);
    assert_eq!(
        buttons,
        [
            "New build…",
            "Cancel build…",
            "Run again",
            "Terminal",
            "Copy command",
            "Go to task"
        ]
    );

    s.press(&mut h, "c");
    assert!(s.render(&mut h).to_string().contains("Cancel build b03?"));
    s.press(&mut h, "esc");
    assert!(
        !s.render(&mut h).to_string().contains("Build b03"),
        "esc closes the pane"
    );
}

#[test]
fn v_goes_to_the_task_of_a_build() {
    for surface in [Surface::Tui, Surface::Gui] {
        let mut h = host();
        let mut s = Screen::open(&mut h, "builds", surface);
        let none = s.press(&mut h, "V");
        assert!(none["notify"].as_str().unwrap().contains("no task"));
        s.focus("b03-run");
        assert_eq!(
            s.press(&mut h, "V")["open_tab"],
            json!({ "tab": "page:tasks:tasks", "query": "id:fix" })
        );
        let tree = s.render(&mut h).to_string();
        assert_eq!(tree.contains("\"Go to task\""), surface == Surface::Gui);
    }
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "builds");
}

#[test]
fn a_build_starts_from_its_own_page_or_from_a_directory_elsewhere() {
    let mut h = host();
    for surface in [Surface::Tui, Surface::Gui] {
        let mut s = Screen::open(&mut h, "builds", surface);
        s.focus("b03-run");
        s.press(&mut h, "n");
        assert!(s.render(&mut h).to_string().contains("New build"));
        let done = s.submit(&mut h, "new", json!({ "command": "cargo doc" }));
        assert_eq!(done.action, "submit");
        assert_eq!(
            done.args["cwd"], "/src/vett",
            "where the highlighted one ran"
        );
    }
    let s = Screen::open(&mut h, "builds", Surface::Tui);
    let args = json!({ "cwd": "/w/fix", "task": "t1" });
    let out = h.command("build_here", args, s.view());
    assert_eq!(
        out["form"]["values"],
        json!({ "command": "cargo test", "cwd": "/w/fix", "task": "t1" }),
        "the last command"
    );
    h.take_calls();
    let args = json!({ "command": "make", "cwd": "/w/fix", "task": "" });
    h.action("builds", "submit", vec![], args).unwrap();
    assert_eq!(
        h.take_calls(),
        [(
            "build.submit".into(),
            json!({ "command": "make", "cwd": "/w/fix" })
        )]
    );
}

#[test]
fn a_phone_opens_a_build_and_cancels_or_repeats_it() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "builds", Surface::Mobile);
    assert!(s.render(&mut h).to_string().contains("\"cards\""));
    s.focus("b03-run");
    // As a tap on the card does.
    s.press(&mut h, "enter");
    let mut buttons = Vec::new();
    let tree = s.render(&mut h);
    labels(&tree, &mut buttons);
    assert_eq!(
        buttons,
        [
            "Back",
            "Cancel build…",
            "Run again",
            "Copy command",
            "Go to task"
        ]
    );
    assert!(tree.to_string().contains("Build b03 (running)"));
    assert_eq!(
        s.tap(&mut h, "Run again"),
        json!({ "action": "rerun", "rows": ["b03-run"] })
    );
    s.tap(&mut h, "Cancel build…");
    assert!(s.render(&mut h).to_string().contains("Cancel build b03?"));
    let e = s.submit(&mut h, "cancel", json!({ "reason": "stuck" }));
    assert_eq!(
        (e.action.as_str(), &e.rows[..]),
        ("cancel", &["b03-run".to_owned()][..])
    );
    s.tap(&mut h, "Back");
    assert!(
        s.render(&mut h).to_string().contains("Build b03"),
        "back to the build"
    );
    s.tap(&mut h, "Back");
    assert!(s.render(&mut h).to_string().contains("\"cards\""));
}

#[test]
fn a_phone_starts_a_build_here_or_where_another_page_says() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "builds", Surface::Mobile);
    s.tap(&mut h, "New build…");
    let done = s.submit(&mut h, "new", json!({ "command": "cargo doc" }));
    assert_eq!(
        (done.action.as_str(), &done.args["cwd"]),
        ("submit", &json!("/src/vett"))
    );
    s.tap(&mut h, "Back");

    // From Tasks or Worktrees, also before this page has any rows.
    for rows in [h.source("builds"), Vec::new()] {
        let mut s = Screen::with_rows(&h, "builds", Surface::Mobile, &rows);
        let args = json!({ "cwd": "/w/fix", "task": "t1" });
        let opened = h.command("build_here", args, s.view());
        s.apply(&opened);
        let done = s.submit(&mut h, "new", json!({ "command": "make" }));
        assert_eq!(
            done.args,
            json!({ "command": "make", "cwd": "/w/fix", "task": "t1" })
        );
        s.tap(&mut h, "Back");
        assert!(s.render(&mut h).to_string().contains("\"cards\""));
    }
}

#[test]
fn a_phone_acts_on_the_selected_builds_and_says_so() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "builds", Surface::Mobile);
    s.select(&["b01-failed", "b03-run"]);
    assert_eq!(
        s.tap(&mut h, "Run 2 again"),
        json!({ "action": "rerun", "rows": ["b01-failed", "b03-run"] })
    );
    let tree = s.render(&mut h).to_string();
    assert!(!tree.contains("Cancel 2"), "one has ended");
    s.select(&["b03-run"]);
    s.focus("b02-ok");
    s.tap(&mut h, "Cancel 1 selected…");
    let tree = s.render(&mut h).to_string();
    assert!(tree.contains("Cancel build b03?"), "{tree}");
    s.tap(&mut h, "Back");
    s.press(&mut h, "enter");
    let no = s.tap(&mut h, "Fetch files…");
    assert!(no["notify"].as_str().unwrap().contains("selected"));
    s.select(&[]);
    s.tap(&mut h, "Fetch files…");
    let e = s.submit(&mut h, "fetch", json!({ "paths": "target/app" }));
    assert_eq!(
        (e.action.as_str(), &e.rows[..]),
        ("fetch", &["b02-ok".to_owned()][..])
    );
}
