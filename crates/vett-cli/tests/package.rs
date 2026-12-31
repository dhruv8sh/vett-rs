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
        // With --json an error is on stdout.
        [out.stderr, out.stdout]
            .map(|o| String::from_utf8_lossy(&o).into_owned())
            .concat(),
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

    // Never without a checksum, whatever else is agreed to, and never with another one.
    let sum = vett_host::trust::hash_file(&source.join("demo")).unwrap();
    let wrong = "0".repeat(64);
    let installed = home.path().join("config/packages/demo");
    let (ok, _, err) = vett(home.path(), &["package", "add", dir, "--yes"]);
    assert!(!ok && err.contains("not confirmed"), "{err}");
    let (ok, _, err) = vett(
        home.path(),
        &["package", "add", dir, "--yes", "--sha256", &wrong],
    );
    assert!(!ok && err.contains("does not match"), "{err}");
    let (ok, _, err) = vett(
        home.path(),
        &["package", "add", dir, "--yes", "--sha256", "abc"],
    );
    assert!(!ok && err.contains("64"), "{err}");
    assert!(!installed.exists());

    // Without --yes and off a terminal it is installed but not approved.
    let add = ["--json", "package", "add", dir, "--sha256", &sum];
    let (ok, added, err) = vett(home.path(), &add);
    assert!(ok, "{err}");
    assert_eq!(added["trusted"], false);
    let state = || {
        let (ok, list, err) = vett(home.path(), &["--json", "package", "list"]);
        assert!(ok, "{err}");
        list["packages"][0]["state"].clone()
    };
    assert_eq!(state(), "needs_approval");
    let (ok, _, err) = vett(home.path(), &add);
    assert!(!ok && err.contains("--replace"), "{err}");

    let (ok, _, err) = vett(home.path(), &["package", "trust", "demo", "--yes"]);
    assert!(ok, "{err}");
    assert!(err.contains("not sandboxed"), "{err}");
    assert_eq!(state(), "ready");

    let (ok, _, err) = vett(home.path(), &["package", "trust", "demo", "--revoke"]);
    assert!(ok, "{err}");
    assert_eq!(state(), "needs_approval");

    // A program put there by hand needs its checksum too.
    std::fs::write(installed.join("demo"), "#!/bin/sh\n# other\n").unwrap();
    let trust = ["package", "trust", "demo", "--yes"];
    let (ok, _, err) = vett(home.path(), &trust);
    assert!(!ok && err.contains("not confirmed"), "{err}");
    let old = [&trust[..], &["--sha256", &sum]].concat();
    let (ok, _, err) = vett(home.path(), &old);
    assert!(!ok && err.contains("does not match"), "{err}");
    assert_eq!(state(), "needs_approval");
    let other = vett_host::trust::hash_file(&installed.join("demo")).unwrap();
    let new = [&trust[..], &["--sha256", &other]].concat();
    let (ok, _, err) = vett(home.path(), &new);
    assert!(ok, "{err}");
    assert_eq!(state(), "ready");

    let (ok, _, err) = vett(home.path(), &["package", "remove", "demo", "--purge"]);
    assert!(ok, "{err}");
    assert!(!home.path().join("config/packages/demo").exists());
    let (ok, _, err) = vett(home.path(), &["package", "remove", "demo"]);
    assert!(!ok && err.contains("no package"), "{err}");
}
