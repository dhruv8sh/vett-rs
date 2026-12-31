//! The tests page: rows from the reports of mocked projects, its views, keys and action.

use std::fmt::Write as _;

use serde_json::{Value, json};
use vett_pkg_rust::Tests;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Error, Surface};

const REPORT: &str = include_str!("junit.xml");
const ON: &str = "[profile.default.junit]\npath = \"junit.xml\"\n[profile.ci]\nretries = 2\n";
const JUNIT: &str = "/src/fix/target/nextest/ci/junit.xml";

const FAILED: &str =
    "/src/fix/target/nextest/ci/junit.xml#fixture-project::basic#test_failure_assert";
const FLAKY: &str = "/src/fix/target/nextest/ci/junit.xml#fixture-project::basic#test_flaky_mod_4";

fn found(project: &str, relative: &str) -> Value {
    json!({
        "project": project,
        "relative": relative,
        "path": format!("/src/{project}/{relative}"),
    })
}

/// `fix` has a report, `web` has it turned on, `api` has not, and `bad` cannot be read.
fn files(name: &str, args: &Value) -> Result<Value, Error> {
    let text = |t: &str| {
        Ok(json!({ "path": args["path"], "bytes": t.len(), "text": t, "truncated": false }))
    };
    let manifests = ["api", "bad", "fix", "web"].map(|p| found(p, "Cargo.toml"));
    match (name, args["pattern"].as_str(), args["path"].as_str()) {
        ("fs.glob", Some("Cargo.toml"), _) => Ok(json!({ "truncated": false, "matches":
            manifests })),
        ("fs.glob", ..) => Ok(json!({ "truncated": false, "matches": [
            found("bad", ".config/nextest.toml"),
            found("fix", ".config/nextest.toml"),
            found("fix", ".worktrees/x/.config/nextest.toml"),
            found("web", ".config/nextest.toml"),
        ] })),
        ("fs.read", _, Some("/src/bad/.config/nextest.toml")) => text("[profile"),
        ("fs.read", _, Some("/src/fix/.config/nextest.toml" | "/src/web/.config/nextest.toml")) => {
            text(ON)
        }
        ("fs.read", _, Some(JUNIT)) => text(REPORT),
        ("fs.read", _, Some(path)) => {
            Err(Error::new("not_found", format!("`{path}` does not exist")))
        }
        _ => Ok(json!({ "id": "b1" })),
    }
}

fn host() -> FakeHost {
    FakeHost::start(Tests, files)
}

/// A host where the one project's report is `xml`.
fn reporting(xml: impl Into<String>, truncated: bool) -> FakeHost {
    let xml = xml.into();
    FakeHost::start(Tests, move |name, args| match args["path"].as_str() {
        Some(JUNIT) => Ok(json!({ "text": xml, "truncated": truncated })),
        Some("/src/bad/.config/nextest.toml") => Ok(json!({ "text": "", "truncated": false })),
        _ => files(name, args),
    })
}

fn outcomes(rows: &[Value]) -> Vec<&str> {
    rows.iter()
        .map(|r| r["outcome"].as_str().unwrap())
        .collect()
}

