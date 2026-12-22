//! `SshRemoteRunner` against fake `ssh` and `rsync` scripts that run the "remote" side on this
//! machine, so staging, cancellation and fetching are exercised for real without a network.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use uuid::Uuid;
use vett_build::{SshHost, SshRemoteRunner};
use vett_core::build::BuildOutcome;
use vett_core::error::PortErrorKind;
use vett_core::ids::BuildJobId;
use vett_core::ports::{BuildRunner as _, RemoteBuildRunner, RemoteStage};

/// Records its argv (one `[arg]` per argument, one line per call) and runs the remote command
/// with `sh -c`, like a real ssh would on the host.
const FAKE_SSH: &str = r#"#!/bin/sh
for a in "$@"; do printf '[%s]' "$a"; done >> "$(dirname "$0")/ssh.calls"
echo >> "$(dirname "$0")/ssh.calls"
while [ $# -gt 0 ]; do
  case "$1" in
    -o) shift 2 ;;
    -*) shift ;;
    *) break ;;
  esac
done
shift # the host
[ "$1" = "--" ] && shift
exec sh -c "$*"
"#;

/// Records its argv and copies like the two rsync forms the runner uses: `SRC/ HOST:DST/`
/// (staging) and `-R HOST:BASE/./REL DEST/` (fetching).
const FAKE_RSYNC: &str = r#"#!/bin/sh
for a in "$@"; do printf '[%s]' "$a"; done >> "$(dirname "$0")/rsync.calls"
echo >> "$(dirname "$0")/rsync.calls"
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
  base=${src%%/./*}
  rel=${src#*/./}
  mkdir -p "$dst/$(dirname "$rel")"
  cp -RP "$base/$rel" "$dst/$rel"
else
  mkdir -p "$dst"
  cp -RP "$src." "$dst"
fi
"#;

const DOWN_SSH: &str =
    "#!/bin/sh\necho 'ssh: connect to host buildbox port 22: Connection refused' >&2\nexit 255\n";
const DOWN_RSYNC: &str = "#!/bin/sh\necho 'rsync: connection unexpectedly closed' >&2\nexit 12\n";

struct Fx {
    dir: tempfile::TempDir,
}

impl Fx {
    fn new() -> Self {
        let fx = Self {
            dir: tempfile::tempdir().unwrap(),
        };
        for d in ["bin", "src/app", "remote", "out"] {
            std::fs::create_dir_all(fx.path(d)).unwrap();
        }
        fx.script("bin/ssh", FAKE_SSH);
        fx.script("bin/rsync", FAKE_RSYNC);
        std::fs::write(fx.path("src/app/input.txt"), "hello").unwrap();
        fx
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.path().join(rel)
    }

    fn script(&self, rel: &str, body: &str) {
        let p = self.path(rel);
        std::fs::write(&p, body).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn host(&self) -> SshHost {
        let mut h = SshHost::new(
            "buildbox",
            "builder@buildbox",
            self.path("remote").to_str().unwrap(),
            self.path("ctl"),
        );
        h.ssh = self.path("bin/ssh");
        h.rsync = self.path("bin/rsync");
        h.excludes = vec!["target/".into(), "node_modules/".into()];
        h.kill_grace = Duration::from_millis(500);
        h
    }

    fn runner(&self) -> SshRemoteRunner {
        SshRemoteRunner::new(self.host()).unwrap()
    }

    fn stage(&self, n: u128, command: &str) -> RemoteStage {
        RemoteStage {
            job: BuildJobId(Uuid::from_u128(n)),
            project: "widget".into(),
            source_root: self.path("src"),
            rel_cwd: PathBuf::from("app"),
            command: command.into(),
            log: self.path(&format!("logs/{n}.log")),
        }
    }

    fn calls(&self, tool: &str) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.path(&format!("bin/{tool}.calls")))
            .unwrap_or_default()
            .lines()
            .map(|l| {
                l.trim_start_matches('[')
                    .trim_end_matches(']')
                    .split("][")
                    .map(str::to_string)
                    .collect()
            })
            .collect()
    }
}

fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
    args.windows(2).any(|w| w[0] == flag && w[1] == value)
}

