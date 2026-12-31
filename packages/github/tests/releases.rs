//! The Releases page: its rows and what is still open in them, the notes an agent drafts, the
//! draft release made from them, and that no text is lost on the way.

use serde_json::{Value, json};
use vett_pkg_github::Releases;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Error, Surface};

const PAGE: &str = "releases";
const SURFACES: [Surface; 2] = [Surface::Tui, Surface::Gui];
const V1: &str = "o/demo/1";
const V2: &str = "o/demo/2";
const NOTES: &str = "## Fixes\n- Login works (#4)\n\n## Thanks\n@ann";

fn answer(name: &str, args: &Value) -> Result<Value, Error> {
    let milestone = |number: u32, title: &str, state: &str, open: u32, closed: u32| {
        json!({
            "repo": "o/demo", "number": number, "title": title, "description": "",
            "state": state, "due_on": null, "open_issues": open, "closed_issues": closed,
            "percent_complete": closed * 100 / (open + closed).max(1),
            "url": format!("https://github.com/o/demo/milestone/{number}"),
            "open_high_priority": 0,
        })
    };
    let item = |number: u32, kind: &str, title: &str, labels: &[&str]| {
        json!({
            "repo": "o/demo", "kind": kind, "number": number, "title": title, "labels": labels,
            "state": "open", "url": format!("https://github.com/o/demo/issues/{number}"),
        })
    };
    Ok(match name {
        "project.list" => json!([{ "name": "demo", "repo": "o/demo" }]),
        "milestone.list" => {
            let mut v1 = milestone(1, "v1.0", "open", 3, 1);
            v1["due_on"] = json!("2000-12-01T12:00:00Z");
            v1["open_high_priority"] = json!(2);
            let mut other = milestone(1, "v0.1", "open", 1, 1);
            other["repo"] = json!("o/other");
            json!({
                "items": [
                    v1,
                    milestone(2, "v2.0", "open", 0, 2),
                    milestone(3, "v0.9", "closed", 0, 5),
                    milestone(4, "v3.0", "open", 0, 0),
                    other,
                ],
                "warnings": [{ "repo": "o/gone", "code": "forge", "message": "not found" }],
            })
        }
        "milestone.show" if args["repo"] == "o/other" => {
            return Err(Error::new("failed", "GitHub is slow"));
        }
        "milestone.show" => json!({ "open_high_priority": 2, "open_items": [
            item(10, "issue", "Typo in help", &["docs"]),
            item(11, "issue", "Slow start", &["p1"]),
            item(12, "pr", "Stop the crash", &["bug", "P0"]),
        ] }),
        "release.draft_notes" => json!({ "title": "v1.0: logins", "body": NOTES }),
        "milestone.draft_release" => {
            json!({ "tag": "v1.0", "url": "https://github.com/o/demo/releases/9", "draft": true })
        }
        _ => return Err(Error::new("unknown", name)),
    })
}

fn host() -> FakeHost {
    FakeHost::start(Releases, answer)
}

/// Sends form `id` and tells the view how its action ended, as the frontends do: a form is
/// cleared and closed only when that went well.
fn send(host: &mut FakeHost, v: &mut Screen, id: &str, values: Value) -> Value {
    let sent = v.submit(host, id, values);
    host.take_calls();
    let rows = v.action_input(&sent.rows);
    let result = match host.action(PAGE, &sent.action, rows, sent.args) {
        Ok(value) => {
            v.forms.remove(id);
            if v.state["mode"] == id {
                v.state.as_object_mut().unwrap().remove("mode");
            }
            json!({ "action": sent.action, "ok": true, "value": value })
        }
        Err(e) => json!({ "action": sent.action, "ok": false, "error": e.message }),
    };
    let effects = host.action_result(v.view(), result);
    v.apply(&effects);
    effects
}

