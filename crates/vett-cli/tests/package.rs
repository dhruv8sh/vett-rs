//! `vett package` without a daemon: install, approve, list and remove.

use std::path::Path;

use assert_cmd::Command;
use serde_json::Value;

fn vett(home: &Path, args: &[&str]) -> (bool, Value, String) {
    let out = Command::cargo_bin("vett")
        .unwrap()
        .env("VETT_HOME", home)
        .env_remove("VETT_RUNTIME_DIR")
        .env("VETT_NO_AUTOSTART", "1")
        .args(args)
        .output()
        .unwrap();
    (
        out.status.success(),
        serde_json::from_slice(&out.stdout).unwrap_or(Value::Null),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn packages_are_installed_approved_and_removed() {
    let home = tempfile::tempdir().unwrap();
    let source = home.path().join("src");
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(
        source.join("package.ron"),
        r#"(name: "demo", version: "1.2.0", binary: "demo", permissions: ["ui"])"#,
    )
    .unwrap();
    std::fs::write(source.join("demo"), "#!/bin/sh\n").unwrap();
    let dir = source.to_str().unwrap();

    // Without --yes and off a terminal it is installed but not approved.
    let (ok, added, err) = vett(home.path(), &["--json", "package", "add", dir]);
    assert!(ok, "{err}");
    assert_eq!(added["trusted"], false);
    let state = || {
        let (ok, list, err) = vett(home.path(), &["--json", "package", "list"]);
        assert!(ok, "{err}");
        list["packages"][0]["state"].clone()
    };
    assert_eq!(state(), "needs_approval");
    let (ok, _, err) = vett(home.path(), &["package", "add", dir]);
    assert!(!ok && err.contains("--replace"), "{err}");

    let (ok, _, err) = vett(home.path(), &["package", "trust", "demo", "--yes"]);
    assert!(ok, "{err}");
    assert!(err.contains("not sandboxed"), "{err}");
    assert_eq!(state(), "ready");

    let (ok, _, err) = vett(home.path(), &["package", "trust", "demo", "--revoke"]);
    assert!(ok, "{err}");
    assert_eq!(state(), "needs_approval");

    let (ok, _, err) = vett(home.path(), &["package", "remove", "demo", "--purge"]);
    assert!(ok, "{err}");
    assert!(!home.path().join("config/packages/demo").exists());
    let (ok, _, err) = vett(home.path(), &["package", "remove", "demo"]);
    assert!(!ok && err.contains("no package"), "{err}");
}