#[tokio::test]
async fn stages_the_tree_runs_in_its_cwd_and_logs_output() {
    let fx = Fx::new();
    let stage = fx.stage(1, "pwd > where.txt; cat input.txt; echo err >&2; exit 3");
    let started = fx.runner().start(&stage).await.unwrap();
    let source = fx.path(&format!("remote/widget/{}/source", stage.job));
    assert_eq!(started.source, source.to_str().unwrap());
    assert_eq!(started.build.done.await, BuildOutcome::Exited(3));

    let log = std::fs::read_to_string(&stage.log).unwrap();
    assert!(log.contains("hello") && log.contains("err"), "{log}");
    let mode = std::fs::metadata(&stage.log).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "build output is private");
    let where_ = std::fs::read_to_string(source.join("app/where.txt")).unwrap();
    assert_eq!(Path::new(where_.trim()), source.join("app"));

    for call in fx.calls("ssh") {
        assert!(has_pair(&call, "-o", "BatchMode=yes"), "{call:?}");
        assert!(has_pair(&call, "-o", "ControlMaster=auto"), "{call:?}");
        assert!(has_pair(&call, "-o", "ControlPersist=10m"), "{call:?}");
        let ctl = format!("ControlPath={}/%C", fx.path("ctl").display());
        assert!(has_pair(&call, "-o", &ctl), "{call:?}");
        assert!(call.contains(&"builder@buildbox".to_string()), "{call:?}");
    }
    let mode = std::fs::metadata(fx.path("ctl"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(
        mode & 0o777,
        0o700,
        "the control socket directory is private"
    );

    let rsync = fx.calls("rsync");
    assert_eq!(rsync.len(), 1, "{rsync:?}");
    let args = &rsync[0];
    for flag in [
        "-az",
        "--delete",
        "-s",
        "--exclude=target/",
        "--exclude=node_modules/",
    ] {
        assert!(args.contains(&flag.to_string()), "{flag} missing: {args:?}");
    }
    let n = args.len();
    assert_eq!(args[n - 2], format!("{}/", fx.path("src").display()));
    assert_eq!(
        args[n - 1],
        format!("builder@buildbox:{}/", source.display())
    );
    let e = &args[args.iter().position(|a| a == "-e").unwrap() + 1];
    assert!(
        e.contains("BatchMode=yes") && e.contains("ControlPath="),
        "{e}"
    );
}

#[tokio::test]
async fn mise_wraps_the_command_when_enabled() {
    let fx = Fx::new();
    let mut host = fx.host();
    host.use_mise = true;
    let runner = SshRemoteRunner::new(host).unwrap();
    let started = runner.start(&fx.stage(2, "make")).await.unwrap();
    let _ = started.build.done.await;
    let calls = fx.calls("ssh");
    let remote = calls
        .iter()
        .filter_map(|c| c.last())
        .find(|r| r.contains("setsid"))
        .expect("the run call");
    assert!(remote.contains("mise exec --"), "{remote}");
}

#[tokio::test]
async fn cancel_stops_the_remote_process_group() {
    let fx = Fx::new();
    let stage = fx.stage(3, "sleep 30 & sleep 30; wait");
    let started = fx.runner().start(&stage).await.unwrap();
    let pid_file = fx.path(&format!("remote/widget/{}/pid", stage.job));
    let t0 = Instant::now();
    while !pid_file.exists() {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "the build never started"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pgid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(
        !live_group_members(pgid).is_empty(),
        "the remote group {pgid} is running before the cancel"
    );
    (started.build.cancel)();
    let outcome = tokio::time::timeout(Duration::from_secs(10), started.build.done)
        .await
        .expect("cancel ends the build");
    assert_eq!(outcome, BuildOutcome::Cancelled);
    // The build ends when the group's leader does; its other members got the same signal but
    // may take a moment to die, and are zombies until init reaps them. Wait for the group to
    // have no live member rather than asserting the instant the outcome arrives.
    let t0 = Instant::now();
    loop {
        let live = live_group_members(pgid);
        if live.is_empty() {
            break;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "the remote group {pgid} still has live members: {live:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The pids in process group `group_id` that are not zombies, from `ps` (Linux and macOS).
fn live_group_members(group_id: i32) -> Vec<i32> {
    let out = std::process::Command::new("ps")
        .args(["-A", "-o", "pid=,pgid=,stat="])
        .output()
        .expect("ps runs");
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let mut f = line.split_whitespace();
            let pid = f.next()?.parse::<i32>().ok()?;
            let group = f.next()?.parse::<i32>().ok()?;
            let state = f.next()?;
            (group == group_id && !state.starts_with('Z')).then_some(pid)
        })
        .collect()
}

#[tokio::test]
async fn failures_before_the_command_starts_are_start_errors() {
    let fx = Fx::new();
    fx.script("bin/down-ssh", DOWN_SSH);
    let mut host = fx.host();
    host.ssh = fx.path("bin/down-ssh");
    let err = SshRemoteRunner::new(host)
        .unwrap()
        .start(&fx.stage(4, "make"))
        .await
        .err()
        .expect("ssh is down");
    assert_eq!(err.kind, PortErrorKind::Unavailable, "{err:?}");
    assert!(
        err.message.contains("Connection refused"),
        "{}",
        err.message
    );

    fx.script("bin/down-rsync", DOWN_RSYNC);
    let mut host = fx.host();
    host.rsync = fx.path("bin/down-rsync");
    let err = SshRemoteRunner::new(host)
        .unwrap()
        .start(&fx.stage(5, "make"))
        .await
        .err()
        .expect("rsync fails");
    assert_eq!(err.kind, PortErrorKind::Unavailable, "{err:?}");
    assert!(
        err.message.contains("connection unexpectedly closed"),
        "{}",
        err.message
    );

    let mut host = fx.host();
    host.ssh = fx.path("bin/not-installed");
    let err = SshRemoteRunner::new(host)
        .unwrap()
        .start(&fx.stage(6, "make"))
        .await
        .err()
        .expect("no ssh");
    assert_eq!(err.kind, PortErrorKind::Missing, "{err:?}");
}

#[test]
fn bad_host_settings_are_refused() {
    let fx = Fx::new();
    for (root, ok) in [
        ("/", false),
        ("relative/dir", false),
        ("/var/tmp/vett", true),
    ] {
        let mut h = fx.host();
        h.root = root.into();
        assert_eq!(SshRemoteRunner::new(h).is_ok(), ok, "root {root}");
    }
    let mut h = fx.host();
    h.excludes = vec!["../secrets".into()];
    assert!(SshRemoteRunner::new(h).is_err());
    let mut h = fx.host();
    h.host = String::new();
    assert!(SshRemoteRunner::new(h).is_err());
    let mut h = fx.host();
    h.host = "-oProxyCommand=evil".into();
    assert!(
        SshRemoteRunner::new(h).is_err(),
        "a host is never an option"
    );
}

#[tokio::test]
async fn fetch_copies_inside_the_tree_and_refuses_escapes() {
    let fx = Fx::new();
    let runner = fx.runner();
    let stage = fx.stage(7, "mkdir -p bin && echo built > bin/app && ln -s /etc leak");
    let started = runner.start(&stage).await.unwrap();
    assert_eq!(started.build.done.await, BuildOutcome::Exited(0));
    let dest = fx.path("out");

    runner
        .fetch_artifacts(&started.source, &dest, &[PathBuf::from("app/bin/app")])
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dest.join("app/bin/app")).unwrap(),
        "built\n"
    );
    let fetch = fx.calls("rsync").into_iter().last().unwrap();
    assert!(fetch.contains(&"-R".to_string()), "{fetch:?}");
    assert!(fetch.contains(&"--safe-links".to_string()), "{fetch:?}");

    let err = runner
        .fetch_artifacts(&started.source, &dest, &[PathBuf::from("app/leak")])
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Invalid, "{err:?}");
    assert!(!dest.join("app/leak").exists());

    for bad in ["../x", "/etc/passwd"] {
        let err = runner
            .fetch_artifacts(&started.source, &dest, &[PathBuf::from(bad)])
            .await
            .unwrap_err();
        assert_eq!(err.kind, PortErrorKind::Invalid, "{bad}");
    }
    let err = runner
        .fetch_artifacts(
            &started.source,
            &fx.path("missing"),
            &[PathBuf::from("app")],
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Invalid, "{err:?}");
}