/// A screen with the agent's notes of `v1.0` open in the editor.
fn drafted(host: &mut FakeHost, surface: Surface) -> Screen {
    let mut v = Screen::open(host, PAGE, surface);
    v.press(host, "n");
    send(host, &mut v, &format!("notes:{V1}"), json!({}));
    v
}

#[test]
fn rows_say_what_can_be_released() {
    let mut host = host();
    let rows = host.source(PAGE);
    assert_eq!(
        rows[0],
        json!({
            "id": V1, "project": "demo", "repo": "o/demo", "number": 1, "title": "v1.0",
            "state": "open", "open": 3, "closed": 1, "progress": 25,
            "due": "2000-12-01T12:00:00Z", "ready": false,
            "counts": "3 open, 1 closed", "due_day": "due 2000-12-01",
            "url": "https://github.com/o/demo/milestone/1",
            "styles": { "due": "danger", "due_day": "danger" },
        })
    );
    // A closed one is gray, whatever its columns.
    let spec = host.declaration().tabs[PAGE].clone();
    for column in spec["columns"].as_array().unwrap() {
        let key = column["key"].as_str().unwrap();
        assert_eq!(rows[2]["styles"][key], "muted", "{key}");
    }
    // An empty milestone is not ready; one without a project shows its repository.
    let ready: Vec<_> = rows.iter().map(|r| r["ready"] == true).collect();
    assert_eq!(ready, [false, true, true, false, false]);
    assert_eq!(rows[4]["project"], "o/other");
    // Closed ones are there for whoever clears the query.
    assert_eq!(
        host.declaration().tabs[PAGE]["initial_query"],
        json!("is:open")
    );

    host.take_calls();
    let extras = host.summary(PAGE, &rows);
    let asked: Vec<_> = host
        .take_calls()
        .into_iter()
        .filter(|c| c.0 == "milestone.show")
        .map(|c| c.1)
        .collect();
    assert_eq!(
        asked,
        [
            json!({ "repo": "o/demo", "milestone": "v1.0" }),
            json!({ "repo": "o/other", "milestone": "v0.1" }),
        ]
    );
    let numbers = extras["items"][V1].as_array().unwrap().iter();
    let numbers: Vec<_> = numbers.map(|i| (&i["number"], &i["priority"])).collect();
    assert_eq!(
        numbers,
        [
            (&json!(12), &json!("P0")),
            (&json!(11), &json!("P1")),
            (&json!(10), &Value::Null),
        ]
    );
    assert_eq!(extras["failed"]["o/other/1"], "GitHub is slow");
}

