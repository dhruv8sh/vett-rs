//! Runtime verification integration tests for `vett doctor` and `vett gui`.

use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

/// Writes a program to be run. A child process writes it: were it open for writing here, a
/// process another test starts meanwhile would hold it too, and such a file cannot be run.
fn write_executable(path: &Path, body: &str) {
    let mut writer = Command::new("sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut to = writer.stdin.take().unwrap();
    to.write_all(body.as_bytes()).unwrap();
    drop(to);
    assert!(writer.wait().unwrap().success());
}

/// Copies this `vett` to `to`, as [`write_executable`] writes.
fn copy_vett(to: &Path) {
    let from = assert_cmd::cargo::cargo_bin("vett");
    let done = Command::new("cp").arg(from).arg(to).status().unwrap();
    assert!(done.success());
}

struct StopDaemon(std::path::PathBuf, std::path::PathBuf);

impl Drop for StopDaemon {
    fn drop(&mut self) {
        let _ = Command::new(&self.0)
            .arg("stop")
            .env("VETT_HOME", &self.1)
            .env_remove("VETT_RUNTIME_DIR")
            .stdin(Stdio::null())
            .output();
    }
}

#[test]
fn doctor_json_reports_channel_and_does_not_start_daemon() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let out = Command::new(assert_cmd::cargo::cargo_bin("vett"))
        .args(["--json", "doctor"])
        .env("VETT_HOME", home.path())
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["build"]["version"].is_string(), "{v}");
    let channel = v["build"]["channel"].as_str().unwrap();
    assert!(
        ["release", "prerelease", "main", "beta"].contains(&channel),
        "unexpected channel {channel}: {v}"
    );
    assert_eq!(v["daemon"]["running"], false, "{v}");
    assert!(v["tools"].is_array(), "{v}");
    assert!(v["paths"]["socket_len"].is_number(), "{v}");

    // Must not spawn a daemon or create a database during diagnostic inspection.
    assert!(!home.path().join("run/vett.sock").exists());
    assert!(!home.path().join("data/vett.db").exists());
}

#[test]
fn doctor_is_in_shell_completions() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let out = Command::new(assert_cmd::cargo::cargo_bin("vett"))
        .args(["completions", "bash"])
        .env("VETT_HOME", home.path())
        .env("VETT_NO_AUTOSTART", "1")
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("doctor"), "{stdout}");
}

#[test]
fn doctor_human_output_has_no_ansi_when_piped() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let out = Command::new(assert_cmd::cargo::cargo_bin("vett"))
        .arg("doctor")
        .env("VETT_HOME", home.path())
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("Build & Channel"), "{stdout}");
    assert!(stdout.contains("Daemon & Paths"), "{stdout}");
    assert!(stdout.contains("Doctor summary:"), "{stdout}");
    assert!(
        !stdout.contains('\u{1b}'),
        "unexpected ANSI escape: {stdout}"
    );
}

#[test]
fn doctor_detects_invalid_config_and_remote_use_mise() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let cfg_dir = home.path().join("config");
    std::fs::create_dir_all(&cfg_dir).unwrap();

    // Invalid config.toml
    std::fs::write(cfg_dir.join("config.toml"), "not_a_known_key = true\n").unwrap();
    let out = Command::new(assert_cmd::cargo::cargo_bin("vett"))
        .args(["--json", "doctor"])
        .env("VETT_HOME", home.path())
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    // An error-level issue fails the command, and the report is still printed.
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["config"]["valid"], false, "{v}");
    assert_eq!(v["ok"], false, "{v}");
    assert!(
        v["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == "config.invalid"),
        "{v}"
    );

    // Valid config.toml with remote use_mise = true
    std::fs::write(
        cfg_dir.join("config.toml"),
        "[remote.box]\nhost = \"box\"\nroot = \"/srv/builds\"\nuse_mise = true\n",
    )
    .unwrap();
    let out = Command::new(assert_cmd::cargo::cargo_bin("vett"))
        .args(["--json", "doctor"])
        .env("VETT_HOME", home.path())
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["config"]["valid"], true, "{v}");
    assert_eq!(v["config"]["remote_use_mise"], true, "{v}");
}

