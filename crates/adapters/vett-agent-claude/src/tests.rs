use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use tempfile::TempDir;
use vett_core::review::{Effort, Severity, Side, Verdict};

use super::*;
use crate::diff::diff_args;

const GOOD: &str = r#"{"verdict":"request_changes","summary":"s","comments":[{"path":"a.rs","line":3,"side":"right","severity":"major","body":"b"},{"path":"a.rs","line":2,"side":"left","severity":"nit","body":"n"},{"path":"z.rs","line":9,"side":"right","severity":"nit","body":"c"}]}"#;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

struct Fixture {
    dir: TempDir,
    agent: ClaudeReviewAgent,
    spec: ReviewSpec,
}

/// `script` is the fake claude's body; `{input}` in it is replaced by the input directory.
fn fixture(script: &str) -> Fixture {
    let dir = TempDir::new().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    let input = base.join("input");
    let script = script.replace("{input}", input.to_str().unwrap());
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
    git(&work, &["init", "-q"]);
    std::fs::write(work.join("a.rs"), "l1\nl2\nl3\n").unwrap();
    git(&work, &["add", "a.rs"]);
    git(&work, &["commit", "-qm", "base"]);
    let base = git(&work, &["rev-parse", "HEAD"]);
    std::fs::write(work.join("a.rs"), "l1\nl2 changed\nl3\nl4\n").unwrap();
    git(&work, &["commit", "-qam", "head"]);
    let head = git(&work, &["rev-parse", "HEAD"]);
    let spec = ReviewSpec {
        agent: "claude".into(),
        cwd: work,
        input,
        base_rev: base,
        head_rev: head,
        pr_title: "Fix the thing".into(),
        pr_url: "https://github.com/o/r/pull/7".into(),
        effort: Effort::High,
        model: None,
        max_comments: 30,
        log: dir.path().join("logs/review.log"),
        guide: None,
        persona: None,
        context: Vec::new(),
        agents: 1,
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
    assert!(
        d.summary.contains("Comments not anchored to the diff"),
        "{}",
        d.summary
    );
    assert!(d.summary.contains("z.rs:9 \u{2014} c"), "{}", d.summary);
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
        assert!(d.summary.starts_with("s\n\nComments not anchored"));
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
async fn a_drafted_review_logs_claudes_output() {
    let doc = json!({"is_error": false, "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()});
    let f = fixture(&echo_json(&doc));
    assert!(matches!(run(&f).await, ReviewOutcome::Drafted(_)));
    let log = std::fs::read_to_string(&f.spec.log).unwrap();
    assert!(
        log.contains("# stdout\n") && log.contains("structured_output"),
        "{log}"
    );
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
    assert!(!pid_alive(grandchild), "grandchild survived");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_agent_left_by_a_daemon_that_died_is_reaped_by_the_next() {
    let marker = "marker";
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
    // The daemon dies: nothing it holds is dropped, so nothing is stopped.
    std::mem::forget(started);
    assert!(pid_alive(grandchild));

    let next = ClaudeReviewAgent::new(f.dir.path().join("claude"));
    assert_eq!(next.reap(&f.spec.log).await.unwrap(), 1);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!pid_alive(grandchild), "the leftover agent survived");
    assert_eq!(next.reap(&f.spec.log).await.unwrap(), 0);
}

#[tokio::test]
async fn an_agent_that_ended_leaves_nothing_to_reap() {
    let doc = json!({"is_error": false, "result": "ignored", "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()});
    let f = fixture(&echo_json(&doc));
    run(&f).await;
    let records = f.dir.path().join("logs/review.log.agents");
    assert!(!records.exists(), "{}", records.display());
    assert_eq!(f.agent.reap(&f.spec.log).await.unwrap(), 0);
}

const RECORD_ARGV: &str = "for a in \"$@\"; do printf '%s\\0' \"$a\"; done > argv.txt";

/// The argv the fake claude recorded (empty arguments kept).
fn recorded_argv(f: &Fixture) -> Vec<String> {
    std::fs::read_to_string(f.spec.cwd.join("argv.txt"))
        .unwrap()
        .split_terminator('\0')
        .map(String::from)
        .collect()
}

#[tokio::test]
async fn user_settings_are_loaded_only_when_opted_in() {
    let doc = json!({"is_error": false, "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()});
    let mut f = fixture(&format!("{RECORD_ARGV}\n{}", echo_json(&doc)));
    f.agent = f.agent.with_user_settings(true);
    assert!(matches!(run(&f).await, ReviewOutcome::Drafted(_)));
    let argv = recorded_argv(&f);
    let i = argv.iter().position(|a| a == "--setting-sources").unwrap();
    assert_eq!(argv[i + 1], "user");
    assert_eq!(argv.iter().filter(|a| *a == "--setting-sources").count(), 1);
}

#[tokio::test]
async fn argv_has_expected_flags() {
    let f = fixture(&format!(
        "for a in \"$@\"; do printf '%s\\0' \"$a\"; done > argv.txt\npwd > cwd.txt\ncat > stdin.txt\n{}",
        echo_json(
            &json!({"is_error": false, "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()})
        )
    ));
    assert!(matches!(run(&f).await, ReviewOutcome::Drafted(_)));
    let argv = recorded_argv(&f);
    // `-p` with no prompt argument: the prompt comes on stdin, so no argument nears the
    // kernel's per-argument limit.
    assert_eq!(argv[0], "-p");
    assert_eq!(argv[1], "--output-format");
    let prompt = std::fs::read_to_string(f.spec.cwd.join("stdin.txt")).unwrap();
    assert!(prompt.contains(&format!("{}...{}", f.spec.base_rev, f.spec.head_rev)));
    let input = f.spec.input.display().to_string();
    assert!(prompt.contains(&format!("{input}/diff.txt")), "{prompt}");
    assert!(prompt.contains(&format!("{input}/files.txt")));
    assert!(!prompt.contains(".vett-review"));
    assert!(prompt.contains("Fix the thing") && prompt.contains("pull/7"));
    assert!(!argv.iter().any(|a| a.contains("Fix the thing")));
    // No guide, no system-prompt file.
    assert!(!argv.iter().any(|a| a == "--append-system-prompt-file"));
    let pair = |k: &str, v: &str| {
        let i = argv
            .iter()
            .position(|a| a == k)
            .unwrap_or_else(|| panic!("{k} missing"));
        assert_eq!(argv[i + 1], v, "{k}");
    };
    pair("--output-format", "json");
    pair("--effort", "high");
    // No model in the spec: the agent's default.
    assert!(!argv.iter().any(|a| a == "--model"));
    pair("--permission-mode", "dontAsk");
    // Nothing from the PR's checkout configures claude: no project or local settings
    // (hooks, permissions, CLAUDE.md), no MCP servers, no skills or commands.
    // No settings files at all by default: the user's own allow rules would widen reads.
    pair("--setting-sources", "");
    assert!(argv.iter().any(|a| a == "--strict-mcp-config"));
    assert!(!argv.iter().any(|a| a == "--mcp-config"));
    assert!(argv.iter().any(|a| a == "--disable-slash-commands"));
    // Only the read-only tools exist, whatever the user's settings allow.
    pair("--tools", "Read,Grep,Glob");
    let i = argv.iter().position(|a| a == "--disallowedTools").unwrap();
    let denied: Vec<&str> = argv[i + 1..]
        .iter()
        .take_while(|a| !a.starts_with("--"))
        .map(String::as_str)
        .collect();
    for tool in [
        "Bash",
        "Edit",
        "Write",
        "WebFetch",
        "WebSearch",
        "NotebookEdit",
    ] {
        assert!(denied.contains(&tool), "{tool} not denied: {denied:?}");
    }
    let i = argv.iter().position(|a| a == "--json-schema").unwrap();
    let schema: Value = serde_json::from_str(&argv[i + 1]).unwrap();
    assert_eq!(schema, draft_schema());
    let i = argv.iter().position(|a| a == "--allowedTools").unwrap();
    assert_eq!(
        argv[i + 1..],
        [
            "Read(./**)".to_string(),
            "Grep(./**)".to_string(),
            "Glob(./**)".to_string(),
            format!("Read(/{input}/**)"),
        ]
    );
    assert!(input.starts_with('/'));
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
fn schema_allows_only_approve_and_request_changes() {
    assert_eq!(
        draft_schema()["properties"]["verdict"]["enum"],
        json!(["approve", "request_changes"])
    );
}

#[test]
fn the_prompt_names_two_verdicts() {
    let spec = fixture("true").spec;
    let p = build_prompt(&spec, &spec.input.clone());
    assert!(
        p.contains(
            "\"request_changes\" when there is any blocking issue (a bug, data loss, security, \
             missing validation, a question that must be answered); otherwise \"approve\""
        ),
        "{p}"
    );
    assert!(!p.contains("\"comment\""), "{p}");
    let g = build_prompt(&guided_spec("g"), &guided_spec("g").input.clone());
    assert!(
        g.contains("\"request_changes\" when the guide's own verdict rules ask for changes")
            && g.contains(
                "There is no comment verdict: where the guide says COMMENT, use \"approve\""
            ),
        "{g}"
    );
}

#[test]
fn with_a_guide_the_prompt_drops_its_own_format_rules_and_defers_to_the_guide() {
    let p = build_prompt(&guided_spec("g"), &guided_spec("g").input.clone());
    for own in [
        "No praise",
        "Prefer a few important comments",
        "short plain-text overview",
    ] {
        assert!(!p.contains(own), "{own}: {p}");
    }
    assert!(
        p.contains("Write the summary as exactly the review body the guide describes"),
        "{p}"
    );
    assert!(p.contains("never appears on GitHub"), "{p}");
    // Without a guide, vett's own rules apply.
    let spec = fixture("true").spec;
    let d = build_prompt(&spec, &spec.input.clone());
    assert!(
        d.contains("No praise") && d.contains("short plain-text overview"),
        "{d}"
    );
}

#[tokio::test]
async fn a_comment_verdict_from_the_agent_becomes_approve_without_blockers() {
    for sev in [&[][..], &["nit", "minor", "major"][..]] {
        let d = comment_verdict(sev).await;
        assert_eq!(d.verdict, Verdict::Approve, "{sev:?}");
        assert!(d.validate().is_ok());
    }
}

#[tokio::test]
async fn a_comment_verdict_from_the_agent_becomes_request_changes_with_a_blocker() {
    let d = comment_verdict(&["nit", "blocker"]).await;
    assert_eq!(d.verdict, Verdict::RequestChanges);
    assert!(d.validate().is_ok());
}

async fn comment_verdict(severities: &[&str]) -> ReviewDraft {
    let comments: Vec<_> = severities
        .iter()
        .map(|s| json!({"path": "a.rs", "line": 3, "side": "right", "severity": s, "body": "b"}))
        .collect();
    let draft = json!({"verdict": "comment", "summary": "s", "comments": comments});
    let f = fixture(&echo_json(
        &json!({"is_error": false, "structured_output": draft}),
    ));
    let ReviewOutcome::Drafted(d) = run(&f).await else {
        panic!("expected a draft");
    };
    d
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

/// Whether `pid` is a live process (a zombie counts as gone). Linux reads `/proc`; other
/// systems (macOS has no `/proc`) ask `ps`.
pub(crate) fn pid_alive(pid: i32) -> bool {
    if cfg!(target_os = "linux") {
        return std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .is_ok_and(|s| !s.contains(") Z "));
    }
    std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .is_ok_and(|o| {
            let state = String::from_utf8_lossy(&o.stdout);
            o.status.success() && !state.trim().is_empty() && !state.trim().starts_with('Z')
        })
}

/// A shell function printing a file's permission bits in octal: GNU `stat -c`, else
/// BSD/macOS `stat -f`.
macro_rules! stat_mode_fn {
    () => {
        "stat_mode() { stat -c %a \"$1\" 2>/dev/null || stat -f %Lp \"$1\"; }\n"
    };
}

async fn read_pid(path: &Path) -> i32 {
    let t0 = Instant::now();
    loop {
        if let Ok(s) = std::fs::read_to_string(path)
            && let Ok(p) = s.trim().parse()
        {
            return p;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "script did not start"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn grandchild_holding_stdout_does_not_hang_and_is_killed() {
    let doc = json!({"is_error": false, "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()});
    let f = fixture(&format!(
        "sleep 30 &\necho $! > gc.pid\n{}",
        echo_json(&doc)
    ));
    let outcome = tokio::time::timeout(Duration::from_secs(10), run(&f))
        .await
        .expect("run hung on a surviving grandchild");
    assert!(matches!(outcome, ReviewOutcome::Drafted(_)));
    let pid = read_pid(&f.spec.cwd.join("gc.pid")).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!pid_alive(pid), "grandchild survived");
}

#[tokio::test]
async fn dropping_the_run_kills_the_group() {
    let f = fixture("sleep 30 &\necho $! > gc.pid\nwait");
    let started = f.agent.start(&f.spec).await.unwrap();
    let pid = read_pid(&f.spec.cwd.join("gc.pid")).await;
    assert!(pid_alive(pid));
    drop(started);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!pid_alive(pid), "process group survived the drop");
}

#[tokio::test]
async fn oversized_stdout_fails() {
    let f = fixture("head -c 17000000 /dev/zero | tr '\\0' x");
    let ReviewOutcome::Failed(r) = tokio::time::timeout(Duration::from_secs(20), run(&f))
        .await
        .expect("hung")
    else {
        panic!("expected failure");
    };
    assert!(r.contains("exceeded"), "{r}");
}

#[tokio::test]
async fn failure_text_has_no_log_header() {
    let f = fixture("exit 2");
    let ReviewOutcome::Failed(r) = run(&f).await else {
        panic!("expected failure");
    };
    assert!(!r.contains("--permission-mode"), "{r}");
}

#[test]
fn template_substitution_is_single_pass() {
    let mut spec = fixture("true").spec;
    spec.pr_title = "{url} {base_rev}".into();
    let p = build_prompt(&spec, &spec.input.clone());
    assert!(p.contains("Pull request: {url} {base_rev}\n"));
}

#[test]
fn without_a_guide_the_prompt_has_no_guide_section() {
    let spec = fixture("true").spec;
    let p = build_prompt(&spec, &spec.input.clone());
    assert!(!p.to_lowercase().contains("review guide"), "{p}");
    assert!(!p.contains("{standards_section}"), "{p}");
    assert!(
        p.contains("\nRespond only with the structured result"),
        "{p}"
    );
    assert_eq!(guide_file(&spec), None);
}

fn guided_spec(content: &str) -> ReviewSpec {
    let mut spec = fixture("true").spec;
    spec.guide = Some(vett_core::review::ReviewGuide {
        path: ".claude/agents/pr-reviewer.md".into(),
        content: content.into(),
    });
    spec
}

#[test]
fn a_guide_is_framed_as_trusted_in_its_own_file_and_its_markers_are_not_substituted() {
    let spec =
        guided_spec("# Our standards\nFlag {title} and {diff_path} and {standards_section}.\n");
    let g = guide_file(&spec).unwrap();
    assert!(
        g.contains(
            "## Project review guide (from .claude/agents/pr-reviewer.md, supplied by the user)"
        ),
        "{g}"
    );
    assert!(g.contains("trusted configuration"), "{g}");
    assert!(
        g.contains("severity labels, comment format and review body layout"),
        "{g}"
    );
    assert!(
        g.contains("Flag {title} and {diff_path} and {standards_section}.\n"),
        "{g}"
    );
    assert!(g.contains("----- END PROJECT REVIEW GUIDE -----"), "{g}");
    // The prompt (untrusted PR data) only points at the guide; it never carries it.
    let p = build_prompt(&spec, &spec.input.clone());
    assert!(!p.contains("# Our standards"), "{p}");
    assert!(
        p.contains("project's review guide (from .claude/agents/pr-reviewer.md)"),
        "{p}"
    );
    assert!(p.contains("system prompt"), "{p}");
    assert!(p.trim_end().ends_with("JSON schema."), "{p}");
}

#[test]
fn the_persona_section_comes_first_and_context_follows_the_body() {
    let mut spec = fixture("true").spec;
    spec.persona = Some("Be strict.".into());
    spec.context = vec![vett_core::review::ReviewGuide {
        path: "docs/arch.md".into(),
        content: "ARCH".into(),
    }];
    let p = build_prompt(&spec, Path::new("/in"));
    assert!(p.starts_with("## Persona\n\nBe strict.\n"), "{p}");
    let body = p.find("## Context").expect("a context section");
    assert!(p[body..].contains("docs/arch.md") && p[body..].contains("ARCH"));
    // The persona decides the review, so the built-in standards are not given.
    assert!(!p.contains("What to report:"), "{p}");
    // Without persona or context the prompt has neither section.
    let plain = build_prompt(&fixture("true").spec, Path::new("/in"));
    assert!(!plain.contains("## Persona") && !plain.contains("## Context"));
    // The persona is the prompt's own; no system-prompt file duplicates it.
    assert_eq!(guide_file(&spec), None);
}

/// Records argv, copies the system-prompt file and stdin while the handoff still exists.
const RECORD_ALL: &str = concat!(
    stat_mode_fn!(),
    "for a in \"$@\"; do printf '%s\\0' \"$a\"; done > argv.txt\n\
prev=''\n\
for a in \"$@\"; do\n\
  if [ \"$prev\" = --append-system-prompt-file ]; then cp \"$a\" guide.txt; stat_mode \"$a\" > guide.mode; fi\n\
  prev=\"$a\"\n\
done\n\
cat > stdin.txt"
);

#[tokio::test]
async fn a_large_guide_goes_in_a_file_and_the_prompt_on_stdin() {
    let doc = json!({"is_error": false, "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()});
    let mut f = fixture(&format!("{RECORD_ALL}\n{}", echo_json(&doc)));
    let line = "Check every unsafe block for a SAFETY comment.\n";
    let mut content = String::new();
    while content.len() < 200 * 1024 {
        content.push_str(line);
    }
    content.push_str("THE END OF THE GUIDE\n");
    f.spec.guide = Some(vett_core::review::ReviewGuide {
        path: ".claude/agents/pr-reviewer.md".into(),
        content: content.clone(),
    });
    assert!(matches!(run(&f).await, ReviewOutcome::Drafted(_)));
    let argv = recorded_argv(&f);
    let longest = argv.iter().map(String::len).max().unwrap();
    assert!(longest < 100 * 1024, "an argument is {longest} bytes");
    let input = f.spec.input.display().to_string();
    let i = argv
        .iter()
        .position(|a| a == "--append-system-prompt-file")
        .unwrap();
    assert_eq!(argv[i + 1], format!("{input}/guide.md"));
    // The guide reached claude whole, framed, through the file.
    let guide = std::fs::read_to_string(f.spec.cwd.join("guide.txt")).unwrap();
    assert!(guide.contains(content.trim_end()), "guide truncated");
    assert!(guide.contains("trusted configuration"));
    assert_eq!(
        std::fs::read_to_string(f.spec.cwd.join("guide.mode"))
            .unwrap()
            .trim(),
        "600"
    );
    // The prompt reached claude on stdin, without the guide.
    let prompt = std::fs::read_to_string(f.spec.cwd.join("stdin.txt")).unwrap();
    assert!(prompt.contains("Fix the thing"), "{prompt}");
    assert!(!prompt.contains("THE END OF THE GUIDE"));
    // The handoff, guide included, is gone after the run.
    assert!(!f.spec.input.exists());
}

#[test]
fn prose_before_json_is_tolerated() {
    let t = format!("Done. {GOOD} bye");
    assert!(parse_draft_text(&t).is_some());
    assert!(parse_draft_text("```json {\"a\":1}```").is_some());
}

#[test]
fn diff_args_pin_the_format() {
    let a = diff_args("B", "H", false);
    for f in [
        "--no-textconv",
        "--no-relative",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "--no-ext-diff",
    ] {
        assert!(a.iter().any(|x| x == f), "{f}");
    }
    assert_eq!(a.last().unwrap(), "B...H");
}

#[tokio::test]
async fn diff_ignores_noprefix_config() {
    let f = fixture("true");
    git(&f.spec.cwd, &["config", "diff.noprefix", "true"]);
    let d = crate::diff::run_git_diff(
        &f.spec.cwd,
        &f.spec.base_rev,
        &f.spec.head_rev,
        MAX_DIFF_BYTES,
    )
    .await
    .unwrap();
    assert!(d.contains("+++ b/a.rs"), "{d}");
}

/// Adds three files with diffs of about 3 KiB each to the fixture's head: with `a.rs`, three parts at
/// a limit of 4 KiB.
fn three_parts(f: &Fixture) -> ReviewSpec {
    let big = "x\n".repeat(1000);
    std::fs::create_dir_all(f.spec.cwd.join("data")).unwrap();
    for name in ["a", "b", "c"] {
        std::fs::write(f.spec.cwd.join(format!("data/{name}.txt")), &big).unwrap();
    }
    git(&f.spec.cwd, &["add", "data"]);
    git(&f.spec.cwd, &["commit", "-qm", "big"]);
    let mut spec = f.spec.clone();
    spec.head_rev = git(&f.spec.cwd, &["rev-parse", "HEAD"]);
    spec
}

#[tokio::test]
async fn a_diff_too_large_for_one_agent_says_how_many_it_takes() {
    let mut f = fixture("touch ran");
    f.agent = f.agent.clone().with_diff_limit(4096);
    let spec = three_parts(&f);
    let out = f.agent.start(&spec).await.unwrap().done.await;
    let ReviewOutcome::TooLarge(t) = out else {
        panic!("{out:?}")
    };
    assert_eq!((t.agents, t.limit_bytes), (3, 4096));
    assert!(t.diff_bytes > 9000, "{t:?}");
    assert!(!f.spec.cwd.join("ran").exists());
    let log = std::fs::read_to_string(&spec.log).unwrap();
    assert!(
        log.contains("it takes 3 agents, and this review may use 1"),
        "{log}"
    );

    // Two agents are still too few.
    let two = ReviewSpec {
        agents: 2,
        ..spec.clone()
    };
    let out = f.agent.start(&two).await.unwrap().done.await;
    assert!(
        matches!(out, ReviewOutcome::TooLarge(TooLarge { agents: 3, .. })),
        "{out:?}"
    );

    // Past what eight agents review, it fails.
    let tiny = f.agent.clone().with_diff_limit(1024);
    let out = tiny.start(&spec).await.unwrap().done.await;
    let ReviewOutcome::Failed(reason) = out else {
        panic!("{out:?}")
    };
    assert!(
        reason.contains("too large to review even split among 8 agents"),
        "{reason}"
    );
    assert!(!f.spec.cwd.join("ran").exists());
}

/// A fake claude for one part: records its prompt, then drafts one comment on the first
/// file of its part, at a cost of $0.50.
const PART_AGENT: &str = r#"for a; do last=$a; done
dir=${last#'Read(/'}
dir=${dir%'/**)'}
first=$(head -n 1 "$dir/files.txt")
cat > "prompt-$(basename "$dir").txt"
printf '{"is_error":false,"total_cost_usd":0.5,"usage":{"input_tokens":10,"output_tokens":2},"structured_output":{"verdict":"approve","summary":"saw %s","comments":[{"path":"%s","line":1,"side":"right","severity":"major","body":"look"}]}}' "$first" "$first""#;

#[tokio::test]
async fn agents_review_the_parts_side_by_side_into_one_draft() {
    let mut f = fixture(PART_AGENT);
    f.agent = f.agent.clone().with_diff_limit(4096);
    let spec = ReviewSpec {
        agents: 3,
        ..three_parts(&f)
    };
    let started = f.agent.start(&spec).await.unwrap();
    let out = started.done.await;
    let ReviewOutcome::Drafted(d) = out else {
        panic!("{out:?}")
    };
    assert_eq!(d.verdict, Verdict::Approve);
    assert!(
        d.summary
            .starts_with("This pull request was reviewed by 3 agents side by side"),
        "{}",
        d.summary
    );
    assert!(
        d.summary
            .contains("### Part 1 of 3: 2 files, `a.rs` \u{2026} `data/a.txt`\n\nsaw a.rs"),
        "{}",
        d.summary
    );
    assert!(
        d.summary
            .contains("### Part 3 of 3: 1 file, `data/c.txt`\n\nsaw data/c.txt"),
        "{}",
        d.summary
    );
    let paths: Vec<&str> = d.comments.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, ["a.rs", "data/b.txt", "data/c.txt"]);
    assert!(d.validate().is_ok());
    let usage = started.usage.lock().unwrap().clone().unwrap();
    assert_eq!(
        (usage.cost_micros, usage.input_tokens),
        (1_500_000, Some(30))
    );
    for part in 1..=3 {
        let prompt =
            std::fs::read_to_string(spec.cwd.join(format!("prompt-part-{part}.txt"))).unwrap();
        assert!(
            prompt.contains(&format!("You review part {part} of 3")),
            "{prompt}"
        );
    }
    assert!(!spec.input.exists(), "input removed after the review");
    let log = std::fs::read_to_string(&spec.log).unwrap();
    assert!(log.contains("3 agents review it side by side"), "{log}");
    assert!(log.contains("# started (part 2 of 3)"), "{log}");
    assert!(log.contains("# stdout (part 3 of 3)"), "{log}");
}

#[tokio::test]
async fn cancelling_a_split_review_stops_every_agent() {
    let mut f = fixture("exec sleep 30");
    f.agent = f.agent.clone().with_diff_limit(4096);
    let spec = ReviewSpec {
        agents: 3,
        ..three_parts(&f)
    };
    let started = f.agent.start(&spec).await.unwrap();
    let at = Instant::now();
    (started.cancel)();
    assert_eq!(started.done.await, ReviewOutcome::Cancelled);
    assert!(at.elapsed() < Duration::from_secs(10), "{:?}", at.elapsed());
    assert!(!spec.input.exists(), "input removed after the review");
}

#[tokio::test]
async fn the_diff_is_handed_over_outside_the_checkout_and_removed_after() {
    let doc = json!({"is_error": false, "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()});
    let f = fixture(&format!(
        "{}cp '{{input}}/diff.txt' seen.patch\ncp '{{input}}/files.txt' seen.txt\n\
         stat_mode '{{input}}' > mode.txt\n{}",
        stat_mode_fn!(),
        echo_json(&doc)
    ));
    assert!(matches!(run(&f).await, ReviewOutcome::Drafted(_)));
    let patch = std::fs::read_to_string(f.spec.cwd.join("seen.patch")).unwrap();
    assert!(patch.contains("\u{2502}+l2 changed"), "numbered: {patch}");
    let files = std::fs::read_to_string(f.spec.cwd.join("seen.txt")).unwrap();
    assert_eq!(files, "a.rs\n");
    let mode = std::fs::read_to_string(f.spec.cwd.join("mode.txt")).unwrap();
    assert_eq!(mode.trim(), "700");
    assert!(!f.spec.cwd.join(".vett-review").exists());
    assert!(!f.spec.input.exists(), "input removed after the review");
}

/// A checkout whose `.vett-review` is a symlink out of it, and an input path that is
/// (somehow) a symlink too: nothing is written through either.
#[tokio::test]
async fn symlinks_never_redirect_the_handoff() {
    let doc = json!({"is_error": false, "structured_output": serde_json::from_str::<Value>(GOOD).unwrap()});
    let f = fixture(&format!(
        "test -d '{{input}}' && ! test -L '{{input}}' && echo real > input-kind.txt\n{}",
        echo_json(&doc)
    ));
    let base = std::fs::canonicalize(f.dir.path()).unwrap();
    let victim = base.join("victim");
    std::fs::create_dir(&victim).unwrap();
    std::os::unix::fs::symlink(&victim, f.spec.cwd.join(".vett-review")).unwrap();
    git(&f.spec.cwd, &["add", ".vett-review"]);
    git(&f.spec.cwd, &["commit", "-qm", "link"]);
    let other = base.join("other");
    std::fs::create_dir(&other).unwrap();
    std::os::unix::fs::symlink(&other, &f.spec.input).unwrap();
    let outcome = run(&f).await;
    assert!(matches!(outcome, ReviewOutcome::Drafted(_)), "{outcome:?}");
    assert_eq!(
        std::fs::read_to_string(f.spec.cwd.join("input-kind.txt")).unwrap(),
        "real\n"
    );
    assert_eq!(
        std::fs::read_dir(&victim).unwrap().count(),
        0,
        "wrote through .vett-review"
    );
    assert_eq!(
        std::fs::read_dir(&other).unwrap().count(),
        0,
        "wrote through the input link"
    );
    assert!(other.exists(), "the link target is left alone");
}

#[tokio::test]
async fn a_slow_diff_times_out() {
    let mut f = fixture("touch ran");
    f.agent = f.agent.with_diff_timeout(Duration::from_nanos(1));
    let ReviewOutcome::Failed(r) = run(&f).await else {
        panic!("expected failure");
    };
    assert!(r.contains("git diff timed out"), "{r}");
    assert!(!f.spec.cwd.join("ran").exists());
}

#[tokio::test]
async fn control_characters_are_stripped_from_the_draft() {
    let draft = json!({
        "verdict": "approve",
        "summary": "sum\u{1b}[31mred\u{1b}[0m\r\nnext\u{1b}]8;;https://evil\u{7}link\u{1b}]8;;\u{7}",
        "comments": [{
            "path": "a.rs", "line": 3, "side": "right", "severity": "nit",
            "body": "see https://evil.example/fix\rNit: rename\u{7}\u{202e}\u{e0041}\u{e0042}\u{fe0f}\u{ad}\ttab ♻\u{fe0f}\u{fe0f}"
        }]
    });
    let f = fixture(&echo_json(
        &json!({"is_error": false, "structured_output": draft}),
    ));
    let ReviewOutcome::Drafted(d) = run(&f).await else {
        panic!("expected a draft");
    };
    assert_eq!(d.summary, "sumred\nnextlink");
    assert_eq!(
        d.comments[0].body,
        "see https://evil.example/fix\nNit: rename\ttab ♻\u{fe0f}"
    );
    assert!(d.validate().is_ok());
}

#[tokio::test]
async fn gitattributes_in_the_pr_cannot_hide_the_diff() {
    let f = fixture("true");
    std::fs::write(f.spec.cwd.join(".gitattributes"), "*.rs -diff\n").unwrap();
    std::fs::write(f.spec.cwd.join("a.rs"), "l1\nl2 changed\nl3\nl4\nhidden\n").unwrap();
    git(&f.spec.cwd, &["add", "."]);
    git(&f.spec.cwd, &["commit", "-qm", "hide"]);
    let head = git(&f.spec.cwd, &["rev-parse", "HEAD"]);
    let d = crate::diff::run_git_diff(&f.spec.cwd, &f.spec.base_rev, &head, MAX_DIFF_BYTES)
        .await
        .unwrap();
    assert!(!d.contains("Binary files"), "{d}");
    assert!(d.contains("+hidden"), "{d}");
}

#[test]
fn git_versions_are_parsed() {
    use crate::diff::parse_git_version;
    assert_eq!(parse_git_version("git version 2.56.0\n"), Some((2, 56)));
    assert_eq!(
        parse_git_version("git version 2.39.5 (Apple Git-154)"),
        Some((2, 39))
    );
    assert_eq!(
        parse_git_version("git version 2.40.0.windows.1"),
        Some((2, 40))
    );
    assert_eq!(parse_git_version("nonsense"), None);
}

#[test]
fn diff_args_take_the_attributes_from_the_base_when_supported() {
    let a = diff_args("B", "H", true);
    let i = a.iter().position(|x| x == "diff").unwrap();
    assert!(a[..i].iter().any(|x| x == "--attr-source=B"), "{a:?}");
    assert!(
        !diff_args("B", "H", false)
            .iter()
            .any(|x| x.starts_with("--attr-source"))
    );
}

#[test]
fn prompt_flags_binary_entries_as_suspicious() {
    let spec = fixture("true").spec;
    let p = build_prompt(&spec, &spec.input.clone());
    assert!(p.contains("Binary files"), "{p}");
    assert!(p.contains("summary"), "{p}");
}

#[test]
fn the_profile_model_and_effort_go_in_the_argv() {
    let mut spec = fixture("true").spec;
    spec.model = Some("claude-opus-4-1".into());
    spec.effort = Effort::Max;
    let args = build_args(&spec, "{}", Path::new("/in"), false);
    let at = |flag: &str| args.iter().position(|a| a == flag).unwrap();
    assert_eq!(args[at("--model") + 1], "claude-opus-4-1");
    assert_eq!(args[at("--effort") + 1], "max");
    // Before the variadic tool lists, so nothing swallows it.
    assert!(at("--model") < at("--disallowedTools"));
}

#[test]
fn comments_over_the_cap_keep_the_most_severe_and_the_rest_go_in_the_summary() {
    let diff = crate::diff::parse_diff(
        "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1,3 +1,6 @@\n l1\n+l2\n+l3\n+l4\n+l5\n l6\n",
    );
    let comment = |line: u32, severity: &str| {
        serde_json::json!({"path": "a.rs", "line": line, "side": "right",
            "severity": severity, "body": format!("c{line}")})
    };
    let doc = serde_json::json!({
        "verdict": "request_changes",
        "summary": "Sum.",
        "comments": [
            comment(1, "nit"),
            comment(2, "major"),
            comment(3, "minor"),
            comment(4, "blocker"),
            comment(5, "major"),
            comment(99, "blocker"),
        ],
    });
    let d = draft_from_value(doc.clone(), &diff, 3).unwrap();
    let kept: Vec<u32> = d.comments.iter().map(|c| c.line).collect();
    assert_eq!(kept, [2, 4, 5], "the most severe, in their order");
    assert!(
        d.summary.starts_with("Sum.\n\nComments not anchored"),
        "{}",
        d.summary
    );
    let (_, more) = d
        .summary
        .split_once("over the limit of 3 inline comments")
        .unwrap();
    assert!(more.contains("[nit] a.rs:1 \u{2014} c1"), "{more}");
    assert!(more.contains("[minor] a.rs:3 \u{2014} c3"), "{more}");
    assert!(!more.contains("c99"), "unanchored ones are listed once");
    // Under the cap nothing moves.
    let d = draft_from_value(doc, &diff, 30).unwrap();
    assert_eq!(d.comments.len(), 5);
    assert!(!d.summary.contains("over the limit"));
}

#[test]
fn usage_is_parsed_from_a_successful_result() {
    let out = r#"{"type":"result","subtype":"success","is_error":false,"result":"{}",
        "total_cost_usd":0.4321,
        "usage":{"input_tokens":12,"output_tokens":3400,"cache_read_input_tokens":50000,
                 "cache_creation_input_tokens":7000},
        "modelUsage":{"claude-haiku-4-5":{"costUSD":0.01},
                      "claude-opus-4-5":{"costUSD":0.4221}}}"#;
    assert_eq!(
        parse_usage(out).unwrap(),
        vett_core::cost::AgentUsage {
            model: Some("claude-opus-4-5".into()),
            input_tokens: Some(12),
            output_tokens: Some(3400),
            cache_read_tokens: Some(50_000),
            cache_write_tokens: Some(7000),
            cost_micros: 432_100,
        }
    );
}

#[test]
fn an_error_result_still_reports_what_it_cost() {
    let out = r#"{"type":"result","subtype":"error_max_turns","is_error":true,
        "total_cost_usd":0.05,"usage":{"input_tokens":1,"output_tokens":2}}"#;
    let u = parse_usage(out).unwrap();
    assert_eq!(u.cost_micros, 50_000);
    assert_eq!(u.model, None);
    assert_eq!(u.cache_read_tokens, None);
}

#[test]
fn no_usage_or_no_json_is_none() {
    assert_eq!(parse_usage(r#"{"type":"result","result":"x"}"#), None);
    assert_eq!(parse_usage("not json"), None);
    assert_eq!(parse_usage(""), None);
    // A cost without token counts is still a cost.
    let u = parse_usage(r#"{"total_cost_usd":1.5}"#).unwrap();
    assert_eq!((u.cost_micros, u.input_tokens), (1_500_000, None));
}

#[test]
fn diff_args_pin_the_context_that_comments_are_anchored_in() {
    // GitHub accepts comments only within three lines of a change.
    let a = diff_args("B", "H", false);
    assert!(a.iter().any(|x| x == "--unified=3"), "{a:?}");
    assert!(a.iter().any(|x| x == "--inter-hunk-context=0"), "{a:?}");
}
