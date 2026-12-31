use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::Command;
use serde_json::{Value, json};

struct Env {
    home: tempfile::TempDir,
    repo: PathBuf,
    bin: PathBuf,
}

/// Serves the fixtures. A file `fail-OWNER-REPO` next to the script makes every call naming
/// that repository fail, printing the file's contents on stderr.
const FAKE_GH: &str = r#"#!/bin/sh
for a in "$@"; do
  marker="$(dirname "$0")/fail-$(printf '%s' "$a" | tr / -)"
  if [ -f "$marker" ]; then cat "$marker" >&2; exit 1; fi
done
case "$*" in
  "pr list "*--head=*) echo '[]'; exit 0 ;;
  "api -X POST repos/acme/widget/labels "*)
    echo '{"name":"epic","color":"a2eeef","description":"Big things"}'; exit 0 ;;
  "pr create "*|"issue create "*)
    printf '%s\n' "$*" >> "$(dirname "$0")/created.log"
    cat >> "$(dirname "$0")/created.log"
    if [ "$1" = pr ]; then echo https://github.com/acme/widget/pull/7; else echo https://github.com/acme/widget/issues/8; fi
    exit 0 ;;
esac
case "$1 $2" in
  "pr list") cat "$VETT_FAKE_GH_DIR/prs.json" ;;
  "issue list") cat "$VETT_FAKE_GH_DIR/issues.json" ;;
  "api user") echo octocat ;;
  "label list") cat "$VETT_FAKE_GH_DIR/labels.json" ;;
  "api graphql") cat "$VETT_FAKE_GH_DIR/project_items.json" ;;
  "api repos/"*"/milestones?state=all&per_page=100") cat "$VETT_FAKE_GH_DIR/milestones.json" ;;
  "api repos/"*"/issues/42/comments?per_page=100") echo '[[{"user":{"login":"maria"},"body":"Also on iOS."}]]' ;;
  "api repos/"*"/issues/42") cat "$VETT_FAKE_GH_DIR/issue.json" ;;
  *) echo "fake gh: unsupported: $*" >&2; exit 1 ;;
esac
"#;

fn git(dir: &Path, args: &[&str]) {
    let ok = StdCommand::new("git")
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
        .arg(dir)
        .args(args)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn make_repo(dir: &Path, slug: Option<&str>) {
    std::fs::create_dir(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "hi\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
    if let Some(slug) = slug {
        let url = format!("https://github.com/{slug}.git");
        git(dir, &["remote", "add", "origin", &url]);
    }
}

impl Env {
    fn new() -> Self {
        let home = tempfile::Builder::new()
            .prefix("vett")
            .tempdir_in("/tmp")
            .unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        // HOME for spawned processes, so the daemon's git and gh never read the developer's config.
        std::fs::create_dir(home.path().join("user")).unwrap();
        let gh = bin.join("gh");
        let tmp = bin.join(".gh.tmp");
        std::fs::write(&tmp, FAKE_GH).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&tmp, &gh).unwrap();
        // Never a real sleep inhibitor: the daemon finds this one first on PATH.
        let inhibit = bin.join("systemd-inhibit");
        std::fs::write(
            &inhibit,
            "#!/bin/sh\necho \"$@\" >> \"$(dirname \"$0\")/inhibit.log\"\ncat\n",
        )
        .unwrap();
        std::fs::set_permissions(&inhibit, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Never a real notification: argv goes to notify.log.
        let notify = bin.join("notify-send");
        std::fs::write(
            &notify,
            "#!/bin/sh\nprintf '%s|' \"$@\" >> \"$(dirname \"$0\")/notify.log\"\necho >> \"$(dirname \"$0\")/notify.log\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&notify, std::fs::Permissions::from_mode(0o755)).unwrap();
        // Never the developer's clipboard: what is copied goes to the file `clipboard`.
        for tool in ["wl-copy", "xclip", "xsel", "pbcopy"] {
            write_executable(
                &bin.join(tool),
                "#!/bin/sh\ncat > \"$(dirname \"$0\")/clipboard\"\n",
            );
        }

        let repo = std::fs::canonicalize(home.path()).unwrap().join("widget");
        make_repo(&repo, Some("acme/widget"));
        Self { home, repo, bin }
    }

    /// Makes the fake `gh` fail for `slug` with `stderr`.
    fn fail_gh(&self, slug: &str, stderr: &str) {
        std::fs::write(
            self.bin.join(format!("fail-{}", slug.replace('/', "-"))),
            stderr,
        )
        .unwrap();
    }

    /// Another repository next to the default one.
    fn add_repo(&self, name: &str, slug: Option<&str>) -> PathBuf {
        let dir = self.repo.parent().unwrap().join(name);
        make_repo(&dir, slug);
        dir
    }

    fn path_var(&self) -> String {
        format!(
            "{}:{}",
            self.bin.display(),
            std::env::var("PATH").unwrap_or_default()
        )
    }

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
    }

    fn std_trd(&self) -> StdCommand {
        let mut cmd = StdCommand::new(assert_cmd::cargo::cargo_bin("vett"));
        let user = self.home.path().join("user");
        cmd.env("VETT_HOME", self.home.path())
            .env("HOME", &user)
            .env("XDG_CONFIG_HOME", user.join(".config"))
            .env("PATH", self.path_var())
            .env("VETT_FAKE_GH_DIR", Self::fixtures())
            .env_remove("VETT_RUNTIME_DIR")
            .env_remove("VETT_NO_AUTOSTART")
            // Set inside a vett task's session; tests launch their own tasks.
            .env_remove("VETT_TASK")
            .current_dir(&self.repo);
        cmd
    }

    fn vett(&self) -> Command {
        Command::from_std(self.std_trd())
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let out = self.vett().arg("--json").args(args).output().unwrap();
        let value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "stdout is not JSON ({e}): {}",
                String::from_utf8_lossy(&out.stdout)
            )
        });
        (out.status.code().unwrap(), value)
    }

    /// Live `vett daemon` processes for this `VETT_HOME`. On Linux, every process is checked
    /// through /proc; elsewhere only the pid recorded in the pid file can be checked.
    fn daemon_pids(&self) -> Vec<u64> {
        #[cfg(target_os = "linux")]
        {
            let needle = format!("VETT_HOME={}", self.home.path().display());
            let mut pids: Vec<u64> = std::fs::read_dir("/proc")
                .unwrap()
                .filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u64>().ok())
                .filter(|pid| {
                    let read =
                        |f: &str| std::fs::read(format!("/proc/{pid}/{f}")).unwrap_or_default();
                    let cmdline = read("cmdline");
                    let args: Vec<&[u8]> = cmdline.split(|b| *b == 0).collect();
                    args.get(1) == Some(&&b"daemon"[..])
                        && args.get(2).is_none_or(|a| a.is_empty())
                        && read("environ")
                            .split(|b| *b == 0)
                            .any(|kv| kv == needle.as_bytes())
                })
                .collect();
            pids.sort_unstable();
            pids
        }
        #[cfg(not(target_os = "linux"))]
        {
            // No pid file: no daemon running.
            let pid =
                std::fs::read_to_string(self.home.path().join("run/vett.pid")).unwrap_or_default();
            let pid = pid.trim();
            if !pid.is_empty() && alive(pid) {
                vec![pid.parse().unwrap()]
            } else {
                Vec::new()
            }
        }
    }

    fn socket(&self) -> PathBuf {
        self.home.path().join("run/vett.sock")
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = self.vett().args(["daemon", "stop", "--force"]).output();
    }
}

#[test]
fn list_prs_current_autostarts_daemon_and_returns_json() {
    let env = Env::new();
    let (code, body) = env.json(&["list", "prs", "--current"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["items"][0]["number"], 5);
    assert_eq!(body["items"][0]["repo"], "acme/widget");
    assert!(env.socket().exists());

    let (_, projects) = env.json(&["project", "list"]);
    assert_eq!(projects[0]["name"], "widget");
}

#[test]
fn list_from_subdirectory_resolves_the_same_project() {
    let env = Env::new();
    let sub = env.repo.join("src");
    std::fs::create_dir(&sub).unwrap();
    env.vett()
        .args(["list", "issues", "--current"])
        .assert()
        .success();
    let out = env
        .vett()
        .current_dir(&sub)
        .args(["--json", "list", "my-issues", "--current"])
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success(), "{body}");
    assert_eq!(body["items"][0]["repo"], "acme/widget", "{body}");
    let (_, projects) = env.json(&["project", "list"]);
    assert_eq!(projects.as_array().unwrap().len(), 1);
}

