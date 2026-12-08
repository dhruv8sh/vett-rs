use std::path::Path;
use std::time::{Duration, Instant};

use vett_build::LocalRunner;
use vett_core::build::BuildOutcome;
use vett_core::ports::BuildRunner;

async fn run(cmd: &str, dir: &Path) -> (BuildOutcome, Vec<u8>) {
    let log = dir.join("out.log");
    let started = LocalRunner::new().start(cmd, dir, &log).await.unwrap();
    let outcome = started.done.await;
    (outcome, std::fs::read(&log).unwrap())
}

#[tokio::test]
async fn exit_codes_and_combined_output() {
    let dir = tempfile::tempdir().unwrap();
    let (outcome, log) = run("echo out; echo err >&2; exit 3", dir.path()).await;
    assert_eq!(outcome, BuildOutcome::Exited(3));
    let text = String::from_utf8(log).unwrap();
    assert!(text.contains("out\n") && text.contains("err\n"), "{text}");

    let (outcome, _) = run("pwd > where.txt", dir.path()).await;
    assert_eq!(outcome, BuildOutcome::Exited(0));
    let where_ = std::fs::read_to_string(dir.path().join("where.txt")).unwrap();
    assert_eq!(
        Path::new(where_.trim()).canonicalize().unwrap(),
        dir.path().canonicalize().unwrap()
    );
}

/// Build output may contain secrets: only the owner can read the log.
#[tokio::test]
async fn log_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    run("echo secret", dir.path()).await;
    let mode = std::fs::metadata(dir.path().join("out.log"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600, "{mode:o}");
}

#[tokio::test]
async fn output_without_trailing_newline_is_logged_whole() {
    let dir = tempfile::tempdir().unwrap();
    let (_, log) = run("printf 'line1\\nno newline at end'", dir.path()).await;
    assert_eq!(log, b"line1\nno newline at end");
}

#[tokio::test]
async fn non_utf8_and_large_output_is_logged() {
    let dir = tempfile::tempdir().unwrap();
    let (outcome, log) = run(
        "printf '\\377\\376bad'; head -c 3000000 /dev/zero | tr '\\0' x",
        dir.path(),
    )
    .await;
    assert_eq!(outcome, BuildOutcome::Exited(0));
    assert_eq!(&log[..5], b"\xff\xfebad");
    assert_eq!(log.len(), 5 + 3_000_000);
}

#[tokio::test]
async fn stdin_is_closed() {
    let dir = tempfile::tempdir().unwrap();
    let (outcome, _) = run("cat", dir.path()).await;
    assert_eq!(
        outcome,
        BuildOutcome::Exited(0),
        "cat must see EOF, not hang"
    );
}

#[tokio::test]
async fn cancel_kills_the_whole_process_group() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("child.pid");
    let log = dir.path().join("out.log");
    let started = LocalRunner::new()
        .start("sleep 300 & echo $! > child.pid; wait", dir.path(), &log)
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !pid_file.exists()
        || std::fs::read_to_string(&pid_file)
            .unwrap()
            .trim()
            .is_empty()
    {
        assert!(Instant::now() < deadline, "child never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let child: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    (started.cancel)();
    let outcome = tokio::time::timeout(Duration::from_secs(10), started.done)
        .await
        .expect("cancel ends the build");
    assert_eq!(outcome, BuildOutcome::Cancelled);
    let gone = Instant::now() + Duration::from_secs(5);
    while Path::new(&format!("/proc/{child}")).exists() && cfg!(target_os = "linux") {
        // A zombie reaped by init disappears shortly after the kill.
        assert!(Instant::now() < gone, "grandchild {child} survived cancel");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn missing_directory_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let err = LocalRunner::new()
        .start("true", &dir.path().join("nope"), &dir.path().join("x.log"))
        .await
        .err()
        .expect("start fails");
    assert!(err.message.contains("nope"), "{err:?}");
}

/// A daemon killed with SIGKILL leaves its builds' process groups running; the next one
/// stops them (`reap`) before it cancels the rows.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_build_left_by_a_daemon_that_died_is_reaped_by_the_next() {
    let dir = tempfile::tempdir().unwrap();
    let pid_file = dir.path().join("child.pid");
    let log = dir.path().join("out.log");
    let started = LocalRunner::new()
        .start("sleep 300 & echo $! > child.pid; wait", dir.path(), &log)
        .await
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while std::fs::read_to_string(&pid_file)
        .unwrap_or_default()
        .trim()
        .is_empty()
    {
        assert!(Instant::now() < deadline, "child never started");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let child: i32 = std::fs::read_to_string(&pid_file)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // The daemon dies: nothing it held is dropped.
    std::mem::forget(started);

    let next = LocalRunner::new();
    assert_eq!(next.reap(&log).await.unwrap(), 1);
    let gone = Instant::now() + Duration::from_secs(5);
    while Path::new(&format!("/proc/{child}")).exists() {
        assert!(Instant::now() < gone, "grandchild {child} survived reap");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(next.reap(&log).await.unwrap(), 0, "the record is gone");
}

#[tokio::test]
async fn a_build_that_ended_leaves_nothing_to_reap() {
    let dir = tempfile::tempdir().unwrap();
    run("true", dir.path()).await;
    assert_eq!(
        LocalRunner::new()
            .reap(&dir.path().join("out.log"))
            .await
            .unwrap(),
        0
    );
    assert!(!dir.path().join("out.log.agents").exists());
}