#[test]
fn doctor_detects_tools_and_gh_auth_on_isolated_path() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_executable(&bin.join("git"), "#!/bin/sh\nexit 0\n");
    write_executable(&bin.join("gh"), "#!/bin/sh\nexit 1\n");

    let out = Command::new(assert_cmd::cargo::cargo_bin("vett"))
        .args(["--json", "doctor"])
        .env("VETT_HOME", home.path())
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["gh_authenticated"], false, "{v}");
    assert!(
        v["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == "gh.auth"),
        "{v}"
    );

    // Flip `gh auth status` to succeed and verify `gh_authenticated` updates.
    write_executable(&bin.join("gh"), "#!/bin/sh\nexit 0\n");
    let out = Command::new(assert_cmd::cargo::cargo_bin("vett"))
        .args(["--json", "doctor"])
        .env("VETT_HOME", home.path())
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["gh_authenticated"], true, "{v}");
    assert!(
        !v["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["id"] == "gh.auth"),
        "{v}"
    );
}

#[test]
fn gui_reports_missing_and_surfaces_immediate_startup_crash() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();

    // Copy the built `vett` binary into an isolated directory with no `vett-gui` beside it, so
    // `find()` inspects `PATH` cleanly regardless of host cargo/target directories.
    let vett_copy = bin.join("vett");
    copy_vett(&vett_copy);

    // Start an isolated daemon so `vett gui` reaches GUI discovery and launch.
    let start = Command::new(&vett_copy)
        .args(["daemon", "--detach"])
        .env("VETT_HOME", home.path())
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(start.status.success(), "{start:?}");

    let _guard = StopDaemon(vett_copy.clone(), home.path().to_path_buf());

    // 1. Missing `vett-gui` fails with clear error and hint.
    let missing = Command::new(&vett_copy)
        .arg("gui")
        .env("VETT_HOME", home.path())
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!missing.status.success());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("vett-gui is not installed"), "{stderr}");

    // 2. Immediate crash of `vett-gui` surfaces its stderr output instead of failing silently.
    write_executable(
        &bin.join("vett-gui"),
        "#!/bin/sh\necho 'boom: missing libGL.so' >&2\nexit 1\n",
    );
    let crashed = Command::new(&vett_copy)
        .arg("gui")
        .env("VETT_HOME", home.path())
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!crashed.status.success());
    let stderr = String::from_utf8_lossy(&crashed.stderr);
    assert!(stderr.contains("boom: missing libGL.so"), "{stderr}");

    // 3. Healthy `vett-gui` process staying alive beyond the startup watch succeeds.
    write_executable(&bin.join("vett-gui"), "#!/bin/sh\nsleep 1\nexit 0\n");
    let ok = Command::new(&vett_copy)
        .arg("gui")
        .env("VETT_HOME", home.path())
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(ok.status.success(), "{ok:?}");
}

#[test]
fn gui_uninstall_removes_binary_without_daemon_and_is_idempotent() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();

    let vett_copy = bin.join("vett");
    copy_vett(&vett_copy);
    let gui_copy = bin.join("vett-gui");
    write_executable(&gui_copy, "#!/bin/sh\nexit 0\n");

    let out = Command::new(&vett_copy)
        .args(["--json", "gui", "--uninstall"])
        .env("VETT_HOME", home.path())
        .env("VETT_NO_AUTOSTART", "1")
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["uninstalled"], true, "{v}");
    assert!(!gui_copy.exists());
    assert!(!home.path().join("run/vett.sock").exists());

    // Running again when already absent is a clean no-op.
    let again = Command::new(&vett_copy)
        .args(["--json", "gui", "--uninstall"])
        .env("VETT_HOME", home.path())
        .env("VETT_NO_AUTOSTART", "1")
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(again.status.success(), "{again:?}");
    let v: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(v["uninstalled"], false, "{v}");
    assert!(v["path"].is_null(), "{v}");

    // Running from a local `target/debug/vett` must REFUSE to delete an unrelated `vett-gui` on PATH.
    let repo = home.path().join("repo");
    let target_debug = repo.join("target/debug");
    std::fs::create_dir_all(&target_debug).unwrap();
    std::fs::write(repo.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let vett_source = target_debug.join("vett");
    copy_vett(&vett_source);
    write_executable(&gui_copy, "#!/bin/sh\nexit 0\n");

    let refused = Command::new(&vett_source)
        .args(["gui", "--uninstall"])
        .env("VETT_HOME", home.path())
        .env("VETT_NO_AUTOSTART", "1")
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        gui_copy.exists(),
        "must not delete unowned vett-gui on PATH"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not managed by this vett"), "{stderr}");
}