#[test]
fn rows_come_from_the_configured_reports() {
    let mut h = host();
    let rows = h.source("tests");
    let read: Vec<String> = h
        .take_calls()
        .into_iter()
        .filter(|(name, _)| name == "fs.read")
        .map(|(_, args)| args["path"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        read,
        [
            "/src/bad/.config/nextest.toml",
            "/src/fix/.config/nextest.toml",
            "/src/web/.config/nextest.toml",
            JUNIT,
            "/src/fix/target/nextest/default/junit.xml",
            "/src/web/target/nextest/ci/junit.xml",
            "/src/web/target/nextest/default/junit.xml",
        ],
        "each profile has its own, and hidden directories are skipped"
    );
    assert_eq!(outcomes(&rows), ["unreadable", "failed", "flaky", "passed"]);
    assert_eq!(rows[0]["project"], "bad", "one bad project hides no other");
    assert_eq!(rows[0]["test"], "nextest.toml");

    let failed = &rows[1];
    assert_eq!(failed["id"], FAILED);
    assert_eq!(failed["test"], "test_failure_assert");
    assert_eq!(failed["crate"], "fixture-project");
    assert_eq!(failed["binary"], "fixture-project::basic");
    assert_eq!(failed["project"], "fix");
    assert_eq!(failed["profile"], "ci");
    assert_eq!(failed["took"], 4);
    assert_eq!(failed["written"], "2024-01-09T07:50:12.687Z");
    assert_eq!(failed["cwd"], "/src/fix");
    assert!(
        failed["message"]
            .as_str()
            .unwrap()
            .contains("left == right")
    );
    assert!(
        failed["output"]
            .as_str()
            .unwrap()
            .starts_with("stdout:\nrunning 1 test")
    );
    assert_eq!(rows[2]["retries"], 2);
    assert!(
        rows[2]["message"]
            .as_str()
            .unwrap()
            .contains("attempt 1 % 4")
    );
    assert!(rows[3].get("message").is_none());
}

#[test]
fn the_summary_names_projects_without_results() {
    let mut h = host();
    let rows = h.source("tests");
    assert_eq!(
        h.summary("tests", &rows),
        json!({ "projects": 4, "off": ["api"], "waiting": ["web"] })
    );
}

#[test]
fn a_report_read_in_part_says_so() {
    let half = &REPORT[..REPORT.find("test_flaky_mod_4").unwrap()];
    for (truncated, why) in [(false, "Only a part"), (true, "8 MiB")] {
        let rows = reporting(half, truncated).source("tests");
        assert_eq!(outcomes(&rows), ["unreadable", "failed", "passed"]);
        assert!(rows[0]["message"].as_str().unwrap().contains(why));
        assert_eq!(rows[0]["report"], JUNIT);
    }
}

#[test]
fn only_the_slowest_passes_show_and_repeats_keep_their_own_rows() {
    let mut xml = "<testsuites><testsuite>".to_owned();
    for i in 0..80 {
        write!(xml, "<testcase name='t{i}' classname='a' time='{i}'/>").unwrap();
    }
    // A stress run has each test several times.
    xml += &"<testcase name='bad' classname='a'><failure/></testcase>".repeat(2);
    xml += "</testsuite></testsuites>";
    let rows = reporting(xml, false).source("tests");
    assert_eq!(rows.len(), 52);
    assert_ne!(rows[0]["id"], rows[1]["id"]);
    assert_eq!(rows[2]["test"], "t79");
    assert_eq!(rows[51]["test"], "t30");
    assert!(rows[2].get("written").is_none(), "not known");

    let many = "<testcase name='bad' classname='a'><failure/></testcase>".repeat(310);
    let rows = reporting(format!("<testsuites>{many}</testsuites>"), false).source("tests");
    assert_eq!(rows.len(), 301);
    assert!(rows[0]["message"].as_str().unwrap().starts_with("10 more"));
}

#[test]
fn terminal_view_and_keys() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "tests", Surface::Tui);
    let text = s.text(&mut h);
    for w in [
        "Failed 1",
        "Flaky 1",
        "Unreadable 1",
        "No report yet: web",
        "Report off: api",
        "test_cwd",
        "4ms",
    ] {
        assert!(text.contains(w), "{w}:\n{text}");
    }
    assert!(!text.contains("End of the output"), "detail starts closed");

    s.focus(FAILED);
    s.press(&mut h, "enter");
    for size in [(160, 48), (80, 24)] {
        s.size = size;
        let text = s.text(&mut h);
        for w in [
            "failed (test failure) · 4ms · 1 retry",
            "profile ci",
            "thread 'test_failure_assert'",
            "R run again",
        ] {
            assert!(text.contains(w), "{w}:\n{text}");
        }
    }
    s.size = (160, 48);
    let text = s.text(&mut h);
    assert!(text.contains("End of the output"), "{text}");
    assert!(text.contains("2024-01-09 07:50:12 UTC"), "{text}");
    s.focus(FLAKY);
    assert!(s.text(&mut h).contains("The first failed attempt:"));
    s.press(&mut h, "esc");
    assert!(!s.text(&mut h).contains("The first failed attempt:"));

    assert_eq!(s.press(&mut h, "y"), json!({ "copy": "test_flaky_mod_4" }));
    assert_eq!(s.press(&mut h, "f"), json!({ "query": "is:failed" }));
    assert_eq!(s.press(&mut h, "s"), json!({ "query": "sort:took-desc" }));
    assert_eq!(
        s.press(&mut h, "R"),
        json!({ "action": "rerun", "rows": [FLAKY] })
    );
    s.focus("/src/bad/.config/nextest.toml");
    let no = s.press(&mut h, "R");
    assert!(no["notify"].as_str().unwrap().contains("cannot be run"));
}

