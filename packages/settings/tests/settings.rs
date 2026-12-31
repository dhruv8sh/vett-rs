use serde_json::{Value, json};
use vett_pkg_settings::Settings;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state, check_package};
use vett_sdk::protocol::Surface;

fn setting(key: &str, section: &str, kind: &str, value: &Value, extra: Value) -> Value {
    let base = json!({
        "key": key,
        "section": section,
        "kind": kind,
        "value": value,
        "default": null,
        "source": "global",
        "description": format!("about {key}"),
    });
    vett_ui::merge(base, extra)
}

fn host() -> FakeHost {
    FakeHost::start(Settings::default(), |name, args| {
        Ok(match name {
            "project.list" => json!([{ "name": "vett" }]),
            "setting.list" if args.get("project").is_some() => json!({ "settings": [
                setting("context.files", "context", "files", &json!(["AGENTS.md", "docs/a.md"]),
                    json!({ "source": "project" })),
            ] }),
            "setting.list" => json!({ "settings": [
                setting("milestones.semver", "toggles", "bool", &json!(true),
                    json!({ "default": false })),
                setting("review.effort", "reviews", "enum", &json!("high"),
                    json!({ "default": "high", "choices": ["low", "medium", "high"] })),
                setting("apps.editor", "apps", "command", &json!("code"),
                    json!({ "default": "code", "choices": [] })),
            ] }),
            _ => json!({}),
        })
    })
}

#[test]
fn manifest_and_declaration() {
    let mut h = host();
    let manifest = check_package(include_str!("../package.ron"), "vett-pkg-settings", &mut h);
    assert_eq!(manifest.permissions, ["store_read", "store_write", "exec"]);
}

#[test]
fn rows_cover_every_scope() {
    let mut h = host();
    let rows = h.source("settings");
    assert_eq!(
        h.take_calls(),
        [
            ("setting.list".into(), json!({})),
            ("project.list".into(), json!({})),
            ("setting.list".into(), json!({ "project": "vett" })),
        ]
    );
    let ids: Vec<_> = rows.iter().map(|r| r["id"].as_str().unwrap()).collect();
    assert_eq!(
        ids,
        [
            "global:milestones.semver",
            "global:review.effort",
            "global:apps.editor",
            "vett:context.files"
        ]
    );
    assert_eq!(rows[0]["value"], "true");
    assert_eq!(
        (&rows[0]["changed"], &rows[0]["set"]),
        (&json!(true), &json!(true))
    );
    assert_eq!(rows[1]["choices"], json!(["low", "medium", "high"]));
    assert!(rows[2].get("choices").is_none());
    assert_eq!(rows[3]["value"], "AGENTS.md, docs/a.md");
    assert_eq!(rows[3]["project"], "vett");
}

#[test]
fn terminal_view_sections_scopes_and_keys() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "settings", Surface::Tui);
    let text = s.text(&mut h);
    for w in [
        "Global",
        "Context files",
        "Interface",
        "milestones.semver",
        "Changed 2",
    ] {
        assert!(text.contains(w), "{w}:\n{text}");
    }
    s.press(&mut h, "i");
    let text = s.text(&mut h);
    for w in ["about milestones.semver", "toggles"] {
        assert!(text.contains(w), "{w}:\n{text}");
    }
    assert_eq!(
        s.press(&mut h, "l")["query"],
        "section:context scope:global "
    );
    assert!(s.text(&mut h).contains("Context files ("));
    assert_eq!(s.press(&mut h, "left")["query"], "scope:global ");
    assert_eq!(s.press(&mut h, "h")["query"], "section:ui scope:global ");
    assert_eq!(s.press(&mut h, "right")["query"], "scope:global ");

    let e = s.press(&mut h, "s");
    assert_eq!(e["query"], "scope:vett ");
    assert_eq!(e["state"]["projects"], json!(["global", "vett"]));
    assert!(s.text(&mut h).contains("Project vett"));
    assert_eq!(s.press(&mut h, "s")["query"], "scope:global ");

    assert_eq!(
        s.press(&mut h, "enter"),
        json!({ "action": "set", "rows": ["global:milestones.semver"], "args": { "value": "false" } })
    );
    assert_eq!(
        s.press(&mut h, "x"),
        json!({ "action": "reset", "rows": ["global:milestones.semver"] })
    );
}

#[test]
fn editors_follow_the_kind() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "settings", Surface::Tui);
    s.focus("global:review.effort");
    s.press(&mut h, "enter");
    assert_eq!(s.state["mode"], "edit");
    let text = s.text(&mut h);
    assert!(
        text.contains("review.effort — Global") && text.contains("Save"),
        "{text}"
    );
    assert!(
        s.render(&mut h)
            .to_string()
            .contains(r#"["low","medium","high"]"#)
    );
    let e = s.submit(&mut h, "edit", json!({ "value": "low" }));
    assert_eq!(
        (e.action.as_str(), e.args),
        ("set", json!({ "value": "low" }))
    );
    assert_eq!(e.rows, ["global:review.effort"]);

    s.press(&mut h, "esc");
    s.forms.clear();
    s.focus("vett:context.files");
    s.press(&mut h, "enter");
    assert!(s.text(&mut h).contains("context.files — Project vett"));

    s.press(&mut h, "esc");
    s.forms.clear();
    s.focus("global:apps.editor");
    s.press(&mut h, "enter");
    assert_eq!(
        s.submit(&mut h, "edit", json!({})).args,
        json!({ "value": "code" })
    );
}

