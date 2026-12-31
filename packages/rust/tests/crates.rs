//! The crates page: rows from `Cargo.toml` files, keys, and both surfaces' views.

use serde_json::{Value, json};
use vett_pkg_rust::Crates;
use vett_pkg_testkit::{FakeHost, Screen, check_every_state};
use vett_sdk::protocol::{Error, Surface};

fn host() -> FakeHost {
    FakeHost::start(Crates, |name, args| {
        let at = |project: &str, relative: &str| {
            json!({
                "project": project, "relative": relative, "path": format!("/p/{project}/{relative}"),
            })
        };
        Ok(match (name, args["path"].as_str()) {
            ("fs.glob", _) => json!({ "matches": [
                at("web", "Cargo.toml"),
                at("web", "crates/api/Cargo.toml"),
                at("web", ".worktrees/x/Cargo.toml"),
                at("cli", "Cargo.toml"),
                at("cli", "locked/Cargo.toml"),
            ] }),
            (_, Some("/p/web/Cargo.toml")) => {
                json!({ "text": "[workspace.package]\nversion = \"2.1.0\"" })
            }
            (_, Some("/p/web/crates/api/Cargo.toml")) => json!({
                "text": "[package]\nname = \"api\"\nversion.workspace = true\ndescription = \"The server\"",
            }),
            (_, Some("/p/cli/Cargo.toml")) => json!({ "text": "[package" }),
            (_, path) => return Err(Error::failed(format!("cannot read {path:?}"))),
        })
    })
}

const API: &str = "/p/web/crates/api/Cargo.toml";

#[test]
fn every_readable_crate_is_a_row() {
    let rows = host().source("crates");
    let got: Vec<[&Value; 3]> = rows
        .iter()
        .map(|r| [&r["project"], &r["crate"], &r["version"]])
        .collect();
    assert_eq!(got, [["cli", "", ""], ["web", "api", "2.1.0"]]);
    assert_eq!(rows[0]["broken"], true);
}

#[test]
fn it_shows_and_opens_a_crate() {
    let mut h = host();
    for surface in [Surface::Tui, Surface::Gui] {
        let mut s = Screen::open(&mut h, "crates", surface);
        s.focus(API);
        // The desktop has room for the details from the start.
        if surface == Surface::Tui {
            s.press(&mut h, "enter");
        }
        let shown = |s: &Screen, h: &mut FakeHost| match surface {
            Surface::Tui => s.text(h),
            Surface::Gui | Surface::Mobile => {
                let tree = s.render(h).to_string();
                let drawn = tree.contains("\"component\"").then(|| s.texts(h, "crate"));
                format!("{tree} {drawn:?}")
            }
        };
        let text = shown(&s, &mut h);
        for wanted in [
            "Crates (2)",
            "Unreadable",
            "Crate: api",
            "2.1.0",
            "The server",
        ] {
            assert!(text.contains(wanted), "{surface:?} `{wanted}`:\n{text}");
        }
        if surface == Surface::Tui {
            // The pane's own line, not the table's.
            assert!(text.contains("api  2.1.0"), "{text}");
        }
        assert_eq!(
            s.press(&mut h, "t"),
            json!({ "launch": { "kind": "terminal", "path": "/p/web/crates/api" } })
        );
        assert_eq!(s.press(&mut h, "y"), json!({ "copy": "/p/web/crates/api" }));
        s.press(&mut h, "esc");
        assert!(!shown(&s, &mut h).contains("Crate: api"));
    }
}

#[test]
fn every_state_draws() {
    check_every_state(&mut host(), "crates");
}

#[test]
fn the_desktop_details_have_buttons() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "crates", Surface::Gui);
    s.focus(API);
    let path = "/p/web/crates/api";
    let launch = |kind: &str| json!({ "launch": { "kind": kind, "path": path } });
    assert_eq!(s.click(&mut h, "crate", "Editor"), launch("editor"));
    assert_eq!(s.click(&mut h, "crate", "Terminal"), launch("terminal"));
    assert_eq!(
        s.click(&mut h, "crate", "Copy path"),
        json!({ "copy": path })
    );
}

#[test]
fn a_crate_that_cannot_be_read_says_why() {
    let mut h = host();
    let mut s = Screen::open(&mut h, "crates", Surface::Gui);
    s.focus("/p/cli/Cargo.toml");
    let texts = s.texts(&mut h, "crate");
    assert!(
        texts.iter().any(|t| t.0.contains("does not parse")),
        "{texts:?}"
    );
}

#[test]
fn a_phone_shows_a_crate_within_its_width() {
    let home = std::env::var("HOME").unwrap();
    let path = format!("{home}/projects/a-rather-long-directory-name/crates/another-long-one");
    let mut h = host();
    let row = json!({
        "id": "x", "project": "web", "crate": "a-crate-with-quite-a-long-name-of-its-own",
        "version": "0.0.0-alpha.12", "location": "crates/another-long-one", "path": path,
        "description": "A description that needs more than the one line a phone has for it",
        "broken": false,
    });
    let mut s = Screen::with_rows(&h, "crates", Surface::Mobile, &[row]);
    s.press(&mut h, "enter");
    s.render(&mut h);
    let texts = s.texts(&mut h, "crate");
    let all: String = texts.iter().map(|t| t.0.replace(['\n', ' '], "")).collect();
    assert!(all.contains("~/projects/a-rather-long"), "{texts:?}");
    for missing in ["Editor", "Terminal", "Copy path"] {
        assert!(!texts.iter().any(|t| t.0 == missing), "{texts:?}");
    }
    assert_eq!(s.tap(&mut h, "Copy path"), json!({ "copy": path }));
    s.tap(&mut h, "Back");
    assert!(s.render(&mut h).to_string().contains("\"cards\""));
}

#[test]
fn a_card_is_named_also_when_the_crate_cannot_be_read() {
    let rows = host().source("crates");
    assert_eq!(
        (&rows[0]["card_name"], &rows[1]["card_name"]),
        (&json!("."), &json!("api"))
    );
}