/// A daemon of another version listening at `<home>/run/vett.sock`. It answers the idle-only
/// shutdown with `shutdown_status`, and goes away only if that is a success.
struct FakeDaemon {
    shutdown_requests: Arc<AtomicUsize>,
    done: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeDaemon {
    fn start(home: &Path, version: &str, shutdown_status: u16) -> Self {
        let run_dir = home.join("run");
        std::fs::create_dir_all(&run_dir).unwrap();
        std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        let sock = run_dir.join("vett.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        listener.set_nonblocking(true).unwrap();

        let shutdown_requests = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let (requests, stop) = (Arc::clone(&shutdown_requests), Arc::clone(&done));
        let version = version.to_string();
        let thread = std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let is_shutdown =
                    req.starts_with(&format!("POST {} ", vett_api::routes::SHUTDOWN_IF_IDLE));
                let (status, body) = if is_shutdown {
                    requests.fetch_add(1, Ordering::SeqCst);
                    let body = match shutdown_status {
                        200 => serde_json::json!({}),
                        409 => {
                            serde_json::json!({"error": {"code": "conflict", "message": "builds running"}})
                        }
                        _ => {
                            serde_json::json!({"error": {"code": "internal", "message": "disk on fire"}})
                        }
                    };
                    (shutdown_status, body)
                } else {
                    let body = serde_json::json!({
                        "version": version,
                        "pid": 99999,
                        "started_at": "2026-12-15T00:00:00Z",
                        "uptime_secs": 10,
                        "projects": 0,
                        "socket": sock.display().to_string(),
                    });
                    (200, body)
                };
                let body = body.to_string();
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nx-vett-version: {version}\r\nx-vett-build: stale000000000000\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                // Unreachable before it answers, so the client's next request cannot hit it.
                let stopping = is_shutdown && status == 200;
                if stopping {
                    let _ = std::fs::remove_file(&sock);
                }
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
                if stopping {
                    break;
                }
            }
        });
        Self {
            shutdown_requests,
            done,
            thread: Some(thread),
        }
    }

    fn shutdown_requests(&self) -> usize {
        self.shutdown_requests.load(Ordering::SeqCst)
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        self.done.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Runs `vett --json doctor --fix --yes` against `home`, with only a stub `vett-gui` on PATH.
fn doctor_fix(home: &Path) -> (std::process::Output, serde_json::Value) {
    let bin = home.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let vett_copy = bin.join("vett");
    copy_vett(&vett_copy);
    write_executable(&bin.join("vett-gui"), "#!/bin/sh\nexit 0\n");
    // `git` is required: without it the report has an error and doctor exits 1.
    write_executable(&bin.join("git"), "#!/bin/sh\nexit 0\n");
    let out = run_copy(
        Command::new(&vett_copy)
            .args(["--json", "doctor", "--fix", "--yes"])
            .env("VETT_HOME", home)
            .env("VETT_NO_AUTOSTART", "1")
            .env("PATH", &bin)
            .env_remove("VETT_RUNTIME_DIR")
            .stdin(Stdio::null()),
    );
    let v = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    (out, v)
}

/// Runs a program that was just copied. A process another test starts during the copy holds
/// the file open for writing until its own `exec`, and a file open for writing cannot be run.
fn run_copy(command: &mut Command) -> std::process::Output {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match command.output() {
            Err(e)
                if e.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            out => return out.unwrap(),
        }
    }
}

fn temp_home() -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap()
}