#[test]
fn both_surfaces_show_what_is_still_open() {
    let mut host = host();
    let mut v = Screen::open(&mut host, PAGE, Surface::Tui);
    let screen = v.text(&mut host);
    for wanted in [
        "Releases (5)",
        "v1.0",
        "Ready 1",
        "Overdue 1",
        "could not read o/gone: not found",
    ] {
        assert!(screen.contains(wanted), "`{wanted}`:\n{screen}");
    }
    assert!(!screen.contains("Stop the crash"), "{screen}");
    v.press(&mut host, "enter");
    for size in [(160, 48), (80, 24)] {
        v.size = size;
        let screen = v.text(&mut host);
        for wanted in ["P0 PR #12", "P1 #11", "#10", "3 still open", "1 of 4 (25%)"] {
            assert!(screen.contains(wanted), "`{wanted}`:\n{screen}");
        }
    }
    v.size = (160, 48);
    for (row, says) in [
        (V2, "nothing: ready to release"),
        ("o/demo/4", "the milestone is empty"),
        ("o/other/1", "could not read the items: GitHub is slow"),
    ] {
        v.focus(row);
        let screen = v.text(&mut host);
        assert!(screen.contains(says), "`{says}`:\n{screen}");
    }

    let tree = Screen::open(&mut host, PAGE, Surface::Gui)
        .render(&mut host)
        .to_string();
    assert!(
        tree.contains(r#""show_tags":false"#) && !tree.contains("P0/P1"),
        "{tree}"
    );
    assert!(
        tree.contains(r#"{"key":"due","tone":"danger","value":"2000-12-01"}"#),
        "{tree}"
    );
    for wanted in [
        "Stop the crash",
        "Draft notes…",
        "Write notes…",
        "Open on GitHub",
    ] {
        assert!(tree.contains(wanted), "`{wanted}`: {tree}");
    }
}

#[test]
fn keys_go_places_or_say_why_not() {
    let mut host = host();
    let mut v = Screen::open(&mut host, PAGE, Surface::Tui);
    let url = "https://github.com/o/demo/milestone/1";
    assert_eq!(v.press(&mut host, "o"), json!({ "open_url": url }));
    assert_eq!(v.press(&mut host, "y"), json!({ "copy": url }));
    assert_eq!(
        v.press(&mut host, "i"),
        json!({ "open_tab": {
            "tab": "page:github:items", "query": "repo:o/demo milestone:\"v1.0\"",
        } })
    );
    assert_eq!(
        v.press(&mut host, "x")["notify"],
        "v1.0 has no notes to discard"
    );
    v.focus("o/demo/4");
    let says = v.press(&mut host, "n");
    assert_eq!(
        says["notify"],
        "nothing is closed in v3.0: no notes to write yet"
    );
    v.focus("o/demo/3");
    let says = v.press(&mut host, "i")["notify"].to_string();
    assert!(says.contains("v0.9 is closed"), "{says}");
    // Nothing open: the key goes on to clear the selection.
    assert_eq!(v.press(&mut host, "esc"), json!({ "pass": true }));
    assert!(host.take_calls().iter().all(|c| c.0 != "host"));

    let mut none = Screen::with_rows(&host, PAGE, Surface::Tui, &[]);
    for key in ["n", "e", "x", "i", "o", "y"] {
        let says = none.press(&mut host, key);
        assert_eq!(says["notify"], "no milestone selected", "{key}");
    }
}

#[test]
fn the_notes_are_edited_and_become_a_draft_release() {
    for surface in SURFACES {
        let mut host = host();
        let mut v = Screen::open(&mut host, PAGE, surface);
        v.press(&mut host, "n");
        let tree = v.render(&mut host).to_string();
        for wanted in ["It costs money", "3 items are still open"] {
            assert!(tree.contains(wanted), "`{wanted}`: {tree}");
        }
        send(&mut host, &mut v, &format!("notes:{V1}"), json!({}));
        assert_eq!(
            host.take_calls(),
            [(
                "release.draft_notes".to_owned(),
                json!({ "repo": "o/demo", "milestone": "v1.0", "force_over_cap": false })
            )]
        );
        let tree = v.render(&mut host).to_string();
        for wanted in [
            "Release v1.0 of o/demo",
            "Login works",
            "You can still go on",
        ] {
            assert!(tree.contains(wanted), "`{wanted}`: {tree}");
        }

        // The cursor moved, and the text is what the person made of it.
        v.focus(V2);
        let body = format!("{NOTES}\n\n- and more\n");
        let effects = send(
            &mut host,
            &mut v,
            &format!("release:{V1}"),
            json!({ "title": "One", "body": body }),
        );
        assert_eq!(
            host.take_calls(),
            [(
                "milestone.draft_release".to_owned(),
                json!({ "repo": "o/demo", "milestone": "v1.0", "name": "One", "body": body })
            )]
        );
        let says = effects["notify"].as_str().unwrap();
        assert!(says.ends_with("https://github.com/o/demo/releases/9"));
        assert!(v.state.get("mode").is_none(), "{}", v.state);
        assert_eq!(v.state["drafts"], json!({}));

        // Again: the form is empty, and says that there is one.
        v.focus(V1);
        v.press(&mut host, "e");
        let tree = v.render(&mut host).to_string();
        assert!(tree.contains("There is a draft release already"), "{tree}");
        assert!(!tree.contains("Login works"), "{tree}");
    }
}

#[test]
fn a_failed_release_and_a_closed_form_keep_the_text() {
    let mut host = host();
    let mut v = drafted(&mut host, Surface::Tui);
    host.set_primitives(|name, args| match name {
        "milestone.draft_release" => Err(Error::new("failed", "GitHub said no")),
        _ => answer(name, args),
    });
    let form = format!("release:{V1}");
    let edited = "## Mine\n\n- one\n- two";
    let effects = send(&mut host, &mut v, &form, json!({ "body": edited }));
    assert!(effects.get("form").is_none(), "{effects}");
    for _ in 0..2 {
        let screen = v.text(&mut host);
        for wanted in ["GitHub said no", "## Mine", "- two"] {
            assert!(screen.contains(wanted), "`{wanted}`:\n{screen}");
        }
        // Closed and opened again, by way of another milestone's form.
        let says = v.press(&mut host, "esc")["notify"].to_string();
        assert!(says.contains("the notes of v1.0 are kept"), "{says}");
        assert!(!v.text(&mut host).contains("## Mine"));
        v.focus(V2);
        v.press(&mut host, "e");
        v.press(&mut host, "esc");
        v.focus(V1);
        let says = v.press(&mut host, "n")["notify"].to_string();
        assert!(says.contains("v1.0 has notes"), "{says}");
        v.press(&mut host, "e");
        assert!(v.state.get("error").is_none(), "{}", v.state);
        v.state["error"] = json!({ "mode": form, "message": "GitHub said no" });
    }
    host.set_primitives(answer);
    send(&mut host, &mut v, &form, json!({}));
    assert_eq!(host.take_calls()[0].1["body"], edited);
}

#[test]
fn a_reached_cost_cap_is_explained_and_can_be_passed() {
    let mut host = host();
    host.set_primitives(|name, args| match name {
        "release.draft_notes" if args["force_over_cap"] != true => Err(Error::new(
            "refused",
            "daily cost cap $5 reached (spent $5.10); raise cost.daily_cap_usd or wait",
        )),
        _ => answer(name, args),
    });
    let mut v = Screen::open(&mut host, PAGE, Surface::Tui);
    v.press(&mut host, "n");
    let form = format!("notes:{V1}");
    send(&mut host, &mut v, &form, json!({}));
    v.size = (80, 24);
    let screen = v.text(&mut host);
    for wanted in ["daily cost cap $5 reached", "Tick the box", "Draft notes"] {
        assert!(screen.contains(wanted), "`{wanted}`:\n{screen}");
    }
    send(&mut host, &mut v, &form, json!({ "force_over_cap": true }));
    assert!(v.text(&mut host).contains("Login works"));
}

/// The agent takes minutes: the person may have gone on to write, here or elsewhere.
#[test]
fn notes_that_arrive_late_take_nothing_away() {
    let mut host = host();
    let result = json!({ "action": "notes", "ok": true, "value": { "drafted": {
        "title": "Theirs", "body": "agent text",
        "for": { "id": V1, "repo": "o/demo", "milestone": "v1.0" },
    } } });
    let mut v = Screen::open(&mut host, PAGE, Surface::Tui);
    v.press(&mut host, "e");
    let form = format!("release:{V1}");
    let own = json!({ "title": "Mine", "body": "my text\n" });
    v.forms
        .insert(form.clone(), own.as_object().unwrap().clone());
    // Another milestone's form is open: it stays.
    v.press(&mut host, "esc");
    v.focus(V2);
    v.press(&mut host, "e");
    let effects = host.action_result(v.view(), result);
    v.apply(&effects);
    assert_eq!(v.state["mode"], format!("release:{V2}"));
    assert_eq!(
        effects["notify"],
        "the notes of v1.0 are ready: e opens them"
    );
    let kept = Value::Object(v.forms[&form].clone());
    assert_eq!(
        kept,
        json!({ "title": "Mine", "body": "my text\n\nagent text" })
    );
}

#[test]
fn discarding_asks_and_clears_only_that_milestone() {
    let mut host = host();
    let mut v = drafted(&mut host, Surface::Tui);
    v.press(&mut host, "esc");
    v.press(&mut host, "x");
    let screen = v.text(&mut host);
    assert!(screen.contains("Discard the notes of v1.0"), "{screen}");
    v.press(&mut host, "esc");
    v.press(&mut host, "e");
    assert!(v.text(&mut host).contains("Login works"));
    v.press(&mut host, "esc");
    v.press(&mut host, "x");
    send(&mut host, &mut v, &format!("discard:{V1}"), json!({}));
    assert_eq!(host.take_calls(), []);
    v.press(&mut host, "e");
    assert!(!v.text(&mut host).contains("Login works"));
}

#[test]
fn a_dry_run_drafts_and_releases_nothing() {
    let mut host = host();
    host.set_primitives(|_, _| Ok(json!({ "dry_run": true, "preview": {} })));
    let row = vec![json!({ "id": V1, "repo": "o/demo", "title": "v1.0" })];
    for (action, args) in [("notes", json!({})), ("release", json!({ "body": "x" }))] {
        let out = host.action(PAGE, action, row.clone(), args).unwrap();
        assert_eq!(out, json!({ "dry_run": true }), "{action}");
    }
    // Refused before the person is asked to confirm it.
    let empty = host.action(PAGE, "release", row, json!({ "body": " \n" }));
    assert_eq!(empty.unwrap_err().code, "bad_request");
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), PAGE);
}

