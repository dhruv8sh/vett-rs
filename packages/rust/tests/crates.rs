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
            Surface::Gui => s.render(h).to_string(),
        };
        let text = shown(&s, &mut h);
        for wanted in ["Crates (2)", "Unreadable", "Crate: api", "The server"] {
            assert!(text.contains(wanted), "{surface:?} `{wanted}`:\n{text}");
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