#[tokio::test]
async fn odd_project_names_make_safe_directory_names() {
    let fx = Fx::new();
    let mut stage = fx.stage(8, "true");
    stage.project = "../we ird".into();
    let started = fx.runner().start(&stage).await.unwrap();
    assert_eq!(started.build.done.await, BuildOutcome::Exited(0));
    assert!(
        started
            .source
            .starts_with(fx.path("remote/").to_str().unwrap()),
        "{}",
        started.source
    );
    assert!(!started.source.contains(".."), "{}", started.source);
}

#[tokio::test]
async fn hostile_commands_and_paths_reach_the_remote_shell_intact() {
    let fx = Fx::new();
    let root = fx.path("rem ote'$(x)\"`y`");
    std::fs::create_dir_all(&root).unwrap();
    let mut host = fx.host();
    host.root = root.to_str().unwrap().into();
    let runner = SshRemoteRunner::new(host).unwrap();
    // The command is the user's own shell text: it runs exactly as written, once.
    let command = "printf '%s|' \"it's\" '$HOME' \"a\\\"b\" '`x`' 'semi;colon' \"$((1+2))\"";
    let stage = fx.stage(9, command);
    let started = runner.start(&stage).await.unwrap();
    assert!(started.source.starts_with(root.to_str().unwrap()));
    assert_eq!(started.build.done.await, BuildOutcome::Exited(0));
    let log = std::fs::read_to_string(&stage.log).unwrap();
    assert_eq!(log, "it's|$HOME|a\"b|`x`|semi;colon|3|");
}