#[test]
fn actions_call_primitives() {
    let mut h = host();
    let s = Screen::open(&mut h, "settings", Surface::Tui);
    h.take_calls();
    let files = s.action_input(&["vett:context.files".into()]);
    h.action(
        "settings",
        "set",
        files.clone(),
        json!({ "value": "AGENTS.md @src/lib.rs" }),
    )
    .unwrap();
    h.action("settings", "reset", files, Value::Null).unwrap();
    let flag = s.action_input(&["global:milestones.semver".into()]);
    h.action("settings", "set", flag, json!({ "value": "off" }))
        .unwrap();
    assert_eq!(
        h.take_calls(),
        [
            (
                "setting.set".into(),
                json!({ "key": "context.files", "project": "vett", "value": ["AGENTS.md", "src/lib.rs"] })
            ),
            (
                "setting.unset".into(),
                json!({ "key": "context.files", "project": "vett" })
            ),
            (
                "setting.set".into(),
                json!({ "key": "milestones.semver", "value": false })
            ),
        ]
    );
}

#[test]
fn desktop_view_has_toolbar_buttons_and_an_open_pane() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "settings", Surface::Gui);
    let tree = s.render(&mut h).to_string();
    for w in ["Scope: Global", "Edit…", "Reset", "about milestones.semver"] {
        assert!(tree.contains(w), "{w}: {tree}");
    }
    for key in ["l", "s", "i"] {
        s.press(&mut h, key);
        s.render(&mut h);
    }
    let tree = s.render(&mut h).to_string();
    assert!(tree.contains("Scope: Project vett"), "{tree}");
    assert!(
        !tree.contains("about milestones.semver"),
        "i closed the pane"
    );
    s.press(&mut h, "enter");
    s.press(&mut h, "esc");
    s.render(&mut h);
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "settings");
}

#[test]
fn a_phone_picks_the_section_and_the_scope_from_menus() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "settings", Surface::Mobile);
    let e = s.tap(&mut h, "Reviews");
    assert_eq!(e, json!({ "query": "section:reviews" }));
    s.query = "section:reviews".into();
    assert_eq!(
        s.tap(&mut h, "Project vett"),
        json!({ "query": "section:reviews scope:vett" }),
        "every scope is there, whatever shows"
    );
    s.query = "section:reviews scope:global".into();
    let tree = s.render(&mut h);
    let menus = &tree["children"][0]["children"];
    assert_eq!(
        (&menus[0]["value"], &menus[1]["value"]),
        (&json!("Reviews"), &json!("Global"))
    );
}

#[test]
fn a_phone_changes_and_resets_settings() {
    let mut h = host();
    let rows = h.source("settings");
    assert_eq!(
        (&rows[0]["card_value"], &rows[0]["card_from"]),
        (&json!("on"), &json!("from global"))
    );
    let mut s = Screen::open(&mut h, "settings", Surface::Mobile);
    let change = |id: &str, value: &str| json!({ "action": "set", "rows": [id], "args": { "value": value } });
    // `i` is what a tap on a card runs.
    s.focus("global:milestones.semver");
    s.press(&mut h, "i");
    assert_eq!(
        s.tap(&mut h, "Turn off"),
        change("global:milestones.semver", "false")
    );
    assert_eq!(
        s.tap(&mut h, "Reset to default"),
        json!({ "action": "reset", "rows": ["global:milestones.semver"] })
    );
    s.tap(&mut h, "Back");

    s.focus("global:review.effort");
    s.press(&mut h, "i");
    assert_eq!(
        s.tap(&mut h, "medium"),
        change("global:review.effort", "medium")
    );
    s.tap(&mut h, "Back");

    s.focus("vett:context.files");
    s.press(&mut h, "i");
    assert!(s.render(&mut h).to_string().contains("Reset to inherited"));
    s.select(&["global:apps.editor"]);
    let no = s.tap(&mut h, "Edit…");
    assert!(no["notify"].as_str().unwrap().contains("selected"));
    s.select(&[]);
    s.tap(&mut h, "Edit…");
    let sent = s.submit(&mut h, "edit", json!({ "value": "README.md" }));
    assert_eq!(
        (sent.action.as_str(), &sent.rows[..]),
        ("set", &["vett:context.files".to_owned()][..])
    );
    h.take_calls();
    let input = s.action_input(&sent.rows);
    h.action("settings", "set", input, sent.args).unwrap();
    assert_eq!(
        h.take_calls(),
        [(
            "setting.set".into(),
            json!({ "key": "context.files", "project": "vett", "value": ["README.md"] })
        )]
    );
}

#[test]
fn a_project_that_cannot_be_read_hides_no_other() {
    let mut h = FakeHost::start(Settings::default(), |name, args| match name {
        "project.list" => Ok(json!([{ "name": "gone" }])),
        "setting.list" if args.get("project").is_some() => Err(vett_sdk::protocol::Error::failed(
            "its directory is missing",
        )),
        "setting.list" => Ok(json!({ "settings": [
            setting("apps.editor", "apps", "command", &json!("code"), json!({})),
        ] })),
        _ => Ok(json!({})),
    });
    let s = Screen::open(&mut h, "settings", Surface::Tui);
    let text = s.text(&mut h);
    assert!(text.contains("apps.editor"), "{text}");
    assert!(
        text.contains("no settings of gone: its directory is missing"),
        "{text}"
    );
}

#[test]
fn the_page_starts_on_the_scope_it_names() {
    let h = host();
    assert_eq!(
        h.declaration().tabs["settings"]["initial_query"],
        "scope:global "
    );
}