fn mismatch(report: &serde_json::Value) -> &serde_json::Value {
    report["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "daemon.mismatch")
        .unwrap_or_else(|| panic!("no daemon.mismatch: {report}"))
}

#[test]
fn doctor_fix_stops_an_older_daemon() {
    let home = temp_home();
    let daemon = FakeDaemon::start(home.path(), "0.3.9", 200);
    let (out, v) = doctor_fix(home.path());

    assert!(out.status.success(), "{out:?}");
    assert_eq!(daemon.shutdown_requests(), 1);
    assert_eq!(v["daemon"]["running"], false, "{v}");
    assert!(
        v["fixes_applied"][0]
            .as_str()
            .unwrap()
            .contains("stopped mismatched daemon"),
        "{v}"
    );
}

#[test]
fn doctor_fix_never_stops_a_newer_or_unrecognisable_daemon() {
    for version in ["999.0.0", "banana"] {
        let home = temp_home();
        let daemon = FakeDaemon::start(home.path(), version, 200);
        let (out, v) = doctor_fix(home.path());

        assert!(out.status.success(), "{out:?}");
        assert_eq!(daemon.shutdown_requests(), 0, "{version}: {v}");
        assert_eq!(v["daemon"]["running"], true, "{v}");
        assert!(v["fixes_applied"].is_null(), "{v}");
        let issue = mismatch(&v);
        assert_eq!(issue["fixable"], false, "{v}");
        let hint = issue["hint"].as_str().unwrap();
        assert!(
            !hint.contains("restart") && !hint.contains("--fix"),
            "{hint}"
        );
    }
}

#[test]
fn doctor_fix_keeps_the_daemon_when_this_vett_could_not_start_one() {
    let home = temp_home();
    std::fs::create_dir_all(home.path().join("config")).unwrap();
    std::fs::write(home.path().join("config/config.toml"), "not = [valid").unwrap();
    let daemon = FakeDaemon::start(home.path(), "0.3.9", 200);
    let (out, v) = doctor_fix(home.path());

    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(daemon.shutdown_requests(), 0, "{v}");
    assert!(
        v["fix_errors"][0]
            .as_str()
            .unwrap()
            .contains("could not start one"),
        "{v}"
    );
}

#[test]
fn doctor_fix_says_busy_only_for_a_busy_daemon() {
    for (status, expected) in [(409, "busy"), (500, "disk on fire")] {
        let home = temp_home();
        let _daemon = FakeDaemon::start(home.path(), "0.3.9", status);
        let (out, v) = doctor_fix(home.path());

        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let error = v["fix_errors"][0].as_str().unwrap();
        assert!(error.contains(expected), "{error}");
        assert_eq!(error.contains("busy"), status == 409, "{error}");
    }
}

/// The GUI can only start a daemon when `vett` is beside it, so one found elsewhere on PATH
/// needs a running daemon after the mismatched one was stopped.
#[test]
fn gui_starts_a_matching_daemon_after_stopping_a_mismatched_one() {
    let home = temp_home();
    let bin = home.path().join("bin");
    let gui_bin = home.path().join("elsewhere");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&gui_bin).unwrap();
    let vett_copy = bin.join("vett");
    copy_vett(&vett_copy);
    let seen = home.path().join("seen.json");
    write_executable(
        &gui_bin.join("vett-gui"),
        &format!(
            "#!/bin/sh\nVETT_NO_AUTOSTART=1 \"{}\" --json status > \"{}\"\n",
            vett_copy.display(),
            seen.display()
        ),
    );

    let daemon = FakeDaemon::start(home.path(), "0.3.9", 200);
    let _guard = StopDaemon(vett_copy.clone(), home.path().to_path_buf());
    let out = Command::new(&vett_copy)
        .arg("gui")
        .env("VETT_HOME", home.path())
        .env("PATH", &gui_bin)
        .env_remove("VETT_RUNTIME_DIR")
        .env_remove("VETT_NO_AUTOSTART")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(daemon.shutdown_requests(), 1);
    let status: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&seen).unwrap()).expect("no daemon for the GUI");
    assert_eq!(status["version"], vett_api::VERSION, "{status}");
}