#[test]
fn an_empty_page_says_how_to_turn_the_report_on() {
    let mut h = FakeHost::start(Tests, |name, args| match args["pattern"].as_str() {
        Some("Cargo.toml") => files(name, args),
        _ => Ok(json!({ "matches": [], "truncated": false })),
    });
    for surface in [Surface::Tui, Surface::Gui, Surface::Mobile] {
        let mut s = Screen::open(&mut h, "tests", surface);
        let tree = s.render(&mut h).to_string();
        assert!(tree.contains(r#"[profile.default.junit]\n     path = \"junit.xml\"#));
        if surface == Surface::Tui {
            s.size = (80, 24);
            let text = s.text(&mut h);
            for w in [
                "Report off: api, bad, fix, web",
                "[profile.default.junit]",
                "path = \"junit.xml\"",
                ".config/nextest.toml",
                "cargo nextest run",
            ] {
                assert!(text.contains(w), "{w}:\n{text}");
            }
        }
    }
    let mut h = FakeHost::start(Tests, |_, _| {
        Ok(json!({ "matches": [], "truncated": false }))
    });
    let s = Screen::open(&mut h, "tests", Surface::Tui);
    assert!(s.text(&mut h).contains("vett project add"));
}

#[test]
fn a_test_runs_again_from_a_list_of_arguments() {
    let mut h = host();
    let s = Screen::open(&mut h, "tests", Surface::Tui);
    h.take_calls();
    let rows = s.action_input(&[FLAKY.into()]);
    h.action("tests", "rerun", rows, Value::Null).unwrap();
    assert_eq!(
        h.take_calls(),
        [(
            "build.submit".into(),
            json!({
                "argv": [
                    "cargo", "nextest", "run", "--profile", "ci",
                    "--package", "fixture-project", "--run-ignored", "all",
                    "-E", "binary_id(=fixture-project::basic)",
                    "--", "--exact", "test_flaky_mod_4",
                ],
                "cwd": "/src/fix",
            })
        )]
    );
    let rows = s.action_input(&["/src/bad/.config/nextest.toml".into()]);
    assert!(h.action("tests", "rerun", rows, Value::Null).is_err());
    assert_eq!(h.take_calls(), []);
}

#[test]
fn names_stay_one_argument_or_do_not_run() {
    let xml = |name: &str| {
        format!(
            "<testsuites><testcase name=\"{name}\" classname=\"a\"><failure/></testcase></testsuites>"
        )
    };
    let mut h = reporting(xml("x; $(touch /tmp/p) 'q'"), false);
    let rows = h.source("tests");
    h.take_calls();
    h.action("tests", "rerun", rows, Value::Null).unwrap();
    let (_, args) = h.take_calls().remove(0);
    assert_eq!(args["argv"][13], "x; $(touch /tmp/p) 'q'");
    assert!(args.get("command").is_none());

    let rows = reporting(xml("&#27;[31mred"), false).source("tests");
    assert_eq!(
        (&rows[0]["test"], &rows[0]["runnable"]),
        (&json!("red"), &json!(false))
    );
}

#[test]
fn desktop_view_has_buttons_and_an_open_pane() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "tests", Surface::Gui);
    s.focus(FAILED);
    let tree = s.render(&mut h).to_string();
    for w in [
        "\"Failing\"",
        "\"checked\":false",
        "Slowest first",
        "Run again…",
        "Copy name",
        "End of the output",
    ] {
        assert!(tree.contains(w), "{w}");
    }
    s.focus("/src/bad/.config/nextest.toml");
    assert!(!s.render(&mut h).to_string().contains("Run again…"));
}

#[test]
fn every_state_draws_on_both_surfaces() {
    check_every_state(&mut host(), "tests");
}

#[test]
fn a_phone_filters_the_tests_and_runs_one_again() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "tests", Surface::Mobile);
    let tree = s.render(&mut h).to_string();
    for w in ["\"cards\"", "No report yet: web", "Report off: api"] {
        assert!(tree.contains(w), "{w}: {tree}");
    }
    assert_eq!(s.tap(&mut h, "Failing"), json!({ "query": "is:failed" }));
    assert_eq!(
        s.tap(&mut h, "Slowest first"),
        json!({ "query": "sort:took-desc" })
    );
    s.focus(FAILED);
    s.press(&mut h, "enter");
    let tree = s.render(&mut h).to_string();
    for w in ["test_failure_assert", "End of the output", "profile ci"] {
        assert!(tree.contains(w), "{w}: {tree}");
    }
    assert_eq!(
        s.tap(&mut h, "Run again…"),
        json!({ "action": "rerun", "rows": [FAILED] })
    );
    assert_eq!(
        s.tap(&mut h, "Copy name"),
        json!({ "copy": "test_failure_assert" })
    );
    s.tap(&mut h, "Back");
    assert!(s.render(&mut h).to_string().contains("\"cards\""));
}