#[test]
fn list_milestones_and_labels_as_json_and_tables() {
    let env = Env::new();
    let (code, body) = env.json(&["list", "milestones", "--current"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["items"][0]["title"], "v2.1");
    assert_eq!(body["items"][0]["percent_complete"], 25);
    assert_eq!(body["items"][1]["state"], "closed");
    assert_eq!(body["warnings"], serde_json::json!([]));

    let (code, body) = env.json(&["list", "labels", "--project", "widget"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["items"][0]["name"], "bug");
    assert_eq!(body["items"][1]["name"], "good first issue");
    assert_eq!(body["items"][0]["repo"], "acme/widget");

    let out = env.vett().args(["list", "milestones"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("TITLE") && text.contains("v2.1") && text.contains("25%"),
        "{text}"
    );
    let out = env.vett().args(["list", "labels"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("#d73a4a") && text.contains("Something isn't working"),
        "{text}"
    );

    let (code, body) = env.json(&["list", "labels", "--project", "nope"]);
    assert_eq!(code, 3, "{body}");
}

/// The `repo` of every item, sorted and deduplicated.
fn repos_of(body: &Value) -> Vec<String> {
    let mut repos: Vec<String> = body["items"]
        .as_array()
        .unwrap_or_else(|| panic!("{body}"))
        .iter()
        .map(|i| i["repo"].as_str().unwrap_or_default().to_string())
        .collect();
    repos.sort();
    repos.dedup();
    repos
}

#[test]
fn listings_take_one_or_several_projects() {
    let env = Env::new();
    let gadget = env.add_repo("gadget", Some("acme/gadget"));
    let extra = env.add_repo("extra", Some("acme/extra"));
    env.vett().args(["project", "add"]).assert().success();
    for dir in [&gadget, &extra] {
        env.vett()
            .current_dir(dir)
            .args(["project", "add"])
            .assert()
            .success();
    }
    for what in [
        "prs",
        "issues",
        "my-prs",
        "my-issues",
        "milestones",
        "labels",
    ] {
        let (code, body) = env.json(&["list", what, "--project", "widget"]);
        assert_eq!(code, 0, "{what}: {body}");
        assert_eq!(repos_of(&body), ["acme/widget"], "{what}: {body}");
        // By name, root path (`.` is the widget clone) or `owner/name`.
        let (code, body) = env.json(&["list", what, "--project", ".", "--project", "acme/gadget"]);
        assert_eq!(code, 0, "{what}: {body}");
        assert_eq!(
            repos_of(&body),
            ["acme/gadget", "acme/widget"],
            "{what}: {body}"
        );
        let (code, body) = env.json(&["list", what, "--project", "widget", "--project", "nope"]);
        assert_eq!(code, 3, "{what}: {body}");
        assert_eq!(body["error"]["code"], "not_found", "{what}: {body}");
    }
    let (code, body) = env.json(&[
        "list",
        "worktrees",
        "--project",
        "widget",
        "--project",
        "gadget",
    ]);
    assert_eq!(code, 0, "{body}");
    let mut projects: Vec<&str> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| w["project"].as_str().unwrap())
        .collect();
    projects.sort_unstable();
    assert_eq!(projects, ["gadget", "widget"], "{body}");
    let (code, body) = env.json(&["worktree", "list", "--project", "extra"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["items"].as_array().unwrap().len(), 1, "{body}");

    // `--current` and `--project` exclude each other.
    let (code, body) = env.json(&["list", "prs", "--current", "--project", "widget"]);
    assert_eq!(code, 2, "{body}");

    for name in ["one", "two"] {
        env.json(&["task", "new", name, "--project", "widget"]);
    }
    env.json(&["task", "new", "three", "--project", "gadget"]);
    env.json(&["task", "new", "four", "--project", "extra"]);
    let names = |body: &Value| -> Vec<String> {
        let mut names: Vec<String> = body
            .as_array()
            .unwrap_or_else(|| panic!("{body}"))
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        names.sort();
        names
    };
    let (code, body) = env.json(&["task", "list", "--project", "widget"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(names(&body), ["one", "two"]);
    let (code, body) = env.json(&["task", "list", "--project", "widget", "--project", "gadget"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(names(&body), ["one", "three", "two"]);
    let (code, _) = env.json(&["task", "list", "--project", "nope"]);
    assert_eq!(code, 3);

    // (This fake `gh` has no review requests: only the unknown project is checked there.)
    for args in [
        &["review", "list"][..],
        &["review", "requests"][..],
        &["cost"][..],
    ] {
        if args[1..] != ["requests"] {
            let mut many = args.to_vec();
            many.extend(["--project", "widget", "--project", "gadget"]);
            let (code, body) = env.json(&many);
            assert_eq!(code, 0, "{args:?}: {body}");
        }
        let mut unknown = args.to_vec();
        unknown.extend(["--project", "widget", "--project", "nope"]);
        let (code, body) = env.json(&unknown);
        assert_eq!(code, 3, "{args:?}: {body}");
    }
}

#[test]
fn label_create_and_list() {
    let env = Env::new();
    let (code, body) = env.json(&[
        "label",
        "create",
        "epic",
        "--color",
        "#A2EEEF",
        "--description",
        "Big things",
    ]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(
        body,
        json!({"repo": "acme/widget", "name": "epic", "color": "a2eeef",
               "description": "Big things"})
    );
    // An existing label (ignoring case) is refused before gh is asked.
    let (code, body) = env.json(&["label", "create", "BUG"]);
    assert_ne!(code, 0, "{body}");
    assert_eq!(body["error"]["code"], "conflict", "{body}");
    let (code, body) = env.json(&["label", "create", "x", "--color", "red"]);
    assert_ne!(code, 0, "{body}");
    let (code, body) = env.json(&["label", "list", "--project", "widget"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["items"][0]["name"], "bug");
}

#[test]
fn human_output_is_a_table() {
    let env = Env::new();
    let out = env.vett().args(["list", "prs"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("REPO") && text.contains("Teach vett to fly"),
        "{text}"
    );
}

#[test]
fn listed_prs_and_issues_show_their_board_status() {
    let env = Env::new();
    let (code, body) = env.json(&["list", "prs"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(
        body["items"][0]["board_status"],
        serde_json::json!({"project": "Widget Roadmap", "name": "In Review", "color": "PURPLE"})
    );
    let out = env.vett().args(["list", "prs"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let row = text.lines().find(|l| l.contains("Teach vett")).unwrap();
    assert!(
        text.contains("STATUS") && row.contains("In Review"),
        "{text}"
    );
    // On no board: `-`.
    let out = env.vett().args(["list", "issues"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    let row = text
        .lines()
        .find(|l| l.contains("Wings too small"))
        .unwrap();
    assert!(row.contains(" - "), "{text}");
}

#[test]
fn usage_errors_exit_2_with_json_envelope() {
    let env = Env::new();
    let (code, body) = env.json(&["list", "frobs"]);
    assert_eq!(code, 2);
    assert_eq!(body["error"]["code"], "usage");

    let (code, body) = env.json(&["list", "worktrees", "--closed"]);
    assert_eq!(code, 2);
    assert_eq!(body["error"]["code"], "usage");
}

#[test]
fn current_outside_a_repo_exits_3() {
    let env = Env::new();
    let elsewhere = env.home.path().join("bin");
    let out = env
        .vett()
        .current_dir(&elsewhere)
        .args(["--json", "list", "prs", "--current"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(3),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn daemon_stop_without_daemon_is_ok() {
    let env = Env::new();
    let (code, body) = env.json(&["daemon", "stop"]);
    assert_eq!(code, 0);
    assert_eq!(body["stopped"], false);
}

#[test]
fn no_autostart_reports_daemon_unavailable() {
    let env = Env::new();
    let out = env
        .vett()
        .env("VETT_NO_AUTOSTART", "1")
        .args(["--json", "status"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(6));
}

#[test]
fn stale_socket_is_replaced() {
    use std::os::unix::fs::DirBuilderExt;

    let env = Env::new();
    let run = env.home.path().join("run");
    std::fs::DirBuilder::new().mode(0o700).create(&run).unwrap();
    // A real socket file whose listener is gone, as a crashed daemon leaves it.
    drop(std::os::unix::net::UnixListener::bind(env.socket()).unwrap());
    assert!(env.socket().exists());
    std::fs::write(run.join("trd.pid"), "999999").unwrap();
    let (code, body) = env.json(&["status"]);
    assert_eq!(code, 0, "{body}");
}

#[test]
fn human_status_shows_queues() {
    let env = Env::new();
    let out = env.vett().args(["status"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success(), "{text}");
    assert!(text.contains("builds    0 running, 0 queued"), "{text}");
    assert!(
        text.contains("reviews   0 running, 0 queued, 0 drafted"),
        "{text}"
    );
    assert!(!text.contains("vett review post"), "{text}");
}

#[test]
fn daemon_restart_and_logs() {
    let env = Env::new();
    let (_, first) = env.json(&["status"]);
    let (code, restarted) = env.json(&["daemon", "restart"]);
    assert_eq!(code, 0, "{restarted}");
    assert_eq!(restarted["stopped"], true);
    assert_ne!(restarted["pid"], first["pid"]);
    let (_, now) = env.json(&["status"]);
    assert_eq!(now["pid"], restarted["pid"]);

    let (code, path) = env.json(&["daemon", "logs", "--path"]);
    assert_eq!(code, 0, "{path}");
    assert!(
        path["path"].as_str().unwrap().ends_with("daemon.log"),
        "{path}"
    );
    let (code, logs) = env.json(&["daemon", "logs", "-n", "3"]);
    assert_eq!(code, 0, "{logs}");
    assert!(logs["lines"].as_array().unwrap().len() <= 3, "{logs}");
    let (code, body) = env.json(&["daemon", "logs", "--follow"]);
    assert_eq!(code, 2, "{body}");
}

#[test]
fn killed_daemon_is_replaced_by_the_next_command() {
    let env = Env::new();
    let (_, first) = env.json(&["status"]);
    let pid = first["pid"].as_u64().unwrap().to_string();
    assert!(
        StdCommand::new("kill")
            .args(["-9", &pid])
            .status()
            .unwrap()
            .success()
    );
    // Wait for the kernel to release the dead daemon's lock (its socket file stays behind).
    let deadline = Instant::now() + Duration::from_secs(5);
    while alive(&pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let (code, second) = env.json(&["status"]);
    assert_eq!(code, 0, "{second}");
    assert_ne!(second["pid"], first["pid"]);
}

#[test]
fn second_foreground_daemon_is_refused() {
    let env = Env::new();
    env.vett().args(["daemon", "--detach"]).assert().success();
    let out = env.vett().args(["--json", "daemon"]).output().unwrap();
    assert_eq!(out.status.code(), Some(4));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "conflict");
}

#[test]
fn concurrent_commands_share_one_daemon() {
    let env = Env::new();
    let children: Vec<_> = (0..4)
        .map(|_| {
            env.std_trd()
                .args(["--json", "status"])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    let pids: Vec<u64> = children
        .into_iter()
        .map(|c| {
            let out = c.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stdout)
            );
            serde_json::from_slice::<Value>(&out.stdout).unwrap()["pid"]
                .as_u64()
                .unwrap()
        })
        .collect();
    assert!(
        pids.windows(2).all(|w| w[0] == w[1]),
        "different daemons answered: {pids:?}"
    );
    // Exactly one daemon survives: the losers of the lock race have exited.
    let deadline = Instant::now() + Duration::from_secs(3);
    let live = loop {
        let live = env.daemon_pids();
        if live.len() <= 1 || Instant::now() >= deadline {
            break live;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(live, [pids[0]], "live daemons for this VETT_HOME");
}

/// Kills a spawned child if a test fails before it exits.
struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn stop_with_event_client_connected() {
    use std::io::BufRead;

    let env = Env::new();
    env.vett().args(["daemon", "--detach"]).assert().success();
    let mut child = env
        .std_trd()
        .args(["events", "--after", "0"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut events = ChildGuard(child);
    // The first replayed event proves the client is connected before we stop the daemon.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stdout).lines() {
            if tx.send(line).is_err() {
                break;
            }
        }
    });
    let first = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("`vett events` printed nothing")
        .unwrap();
    let first: Value = serde_json::from_str(&first).unwrap();
    assert_eq!(first["kind"], "daemon.started");

    let started = Instant::now();
    env.vett().args(["daemon", "stop"]).assert().success();
    assert!(!env.socket().exists(), "socket still present after stop");
    assert!(started.elapsed() < Duration::from_secs(5));

    let deadline = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = events.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "`vett events` did not exit after the daemon stopped"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(status.success(), "`vett events` exited with {status}");
}

#[test]
fn setup_registers_identity_and_project() {
    let env = Env::new();
    let (code, body) = env.json(&["setup", "--yes"]);
    if code == 5 {
        // A required tool (git) is genuinely missing on this machine; nothing else to check.
        assert_eq!(body["error"]["code"], "dependency_missing");
        return;
    }
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["login"], "octocat");
    assert_eq!(body["project"]["repo"], "acme/widget");
    let config = std::fs::read_to_string(env.home.path().join("config/config.ron")).unwrap();
    assert!(config.contains("octocat"));
}

#[test]
fn setup_outside_repo_still_succeeds() {
    let env = Env::new();
    let out = env
        .vett()
        .current_dir(env.home.path().join("bin"))
        .args(["--json", "setup", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(body["project"].is_null());
    assert!(
        body["note"]
            .as_str()
            .unwrap()
            .contains("no project registered")
    );
}

#[test]
fn inherited_git_dir_does_not_pin_the_daemon_to_one_repo() {
    let env = Env::new();
    let other = env.add_repo("gadget", Some("acme/gadget"));
    // The first vett call (which autostarts the daemon) runs as if from a git hook in `widget`.
    env.vett()
        .env("GIT_DIR", env.repo.join(".git"))
        .env("GIT_WORK_TREE", &env.repo)
        .args(["status"])
        .assert()
        .success();
    let out = env
        .vett()
        .current_dir(&other)
        .args(["--json", "list", "prs", "--current"])
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{body}");
    assert_eq!(body["items"][0]["repo"], "acme/gadget", "{body}");
    let (_, projects) = env.json(&["project", "list"]);
    let names: Vec<&str> = projects
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["gadget"], "{projects}");
    #[cfg(target_os = "linux")]
    {
        let (_, status) = env.json(&["status"]);
        let cwd = std::fs::read_link(format!("/proc/{}/cwd", status["pid"])).unwrap();
        assert_eq!(
            cwd,
            Path::new("/"),
            "the daemon must not keep the caller's cwd"
        );
    }
}

#[test]
fn invalid_config_fails_fast_with_the_daemons_error() {
    let env = Env::new();
    let config = env.home.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(config.join("config.toml"), "[user]\nlogn = \"typo\"\n").unwrap();
    for _ in 0..2 {
        let started = Instant::now();
        let (code, body) = env.json(&["status"]);
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "took {:?}",
            started.elapsed()
        );
        assert_eq!(code, 2, "{body}");
        assert_eq!(body["error"]["code"], "invalid", "{body}");
        let message = body["error"]["message"].as_str().unwrap();
        assert!(
            message.contains("config.toml") && message.contains("logn"),
            "{body}"
        );
    }
    assert!(
        !env.socket().exists(),
        "a failed start must not leave a socket"
    );
}

#[test]
fn newer_database_schema_fails_fast_with_upgrade_hint() {
    let env = Env::new();
    env.vett().args(["daemon", "--detach"]).assert().success();
    env.vett().args(["daemon", "stop"]).assert().success();
    // Bump SQLite's user_version (big-endian u32 at offset 60 of the header) past ours.
    let db = env.home.path().join("data/vett.db");
    let mut bytes = std::fs::read(&db).unwrap();
    bytes[60..64].copy_from_slice(&999u32.to_be_bytes());
    std::fs::write(&db, bytes).unwrap();

    let started = Instant::now();
    let (code, body) = env.json(&["status"]);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(code, 2, "{body}");
    assert_eq!(body["error"]["code"], "invalid");
    assert!(
        body["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("upgrade vett"),
        "{body}"
    );
}

/// Sets the database's schema version to `version` through SQLite, as a newer vett's
/// migration would, while a daemon may hold the database open.
fn set_schema_version(env: &Env, version: u32) {
    let conn = rusqlite::Connection::open(env.home.path().join("data/vett.db")).unwrap();
    conn.busy_timeout(Duration::from_secs(5)).unwrap();
    conn.pragma_update(None, "user_version", version).unwrap();
}

#[test]
fn restart_leaves_the_daemon_running_when_this_build_cannot_open_the_database() {
    let env = Env::new();
    let (_, first) = env.json(&["status"]);
    set_schema_version(&env, 999);

    let (code, body) = env.json(&["daemon", "restart"]);
    assert_eq!(code, 2, "{body}");
    assert_eq!(body["error"]["code"], "invalid", "{body}");
    let message = body["error"]["message"].as_str().unwrap();
    assert!(message.contains("schema version 999"), "{body}");
    let hint = body["error"]["hint"].as_str().unwrap();
    assert!(hint.contains("upgrade vett"), "{body}");
    assert!(hint.contains("--force"), "{body}");
    let pid = first["pid"].to_string();
    assert!(alive(&pid), "the running daemon was stopped");
    let _guard = KillOnDrop(pid.clone());

    // `--force` stops it anyway; this build then cannot start one.
    let (code, body) = env.json(&["daemon", "restart", "--force"]);
    assert_ne!(code, 0, "{body}");
    // It is stopped once it lets go of its lock; the process ends a moment later.
    let deadline = Instant::now() + Duration::from_secs(10);
    while !env.daemon_pids().is_empty() {
        assert!(Instant::now() < deadline, "{:?}", env.daemon_pids());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_different_build_is_not_replaced_when_this_build_cannot_open_the_database() {
    let env = Env::new();
    // Another build of the same version: the same binary with a byte appended.
    let other = env.home.path().join("other-vett");
    let mut bytes = std::fs::read(assert_cmd::cargo::cargo_bin("vett")).unwrap();
    bytes.push(0);
    std::fs::write(&other, bytes).unwrap();
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
    let status = StdCommand::new(&other)
        .args(["daemon", "--detach"])
        .envs(env.std_trd().get_envs().filter_map(|(k, v)| Some((k, v?))))
        .current_dir(&env.repo)
        .status()
        .unwrap();
    assert!(status.success());
    let pids = env.daemon_pids();
    assert_eq!(pids.len(), 1, "{pids:?}");
    let _guard = KillOnDrop(pids[0].to_string());
    set_schema_version(&env, 999);

    let out = env.vett().args(["project", "list"]).output().unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("stopped the daemon"), "{stderr}");
    assert!(stderr.contains("upgrade vett"), "{stderr}");
    assert_eq!(env.daemon_pids(), pids);
}

fn alive(pid: &str) -> bool {
    StdCommand::new("kill")
        .args(["-0", pid])
        .stderr(Stdio::null())
        .status()
        .unwrap()
        .success()
}

/// `kill -9`s a process by pid when dropped.
struct KillOnDrop(String);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = StdCommand::new("kill")
            .args(["-9", &self.0])
            .stderr(Stdio::null())
            .status();
    }
}

/// Runs `cmd` to completion, killing it after `limit`.
fn run_with_limit(mut cmd: StdCommand, limit: Duration) -> (Option<i32>, Value, Duration) {
    let started = Instant::now();
    let mut child = ChildGuard(cmd.stdout(Stdio::piped()).spawn().unwrap());
    loop {
        if child.0.try_wait().unwrap().is_some() {
            break;
        }
        assert!(
            started.elapsed() < limit,
            "command still running after {limit:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let elapsed = started.elapsed();
    let mut stdout = Vec::new();
    std::io::Read::read_to_end(child.0.stdout.as_mut().unwrap(), &mut stdout).unwrap();
    let code = child.0.wait().unwrap().code();
    let value = serde_json::from_slice(&stdout).unwrap_or(Value::Null);
    (code, value, elapsed)
}

#[test]
fn daemon_stop_terminates_an_unresponsive_daemon() {
    let env = Env::new();
    let (_, status) = env.json(&["status"]);
    let pid = status["pid"].as_u64().unwrap().to_string();
    assert!(
        StdCommand::new("kill")
            .args(["-STOP", &pid])
            .status()
            .unwrap()
            .success()
    );
    // If the test fails, do not leave a stopped daemon behind.
    let _reap = KillOnDrop(pid.clone());

    let mut stop = env.std_trd();
    stop.args(["--json", "daemon", "stop"]);
    let (code, body, elapsed) = run_with_limit(stop, Duration::from_secs(15));
    assert_eq!(code, Some(0), "{body}");
    assert_eq!(body["stopped"], true);
    assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");
    assert!(!env.socket().exists());
}

#[test]
fn current_in_a_repo_without_github_origin_exits_3() {
    let env = Env::new();
    let local = env.add_repo("local-only", None);
    let out = env
        .vett()
        .current_dir(&local)
        .args(["--json", "list", "prs", "--current"])
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(3), "{body}");
    assert_eq!(body["error"]["code"], "not_found");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("not a vett project"),
        "{body}"
    );
    assert!(
        body["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("git remote add origin")
    );

    // Registering it explicitly is allowed: it becomes a local (offline) project.
    let (code, body) = {
        let out = env
            .vett()
            .current_dir(&local)
            .args(["--json", "project", "add"])
            .output()
            .unwrap();
        (
            out.status.code(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        )
    };
    assert_eq!(code, Some(0), "{body}");
    assert_eq!(body["name"], "local-only");
    assert_eq!(body["repo"], "");
}

#[test]
fn shared_runtime_dir_is_refused_and_left_alone() {
    use std::os::unix::fs::DirBuilderExt;

    let env = Env::new();
    let runtime = env.home.path().join("shared-run");
    std::fs::DirBuilder::new()
        .mode(0o755)
        .create(&runtime)
        .unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = env
        .vett()
        .env("VETT_RUNTIME_DIR", &runtime)
        .args(["--json", "status"])
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(2), "{body}");
    assert_eq!(body["error"]["code"], "invalid");
    assert!(
        body["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("VETT_RUNTIME_DIR")
    );
    let mode = std::fs::metadata(&runtime).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o755,
        "vett must not chmod a directory it did not create"
    );
    assert!(!runtime.join("vett.sock").exists());
}

#[test]
fn non_utf8_argument_is_a_usage_error() {
    use std::os::unix::ffi::OsStrExt;

    let env = Env::new();
    let out = env
        .vett()
        .args(["project", "remove"])
        .arg(std::ffi::OsStr::from_bytes(b"caf\xe9"))
        .arg("--json")
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!(
            "stdout is not JSON ({e}); stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    assert_eq!(out.status.code(), Some(2), "{body}");
    assert_eq!(body["error"]["code"], "usage");
}

#[test]
fn current_from_a_linked_worktree_resolves_the_main_project() {
    let env = Env::new();
    let wt = env.repo.parent().unwrap().join("widget-feature");
    git(
        &env.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "feature",
            wt.to_str().unwrap(),
        ],
    );
    let out = env
        .vett()
        .current_dir(&wt)
        .args(["--json", "list", "prs", "--current"])
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{body}");
    assert_eq!(body["items"][0]["repo"], "acme/widget");
    let (_, projects) = env.json(&["project", "list"]);
    assert_eq!(projects.as_array().unwrap().len(), 1, "{projects}");
    assert_eq!(projects[0]["root"], env.repo.display().to_string());

    let (code, worktrees) = env.json(&["list", "worktrees", "--current"]);
    assert_eq!(code, 0, "{worktrees}");
    assert_eq!(
        worktrees["items"].as_array().unwrap().len(),
        2,
        "{worktrees}"
    );
}

#[test]
fn one_failing_repo_is_a_warning_and_the_others_are_listed() {
    let env = Env::new();
    let gadget = env.add_repo("gadget", Some("acme/gadget"));
    env.vett().args(["project", "add"]).assert().success();
    env.vett()
        .current_dir(&gadget)
        .args(["project", "add"])
        .assert()
        .success();
    env.fail_gh(
        "acme/gadget",
        "GraphQL: Could not resolve to a Repository with the name 'acme/gadget'.",
    );

    let (code, body) = env.json(&["list", "prs"]);
    assert_eq!(code, 0, "{body}");
    let items = body["items"].as_array().unwrap();
    assert!(
        !items.is_empty() && items.iter().all(|i| i["repo"] == "acme/widget"),
        "{body}"
    );
    let warnings = body["warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 1, "{body}");
    assert_eq!(warnings[0]["repo"], "acme/gadget");

    let out = env.vett().args(["list", "prs"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(stderr.matches("warning:").count(), 1, "{stderr}");
    assert!(stderr.contains("acme/gadget"), "{stderr}");
}

#[test]
fn gh_auth_failure_exits_5() {
    let env = Env::new();
    env.fail_gh(
        "acme/widget",
        "To get started with GitHub CLI, please run:  gh auth login",
    );
    let (code, body) = env.json(&["list", "prs", "--current"]);
    assert_eq!(code, 5, "{body}");
    assert_eq!(body["error"]["code"], "auth");
    assert_eq!(body["error"]["hint"], "run `gh auth login`");
}

#[test]
fn gh_rate_limit_exits_7() {
    let env = Env::new();
    env.fail_gh(
        "acme/widget",
        "GraphQL: API rate limit exceeded for user ID 1.",
    );
    let (code, body) = env.json(&["list", "issues", "--current"]);
    assert_eq!(code, 7, "{body}");
    assert_eq!(body["error"]["code"], "rate_limited");
}

#[test]
fn project_remove_unregisters_by_name() {
    let env = Env::new();
    env.vett().args(["project", "add"]).assert().success();
    let (code, removed) = env.json(&["project", "remove", "widget"]);
    assert_eq!(code, 0, "{removed}");
    assert_eq!(removed["name"], "widget");
    assert_eq!(removed["repo"], "acme/widget");
    let (_, projects) = env.json(&["project", "list"]);
    assert_eq!(projects.as_array().unwrap().len(), 0, "{projects}");

    let (code, body) = env.json(&["project", "remove", "widget"]);
    assert_eq!(code, 3, "{body}");
    assert_eq!(body["error"]["code"], "not_found");
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let out = StdCommand::new("git")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn task_new_creates_branch_and_worktree() {
    let env = Env::new();
    let (code, task) = env.json(&["task", "new", "Fix login", "--owns", "src/**"]);
    assert_eq!(code, 0, "{task}");
    assert_eq!(task["slug"], "fix-login");
    assert_eq!(task["project"], "widget");
    let wt = PathBuf::from(task["worktree"].as_str().unwrap());
    assert!(wt.join("README.md").exists(), "{}", wt.display());
    assert!(wt.starts_with(std::fs::canonicalize(env.home.path()).unwrap()));
    assert_eq!(
        git_stdout(&wt, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
        "fix/login"
    );

    let (_, listed) = env.json(&["list", "worktrees"]);
    let managed: Vec<&Value> = listed["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|w| w["managed"] == true)
        .collect();
    assert_eq!(managed.len(), 1, "{listed}");

    let out = env.vett().args(["task", "list"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("fix-login") && text.contains("planned"),
        "{text}"
    );

    let (code, shown) = env.json(&["task", "show", "fix-login"]);
    assert_eq!(code, 0);
    assert_eq!(shown["id"], task["id"]);

    let (code, path) = env.json(&["task", "path", "fix-login"]);
    assert_eq!(code, 0, "{path}");
    assert_eq!(path["path"], shown["worktree"]);
    let out = env
        .vett()
        .args(["task", "path", "fix-login"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim_end(),
        shown["worktree"].as_str().unwrap()
    );
}

#[test]
fn task_prune_removes_worktrees_of_abandoned_tasks() {
    let env = Env::new();
    let (_, clean) = env.json(&["task", "new", "clean"]);
    let (_, dirty) = env.json(&["task", "new", "dirty"]);
    let (_, live) = env.json(&["task", "new", "live"]);
    env.json(&["task", "abandon", "clean"]);
    env.json(&["task", "abandon", "dirty"]);
    let dirty_wt = std::path::PathBuf::from(dirty["worktree"].as_str().unwrap());
    std::fs::write(dirty_wt.join("README.md"), "changed\n").unwrap();

    let (code, doc) = env.json(&["task", "prune", "--dry-run"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["results"].as_array().unwrap().len(), 2, "{doc}");
    assert!(dirty_wt.exists());

    let (code, doc) = env.json(&["task", "prune"]);
    assert_eq!(code, 4, "{doc}");
    let outcome = |slug: &str| {
        doc["results"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["task"] == slug)
            .unwrap()["outcome"]
            .clone()
    };
    assert_eq!(outcome("clean"), "removed");
    assert_eq!(outcome("dirty"), "kept");
    assert!(!std::path::Path::new(clean["worktree"].as_str().unwrap()).exists());
    assert!(dirty_wt.exists());
    assert!(std::path::Path::new(live["worktree"].as_str().unwrap()).exists());

    let (code, doc) = env.json(&["task", "prune", "--force"]);
    assert_eq!(code, 0, "{doc}");
    assert!(!dirty_wt.exists());
    let (code, doc) = env.json(&["task", "path", "dirty"]);
    assert_eq!(
        (code, &doc["error"]["code"]),
        (3, &serde_json::json!("not_found")),
        "{doc}"
    );
    let (code, doc) = env.json(&["task", "prune"]);
    assert_eq!((code, doc["results"].as_array().unwrap().len()), (0, 0));
    // Branches are kept.
    let branches = git_stdout(&env.repo, &["branch", "--list", "*/*"]);
    assert_eq!(branches.lines().count(), 3, "{branches}");
}

#[test]
fn duplicate_task_is_refused_and_leaves_nothing() {
    let env = Env::new();
    git(&env.repo, &["branch", "feat/taken"]);
    let (code, body) = env.json(&["task", "new", "taken"]);
    assert_eq!(code, 4, "{body}");
    assert_eq!(body["error"]["code"], "conflict");
    assert!(body["error"]["hint"].is_string(), "{body}");
    let (_, tasks) = env.json(&["task", "list"]);
    assert_eq!(tasks.as_array().unwrap().len(), 0);
    assert!(!env.home.path().join("data/worktrees/widget/taken").exists());

    env.json(&["task", "new", "fresh"]);
    let (code, again) = env.json(&["task", "new", "Fresh!"]);
    assert_eq!(code, 4, "{again}");
    assert!(again["error"]["hint"].is_string(), "{again}");
    // Exactly one task row, one task branch besides the pre-existing one, one extra worktree.
    let (_, tasks) = env.json(&["task", "list"]);
    assert_eq!(tasks.as_array().unwrap().len(), 1, "{tasks}");
    let branches = git_stdout(&env.repo, &["branch", "--list", "*/*"]);
    assert_eq!(branches.lines().count(), 2, "{branches}");
    let worktrees = git_stdout(&env.repo, &["worktree", "list", "--porcelain"]);
    assert_eq!(worktrees.matches("worktree ").count(), 2, "{worktrees}");
}

#[test]
fn abandon_can_remove_the_worktree_but_keeps_the_branch() {
    let env = Env::new();
    let (_, task) = env.json(&["task", "new", "scratch"]);
    let wt = PathBuf::from(task["worktree"].as_str().unwrap());
    std::fs::write(wt.join("wip.txt"), "work in progress\n").unwrap();

    let (code, refused) = env.json(&["task", "abandon", "scratch", "--remove-worktree"]);
    assert_eq!(code, 4, "{refused}");
    assert!(
        refused["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("--force")
    );
    assert!(wt.exists());

    let (code, done) = env.json(&["task", "abandon", "scratch", "--remove-worktree", "--force"]);
    assert_eq!(code, 0, "{done}");
    assert_eq!(done["status"], "abandoned");
    assert!(!wt.exists());
    assert!(git_stdout(&env.repo, &["branch", "--list", "feat/scratch"]).contains("feat/scratch"));
}

#[test]
fn task_outside_a_project_exits_3() {
    let env = Env::new();
    let outside = env.home.path().join("user");
    let out = env
        .vett()
        .current_dir(&outside)
        .args(["--json", "task", "new", "x"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
}

impl Env {
    fn write_config(&self, text: &str) {
        let dir = self.home.path().join("config");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.toml"), text).unwrap();
    }
}

fn ts(v: &Value) -> jiff::Timestamp {
    v.as_str().unwrap().parse().unwrap()
}

#[test]
fn build_run_streams_output_and_reports_failure() {
    let env = Env::new();
    env.vett().args(["project", "add"]).assert().success();
    let out = env
        .vett()
        .args([
            "build",
            "run",
            "--",
            "echo hello from the build; printf 'no newline'",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(stdout, "hello from the build\nno newline");

    let (code, body) = env.json(&["build", "run", "--", "echo failing; exit 3"]);
    assert_eq!(code, 10, "{body}");
    assert_eq!(body["error"]["code"], "build_failed");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("exit code 3"),
        "{body}"
    );
    assert!(
        body["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("vett build log"),
        "{body}"
    );

    let (code, ok) = env.json(&["build", "run", "--", "true"]);
    assert_eq!(code, 0, "{ok}");
    assert_eq!(ok["state"], "succeeded");
    assert_eq!(ok["project"], "widget");

    let (_, all) = env.json(&["build", "list", "--all"]);
    assert_eq!(all.as_array().unwrap().len(), 3, "{all}");
    let failed = &all.as_array().unwrap()[1];
    let log = env
        .vett()
        .args(["build", "log", failed["short_id"].as_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(log.stdout).unwrap(), "failing\n");
}

/// `vett build rerun` queues the same command in the same place and reports like `build run`.
#[test]
fn build_rerun_repeats_a_build() {
    let env = Env::new();
    env.vett().args(["project", "add"]).assert().success();
    let (code, first) = env.json(&["build", "run", "--", "echo again"]);
    assert_eq!(code, 0, "{first}");
    let id = first["short_id"].as_str().unwrap();

    let (code, second) = env.json(&["build", "rerun", id]);
    assert_eq!(code, 0, "{second}");
    assert_ne!(second["id"], first["id"]);
    for field in ["command", "cwd", "priority", "target", "project"] {
        assert_eq!(second[field], first[field], "{field}: {second}");
    }
    let log = env
        .vett()
        .args(["build", "log", second["short_id"].as_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(log.stdout).unwrap(), "again\n");

    let (code, failed) = env.json(&["build", "run", "--", "exit 4"]);
    assert_eq!(code, 10, "{failed}");
    let (_, all) = env.json(&["build", "list", "--all"]);
    let failed_id = all[0]["short_id"].as_str().unwrap().to_string();
    let (code, again) = env.json(&["build", "rerun", &failed_id]);
    assert_eq!(code, 10, "{again}");
    assert_eq!(again["error"]["code"], "build_failed");

    let (code, queued) = env.json(&["build", "rerun", "--detach", id]);
    assert_eq!(code, 0, "{queued}");
    assert!(queued["state"].is_string(), "{queued}");

    let (code, missing) = env.json(&["build", "rerun", "nope-nope"]);
    assert_ne!(code, 0, "{missing}");

    let (code, mine) = env.json(&["build", "list", "--all", "--project", "widget"]);
    assert_eq!(code, 0, "{mine}");
    assert!(mine.as_array().unwrap().len() >= 4, "{mine}");
    let (code, none) = env.json(&["build", "list", "--all", "--project", "nope"]);
    assert_eq!(code, 3, "{none}");
}

/// `vett build wait` follows a detached build and exits with its outcome.
#[test]
fn build_wait_follows_a_detached_build() {
    let env = Env::new();
    env.vett().args(["project", "add"]).assert().success();
    let (code, queued) = env.json(&["build", "run", "--detach", "--", "sleep 0.5; echo late"]);
    assert_eq!(code, 0, "{queued}");
    let id = queued["short_id"].as_str().unwrap();
    let out = env.vett().args(["build", "wait", id]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stdout).unwrap(), "late\n");

    let (_, failing) = env.json(&["build", "run", "--detach", "--", "sleep 0.5; exit 3"]);
    let (code, doc) = env.json(&["build", "wait", failing["short_id"].as_str().unwrap()]);
    assert_eq!(code, 10, "{doc}");
    assert_eq!(doc["error"]["code"], "build_failed");
    // Waiting on a finished build reports it at once.
    let (code, done) = env.json(&["build", "wait", id]);
    assert_eq!(code, 0, "{done}");
    assert_eq!(done["state"], "succeeded");
}

/// `vett build log --json` prints exactly one JSON document, with or without --follow.
#[test]
fn build_log_json_is_one_document() {
    let env = Env::new();
    env.vett().args(["project", "add"]).assert().success();
    let (code, job) = env.json(&["build", "run", "--", "echo one; printf two"]);
    assert_eq!(code, 0, "{job}");
    let id = job["short_id"].as_str().unwrap();

    let (code, doc) = env.json(&["build", "log", id]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"], "one\ntwo");
    assert_eq!(doc["next_offset"], 7);
    assert_eq!(doc["build"]["id"], job["id"]);

    // --follow on a build that is still running collects until it ends.
    let (code, queued) = env.json(&["build", "run", "--detach", "--", "sleep 1; echo late"]);
    assert_eq!(code, 0, "{queued}");
    let (code, doc) = env.json(&[
        "build",
        "log",
        "--follow",
        queued["short_id"].as_str().unwrap(),
    ]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["data"], "late\n");
    assert_eq!(doc["next_offset"], 5);
    assert_eq!(doc["build"]["state"], "succeeded");
}

#[test]
fn two_builds_share_one_slot() {
    let env = Env::new();
    env.write_config("[builds]\nmax_concurrent = 1\n");
    env.vett().args(["daemon", "--detach"]).assert().success();
    let spawn = || {
        ChildGuard(
            env.std_trd()
                .args(["--json", "build", "run", "--", "sleep 1; echo done"])
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    };
    let (a, b) = (spawn(), spawn());
    let mut waited = false;
    for mut child in [a, b] {
        let mut stderr = String::new();
        std::io::Read::read_to_string(child.0.stderr.as_mut().unwrap(), &mut stderr).unwrap();
        assert_eq!(child.0.wait().unwrap().code(), Some(0), "{stderr}");
        waited |= stderr.contains("is waiting");
    }
    assert!(waited, "neither build reported waiting for the slot");
    let (_, all) = env.json(&["build", "list", "--all"]);
    let mut jobs: Vec<&Value> = all.as_array().unwrap().iter().collect();
    jobs.sort_by_key(|j| ts(&j["started_at"]));
    assert_eq!(jobs.len(), 2);
    assert!(
        ts(&jobs[1]["started_at"]) >= ts(&jobs[0]["finished_at"]),
        "builds overlapped: {all}"
    );
}

#[test]
fn ctrl_c_cancels_the_build() {
    let env = Env::new();
    let marker = env.home.path().join("started");
    let cmd = format!("touch {}; sleep 300", marker.display());
    let said = env.home.path().join("said");
    let mut child = ChildGuard(
        env.std_trd()
            .args(["build", "run", "--", &cmd])
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&said).unwrap())
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(20);
    while !marker.exists() {
        assert!(
            Instant::now() < deadline,
            "build never started: {:?} {}\n{:?}",
            child.0.try_wait(),
            std::fs::read_to_string(&said).unwrap(),
            env.json(&["build", "list", "--all"]),
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let killed = StdCommand::new("kill")
        .args(["-INT", &child.0.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "vett did not exit"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(130));
    let (_, all) = env.json(&["build", "list", "--all"]);
    assert_eq!(all[0]["state"], "cancelled", "{all}");
    assert_eq!(all[0]["reason"], "interrupted", "{all}");
}

#[test]
fn build_cancel_and_unknown_ids() {
    let env = Env::new();
    let (code, queued) = env.json(&["build", "run", "--detach", "--", "sleep 300"]);
    assert_eq!(code, 0, "{queued}");
    let short = queued["short_id"].as_str().unwrap().to_string();
    let (code, cancelled) = env.json(&["build", "cancel", &short]);
    assert_eq!(code, 0, "{cancelled}");
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let (_, job) = env.json(&["build", "list", "--all"]);
        if job[0]["state"] == "cancelled" {
            break;
        }
        assert!(Instant::now() < deadline, "{job}");
        std::thread::sleep(Duration::from_millis(100));
    }
    let (code, body) = env.json(&["build", "cancel", "ffffffff"]);
    assert_eq!(code, 3, "{body}");
    let (code, body) = env.json(&["build", "cancel", "abc"]);
    assert_eq!(code, 2, "{body}");
}

/// A fake `kitty` that records its working directory and arguments (NUL-separated) instead of
/// opening a window, configured as `[terminal] command`.
fn fake_terminal(env: &Env) -> PathBuf {
    let dir = env.home.path().join("term");
    std::fs::create_dir_all(&dir).unwrap();
    let kitty = dir.join("kitty");
    let record = dir.join("argv");
    std::fs::write(
        &kitty,
        format!(
            "#!/bin/sh\n{{ printf '%s\\0' \"$PWD\" \"$@\"; }} > '{}.tmp' && mv '{0}.tmp' '{0}'\n",
            record.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&kitty, std::fs::Permissions::from_mode(0o755)).unwrap();
    // The window never runs it, but it must be there to open one.
    write_executable(&env.bin.join("claude"), "#!/bin/sh\n");
    let config = env.home.path().join("config");
    std::fs::create_dir_all(&config).unwrap();
    std::fs::write(
        config.join("config.toml"),
        format!("[terminal]\ncommand = \"{}\"\n", kitty.display()),
    )
    .unwrap();
    record
}

/// The command the fake terminal was given. An agent's window shows its session in the daemon:
/// the agent's own command then stands for that.
fn recorded_argv(env: &Env, record: &Path) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !record.exists() {
        assert!(Instant::now() < deadline, "the fake terminal never ran");
        std::thread::sleep(Duration::from_millis(20));
    }
    let bytes = std::fs::read(record).unwrap();
    std::fs::remove_file(record).unwrap();
    let mut argv: Vec<String> = bytes
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect();
    let Some(at) = argv.windows(2).position(|w| w == ["session", "attach"]) else {
        return argv;
    };
    let (code, sessions) = env.json(&["session", "list"]);
    assert_eq!(code, 0, "{sessions}");
    let shown = |s: &&Value| s["id"] == argv[at + 2].as_str();
    let session = sessions.as_array().unwrap().iter().find(shown).unwrap();
    let command = session["command"].as_array().unwrap().iter();
    let command: Vec<String> = command.map(|a| a.as_str().unwrap().into()).collect();
    argv.splice(at - 1.., command);
    // Every task's session is told so; the tests compare the rest.
    if let Some(at) = argv.iter().position(|a| a == "--append-system-prompt") {
        let note: Vec<String> = argv.drain(at..at + 2).collect();
        let task = argv.iter().find_map(|a| a.strip_prefix("VETT_TASK="));
        let named = format!("the vett task `{}`", task.unwrap());
        assert!(note[1].contains(&named), "{note:?}");
    }
    argv
}

#[test]
fn task_launch_opens_claude_in_the_configured_terminal() {
    let env = Env::new();
    let record = fake_terminal(&env);
    let (code, task) = env.json(&["task", "new", "Fix login"]);
    assert_eq!(code, 0, "{task}");
    let worktree = task["worktree"].as_str().unwrap().to_string();
    let hostile = "fix @README.md and @nope.rs; $(touch pwned) 'q' \"d\"";
    let (code, launched) = env.json(&[
        "task",
        "launch",
        "fix-login",
        "-p",
        hostile,
        "--file",
        "README.md",
        "--mode",
        "plan",
        "--effort",
        "high",
        "--yes",
    ]);
    assert_eq!(code, 0, "{launched}");
    assert_eq!(launched["terminal"], "kitty");
    assert_eq!(launched["mode"], "plan");
    assert_eq!(
        launched["files"],
        serde_json::json!([format!("@{}", env.repo.join("README.md").display())])
    );
    let warnings = launched["warnings"].to_string();
    assert!(warnings.contains("@nope.rs"), "{warnings}");
    assert!(!warnings.contains("README"), "{warnings}");

    let argv = recorded_argv(&env, &record);
    assert_eq!(argv[0], worktree, "the terminal runs in the worktree");
    let expected_prompt = format!("{hostile}\n\n@{}", env.repo.join("README.md").display());
    assert_eq!(
        argv[1..],
        [
            "--title",
            "vett: fix-login",
            "--directory",
            &worktree,
            "--",
            "env",
            "VETT_TASK=fix-login",
            "claude",
            "--permission-mode",
            "plan",
            "--effort",
            "high",
            "--add-dir",
            &env.repo.display().to_string(),
            "--prefill",
            &expected_prompt,
        ]
    );
    assert!(!Path::new(&worktree).join("pwned").exists());
    assert!(!env.repo.join("pwned").exists());

    // Without a terminal: --yes is required, and is not enough for bypass.
    let (code, err) = env.json(&["task", "launch", "fix-login", "-p", "x"]);
    assert_eq!(code, 2, "{err}");
    assert!(err["error"]["message"].as_str().unwrap().contains("--yes"));
    let (code, err) = env.json(&[
        "task",
        "launch",
        "fix-login",
        "-p",
        "x",
        "--mode",
        "bypassPermissions",
        "--yes",
    ]);
    assert_eq!(code, 2, "{err}");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--i-understand-bypass")
    );
    let (code, ok) = env.json(&[
        "task",
        "launch",
        "fix-login",
        "--mode",
        "bypassPermissions",
        "--yes",
        "--i-understand-bypass",
    ]);
    assert_eq!(code, 0, "{ok}");
    let argv = recorded_argv(&env, &record);
    assert_eq!(
        argv[6..],
        [
            "env",
            "VETT_TASK=fix-login",
            "claude",
            "--dangerously-skip-permissions"
        ]
    );
}

/// `vett session attach` in a terminal of its own.
struct Attached {
    master: Box<dyn portable_pty::MasterPty + Send>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    seen: std::sync::Arc<std::sync::Mutex<String>>,
}

impl Attached {
    fn to(env: &Env, id: &str) -> Self {
        use std::io::Read;
        let pair = portable_pty::native_pty_system()
            .openpty(portable_pty::PtySize::default())
            .unwrap();
        let mut cmd = portable_pty::CommandBuilder::new(env.vett().get_program());
        cmd.args(["session", "attach", id]);
        for (k, v) in env.vett().get_envs() {
            match v {
                Some(v) => cmd.env(k, v),
                None => cmd.env_remove(k),
            }
        }
        let child = pair.slave.spawn_command(cmd).unwrap();
        let mut from = pair.master.try_clone_reader().unwrap();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let to = seen.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = from.read(&mut buf) {
                let text = String::from_utf8_lossy(&buf[..n]);
                to.lock().unwrap().push_str(&text);
            }
        });
        Self {
            master: pair.master,
            child,
            seen,
        }
    }

    fn until(&self, text: &str) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !self.seen.lock().unwrap().contains(text) {
            let seen = self.seen.lock().unwrap().clone();
            assert!(Instant::now() < deadline, "no {text:?} in {seen:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[test]
fn an_agent_goes_on_in_the_daemon_when_its_window_closes() {
    use std::io::Write;
    let env = Env::new();
    fake_terminal(&env);
    let script =
        "#!/bin/sh\necho \"at work on $VETT_TASK\"\nwhile read l; do echo \"got $l\"; done\n";
    write_executable(&env.bin.join("claude"), script);
    let (code, launched) = env.json(&["task", "new", "Fix login", "--launch", "--yes"]);
    assert_eq!(code, 0, "{launched}");
    let id = launched["launch"]["session"].as_str().unwrap();

    let mut first = Attached::to(&env, id);
    first.until("at work on fix-login");
    // Its window closes: the terminal hangs up on it, which is what `kill` sends.
    first.child.kill().unwrap();
    let sessions = || env.json(&["session", "list"]).1;
    let deadline = Instant::now() + Duration::from_secs(10);
    while sessions()[0]["attached"] != 0 {
        assert!(Instant::now() < deadline, "{}", sessions());
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(sessions()[0]["state"], "running");

    // It would end with the daemon, which therefore stays.
    for stop in [&["daemon", "stop"][..], &["daemon", "restart"], &["stop"]] {
        let (code, err) = env.json(stop);
        assert_ne!(code, 0, "{err}");
        let why = err["error"]["message"].as_str().unwrap();
        assert!(why.contains("fix-login"), "{why}");
    }

    let mut again = Attached::to(&env, "fix-login");
    again.until("at work on fix-login");
    let mut keys = again.master.take_writer().unwrap();
    keys.write_all(b"hello\r").unwrap();
    again.until("got hello");
    keys.write_all(b"\x1c").unwrap();
    again.until("fix-login goes on");
    assert!(again.child.wait().unwrap().success());

    let (code, stopped) = env.json(&["session", "stop", id]);
    assert_eq!(code, 0, "{stopped}");
    let deadline = Instant::now() + Duration::from_secs(10);
    while sessions()[0]["state"] == "running" {
        assert!(Instant::now() < deadline, "{}", sessions());
        std::thread::sleep(Duration::from_millis(50));
    }
    let (code, out) = env.json(&["daemon", "stop"]);
    assert_eq!(code, 0, "{out}");
}

#[test]
fn task_new_launch_and_terminal_errors() {
    let env = Env::new();
    let record = fake_terminal(&env);
    let (code, launched) = env.json(&["task", "new", "Quick fix", "--launch", "-p", "go", "--yes"]);
    assert_eq!(code, 0, "{launched}");
    // One document: the created task, with the launch result under `launch`.
    assert_eq!(launched["slug"], "quick-fix");
    assert!(launched["branch"].is_string(), "{launched}");
    assert!(launched["base"].is_string(), "{launched}");
    assert_eq!(launched["launch"]["task"], "quick-fix");
    assert!(launched["launch"]["pid"].is_u64(), "{launched}");
    assert_eq!(launched["launch"]["worktree"], launched["worktree"]);
    let argv = recorded_argv(&env, &record);
    assert_eq!(argv.last().unwrap(), "go");
    assert_eq!(
        argv[argv.len() - 3..argv.len() - 1],
        ["claude", "--prefill"]
    );

    let (code, err) = env.json(&["task", "new", "other", "-p", "go"]);
    assert_eq!(code, 2, "{err}");
    assert!(
        err["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--launch")
    );

    // The daemon migrated the config.toml written above.
    std::fs::remove_file(env.home.path().join("config/config.ron")).unwrap();
    let out = env
        .vett()
        .env("TERMINAL", "st")
        .args(["--json", "task", "launch", "quick-fix", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(5));
    let err: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(err["error"]["message"].as_str().unwrap().contains("st"));
    assert!(
        err["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("terminal: (command")
    );
}

impl Env {
    /// A fake `claude` on PATH that picks `base`, and a remote branch `release` for it to
    /// pick.
    fn fake_advisor(&self, base: &str) {
        let script = format!(
            "#!/bin/sh\ncat > /dev/null\nprintf '%s' '{{\"is_error\":false,\"structured_output\":{{\"base\":\"{base}\",\"reason\":\"the linked PR targets it\"}}}}'\n"
        );
        let tmp = self.bin.join(".claude.tmp");
        std::fs::write(&tmp, script).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&tmp, self.bin.join("claude")).unwrap();
        git(
            &self.repo,
            &["update-ref", "refs/remotes/origin/release", "HEAD"],
        );
    }
}

#[test]
fn task_new_base_auto_with_yes_uses_the_suggestion() {
    let env = Env::new();
    env.fake_advisor("release");
    let (code, task) = env.json(&["task", "new", "Fix login", "--base", "auto", "--yes"]);
    assert_eq!(code, 0, "{task}");
    assert_eq!(task["base"], "release");
    assert_eq!(
        task["suggested_base"],
        serde_json::json!({
            "base": "release",
            "reason": "the linked PR targets it",
            "default_branch": "main"
        })
    );
    let worktree = PathBuf::from(task["worktree"].as_str().unwrap());
    assert!(worktree.join("README.md").exists());

    let out = env
        .vett()
        .args(["task", "new", "Other", "--base", "auto", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("suggested base: release (the linked PR targets it)"),
        "{text}"
    );
}

#[test]
fn task_new_base_auto_without_a_terminal_or_yes_refuses() {
    let env = Env::new();
    env.fake_advisor("release");
    let (code, body) = env.json(&["task", "new", "Fix login", "--base", "auto"]);
    assert_eq!(code, 4, "{body}");
    assert!(
        body["error"]["hint"].as_str().unwrap().contains("--yes"),
        "{body}"
    );
    let (_, tasks) = env.json(&["task", "list"]);
    assert_eq!(tasks.as_array().unwrap().len(), 0, "nothing was created");

    // --issue needs --base auto.
    let (code, _) = env.json(&["task", "new", "x", "--issue", "4"]);
    assert_eq!(code, 2);
}

#[test]
fn task_new_base_auto_falls_back_to_the_default_for_an_unknown_pick() {
    let env = Env::new();
    env.fake_advisor("no-such-branch");
    let (code, task) = env.json(&["task", "new", "Fix login", "--base", "auto", "--yes"]);
    assert_eq!(code, 0, "{task}");
    assert_eq!(task["base"], "main");
    let reason = task["suggested_base"]["reason"].as_str().unwrap();
    assert!(reason.contains("not a known branch"), "{reason}");
}

#[test]
fn task_new_base_auto_works_with_launch() {
    let env = Env::new();
    let _record = fake_terminal(&env);
    env.fake_advisor("release");
    let (code, launched) = env.json(&[
        "task",
        "new",
        "Fix login",
        "--base",
        "auto",
        "--yes",
        "--launch",
        "-p",
        "go",
    ]);
    assert_eq!(code, 0, "{launched}");
    assert_eq!(launched["slug"], "fix-login");
    assert_eq!(launched["base"], "release");
    assert_eq!(launched["launch"]["task"], "fix-login");
    assert_eq!(launched["suggested_base"]["base"], "release");
    let (_, task) = env.json(&["task", "show", "fix-login"]);
    assert_eq!(task["base"], "release");
}

#[test]
fn task_launch_uses_the_launch_profile_and_context_files_and_flags_win() {
    let env = Env::new();
    let record = fake_terminal(&env);
    let (code, task) = env.json(&["task", "new", "Fix login"]);
    assert_eq!(code, 0, "{task}");
    for (key, value) in [
        ("agent.launch.model", "opus"),
        ("agent.launch.effort", "high"),
        ("agent.launch.permission_mode", "plan"),
        ("context.launch", "README.md"),
    ] {
        let (code, set) = env.json(&["config", "set", key, value, "--project", "widget"]);
        assert_eq!(code, 0, "{key}: {set}");
    }
    let (code, launched) = env.json(&["task", "launch", "fix-login", "-p", "go", "--yes"]);
    assert_eq!(code, 0, "{launched}");
    assert_eq!(
        (&launched["mode"], &launched["effort"], &launched["model"]),
        (&json!("plan"), &json!("high"), &json!("opus"))
    );
    assert_eq!(launched["files"], json!(["@README.md"]));
    let argv = recorded_argv(&env, &record);
    let claude = argv.iter().position(|a| a == "claude").unwrap();
    assert_eq!(
        argv[claude..],
        [
            "claude",
            "--permission-mode",
            "plan",
            "--effort",
            "high",
            "--model",
            "opus",
            "--prefill",
            "go\n\n@README.md",
        ]
    );

    let _ = std::fs::remove_file(&record);
    let (code, launched) = env.json(&[
        "task",
        "launch",
        "fix-login",
        "-p",
        "go",
        "--model",
        "sonnet",
        "--effort",
        "low",
        "--mode",
        "default",
        "--no-context",
        "--yes",
    ]);
    assert_eq!(code, 0, "{launched}");
    assert_eq!(launched["files"], json!([]));
    let argv = recorded_argv(&env, &record);
    let claude = argv.iter().position(|a| a == "claude").unwrap();
    assert_eq!(
        argv[claude..],
        [
            "claude",
            "--effort",
            "low",
            "--model",
            "sonnet",
            "--prefill",
            "go"
        ]
    );
}

#[test]
fn task_new_dry_run_selection_creates_nothing() {
    let env = Env::new();
    let (code, preview) = env.json(&[
        "task",
        "new",
        "Fix login",
        "--launch",
        "--dry-run-selection",
        "--model",
        "opus",
    ]);
    assert_eq!(code, 0, "{preview}");
    assert_eq!(preview["model"], "opus", "{preview}");
    let (_, tasks) = env.json(&["task", "list"]);
    assert_eq!(tasks, serde_json::json!([]), "{tasks}");
    let (_, listed) = env.json(&["list", "worktrees"]);
    assert!(
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|w| w["managed"] != true),
        "{listed}"
    );
}

#[test]
fn task_launch_runs_as_the_task_profile_with_its_persona_and_context() {
    let env = Env::new();
    let record = fake_terminal(&env);
    let (code, task) = env.json(&["task", "new", "Fix login"]);
    assert_eq!(code, 0, "{task}");
    std::fs::create_dir_all(env.repo.join(".vett/profiles")).unwrap();
    std::fs::create_dir_all(env.repo.join(".claude/agents")).unwrap();
    std::fs::write(
        env.repo.join(".vett/profiles/fast.toml"),
        "model = \"haiku\"\neffort = \"low\"\npermission_mode = \"plan\"\n\
         persona = \".claude/agents/terse.md\"\ncontext = [\"README.md\"]\n",
    )
    .unwrap();
    std::fs::write(env.repo.join(".claude/agents/terse.md"), "Be terse.").unwrap();
    let (code, set) = env.json(&[
        "config",
        "set",
        "profile.task",
        "fast",
        "--project",
        "widget",
    ]);
    assert_eq!(code, 0, "{set}");

    let (code, launched) = env.json(&["task", "launch", "fix-login", "-p", "go", "--yes"]);
    assert_eq!(code, 0, "{launched}");
    assert_eq!(launched["mode"], "plan");
    let argv = recorded_argv(&env, &record);
    let claude = argv.iter().position(|a| a == "claude").unwrap();
    assert_eq!(
        argv[claude..],
        [
            "claude",
            "--permission-mode",
            "plan",
            "--effort",
            "low",
            "--model",
            "haiku",
            "--prefill",
            "## Persona\n\nBe terse.\n\ngo\n\n@README.md",
        ]
    );

    // A flag wins; bypass still needs its confirmation.
    let (code, err) = env.json(&[
        "task",
        "launch",
        "fix-login",
        "-p",
        "go",
        "--mode",
        "bypassPermissions",
        "--yes",
    ]);
    assert_eq!(code, 2, "{err}");
    let (code, launched) = env.json(&[
        "task",
        "launch",
        "fix-login",
        "-p",
        "go @README.md",
        "--model",
        "opus",
        "--no-context",
        "--yes",
    ]);
    assert_eq!(code, 0, "{launched}");
    let argv = recorded_argv(&env, &record);
    let claude = argv.iter().position(|a| a == "claude").unwrap();
    assert_eq!(argv[claude + 6], "opus");
    assert_eq!(
        argv.last().unwrap(),
        "## Persona\n\nBe terse.\n\ngo @README.md"
    );
}

impl Env {
    /// A fake `claude` on PATH that drafts `{title, body}` and records its stdin.
    fn fake_writer(&self) {
        let log = self.bin.join("claude.stdin");
        let script = format!(
            "#!/bin/sh\ncat > '{}'\nprintf '%s' '{{\"is_error\":false,\"structured_output\":{{\"title\":\"Agent title\",\"body\":\"Agent body\"}}}}'\n",
            log.display()
        );
        let tmp = self.bin.join(".claude.tmp");
        std::fs::write(&tmp, script).unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::rename(&tmp, self.bin.join("claude")).unwrap();
    }

    /// Pushes to github.com/acme/widget land in a local bare repository.
    fn bare_remote(&self) -> PathBuf {
        let bare = self.home.path().join("remote.git");
        git(
            self.home.path(),
            &["init", "-q", "--bare", bare.to_str().unwrap()],
        );
        let config = format!(
            "[url \"{}\"]\n\tpushInsteadOf = https://github.com/acme/widget.git\n[user]\n\tname = t\n\temail = t@example.com\n[commit]\n\tgpgsign = false\n",
            bare.display()
        );
        std::fs::write(self.home.path().join("user/.gitconfig"), config).unwrap();
        bare
    }

    fn created_log(&self) -> String {
        std::fs::read_to_string(self.bin.join("created.log")).unwrap_or_default()
    }
}

#[test]
fn pr_create_refuses_a_branch_without_commits_then_pushes_and_opens_it() {
    let env = Env::new();
    env.fake_writer();
    let bare = env.bare_remote();
    let (code, task) = env.json(&["task", "new", "Fix login"]);
    assert_eq!(code, 0, "{task}");
    let (code, err) = env.json(&["pr", "create", "fix-login", "--yes"]);
    assert_ne!(code, 0, "{err}");
    assert!(
        err["error"]["message"].as_str().unwrap().contains("ahead"),
        "{err}"
    );

    let worktree = PathBuf::from(task["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("a.txt"), "a\n").unwrap();
    git(&worktree, &["add", "."]);
    git(&worktree, &["commit", "-q", "-m", "Add a"]);
    // Its branch names it too, slash and all.
    let branch = task["branch"].as_str().unwrap();
    assert!(branch.contains('/'), "{branch}");
    let (code, created) = env.json(&["pr", "create", branch, "--draft", "--yes"]);
    assert_eq!(code, 0, "{created}");
    assert_eq!(created["number"], 7);
    assert_eq!(created["draft"], true);
    assert_eq!(created["task"]["pr_number"], 7);
    let log = env.created_log();
    assert!(log.contains("--title=Agent title"), "{log}");
    assert!(log.contains("--draft"), "{log}");
    assert!(log.contains("Agent body"), "{log}");
    let stdin = std::fs::read_to_string(env.bin.join("claude.stdin")).unwrap();
    assert!(stdin.contains("Add a"), "{stdin}");
    let pushed = StdCommand::new("git")
        .arg("-C")
        .arg(&bare)
        .args(["rev-parse", "--verify", "refs/heads/fix/login"])
        .output()
        .unwrap();
    assert!(pushed.status.success());
}

#[test]
fn pr_create_without_a_terminal_or_yes_is_refused() {
    let env = Env::new();
    let out = env
        .std_trd()
        .args(["pr", "create", "anything"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--yes"));
}

#[test]
fn issue_create_with_an_explicit_title_and_body_skips_the_agent() {
    let env = Env::new();
    let body = env.home.path().join("body.md");
    std::fs::write(&body, "It crashes on start.").unwrap();
    let (code, created) = env.json(&[
        "issue",
        "create",
        "--title",
        "Crash",
        "--body-file",
        body.to_str().unwrap(),
        "--yes",
    ]);
    assert_eq!(code, 0, "{created}");
    assert_eq!(created["number"], 8);
    assert_eq!(created["open_in_browser"], false);
    let log = env.created_log();
    assert!(log.contains("--title=Crash"), "{log}");
    assert!(log.contains("It crashes on start."), "{log}");
    assert!(!env.bin.join("claude.stdin").exists());
}

#[test]
fn issue_create_drafts_from_a_rough_description() {
    let env = Env::new();
    env.fake_writer();
    let (code, created) = env.json(&["issue", "create", "-p", "login breaks", "--yes"]);
    assert_eq!(code, 0, "{created}");
    assert_eq!(created["title"], "Agent title");
    let stdin = std::fs::read_to_string(env.bin.join("claude.stdin")).unwrap();
    assert!(stdin.contains("login breaks"), "{stdin}");
}

/// Keeping the machine awake uses `systemd-inhibit`, so it only exists on Linux.
#[cfg(target_os = "linux")]
#[test]
fn keep_awake_always_holds_an_inhibitor_and_status_says_so() {
    let env = Env::new();
    let (code, set) = env.json(&["config", "set", "power.keep_awake", "always"]);
    assert_eq!(code, 0, "{set}");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let status = loop {
        let (_, status) = env.json(&["status"]);
        if status["keep_awake"]["active"] == true || std::time::Instant::now() > deadline {
            break status;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    };
    assert_eq!(status["keep_awake"]["mode"], "always", "{status}");
    assert_eq!(status["keep_awake"]["active"], true, "{status}");
    let log = std::fs::read_to_string(env.bin.join("inhibit.log")).unwrap();
    assert!(
        log.starts_with("--what=sleep:idle --who=vett --why=vett daemon running"),
        "{log}"
    );
    let out = env.vett().args(["status"]).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("kept awake (always)"), "{text}");
    let (code, _) = env.json(&["config", "set", "power.keep_awake", "off"]);
    assert_eq!(code, 0);
}

#[test]
fn task_priority_is_set_shown_and_sorts_the_list() {
    let env = Env::new();
    let (code, a) = env.json(&["task", "new", "Docs"]);
    assert_eq!(code, 0, "{a}");
    assert_eq!(a["priority"], "normal");
    let (code, b) = env.json(&["task", "new", "Hotfix", "--priority", "urgent"]);
    assert_eq!(code, 0, "{b}");
    assert_eq!(b["priority"], "urgent");
    let (_, c) = env.json(&["task", "new", "Someday", "--priority", "low"]);
    assert_eq!(c["priority"], "low");

    let (_, listed) = env.json(&["task", "list"]);
    let order: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["slug"].as_str().unwrap())
        .collect();
    assert_eq!(order, ["hotfix", "docs", "someday"], "{listed}");
    let (_, created) = env.json(&["task", "list", "--sort", "created"]);
    assert_eq!(created[0]["slug"], "docs", "{created}");

    let (code, raised) = env.json(&["task", "priority", "someday", "high"]);
    assert_eq!(code, 0, "{raised}");
    assert_eq!(raised["priority"], "high");
    let (_, listed) = env.json(&["task", "list"]);
    assert_eq!(listed[1]["slug"], "someday", "{listed}");

    let out = env.vett().args(["task", "list"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("PRIORITY") && text.contains("urgent"),
        "{text}"
    );
    let out = env
        .vett()
        .args(["task", "priority", "docs", "soon"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "a usage error");
    let out = env
        .vett()
        .args(["task", "priority", "docs", "low"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("docs is now low"), "{text}");
}

#[test]
fn task_status_is_set_by_hand_and_synced_from_pull_requests() {
    let env = Env::new();
    let (code, t) = env.json(&["task", "new", "Docs"]);
    assert_eq!(code, 0, "{t}");
    assert_eq!(t["status"], "planned");
    let (code, t) = env.json(&["task", "status", "docs", "in-progress"]);
    assert_eq!(code, 0, "{t}");
    assert_eq!(t["status"], "in_progress");
    let out = env
        .vett()
        .args(["task", "status", "docs", "in_review"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("docs is now in_review"), "{text}");
    // Back is refused; abandoning has its own command.
    let (code, err) = env.json(&["task", "status", "docs", "claimed"]);
    assert_ne!(code, 0, "{err}");
    let out = env
        .vett()
        .args(["task", "status", "docs", "abandoned"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "a usage error");

    // The fixtures' only pull request (#5, head `fly`) is no task's.
    let (code, sync) = env.json(&["task", "sync"]);
    assert_eq!(code, 0, "{sync}");
    assert_eq!(sync, json!({"moved": [], "warnings": []}));
    let out = env.vett().args(["task", "sync"]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("No task moved."), "{text}");
}

#[test]
fn notify_test_goes_through_the_daemon_to_notify_send() {
    let env = Env::new();
    let (code, doc) = env.json(&["notify", "test"]);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc, json!({"sent": true, "enabled": false}));
    let log = env.bin.join("notify.log");
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(&log)
            && text.ends_with('\n')
        {
            assert!(
                text.starts_with("--app-name=vett|--urgency=normal|--expire-time=10000|"),
                "{text}"
            );
            assert!(text.contains("|--|vett: test notification|"), "{text}");
            let out = env.vett().args(["notify", "test"]).output().unwrap();
            assert!(String::from_utf8_lossy(&out.stdout).contains("notifications.enabled is off"));
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("notify-send was never run");
}

/// Runs the "remote" side on this machine; hosts named `down*` refuse connections.
const FAKE_SSH: &str = r#"#!/bin/sh
case "$*" in *" down"*) echo 'ssh: connect to host down: Connection refused' >&2; exit 255 ;; esac
while [ $# -gt 0 ]; do
  case "$1" in
    -o) shift 2 ;;
    -*) shift ;;
    *) break ;;
  esac
done
shift
[ "$1" = "--" ] && shift
exec sh -c "$*"
"#;

/// Copies like the two forms vett uses: `SRC/ HOST:DST/` and `-R HOST:BASE/./REL DEST/`.
const FAKE_RSYNC: &str = r#"#!/bin/sh
relative=no
files=""
while [ $# -gt 0 ]; do
  case "$1" in
    -e) shift 2; continue ;;
    -R) relative=yes ;;
    -*) ;;
    *) files="$files$(printf '%s' "$1" | sed 's/^[^/]*://')
" ;;
  esac
  shift
done
src=$(printf '%s' "$files" | sed -n 1p)
dst=$(printf '%s' "$files" | sed -n 2p)
if [ "$relative" = yes ]; then
  base=${src%%/./*}; rel=${src#*/./}
  mkdir -p "$dst/$(dirname "$rel")"; cp -RP "$base/$rel" "$dst/$rel"
else
  mkdir -p "$dst"; cp -RP "$src." "$dst"
fi
"#;

/// An env with fake `ssh` and `rsync`, the remotes `buildbox` and `flaky` (unreachable, falls
/// back to local), and the repository registered. Also returns the remote root.
fn remote_env() -> (Env, PathBuf) {
    let env = Env::new();
    for (name, body) in [("ssh", FAKE_SSH), ("rsync", FAKE_RSYNC)] {
        let p = env.bin.join(name);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let remote_root = env.home.path().join("remote");
    env.write_config(&format!(
        "[remote.buildbox]\nhost = \"builder@buildbox\"\nroot = \"{root}\"\n\n\
         [remote.flaky]\nhost = \"down\"\nroot = \"{root}\"\nfallback_local = true\n",
        root = remote_root.display()
    ));
    env.vett().args(["project", "add"]).assert().success();
    (env, remote_root)
}

#[test]
fn remote_builds_run_and_fetch() {
    let (env, remote_root) = remote_env();
    let (code, err) = env.json(&[
        "build", "run", "--remote", "buildbox", "--local", "--", "true",
    ]);
    assert_eq!(code, 2, "{err}");

    let (code, job) = env.json(&[
        "build",
        "run",
        "--remote",
        "buildbox",
        "--",
        "mkdir -p out && echo built > out/app && pwd",
    ]);
    assert_eq!(code, 0, "{job}");
    assert_eq!(job["state"], "succeeded");
    assert_eq!(
        (job["target"].as_str(), job["ran_on"].as_str()),
        (Some("remote:buildbox"), Some("remote:buildbox"))
    );
    let id = job["short_id"].as_str().unwrap();
    let log = env.vett().args(["build", "log", id]).output().unwrap();
    let ran_in = String::from_utf8(log.stdout).unwrap();
    assert!(
        ran_in.trim().starts_with(remote_root.to_str().unwrap()),
        "{ran_in}"
    );

    let dest = env.home.path().join("artifacts");
    std::fs::create_dir(&dest).unwrap();
    let (code, fetched) = env.json(&[
        "build",
        "fetch",
        id,
        "--destination",
        dest.to_str().unwrap(),
        "out/app",
    ]);
    assert_eq!(code, 0, "{fetched}");
    assert_eq!(fetched["paths"], json!(["out/app"]));
    assert_eq!(
        std::fs::read_to_string(dest.join("out/app")).unwrap(),
        "built\n"
    );

    // No destination: a usage error; an escaping path or a local build: invalid.
    let (code, _) = env.json(&["build", "fetch", id, "out/app"]);
    assert_eq!(code, 2);
    let (code, err) = env.json(&["build", "fetch", id, "-d", dest.to_str().unwrap(), "../x"]);
    assert_eq!(
        (code, err["error"]["code"].as_str()),
        (2, Some("invalid")),
        "{err}"
    );
    let (_, local) = env.json(&["build", "run", "--", "true"]);
    let (code, err) = env.json(&[
        "build",
        "fetch",
        local["short_id"].as_str().unwrap(),
        "-d",
        dest.to_str().unwrap(),
        "x",
    ]);
    assert_eq!(
        (code, err["error"]["code"].as_str()),
        (2, Some("invalid")),
        "{err}"
    );
}

#[test]
fn an_unreachable_remote_falls_back_and_says_so() {
    let (env, _) = remote_env();
    env.vett()
        .args(["build", "run", "--remote", "buildbox", "--", "true"])
        .assert()
        .success();
    // An unreachable host with `fallback_local` runs the build here and says so.
    let out = env
        .vett()
        .args(["build", "run", "--remote", "flaky", "--", "echo here"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(String::from_utf8_lossy(&out.stdout), "here\n");
    assert!(
        stderr.contains("ran locally") && stderr.contains("Connection refused"),
        "{stderr}"
    );
    let (_, all) = env.json(&["build", "list", "--all"]);
    let flaky = &all.as_array().unwrap()[0];
    assert_eq!(
        (flaky["target"].as_str(), flaky["ran_on"].as_str()),
        (Some("remote:flaky"), Some("local"))
    );
    let table = env
        .vett()
        .args(["build", "list", "--all"])
        .output()
        .unwrap();
    let table = String::from_utf8(table.stdout).unwrap();
    assert!(
        table.contains("remote:buildbox") && table.contains("remote:flaky (ran local)"),
        "{table}"
    );

    let (_, status) = env.json(&["status"]);
    let names: Vec<_> = status["remotes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["name"].clone())
        .collect();
    assert_eq!(names, vec![json!("buildbox"), json!("flaky")], "{status}");
}

#[test]
fn worktree_list_and_prune_dry_run() {
    let env = Env::new();
    // Registers the project.
    env.vett()
        .args(["list", "prs", "--current"])
        .assert()
        .success();
    let extra = env.repo.parent().unwrap().join("widget-extra");
    git(
        &env.repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "extra",
            extra.to_str().unwrap(),
        ],
    );

    let (code, body) = env.json(&["worktree", "list", "--current"]);
    assert_eq!(code, 0, "{body}");
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{body}");
    assert_eq!(items[0]["kind"], "main", "{body}");
    assert_eq!(items[1]["kind"], "other", "{body}");
    assert_eq!(items[1]["branch"], "extra", "{body}");
    assert_eq!(items[1]["missing"], false, "{body}");
    assert!(items[1]["agents"].as_array().unwrap().is_empty(), "{body}");

    let out = env
        .vett()
        .args(["worktree", "list", "--idle"])
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("AGENTS") && text.contains("idle") && text.contains("widget-extra"),
        "{text}"
    );

    let (code, report) = env.json(&["worktree", "prune", "--dry-run", "--current"]);
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        report["removed"],
        serde_json::json!([extra.display().to_string()]),
        "{report}"
    );
    assert!(extra.exists(), "a dry run removes nothing");

    let (code, report) = env.json(&["worktree", "prune", "--yes", "--current"]);
    assert_eq!(code, 0, "{report}");
    assert!(!extra.exists());
}

#[test]
#[allow(clippy::too_many_lines)]
fn worktree_suggested_prune_works_completely_offline() {
    let env = Env::new();
    let local = env.home.path().join("offline-repo");
    std::fs::create_dir_all(&local).unwrap();
    git(&local, &["init", "-q", "-b", "main"]);
    std::fs::write(local.join("README.md"), "init\n").unwrap();
    git(&local, &["add", "."]);
    git(&local, &["commit", "-q", "-m", "init"]);

    let (code, proj) = {
        let out = env
            .vett()
            .current_dir(&local)
            .args(["--json", "project", "add"])
            .output()
            .unwrap();
        (
            out.status.code(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        )
    };
    assert_eq!(code, Some(0), "{proj}");

    // Create two offline tasks in the local repo.
    let (code, t_merged) = {
        let out = env
            .vett()
            .current_dir(&local)
            .args(["--json", "task", "new", "Merged feature"])
            .output()
            .unwrap();
        (
            out.status.code(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        )
    };
    assert_eq!(code, Some(0), "{t_merged}");
    let wt_merged = PathBuf::from(t_merged["worktree"].as_str().unwrap());

    let (code, t_wip) = {
        let out = env
            .vett()
            .current_dir(&local)
            .args(["--json", "task", "new", "Wip feature"])
            .output()
            .unwrap();
        (
            out.status.code(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        )
    };
    assert_eq!(code, Some(0), "{t_wip}");
    let wt_wip = PathBuf::from(t_wip["worktree"].as_str().unwrap());

    // Commit to both worktrees; squash-merge only the first into `main`.
    std::fs::write(wt_merged.join("merged.txt"), "done\n").unwrap();
    git(&wt_merged, &["add", "."]);
    git(&wt_merged, &["commit", "-q", "-m", "Merged work"]);
    git(&local, &["merge", "--squash", "-q", "feat/merged-feature"]);
    git(&local, &["commit", "-q", "-m", "Squash merged feature"]);

    std::fs::write(wt_wip.join("wip.txt"), "wip\n").unwrap();
    git(&wt_wip, &["add", "."]);
    git(&wt_wip, &["commit", "-q", "-m", "Wip work"]);

    // `worktree list` marks only `merged-feature` as removable.
    let out = env
        .vett()
        .current_dir(&local)
        .args(["worktree", "list", "--current"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("removable (merged into main)"), "{text}");

    // `--suggested --dry-run` lists only the merged worktree and skips the wip one with reason.
    let (code, dry) = {
        let out = env
            .vett()
            .current_dir(&local)
            .args([
                "--json",
                "worktree",
                "prune",
                "--suggested",
                "--dry-run",
                "--current",
            ])
            .output()
            .unwrap();
        (
            out.status.code(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        )
    };
    assert_eq!(code, Some(0), "{dry}");
    assert_eq!(
        dry["removed"],
        serde_json::json!([wt_merged.display().to_string()]),
        "{dry}"
    );
    assert!(wt_merged.exists());
    assert!(wt_wip.exists());

    // `--suggested --yes --delete-branch` removes the merged worktree, deletes its local branch,
    // and marks its task `done`.
    let (code, done) = {
        let out = env
            .vett()
            .current_dir(&local)
            .args([
                "--json",
                "worktree",
                "prune",
                "--suggested",
                "--yes",
                "--delete-branch",
                "--current",
            ])
            .output()
            .unwrap();
        (
            out.status.code(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        )
    };
    assert_eq!(code, Some(0), "{done}");
    assert_eq!(
        done["removed"],
        serde_json::json!([wt_merged.display().to_string()]),
        "{done}"
    );
    assert_eq!(
        done["branches_deleted"],
        serde_json::json!(["feat/merged-feature"]),
        "{done}"
    );
    assert_eq!(
        done["tasks_done"],
        serde_json::json!(["merged-feature"]),
        "{done}"
    );
    assert!(!wt_merged.exists());
    assert!(wt_wip.exists());

    let branches = git_stdout(&local, &["branch", "--list", "*/*"]);
    assert!(!branches.contains("feat/merged-feature"), "{branches}");
    assert!(branches.contains("feat/wip-feature"), "{branches}");

    let (_, task_after) = {
        let out = env
            .vett()
            .current_dir(&local)
            .args(["--json", "task", "show", "merged-feature"])
            .output()
            .unwrap();
        (
            out.status.code(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        )
    };
    assert_eq!(task_after["status"], "done", "{task_after}");
}

#[test]
fn launcher_list_and_unknown_via() {
    let env = Env::new();
    let _record = fake_terminal(&env);

    let (code, list) = env.json(&["launcher", "list"]);
    assert_eq!(code, 0, "{list}");
    let ids: Vec<&str> = list["launchers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["claude", "codex", "vscode-claude", "vscode-codex"]);

    let (code, task) = env.json(&["task", "new", "Check via"]);
    assert_eq!(code, 0, "{task}");
    let (code, err) = env.json(&["task", "launch", "check-via", "--via", "nope", "--yes"]);
    assert_eq!(code, 2, "{err}");
    assert!(
        err["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("vscode-codex"),
        "{err}"
    );
}

fn write_executable(path: &Path, body: &str) {
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
#[allow(clippy::too_many_lines, reason = "one launch after another")]
fn task_launch_via_codex_and_vscode_codex() {
    let env = Env::new();
    let record = fake_terminal(&env);
    let (code, task) = env.json(&["task", "new", "Add codex"]);
    assert_eq!(code, 0, "{task}");
    let worktree = task["worktree"].as_str().unwrap().to_string();

    let term_dir = env.home.path().join("term");
    let fake_codex = term_dir.join("codex");
    let typed = term_dir.join("typed");
    write_executable(
        &fake_codex,
        &format!(
            "#!/bin/sh\nstty raw -echo\nprintf '\\033[?2004h'\nexec cat > '{}'\n",
            typed.display()
        ),
    );

    let code_record = term_dir.join("code_argv");
    let fake_code = term_dir.join("code");
    write_executable(
        &fake_code,
        &format!(
            "#!/bin/sh\n{{ printf '%s\\0' \"$VETT_TASK\" \"$@\"; }} >> '{}'\n",
            code_record.display()
        ),
    );

    let url_record = term_dir.join("url_argv");
    let fake_open = term_dir.join("open-url");
    write_executable(
        &fake_open,
        &format!(
            "#!/bin/sh\n{{ printf '%s\\0' \"$@\"; }} > '{}.tmp' && mv '{0}.tmp' '{0}'\n",
            url_record.display()
        ),
    );

    // The daemon migrated config.toml to config.ron.
    let cfg_path = env.home.path().join("config/config.ron");
    let mut cfg = vett_daemon::config::Config::load(&cfg_path).unwrap();
    cfg.agents
        .programs
        .insert("codex".into(), fake_codex.clone());
    cfg.save(&cfg_path).unwrap();

    let (code, launched) = env.json(&[
        "task",
        "launch",
        "add-codex",
        "--via",
        "codex",
        "-p",
        "ship it",
        "--mode",
        "auto",
        "--effort",
        "high",
        "--yes",
    ]);
    assert_eq!(code, 0, "{launched}");
    assert_eq!(launched["launcher"], "codex");
    assert_eq!(launched["mode"], "auto");
    assert_eq!(launched["prompt_delivery"], "paste");
    let argv = recorded_argv(&env, &record);
    assert_eq!(argv[0], worktree);
    assert_eq!(
        argv[6..],
        [
            "env",
            "VETT_TASK=add-codex",
            fake_codex.to_str().unwrap(),
            "--ask-for-approval",
            "on-request",
            "--sandbox",
            "workspace-write",
            "-c",
            "model_reasoning_effort=high",
        ]
    );
    // The prompt is in its input, after what the task is, and not sent.
    let deadline = Instant::now() + Duration::from_secs(20);
    let pasted = loop {
        let typed = std::fs::read_to_string(&typed).unwrap_or_default();
        if typed.ends_with("\x1b[201~") {
            break typed;
        }
        assert!(Instant::now() < deadline, "not pasted: {typed:?}");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(
        pasted.starts_with("\x1b[200~You are working on the vett task `add-codex`"),
        "{pasted:?}"
    );
    assert!(pasted.ends_with("\n\nship it\x1b[201~"), "{pasted:?}");

    let (c1, _) = env.json(&["config", "set", "apps.vscode", fake_code.to_str().unwrap()]);
    let (c2, _) = env.json(&["config", "set", "apps.browser", fake_open.to_str().unwrap()]);
    assert_eq!((c1, c2), (0, 0));

    let (code, launched) = env.json(&[
        "task",
        "launch",
        "add-codex",
        "--via",
        "vscode-codex",
        "-p",
        "hello vscode codex",
        "--mode",
        "plan",
        "--yes",
    ]);
    assert_eq!(code, 0, "{launched}");
    assert_eq!(launched["launcher"], "vscode-codex");
    assert_eq!(launched["mode"], "default");
    assert_eq!(launched["pid"], serde_json::Value::Null);
    assert_eq!(launched["target"], "vscode (openai.chatgpt)");
    assert_eq!(
        recorded_argv(&env, &code_record),
        [
            "add-codex",
            &worktree,
            "--open-url",
            "vscode://openai.chatgpt/open"
        ]
    );
    assert!(
        !url_record.exists(),
        "apps.browser must not receive vscode:// URIs"
    );
    let copied = std::fs::read_to_string(env.bin.join("clipboard")).unwrap();
    assert!(
        copied.starts_with("You are working on the vett task `add-codex`"),
        "{copied}"
    );
    assert!(copied.ends_with("\n\nhello vscode codex"), "{copied}");
    let warnings = launched["warnings"].to_string();
    assert!(warnings.contains("mode=plan"), "{warnings}");
}

#[test]
fn task_new_from_issue_names_the_task_and_starts_the_prompt_with_the_issue() {
    let env = Env::new();
    let record = fake_terminal(&env);
    let (code, task) = env.json(&["task", "new", "--from-issue", "#42"]);
    assert_eq!(code, 0, "{task}");
    assert_eq!(task["slug"], "login-fails-on-safari");
    assert_eq!(task["branch"], "fix/login-fails-on-safari");
    assert_eq!(task["issue"], 42);

    let (code, launched) = env.json(&[
        "task",
        "new",
        "safari again",
        "--from-issue",
        "42",
        "--launch",
        "-p",
        "go",
        "--yes",
    ]);
    assert_eq!(code, 0, "{launched}");
    let prompt = recorded_argv(&env, &record).last().unwrap().clone();
    assert!(
        prompt.starts_with("This task is for issue #42 of acme/widget: Login fails on Safari"),
        "{prompt}"
    );
    for part in ["Steps: open the page.", "maria", "Also on iOS."] {
        assert!(prompt.contains(part), "{part} missing from {prompt}");
    }
    assert!(prompt.ends_with("\n\ngo"), "{prompt}");

    let (code, err) = env.json(&["task", "new"]);
    assert_eq!(code, 2, "{err}");
    let (code, err) = env.json(&["task", "new", "--from-issue", "acme/other#4"]);
    assert_eq!(code, 2, "{err}");
}

/// The apps launch as the CLI does: with the issue, the settings and the config's programs.
#[test]
#[allow(clippy::too_many_lines, reason = "one launch after another")]
fn the_apps_launch_an_agent_as_the_cli_does() {
    use vett_view::{AgentLaunch, NotLaunched, Programs, open_agent, open_agent_in};
    let env = Env::new();
    let record = fake_terminal(&env);
    let claude = env.home.path().join("term/claude");
    let cfg_path = env.home.path().join("config/config.ron");
    let (code, task) = env.json(&["task", "new", "--from-issue", "#42"]);
    assert_eq!(code, 0, "{task}");
    let mut cfg = vett_daemon::config::Config::load(&cfg_path).unwrap();
    cfg.agents.programs.insert("claude".into(), claude.clone());
    cfg.save(&cfg_path).unwrap();
    // The daemon reads its config when it starts.
    assert!(
        env.vett()
            .args(["daemon", "restart"])
            .output()
            .unwrap()
            .status
            .success()
    );
    for (key, value) in [("permission_mode", "acceptEdits"), ("effort", "low")] {
        let (code, out) = env.json(&["config", "set", &format!("agent.launch.{key}"), value]);
        assert_eq!(code, 0, "{out}");
    }

    let paths = vett_paths::Paths::from_home(env.home.path());
    let client = vett_client::Client::new(paths.socket());
    let rt = tokio::runtime::Runtime::new().unwrap();
    let launch = |l: AgentLaunch| {
        rt.block_on(open_agent(
            &client,
            l,
            &Programs::default(),
            env.home.path(),
        ))
    };
    let worktree = task["worktree"].as_str().unwrap();
    let agent = AgentLaunch {
        path: worktree.into(),
        task: Some("login-fails-on-safari".into()),
        project: Some("widget".into()),
        prompt: Some("go".into()),
        files: vec!["README.md".into()],
        ..AgentLaunch::default()
    };
    let launched = || {
        let db = rusqlite::Connection::open(paths.db_file()).unwrap();
        let sql = "SELECT count(*) FROM events WHERE kind = 'task.launched'";
        db.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap()
    };

    // Without the program there is no window, and nothing is recorded.
    let Err(NotLaunched::Failed(why)) = launch(agent.clone()) else {
        panic!("claude is missing")
    };
    assert!(why.contains("does not exist"), "{why}");
    assert!(!record.exists());
    assert_eq!(launched(), 0);

    write_executable(&claude, "#!/bin/sh\n");
    let done = launch(agent.clone()).unwrap();
    assert!(
        done.starts_with("launched claude for login-fails-on-safari in kitty"),
        "{done}"
    );
    let argv = recorded_argv(&env, &record);
    assert_eq!(
        argv[6..argv.len() - 1],
        [
            "env",
            "VETT_TASK=login-fails-on-safari",
            claude.to_str().unwrap(),
            "--permission-mode",
            "acceptEdits",
            "--effort",
            "low",
            "--prefill",
        ]
    );
    let prompt = argv.last().unwrap();
    assert!(prompt.starts_with("This task is for issue #42"), "{prompt}");
    assert!(prompt.ends_with("\n\ngo\n\n@README.md"), "{prompt}");
    assert_eq!(launched(), 1);

    // An app with a terminal of its own opens no window, unless another one is named.
    let own = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let to = own.clone();
    let embed = move |e| to.lock().unwrap().push(e);
    let inside = |l: AgentLaunch| {
        let (programs, home) = (Programs::default(), env.home.path());
        rt.block_on(open_agent_in(&client, l, &programs, home, Some(&embed)))
            .unwrap()
    };
    let done = inside(agent.clone());
    let said = "launched claude for login-fails-on-safari in vett";
    assert!(done.starts_with(said), "{done}");
    assert!(!record.exists());
    let Some(vett_view::Embedding::Agent(e)) = own.lock().unwrap().pop() else {
        panic!("the agent is not shown")
    };
    assert_eq!(e.title, "login-fails-on-safari");
    assert_eq!(e.cwd, std::path::Path::new(worktree));
    let started: Vec<_> = e.command[..3].iter().map(String::as_str).collect();
    assert_eq!(started, argv[6..9]);
    assert_eq!(launched(), 2, "recorded like any other");
    inside(AgentLaunch {
        terminal: Some(env.home.path().join("term/kitty").display().to_string()),
        ..agent.clone()
    });
    assert_eq!(recorded_argv(&env, &record)[6..9], argv[6..9]);
    assert!(own.lock().unwrap().is_empty());

    // No permission checks: only once the person agreed.
    let bypass = AgentLaunch {
        mode: Some("bypassPermissions".into()),
        ..agent.clone()
    };
    let Err(NotLaunched::AskBypass(mut asked)) = launch(bypass) else {
        panic!("not asked")
    };
    assert!(!record.exists());
    asked.understood = true;
    launch(*asked).unwrap();
    assert!(recorded_argv(&env, &record).contains(&"--dangerously-skip-permissions".to_owned()));

    // A file that is not there, and the project's other launcher.
    let missing = AgentLaunch {
        files: vec!["nope.rs".into()],
        ..agent.clone()
    };
    assert!(matches!(launch(missing), Err(NotLaunched::Failed(e)) if e.contains("nope.rs")));
    let (code, out) = env.json(&["config", "set", "agent.launch.launcher", "codex"]);
    assert_eq!(code, 0, "{out}");
    write_executable(&env.home.path().join("term/codex"), "#!/bin/sh\n");
    let programs = Programs {
        agents: [("codex".to_owned(), env.home.path().join("term/codex"))].into(),
        ..Programs::default()
    };
    let done = rt.block_on(open_agent(&client, agent, &programs, env.home.path()));
    assert!(done.unwrap().starts_with("launched codex"));
    assert!(recorded_argv(&env, &record)[8].ends_with("codex"));
}

#[test]
fn milestone_list_next_and_usage_errors() {
    let env = Env::new();
    let (code, body) = env.json(&["milestone", "list"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["items"][0]["title"], "v2.1");
    assert_eq!(body["items"][0]["repo"], "acme/widget");

    // The fixture's titles (v2.1, v1.0) are not three-part versions: next starts at v0.1.0.
    let (code, body) = env.json(&["milestone", "next", "--dry-run"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["version"], "v0.1.0");
    let (code, body) = env.json(&["milestone", "next", "major", "--dry-run"]);
    assert_eq!(code, 0, "{body}");
    assert_eq!(body["version"], "v1.0.0");

    let (code, body) = env.json(&["milestone", "edit", "v2.1"]);
    assert_eq!(code, 2, "{body}");
    assert_eq!(body["error"]["code"], "usage");
    let (code, body) = env.json(&["milestone", "create", "v9.0.0", "--due", "tomorrow"]);
    assert_eq!(code, 2, "{body}");
    let (code, body) = env.json(&["milestone", "roll", "v2.1", "v1.0", "--project", "nope"]);
    assert_eq!(code, 3, "{body}");
}

/// A claude that plans, works, judges and says so as `claude -p` does. What it writes is only
/// right once a verifier rejected it. `slow` in the note makes it work until it is stopped.
const FAKE_STEP_CLAUDE: &str = r#"#!/bin/sh
here="$(dirname "$0")"
prompt="$(cat)"
printf '%s\n' "$*" >> "$here/steps.argv"
say() {
  printf '%s\n' '{"type":"assistant","message":{"content":[{"type":"text","text":"at work"}]}}'
  printf '{"type":"result","is_error":false,"total_cost_usd":0.25,"structured_output":%s}\n' "$1"
}
case "$prompt" in
  *"Make a workflow"*linger*) sleep 60 ;;
  *"Plan the work of the task"* | *"Make a workflow"*) say "$(cat "$here/plan.json")" ;;
  *"Verify the work another agent did"*)
    if grep -q good fixed.txt; then say '{"approved":true,"findings":[]}'
    else say '{"approved":false,"findings":["fixed.txt:1 is bad"]}'; fi ;;
  *slow*) sleep 60 ;;
  *"fixed.txt:1 is bad"*) echo good > fixed.txt; say '{"status":"done","summary":"now good","question":null}' ;;
  *) echo bad > fixed.txt; say '{"status":"done","summary":"wrote it","question":null}' ;;
esac
"#;

impl Env {
    fn run_reaches(&self, id: &str, state: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let (code, run) = self.json(&["workflow", "status", id]);
            assert_eq!(code, 0, "{run}");
            if run["state"] == state {
                return run;
            }
            assert!(Instant::now() < deadline, "never {state}: {run}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[test]
fn a_task_goes_through_a_suggested_workflow() {
    let env = Env::new();
    write_executable(&env.bin.join("claude"), FAKE_STEP_CLAUDE);
    let by = json!({"agent": "claude", "model": "sonnet", "effort": "low", "profile": null,
        "why": "it is mechanical"});
    let step = |id: &str, kind: &str, needs: Value| {
        json!({"id": id, "title": format!("Do {id}"), "kind": kind, "goal": "write it",
            "needs": needs, "run_by": null, "verify_by": null, "writes": false, "paths": [],
            "command": null, "done_when": []})
    };
    let mut write = step("write", "agent", json!([]));
    write["run_by"] = by.clone();
    write["verify_by"] = by;
    write["writes"] = json!(true);
    let mut check = step("check", "check", json!(["write"]));
    check["command"] = json!("grep good fixed.txt");
    let plan = json!({"why": "One file.", "nodes": [write, check]});
    std::fs::write(env.bin.join("plan.json"), plan.to_string()).unwrap();

    let (code, task) = env.json(&["task", "new", "Fix login"]);
    assert_eq!(code, 0, "{task}");
    let (code, run) = env.json(&["workflow", "run", "fix-login", "--wish", "small"]);
    assert_eq!(code, 0, "{run}");
    assert_eq!(run["state"], "planning");
    let id = run["id"].as_str().unwrap().to_owned();
    let run = env.run_reaches(&id, "draft");
    assert_eq!(run["why"], "One file.");
    let worktree = PathBuf::from(task["worktree"].as_str().unwrap());
    assert!(
        !worktree.join("fixed.txt").exists(),
        "nothing before it is approved"
    );

    // The task names its newest run.
    let (code, run) = env.json(&["workflow", "approve", "fix-login", "--cap", "5"]);
    assert_eq!(code, 0, "{run}");
    let run = env.run_reaches(&id, "done");
    let attempts = run["nodes"]["write"]["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{run}");
    assert_eq!(attempts[0]["findings"], json!(["fixed.txt:1 is bad"]));
    assert_eq!(attempts[1]["summary"], "now good");
    assert!(attempts[0]["session"].is_string() && attempts[0]["verifier_session"].is_string());
    assert_eq!(run["nodes"]["check"]["attempts"][0]["summary"], "good");
    // A plan, two attempts and two verdicts.
    assert_eq!(run["cost_usd"], 1.25);
    assert_eq!(run["reason"], Value::Null);
    let (_, cost) = env.json(&["cost"]);
    assert!(cost.to_string().contains("1.25"), "{cost}");
    let argv = std::fs::read_to_string(env.bin.join("steps.argv")).unwrap();
    let calls: Vec<&str> = argv.lines().collect();
    assert_eq!(calls.len(), 5, "{argv}");
    assert!(
        calls[1].contains("--permission-mode acceptEdits"),
        "{}",
        calls[1]
    );
    assert!(calls[1].contains("--model sonnet") && calls[1].contains("--effort low"));
    assert!(calls[2].contains("--tools Read,Grep,Glob"), "{}", calls[2]);
    assert!(!argv.contains("bypassPermissions"));
    let left = std::fs::read_dir(env.home.path().join("data/workflow-steps"));
    assert_eq!(
        left.map_or(0, Iterator::count),
        0,
        "nothing is left of the calls"
    );

    // Its steps can be kept, and used for another task.
    let (code, saved) = env.json(&["workflow", "save", "small fix", "--from", &id]);
    assert_eq!(code, 0, "{saved}");
    let (code, _) = env.json(&["workflow", "save", "small fix", "--from", &id]);
    assert_ne!(code, 0, "only with --replace");
    let (_, list) = env.json(&["workflow", "list"]);
    assert_eq!(list[0]["name"], "small fix");
    let text = env.vett().args(["workflow", "show", "small fix"]).output();
    let text = String::from_utf8(text.unwrap().stdout).unwrap();
    assert!(
        text.contains("claude sonnet low") && text.contains("grep good"),
        "{text}"
    );
    env.json(&["task", "new", "Other"]);
    let (_, run) = env.json(&["workflow", "run", "other", "--workflow", "small fix"]);
    assert_eq!(run["state"], "draft");
    assert_eq!(run["workflow"], saved["id"]);
    let (code, _) = env.json(&["workflow", "delete", "small fix"]);
    assert_eq!(code, 0);
}

#[test]
fn a_failed_check_sends_the_work_back_until_it_is_right() {
    let env = Env::new();
    write_executable(&env.bin.join("claude"), FAKE_STEP_CLAUDE);
    env.json(&["task", "new", "Fix login"]);
    let command = "grep good fixed.txt || { echo 'fixed.txt:1 is bad'; exit 1; }";
    let steps = json!({"nodes": [
        {"id": "look", "title": "Look", "goal": "look", "writes": true},
        {"id": "write", "title": "Write", "goal": "write it", "writes": true, "needs": ["look"]},
        {"id": "test", "title": "Test", "kind": "check", "command": command, "needs": ["write"],
         "redo": {"step": "look", "times": 2}},
    ]});
    let file = env.home.path().join("steps.json");
    std::fs::write(&file, steps.to_string()).unwrap();
    let (code, saved) = env.json(&["workflow", "save", "loop", "--file", file.to_str().unwrap()]);
    assert_eq!(code, 0, "{saved}");
    let (_, run) = env.json(&["workflow", "run", "fix-login", "--workflow", "loop"]);
    let id = run["id"].as_str().unwrap().to_owned();
    env.json(&["workflow", "approve", &id]);
    // `write` is not told what was wrong and spoils it again: so both rounds are used up.
    let run = env.run_reaches(&id, "waiting");
    assert_eq!(run["nodes"]["test"]["rounds"], 2, "{run}");
    assert_eq!(run["nodes"]["look"]["attempts"][1]["summary"], "now good");
    assert_eq!(
        run["nodes"]["write"]["attempts"].as_array().unwrap().len(),
        3
    );
    let reason = run["reason"].as_str().unwrap();
    assert!(
        reason.contains("2 times") && reason.contains("is bad"),
        "{reason}"
    );

    // Straight back to who can put it right.
    let steps = steps
        .to_string()
        .replace(r#""step":"look""#, r#""step":"write""#);
    std::fs::write(&file, steps).unwrap();
    env.json(&["workflow", "cancel", &id]);
    let file = file.to_str().unwrap();
    env.json(&["workflow", "save", "loop", "--replace", "--file", file]);
    let (_, run) = env.json(&["workflow", "run", "fix-login", "--workflow", "loop"]);
    let id = run["id"].as_str().unwrap().to_owned();
    env.json(&["workflow", "approve", &id]);
    let run = env.run_reaches(&id, "done");
    assert_eq!(run["nodes"]["test"]["rounds"], 1, "{run}");
    let text = env.vett().args(["workflow", "status", &id]).output();
    let text = String::from_utf8(text.unwrap().stdout).unwrap();
    assert!(text.contains("to write, 1 of 2"), "{text}");
}

#[test]
fn a_workflow_is_suggested_from_a_prompt_alone() {
    let env = Env::new();
    write_executable(&env.bin.join("claude"), FAKE_STEP_CLAUDE);
    let by = json!({"agent": "claude", "model": "sonnet", "effort": "low", "profile": null,
        "why": "it is mechanical"});
    let node = json!({"id": "look", "title": "Look", "kind": "agent", "goal": "look", "needs": [],
        "run_by": by, "verify_by": null, "writes": false, "paths": [], "command": null,
        "done_when": [], "redo": null});
    let plan = json!({"name": "Look around", "why": "Short.", "nodes": [node]});
    std::fs::write(env.bin.join("plan.json"), plan.to_string()).unwrap();
    let (code, found) = env.json(&["workflow", "suggest", "look around"]);
    assert_eq!(code, 0, "{found}");
    assert_eq!(
        (&found["name"], &found["cost_usd"]),
        (&json!("Look around"), &json!(0.25))
    );
    let (_, list) = env.json(&["workflow", "list"]);
    assert_eq!(list, json!([]), "a person saves it");
    let (code, saved) = env.json(&["workflow", "suggest", "look", "--save", "mine"]);
    assert_eq!((code, &saved["name"]), (0, &json!("mine")));
    let better = [
        "workflow", "suggest", "more", "--from", "mine", "--save", "mine",
    ];
    let (code, again) = env.json(&better);
    assert_eq!((code, &again["id"]), (0, &saved["id"]), "{again}");

    // Whoever stops waiting stops the agent.
    let running = |n: usize| {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let (_, list) = env.json(&["session", "list"]);
            let list = list.as_array().unwrap().clone();
            if list.iter().filter(|s| s["state"] == "running").count() == n {
                return;
            }
            assert!(Instant::now() < deadline, "not {n}: {list:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let program = env.vett().get_program().to_owned();
    let mut asks = std::process::Command::new(program);
    for (key, value) in env.vett().get_envs() {
        match value {
            Some(value) => asks.env(key, value),
            None => asks.env_remove(key),
        };
    }
    asks.args(["workflow", "suggest", "linger"]);
    asks.stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut asks = asks.spawn().unwrap();
    running(1);
    asks.kill().unwrap();
    asks.wait().unwrap();
    running(0);
}

#[test]
fn a_stopped_step_and_a_killed_daemon_leave_the_run_to_a_person() {
    let env = Env::new();
    write_executable(&env.bin.join("claude"), FAKE_STEP_CLAUDE);
    env.json(&["task", "new", "Fix login"]);
    let steps = json!({"nodes": [{"id": "a", "title": "Go", "goal": "slow", "writes": true},
        {"id": "b", "title": "Then", "goal": "more", "needs": ["a"]}]});
    let file = env.home.path().join("steps.json");
    std::fs::write(&file, steps.to_string()).unwrap();
    let file = file.to_str().unwrap();
    env.json(&["workflow", "save", "slow", "--file", file]);
    let (_, run) = env.json(&["workflow", "run", "fix-login", "--workflow", "slow"]);
    let id = run["id"].as_str().unwrap().to_owned();
    let (code, _) = env.json(&["workflow", "approve", &id]);
    assert_eq!(code, 0);
    let session = || {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (_, list) = env.json(&["session", "list"]);
            let list = list.as_array().unwrap().clone();
            if let Some(s) = list.iter().find(|s| s["state"] == "running") {
                return s.clone();
            }
            assert!(Instant::now() < deadline, "no session runs: {list:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    let first = session();
    assert_eq!(first["title"], "fix-login: Go");
    env.json(&["session", "stop", first["id"].as_str().unwrap()]);
    let run = env.run_reaches(&id, "waiting");
    let reason = run["nodes"]["a"]["reason"].as_str().unwrap();
    assert!(reason.contains("session was stopped"), "{reason}");
    assert!(run["reason"].as_str().unwrap().contains("not fully known"));

    let (code, run) = env.json(&["workflow", "retry", &id, "a"]);
    assert_eq!((code, &run["state"]), (0, &json!("running")));
    session();
    for pid in env.daemon_pids() {
        let pid = pid.to_string();
        let killed = StdCommand::new("kill").args(["-9", &pid]).status();
        assert!(killed.unwrap().success());
        // Until the kernel has released its lock, the next command cannot start another.
        let deadline = Instant::now() + Duration::from_secs(5);
        while alive(&pid) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let run = env.run_reaches(&id, "waiting");
    let reason = run["nodes"]["a"]["reason"].as_str().unwrap();
    assert!(reason.contains("daemon stopped"), "{reason}");
    assert_eq!(run["nodes"]["a"]["attempts"].as_array().unwrap().len(), 2);
    let (_, run) = env.json(&["workflow", "skip", &id, "a"]);
    assert_eq!(run["state"], "running", "what follows goes on");
    let run = env.run_reaches(&id, "done");
    assert_eq!(run["nodes"]["a"]["state"], "skipped");
}
