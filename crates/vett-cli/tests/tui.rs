//! `vett tui` and bare `vett` without a terminal: a clear usage error (exit 2), never a hang or
//! a garbled terminal. Runs in a temporary `VETT_HOME` without autostart, so no daemon starts.

use std::process::{Command, Output, Stdio};

fn vett(home: &std::path::Path, args: &[&str]) -> Output {
    Command::new(assert_cmd::cargo::cargo_bin("vett"))
        .args(args)
        .env("VETT_HOME", home)
        .env("VETT_NO_AUTOSTART", "1")
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap()
}

fn home() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap()
}

#[test]
fn tui_without_a_terminal_is_a_usage_error() {
    let home = home();
    let out = vett(home.path(), &["tui"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("needs a terminal"), "{stderr}");
    // Nothing that drives a terminal was written (alternate screen, cursor hiding).
    assert!(!out.stdout.contains(&0x1b), "{:?}", out.stdout);
    assert!(!out.stderr.contains(&0x1b), "{stderr}");
}

#[test]
fn tui_with_json_is_one_usage_document() {
    let home = home();
    let out = vett(home.path(), &["tui", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "usage");
}

#[test]
fn bare_vett_without_a_terminal_still_asks_for_a_subcommand() {
    let home = home();
    let out = vett(home.path(), &[]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("requires a subcommand"), "{stderr}");
    assert!(stderr.contains("Usage"), "{stderr}");

    let out = vett(home.path(), &["--json"]);
    assert_eq!(out.status.code(), Some(2));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "usage");
}

#[test]
fn gui_with_json_is_one_usage_document() {
    let home = home();
    let out = vett(home.path(), &["gui", "--json"]);
    assert_eq!(out.status.code(), Some(2));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(doc["error"]["code"], "usage");
}
