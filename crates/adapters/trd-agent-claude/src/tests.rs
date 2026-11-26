use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use trd_core::review::{Effort, Severity, Side, Verdict};

use super::*;

const GOOD: &str = r#"{"verdict":"request_changes","summary":"s","comments":[{"path":"a.rs","line":3,"side":"right","severity":"major","body":"b"},{"path":"b.rs","line":1,"side":"left","severity":"nit","body":"c"}]}"#;

struct Fixture {
    dir: TempDir,
    agent: ClaudeReviewAgent,
    spec: ReviewSpec,
}

fn fixture(script: &str) -> Fixture {
    let dir = TempDir::new().unwrap();
    let bin = dir.path().join("claude");
    {
        // Closed before exec, so the spawn does not hit ETXTBSY.
        let mut f = std::fs::File::create(&bin).unwrap();
        f.write_all(format!("#!/bin/sh\n{script}\n").as_bytes())
            .unwrap();
        f.sync_all().unwrap();
    }
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let work = dir.path().join("work");
    std::fs::create_dir(&work).unwrap();
    let spec = ReviewSpec {
        cwd: work,
        base_rev: "refs/trd/base/main".into(),
        head_rev: "abc123".into(),
        pr_title: "Fix the thing".into(),
        pr_url: "https://github.com/o/r/pull/7".into(),
        effort: Effort::High,
        log: dir.path().join("logs/review.log"),
    };
    Fixture {
        agent: ClaudeReviewAgent::new(bin),
        dir,
        spec,
    }
}

async fn run(f: &Fixture) -> ReviewOutcome {
    f.agent.start(&f.spec).await.unwrap().done.await
}

fn echo_json(doc: &Value) -> String {
    let path_doc = doc.to_string().replace('\'', "'\\''");
    format!("printf '%s' '{path_doc}'")
}

