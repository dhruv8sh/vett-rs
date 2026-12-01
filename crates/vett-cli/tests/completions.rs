//! `vett completions SHELL`: a script on stdout, with no daemon involved.

use std::process::{Command, Stdio};

#[test]
fn completions_need_no_daemon_and_cover_subcommands() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    for shell in ["bash", "zsh", "fish"] {
        let out = Command::new(assert_cmd::cargo::cargo_bin("vett"))
            .args(["completions", shell])
            .env("VETT_HOME", home.path())
            .env("VETT_NO_AUTOSTART", "1")
            .env_remove("VETT_RUNTIME_DIR")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{shell}: {out:?}");
        assert!(stdout.contains("review"), "{shell}: {stdout}");
        assert!(stdout.contains("build"), "{shell}");
    }
    // Nothing was created under VETT_HOME: no daemon, no database.
    assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
}