/// A daemon killed with SIGKILL leaves the build running on the host and its `ssh` running
/// here; the next daemon's runners stop both from the records next to the log.
// Reads `/proc`, and the local record exists only on Linux.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_build_left_by_a_daemon_that_died_is_reaped_by_the_next() {
    let fx = Fx::new();
    let stage = fx.stage(9, "sleep 30 & sleep 30; wait");
    let started = fx.runner().start(&stage).await.unwrap();
    let pid_file = fx.path(&format!("remote/widget/{}/pid", stage.job));
    let t0 = Instant::now();
    while std::fs::read_to_string(&pid_file).map_or(true, |s| s.trim().is_empty()) {
        assert!(t0.elapsed() < Duration::from_secs(5), "never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let pgid: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // The daemon dies: nothing is dropped, nothing is cancelled.
    std::mem::forget(started);

    let next = fx.runner();
    assert_eq!(next.reap(&stage.log).await.unwrap(), 1);
    let t0 = Instant::now();
    while !live_group_members(pgid).is_empty() {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "group {pgid} survived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!pid_file.exists(), "the remote pid file is removed");
    assert_eq!(
        next.reap(&stage.log).await.unwrap(),
        0,
        "the record is gone"
    );
    // The local ssh's group was recorded too, for the local runner to stop; it may have
    // ended with the remote group.
    vett_build::LocalRunner::new()
        .reap(&stage.log)
        .await
        .unwrap();
    let mut agents = stage.log.as_os_str().to_owned();
    agents.push(".agents");
    assert!(!PathBuf::from(agents).exists(), "the local record is gone");
}

#[tokio::test]
async fn a_build_that_ended_leaves_nothing_to_reap() {
    let fx = Fx::new();
    let stage = fx.stage(10, "true");
    let started = fx.runner().start(&stage).await.unwrap();
    assert_eq!(started.build.done.await, BuildOutcome::Exited(0));
    assert_eq!(fx.runner().reap(&stage.log).await.unwrap(), 0);
    let mut remote = stage.log.as_os_str().to_owned();
    remote.push(".remote");
    assert!(!PathBuf::from(remote).exists());
}

/// Starts a long build and waits for its remote group, whose id it answers.
async fn started_group(fx: &Fx, stage: &RemoteStage) -> (vett_core::build::StartedBuild, i32) {
    let started = fx.runner().start(stage).await.unwrap().build;
    let pid_file = fx.path(&format!("remote/widget/{}/pid", stage.job));
    let t0 = Instant::now();
    loop {
        let pid = std::fs::read_to_string(&pid_file).unwrap_or_default();
        if let Ok(pgid) = pid.trim().parse() {
            return (started, pgid);
        }
        assert!(t0.elapsed() < Duration::from_secs(5), "never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn assert_reaped(fx: &Fx, stage: &RemoteStage, pgid: i32) {
    assert_eq!(fx.runner().reap(&stage.log).await.unwrap(), 1);
    let t0 = Instant::now();
    while !live_group_members(pgid).is_empty() {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "group {pgid} survived"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_build_dropped_by_a_stopping_daemon_is_still_reaped_later() {
    let fx = Fx::new();
    let stage = fx.stage(11, "sleep 30");
    let (started, pgid) = started_group(&fx, &stage).await;
    (started.cancel)();
    // The daemon gives up waiting and exits before the kill ran.
    drop(started.done);
    assert_reaped(&fx, &stage, pgid).await;
}

#[tokio::test]
async fn a_cancel_that_cannot_reach_the_host_keeps_the_records() {
    let fx = Fx::new();
    let stage = fx.stage(12, "sleep 30");
    let (started, pgid) = started_group(&fx, &stage).await;
    fx.script("bin/ssh", DOWN_SSH);
    (started.cancel)();
    assert_eq!(started.done.await, BuildOutcome::Cancelled);
    assert!(
        fx.runner().reap(&stage.log).await.is_err(),
        "still unreachable"
    );
    fx.script("bin/ssh", FAKE_SSH);
    assert_reaped(&fx, &stage, pgid).await;
}