#[test]
fn gui_install_uses_source_repo_and_respects_release_channel_guard() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();

    let vett_release = bin.join("vett");
    copy_vett(&vett_release);

    // A daemon could not start with this config: installing must not need one.
    std::fs::create_dir_all(home.path().join("config")).unwrap();
    std::fs::write(home.path().join("config/config.toml"), "not = [valid").unwrap();

    // 1. On `main` / `beta` builds, `Install::Release` must refuse to download a release GUI.
    let doc = run_copy(
        Command::new(&vett_release)
            .args(["--json", "doctor"])
            .env("VETT_HOME", home.path())
            .env("VETT_NO_AUTOSTART", "1")
            .env_remove("VETT_RUNTIME_DIR")
            .stdin(Stdio::null()),
    );
    let doc_v: serde_json::Value = serde_json::from_slice(&doc.stdout).unwrap();
    let channel = doc_v["build"]["channel"].as_str().unwrap();
    if matches!(channel, "beta" | "main") {
        let refused = Command::new(&vett_release)
            .args(["gui", "--install"])
            .env("VETT_HOME", home.path())
            .env("PATH", &bin)
            .env_remove("VETT_RUNTIME_DIR")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert!(!refused.status.success());
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("cannot install a release build of vett-gui"),
            "{stderr}"
        );
    }

    // 2. For a local `Install::Source` checkout (`target/debug/vett`):
    //    - missing `cargo` surfaces an explicit dependency error
    //    - stub `cargo` receives `build --locked -p vett-gui` and installs `target/debug/vett-gui`
    let repo = home.path().join("repo");
    let target_debug = repo.join("target/debug");
    std::fs::create_dir_all(&target_debug).unwrap();
    std::fs::write(repo.join("Cargo.toml"), "[workspace]\n").unwrap();
    std::fs::create_dir_all(repo.join(".git")).unwrap();

    let vett_source = target_debug.join("vett");
    copy_vett(&vett_source);

    let no_cargo = run_copy(
        Command::new(&vett_source)
            .args(["gui", "--install"])
            .env("VETT_HOME", home.path())
            .env("PATH", &bin)
            .env_remove("VETT_RUNTIME_DIR")
            .stdin(Stdio::null()),
    );
    assert!(!no_cargo.status.success());
    let stderr = String::from_utf8_lossy(&no_cargo.stderr);
    assert!(stderr.contains("`cargo` is not installed"), "{stderr}");

    let args_log = home.path().join("cargo.args");
    write_executable(
        &bin.join("cargo"),
        &format!(
            "#!/bin/sh\necho \"$*\" > \"{}\"\nmkdir -p target/debug\ncat <<'EOF' > target/debug/vett-gui\n#!/bin/sh\nsleep 1\nexit 0\nEOF\nchmod +x target/debug/vett-gui\n",
            args_log.display()
        ),
    );

    let ok = Command::new(&vett_source)
        .args(["--json", "gui", "--install"])
        .env("VETT_HOME", home.path())
        .env("PATH", format!("{}:/bin:/usr/bin", bin.display()))
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(ok.status.success(), "{ok:?}");
    let v: serde_json::Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert_eq!(
        v["installed"].as_str().unwrap(),
        std::fs::canonicalize(&target_debug)
            .unwrap()
            .join("vett-gui")
            .display()
            .to_string()
    );
    assert_eq!(v["already_present"], false, "{v}");
    let recorded = std::fs::read_to_string(&args_log).unwrap();
    assert_eq!(recorded.trim(), "build --locked -p vett-gui");

    // 3. Installing again does nothing, and says so.
    std::fs::remove_file(&args_log).unwrap();
    let again = Command::new(&vett_source)
        .args(["--json", "gui", "--install"])
        .env("VETT_HOME", home.path())
        .env("PATH", format!("{}:/bin:/usr/bin", bin.display()))
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(again.status.success(), "{again:?}");
    let again: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(again["already_present"], true, "{again}");
    // Symlinks are resolved in only one of them (`/tmp` on macOS).
    let real = |v: &serde_json::Value| std::fs::canonicalize(v["installed"].as_str().unwrap());
    assert_eq!(real(&again).unwrap(), real(&v).unwrap());
    assert!(!args_log.exists(), "cargo ran for an installed vett-gui");
    assert!(!home.path().join("run/vett.sock").exists());
}