#[test]
fn a_phone_drafts_edits_and_releases() {
    let mut host = host();
    let mut v = Screen::open(&mut host, PAGE, Surface::Mobile);
    v.press(&mut host, "enter");
    let tree = v.render(&mut host).to_string();
    for wanted in ["o/demo · v1.0", "3 still open", "PR #12"] {
        assert!(tree.contains(wanted), "`{wanted}`: {tree}");
    }
    let query = "repo:o/demo milestone:\"v1.0\"";
    assert_eq!(
        v.tap(&mut host, "Show items")["open_tab"]["query"],
        json!(query)
    );
    v.tap(&mut host, "Draft notes…");
    let tree = v.render(&mut host).to_string();
    assert!(
        tree.contains("It costs money") && !tree.contains("esc "),
        "{tree}"
    );
    send(&mut host, &mut v, &format!("notes:{V1}"), json!({}));
    assert_eq!(host.take_calls()[0].0, "release.draft_notes");
    // Back from the editor keeps the text.
    v.tap(&mut host, "Back");
    v.tap(&mut host, "Edit release…");
    let sent = v.submit(&mut host, &format!("release:{V1}"), json!({}));
    assert_eq!(
        (sent.action.as_str(), &sent.args["body"]),
        ("release", &json!(NOTES))
    );
    send(&mut host, &mut v, &format!("release:{V1}"), json!({}));
    let (name, args) = host.take_calls().remove(0);
    assert_eq!(
        (name.as_str(), &args["body"]),
        ("milestone.draft_release", &json!(NOTES))
    );
    let tree = v.render(&mut host).to_string();
    assert!(tree.contains("Open draft release"), "{tree}");
    assert!(
        tree.contains("https://github.com/o/demo/releases/9"),
        "{tree}"
    );
    v.tap(&mut host, "Write notes…");
    v.submit(
        &mut host,
        &format!("release:{V1}"),
        json!({ "title": "t", "body": "x" }),
    );
    v.tap(&mut host, "Back");
    v.tap(&mut host, "Discard notes…");
    send(&mut host, &mut v, &format!("discard:{V1}"), json!({}));
    v.tap(&mut host, "Back");
    assert!(
        v.render(&mut host)
            .to_string()
            .contains(r#""type":"cards""#)
    );
}