#[tokio::test]
async fn structured_output_success() {
    let doc = json!({"is_error": false, "result": "ignored", "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()});
    let f = fixture(&echo_json(&doc));
    let ReviewOutcome::Drafted(d) = run(&f).await else {
        panic!("expected a draft");
    };
    assert_eq!(d.verdict, Verdict::RequestChanges);
    assert_eq!(d.comments.len(), 2);
    assert!(d.comments.iter().all(|c| c.included));
    assert_eq!(d.comments[0].side, Side::Right);
    assert_eq!(d.comments[0].severity, Severity::Major);
    assert_eq!(d.comments[1].side, Side::Left);
    let log = std::fs::read_to_string(&f.spec.log).unwrap();
    assert!(log.contains("--effort high"));
    assert!(!log.contains("Fix the thing"));
}

#[tokio::test]
async fn result_string_fallback_plain_and_fenced() {
    for text in [
        GOOD.to_string(),
        format!("Here you go:\n```json\n{GOOD}\n```\n"),
    ] {
        let f = fixture(&echo_json(&json!({"is_error": false, "result": text})));
        let ReviewOutcome::Drafted(d) = run(&f).await else {
            panic!("expected a draft for {text}");
        };
        assert_eq!(d.summary, "s");
        assert_eq!(d.comments.len(), 2);
    }
}

#[tokio::test]
async fn is_error_fails_with_result_text() {
    let f = fixture(&format!(
        "{}\nexit 1",
        echo_json(&json!({"is_error": true, "result": "rate limited"}))
    ));
    assert_eq!(run(&f).await, ReviewOutcome::Failed("rate limited".into()));
}

#[tokio::test]
async fn nonzero_exit_includes_stderr_and_logs_stdout() {
    let f = fixture("echo 'boom: not logged in' >&2\necho partial-out\nexit 3");
    let ReviewOutcome::Failed(r) = run(&f).await else {
        panic!("expected failure");
    };
    assert!(r.contains("status 3"), "{r}");
    assert!(r.contains("boom: not logged in"), "{r}");
    let log = std::fs::read_to_string(&f.spec.log).unwrap();
    assert!(log.contains("partial-out"));
}

#[tokio::test]
async fn garbage_output_fails() {
    let f = fixture("echo 'definitely not json' ; echo oops >&2");
    let ReviewOutcome::Failed(r) = run(&f).await else {
        panic!("expected failure");
    };
    assert!(r.contains("not JSON"), "{r}");
    assert!(r.contains("oops"), "{r}");
}

#[tokio::test]
async fn json_without_a_draft_fails() {
    let f = fixture(&echo_json(
        &json!({"is_error": false, "result": "looks fine to me"}),
    ));
    assert!(matches!(run(&f).await, ReviewOutcome::Failed(_)));
}

#[tokio::test]
async fn cancel_kills_the_process_group() {
    let marker = "marker";
    // A grandchild in the same group must die too.
    let f = fixture(&format!("sleep 30 &\necho $! > {marker}\nwait"));
    let pidfile = f.spec.cwd.join(marker);
    let started = f.agent.start(&f.spec).await.unwrap();
    let t0 = Instant::now();
    while !pidfile.exists() || std::fs::read_to_string(&pidfile).unwrap().trim().is_empty() {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "script did not start"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let grandchild: i32 = std::fs::read_to_string(&pidfile)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    (started.cancel)();
    let outcome = tokio::time::timeout(Duration::from_secs(10), started.done)
        .await
        .expect("cancel did not finish in time");
    assert_eq!(outcome, ReviewOutcome::Cancelled);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !std::path::Path::new(&format!("/proc/{grandchild}")).exists()
            || std::fs::read_to_string(format!("/proc/{grandchild}/stat"))
                .is_ok_and(|s| s.contains(") Z ")),
        "grandchild survived"
    );
}

#[tokio::test]
async fn argv_has_expected_flags() {
    let f = fixture(&format!(
        "for a in \"$@\"; do printf '%s\\0' \"$a\"; done > argv.txt\npwd > cwd.txt\n{}",
        echo_json(
            &json!({"is_error": false, "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()})
        )
    ));
    assert!(matches!(run(&f).await, ReviewOutcome::Drafted(_)));
    let argv: Vec<String> = std::fs::read_to_string(f.spec.cwd.join("argv.txt"))
        .unwrap()
        .split('\0')
        .filter(|a| !a.is_empty())
        .map(String::from)
        .collect();
    assert_eq!(argv[0], "-p");
    assert!(argv[1].contains("git diff refs/trd/base/main...abc123"));
    assert!(argv[1].contains("Fix the thing") && argv[1].contains("pull/7"));
    let pair = |k: &str, v: &str| {
        let i = argv
            .iter()
            .position(|a| a == k)
            .unwrap_or_else(|| panic!("{k} missing"));
        assert_eq!(argv[i + 1], v, "{k}");
    };
    pair("--output-format", "json");
    pair("--effort", "high");
    pair("--permission-mode", "default");
    let i = argv.iter().position(|a| a == "--json-schema").unwrap();
    let schema: Value = serde_json::from_str(&argv[i + 1]).unwrap();
    assert_eq!(schema, draft_schema());
    let i = argv.iter().position(|a| a == "--allowedTools").unwrap();
    assert_eq!(
        argv[i + 1..],
        [
            "Read",
            "Grep",
            "Glob",
            "Bash(git diff:*)",
            "Bash(git log:*)",
            "Bash(git show:*)"
        ]
    );
    let cwd = std::fs::read_to_string(f.spec.cwd.join("cwd.txt")).unwrap();
    assert!(cwd.trim().ends_with("work"));
    let _ = &f.dir;
}

#[tokio::test]
async fn missing_binary_is_dependency_missing() {
    let mut f = fixture("true");
    f.agent = ClaudeReviewAgent::new(f.dir.path().join("nope"));
    let Err(e) = f.agent.start(&f.spec).await else {
        panic!("expected error");
    };
    assert_eq!(e.kind, PortErrorKind::Missing);
}

#[test]
fn schema_is_object_with_required_fields() {
    let s = draft_schema();
    assert_eq!(s["required"], json!(["verdict", "summary", "comments"]));
    assert_eq!(
        s["properties"]["comments"]["items"]["properties"]["line"]["minimum"],
        1
    );
}