#[test]
fn build_rs_emits_provenance_for_real_git_states() {
    let dir = tempfile::Builder::new()
        .prefix("vett-build")
        .tempdir_in("/tmp")
        .unwrap();
    let probe = dir.path().join("build_probe");
    let build_rs = Path::new(env!("CARGO_MANIFEST_DIR")).join("build.rs");
    let compiled = Command::new("rustc")
        .args(["--edition", "2024"])
        .arg(&build_rs)
        .arg("-o")
        .arg(&probe)
        .status()
        .unwrap();
    assert!(compiled.success());

    let repo = dir.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .arg("-C")
            .arg(&repo)
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    let run_probe = || {
        let out = Command::new(&probe)
            .current_dir(&repo)
            .env("CARGO_MANIFEST_DIR", &repo)
            .env_remove("GITHUB_REF_NAME")
            .env_remove("GITHUB_REF_TYPE")
            .env_remove("GITHUB_SHA")
            .env_remove("VETT_BUILD_BRANCH")
            .env_remove("VETT_BUILD_TAG")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    git(&["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("Cargo.toml"), "[package]\n").unwrap();
    std::fs::create_dir(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/f.txt"), "one\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);

    let on_main = run_probe();
    assert!(on_main.contains("VETT_BUILD_BRANCH=main\n"), "{on_main}");
    assert!(on_main.contains("VETT_BUILD_TAG=\n"), "{on_main}");
    assert!(on_main.contains("VETT_BUILD_DIRTY=0\n"), "{on_main}");

    git(&["checkout", "-q", "-b", "feat/doctor"]);
    let on_branch = run_probe();
    assert!(
        on_branch.contains("VETT_BUILD_BRANCH=feat/doctor\n"),
        "{on_branch}"
    );
    assert!(on_branch.contains("VETT_BUILD_DIRTY=0\n"), "{on_branch}");

    git(&["tag", "v0.4.0"]);
    git(&["checkout", "-q", "--detach", "v0.4.0"]);
    let on_tag = run_probe();
    assert!(on_tag.contains("VETT_BUILD_TAG=v0.4.0\n"), "{on_tag}");
    assert!(on_tag.contains("VETT_BUILD_BRANCH=\n"), "{on_tag}");
    assert!(on_tag.contains("VETT_BUILD_DIRTY=0\n"), "{on_tag}");

    std::fs::write(repo.join("src/f.txt"), "two\n").unwrap();
    let dirty = run_probe();
    assert!(dirty.contains("VETT_BUILD_DIRTY=1\n"), "{dirty}");

    assert_makepkg_and_worktree_provenance(&repo, dir.path(), &probe, &git, &run_probe);
    assert_foreign_repo_is_ignored(&repo, &probe, &git);
    assert_workspace_dirty_state(dir.path(), &probe);
}

/// In a workspace (`crates/vett-cli` like vett's), `dirty` covers the whole workspace's
/// sources, every one of them is watched, and changes elsewhere (docs) do not count.
fn assert_workspace_dirty_state(base: &Path, probe: &Path) {
    let ws = base.join("ws");
    let cli = ws.join("crates/vett-cli");
    for dir in [
        cli.join("src"),
        ws.join("crates/vett-daemon/src"),
        ws.join("docs"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    for (file, body) in [
        ("Cargo.toml", "[workspace]\n"),
        ("Cargo.lock", "version = 4\n"),
        ("crates/vett-cli/Cargo.toml", "[package]\n"),
        ("crates/vett-cli/src/main.rs", "fn main() {}\n"),
        ("crates/vett-daemon/src/lib.rs", "\n"),
        ("docs/guide.md", "one\n"),
    ] {
        std::fs::write(ws.join(file), body).unwrap();
    }
    let git = |args: &[&str]| {
        let ok = Command::new("git")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
            .args(["-c", "commit.gpgsign=false"])
            .arg("-C")
            .arg(&ws)
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "init"]);
    let probe_cli = || {
        let out = Command::new(probe)
            .current_dir(&cli)
            .env("CARGO_MANIFEST_DIR", &cli)
            .env_remove("GITHUB_REF_NAME")
            .env_remove("GITHUB_REF_TYPE")
            .env_remove("GITHUB_SHA")
            .env_remove("VETT_BUILD_BRANCH")
            .env_remove("VETT_BUILD_TAG")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    let clean = probe_cli();
    assert!(clean.contains("VETT_BUILD_DIRTY=0\n"), "{clean}");
    let watched: Vec<std::path::PathBuf> = clean
        .lines()
        .filter_map(|l| l.strip_prefix("cargo:rerun-if-changed="))
        .map(|p| std::fs::canonicalize(p).unwrap())
        .collect();
    for input in ["crates", "Cargo.toml", "Cargo.lock"] {
        let input = std::fs::canonicalize(ws.join(input)).unwrap();
        assert!(
            watched.contains(&input),
            "{} not watched: {clean}",
            input.display()
        );
    }
    assert!(
        !watched.iter().any(|p| p.ends_with("docs")),
        "watches docs: {clean}"
    );

    // Another crate's source is a build input...
    std::fs::write(ws.join("crates/vett-daemon/src/lib.rs"), "// edit\n").unwrap();
    let edited = probe_cli();
    assert!(edited.contains("VETT_BUILD_DIRTY=1\n"), "{edited}");
    // ...and reverting it makes the build clean again.
    std::fs::write(ws.join("crates/vett-daemon/src/lib.rs"), "\n").unwrap();
    let reverted = probe_cli();
    assert!(reverted.contains("VETT_BUILD_DIRTY=0\n"), "{reverted}");

    // So is the lockfile, but not the docs.
    std::fs::write(ws.join("Cargo.lock"), "version = 3\n").unwrap();
    assert!(probe_cli().contains("VETT_BUILD_DIRTY=1\n"));
    git(&["checkout", "-q", "--", "Cargo.lock"]);
    std::fs::write(ws.join("docs/guide.md"), "two\n").unwrap();
    let docs = probe_cli();
    assert!(docs.contains("VETT_BUILD_DIRTY=0\n"), "{docs}");
}

/// A crate inside a repository that does not track it (`cargo install vett-rs` unpacked
/// under a `$HOME` dotfiles repo), or a packaged crate, takes no provenance from that repo.
fn assert_foreign_repo_is_ignored(repo: &Path, probe: &Path, git: &dyn Fn(&[&str])) {
    let probe_in = |crate_dir: &Path| {
        let out = Command::new(probe)
            .current_dir(crate_dir)
            .env("CARGO_MANIFEST_DIR", crate_dir)
            .env_remove("GITHUB_REF_NAME")
            .env_remove("GITHUB_REF_TYPE")
            .env_remove("GITHUB_SHA")
            .env_remove("VETT_BUILD_BRANCH")
            .env_remove("VETT_BUILD_TAG")
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let assert_no_provenance = |crate_dir: &Path, out: &str| {
        for line in [
            "VETT_BUILD_SHA=\n",
            "VETT_BUILD_BRANCH=\n",
            "VETT_BUILD_TAG=\n",
            "VETT_BUILD_DIRTY=0\n",
        ] {
            assert!(out.contains(line), "missing {line:?} in {out}");
        }
        // Only the crate's own files are watched, never the enclosing repo's `.git`.
        for watched in out
            .lines()
            .filter_map(|l| l.strip_prefix("cargo:rerun-if-changed="))
        {
            assert!(
                Path::new(watched).starts_with(crate_dir),
                "watches {watched} outside the crate: {out}"
            );
        }
    };

    // On a feature branch with a tracked file modified, so a leak shows as branch and dirty.
    git(&["checkout", "-q", "-f", "-B", "dotfiles"]);
    std::fs::write(repo.join("src/f.txt"), "dirty\n").unwrap();

    // Untracked crate nested in the repo, without `.cargo_vcs_info.json`.
    let nested = repo.join("registry/src/vett-rs-0.4.1");
    std::fs::create_dir_all(nested.join("src")).unwrap();
    std::fs::write(nested.join("Cargo.toml"), "[package]\n").unwrap();
    assert_no_provenance(&nested, &probe_in(&nested));

    // Packaged crate whose files the enclosing repo does track.
    let packaged = repo.join("packaged");
    std::fs::create_dir_all(&packaged).unwrap();
    std::fs::write(packaged.join("Cargo.toml"), "[package]\n").unwrap();
    std::fs::write(packaged.join(".cargo_vcs_info.json"), "{}\n").unwrap();
    git(&["add", "packaged"]);
    git(&["commit", "-q", "-m", "packaged"]);
    assert_no_provenance(&packaged, &probe_in(&packaged));

    // ...nor from the CI job it is built in (`cargo install vett-rs` in someone's workflow).
    let in_ci = Command::new(probe)
        .current_dir(&packaged)
        .env("CARGO_MANIFEST_DIR", &packaged)
        .env("GITHUB_REF_NAME", "their-branch")
        .env("GITHUB_REF_TYPE", "branch")
        .env("GITHUB_SHA", "0123456789abcdef")
        .env_remove("VETT_BUILD_BRANCH")
        .env_remove("VETT_BUILD_TAG")
        .output()
        .unwrap();
    assert!(in_ci.status.success(), "{in_ci:?}");
    assert_no_provenance(&packaged, &String::from_utf8_lossy(&in_ci.stdout));

    // The repo's own crate still reports it.
    let own = probe_in(repo);
    assert!(own.contains("VETT_BUILD_BRANCH=dotfiles\n"), "{own}");
    assert!(own.contains("VETT_BUILD_DIRTY=1\n"), "{own}");
}

fn assert_makepkg_and_worktree_provenance(
    repo: &Path,
    base: &Path,
    probe: &Path,
    git: &dyn Fn(&[&str]),
    run_probe: &dyn Fn() -> String,
) {
    // `makepkg` branch at `refs/remotes/origin/main` resolves as `main`; elsewhere it stays detached (`beta`).
    git(&["checkout", "-q", "-f", "main"]);
    let head_sha = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    let sha = String::from_utf8_lossy(&head_sha.stdout).trim().to_string();
    git(&["update-ref", "refs/remotes/origin/main", &sha]);
    git(&["checkout", "-q", "-b", "makepkg"]);
    let aur_main = run_probe();
    assert!(aur_main.contains("VETT_BUILD_BRANCH=main\n"), "{aur_main}");

    std::fs::write(repo.join("src/f.txt"), "three\n").unwrap();
    git(&["add", "."]);
    git(&["commit", "-q", "-m", "pr-commit"]);
    let aur_pr = run_probe();
    assert!(aur_pr.contains("VETT_BUILD_BRANCH=\n"), "{aur_pr}");

    // Worktree checkout emits `cargo:rerun-if-changed=` for the worktree HEAD, branch ref, packed-refs, and index.
    git(&["pack-refs", "--all"]);
    let wt = base.join("wt");
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "wt-branch",
        wt.to_str().unwrap(),
    ]);
    let out = Command::new(probe)
        .current_dir(&wt)
        .env("CARGO_MANIFEST_DIR", &wt)
        .env_remove("GITHUB_REF_NAME")
        .env_remove("GITHUB_REF_TYPE")
        .env_remove("GITHUB_SHA")
        .env_remove("VETT_BUILD_BRANCH")
        .env_remove("VETT_BUILD_TAG")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let wt_out = String::from_utf8_lossy(&out.stdout);
    assert!(wt_out.contains("VETT_BUILD_BRANCH=wt-branch\n"), "{wt_out}");
    assert!(wt_out.contains("refs/heads/wt-branch"), "{wt_out}");
    assert!(wt_out.contains("packed-refs"), "{wt_out}");
    assert!(wt_out.contains("index\n"), "{wt_out}");
}

#[test]
fn doctor_fix_json_does_not_run_interactive_sudo_on_missing_tools() {
    let home = tempfile::Builder::new()
        .prefix("vett")
        .tempdir_in("/tmp")
        .unwrap();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let vett_copy = bin.join("vett");
    copy_vett(&vett_copy);
    // Stub `sudo` that fails immediately if invoked, plus `pacman` so `package_install_cmd` exists.
    write_executable(&bin.join("pacman"), "#!/bin/sh\nexit 0\n");
    let ran = home.path().join("sudo-ran");
    write_executable(
        &bin.join("sudo"),
        &format!("#!/bin/sh\ntouch '{}'\nexit 99\n", ran.display()),
    );

    let out = Command::new(&vett_copy)
        .args(["--json", "doctor", "--fix", "--yes"])
        .env("VETT_HOME", home.path())
        .env("VETT_NO_AUTOSTART", "1")
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    // Missing `git` is an error, so doctor fails, but it never tried `sudo`.
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(!ran.exists(), "sudo ran without a terminal");
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["fix_errors"].is_null(), "{v}");
    let git = v["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["id"] == "tool.git")
        .unwrap_or_else(|| panic!("no tool.git: {v}"));
    assert_eq!(git["fixable"], false, "{v}");
}

#[test]
fn doctor_fix_without_a_terminal_needs_yes() {
    let home = temp_home();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let vett_copy = bin.join("vett");
    copy_vett(&vett_copy);
    write_executable(&bin.join("vett-gui"), "#!/bin/sh\nexit 0\n");
    write_executable(&bin.join("git"), "#!/bin/sh\nexit 0\n");
    let daemon = FakeDaemon::start(home.path(), "0.3.9", 200);

    let out = Command::new(&vett_copy)
        .args(["--json", "doctor", "--fix"])
        .env("VETT_HOME", home.path())
        .env("VETT_NO_AUTOSTART", "1")
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(daemon.shutdown_requests(), 0);
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["fix_errors"][0].as_str().unwrap().contains("--yes"),
        "{v}"
    );
}

/// A `gh auth status` that hangs (keyring or network prompt) is killed at the timeout.
#[test]
fn doctor_kills_a_hung_gh_auth_probe() {
    let home = temp_home();
    let bin = home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    write_executable(&bin.join("git"), "#!/bin/sh\nexit 0\n");
    let pid_file = home.path().join("gh.pid");
    write_executable(
        &bin.join("gh"),
        &format!(
            "#!/bin/sh\necho $$ > '{}'\nexec /bin/sleep 60\n",
            pid_file.display()
        ),
    );

    let out = Command::new(assert_cmd::cargo::cargo_bin("vett"))
        .args(["--json", "doctor"])
        .env("VETT_HOME", home.path())
        .env("PATH", &bin)
        .env_remove("VETT_RUNTIME_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["gh_authenticated"], false, "{v}");

    let pid = std::fs::read_to_string(&pid_file).unwrap();
    let alive = || {
        Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    // The orphan is reaped asynchronously once doctor has exited.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while alive() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(
        !alive(),
        "gh auth status probe {} still running",
        pid.trim()
    );
}
