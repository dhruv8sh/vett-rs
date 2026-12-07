//! The review pipeline with the real git and claude adapters (claude is a fake script): a
//! hostile pull request cannot make the review write or read outside its checkout.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use vett_agent_claude::ClaudeReviewAgent;
use vett_core::ports::Store;
use vett_core::review::ReviewState;
use vett_core::services::events::EventLog;
use vett_core::services::reviews::{ReviewPaths, ReviewService, StartReview};
use vett_testkit::builders::{project, review_request};
use vett_testkit::fakes::{FakeForge, FixedClock, MemStore, RecordingPublisher, SeqIds};
use vett_vcs_git::GitVcs;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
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
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn write_script(path: &Path, body: &str) {
    use std::io::Write as _;
    let mut f = std::fs::File::create(path).unwrap();
    f.write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
        .unwrap();
    f.sync_all().unwrap();
    drop(f);
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// `<base>/widget`, a clone of an origin whose pull request #1 adds symlinks to `secret`
/// and `victim` (as `.vett-review` and `input/diff.txt`) and changes `a.txt`.
fn hostile_repo(base: &Path, secret: &Path, victim: &Path) -> PathBuf {
    // origin with main and a pull request that adds symlinks out of the checkout.
    let origin = base.join("origin.git");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "--bare", "-b", "main"]);
    let seed = base.join("seed");
    std::fs::create_dir(&seed).unwrap();
    git(&seed, &["init", "-q", "-b", "main"]);
    std::fs::write(seed.join("a.txt"), "one\n").unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-q", "-m", "base"]);
    git(
        &seed,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    git(&seed, &["push", "-q", "origin", "main"]);
    git(&seed, &["checkout", "-q", "-b", "evil"]);
    std::fs::write(seed.join("a.txt"), "one\ntwo\n").unwrap();
    std::os::unix::fs::symlink(secret, seed.join("leak")).unwrap();
    std::os::unix::fs::symlink(victim, seed.join(".vett-review")).unwrap();
    std::fs::create_dir(seed.join("input")).unwrap();
    std::os::unix::fs::symlink(victim, seed.join("input/diff.txt")).unwrap();
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-q", "-m", "evil"]);
    git(&seed, &["push", "-q", "origin", "evil:refs/pull/1/head"]);
    let root = base.join("widget");
    git(
        base,
        &[
            "clone",
            "-q",
            origin.to_str().unwrap(),
            root.to_str().unwrap(),
        ],
    );

    root
}

#[tokio::test]
async fn a_hostile_pull_request_cannot_redirect_the_review() {
    let tmp = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(tmp.path()).unwrap();
    let secret = base.join("secret.txt");
    std::fs::write(&secret, "TOP SECRET\n").unwrap();
    let victim = base.join("victim");
    std::fs::create_dir(&victim).unwrap();

    let root = hostile_repo(&base, &secret, &victim);

    // A fake claude that reports what it finds in the checkout.
    let report_file = base.join("seen.txt");
    let claude = base.join("claude");
    write_script(
        &claude,
        &format!(
            "{{ test -L leak && echo leak-is-a-link; test -L .vett-review && echo dir-is-a-link; \
             cat leak; echo; pwd; }} > '{seen}'\n\
             printf '%s' '{{\"is_error\":false,\"structured_output\":{{\"verdict\":\"comment\",\
             \"summary\":\"ok\",\"comments\":[{{\"path\":\"a.txt\",\"line\":2,\"side\":\"right\",\
             \"severity\":\"nit\",\"body\":\"two?\"}}]}}}}'",
            seen = report_file.display()
        ),
    );

    let store = Arc::new(MemStore::default());
    let clock = Arc::new(FixedClock::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        Arc::new(RecordingPublisher::default()),
    ));
    let widget = project(1, "widget", root.to_str().unwrap(), "acme/widget");
    store.insert_project(&widget).await.unwrap();
    let forge = Arc::new(FakeForge::with_user("me"));
    forge.add_review_request(review_request("acme/widget", 1, "2026-11-26T08:00:00Z"));
    let work_dir = base.join("data/reviews");
    let reviews = Arc::new(ReviewService::new(
        store.clone(),
        store.clone(),
        Arc::new(vett_testkit::fakes::FakeSelectionFiles::default()),
        forge,
        Arc::new(GitVcs::new("git")),
        Arc::new(ClaudeReviewAgent::new(claude)),
        clock,
        Arc::new(SeqIds::default()),
        events,
        ReviewPaths {
            work_dir: work_dir.clone(),
            log_dir: base.join("data/logs"),
        },
        1,
    ));
    let run = reviews
        .start(StartReview {
            force_over_cap: false,
            agents: None,
            items: vec![(widget.id, 1)],
            profile: vett_core::settings::ProfileOverride {
                effort: Some("low".into()),
                ..Default::default()
            },
            guides: vett_core::services::reviews::GuidePlan::default(),
            priority: None,
        })
        .await
        .unwrap()
        .remove(0);
    let pumped = reviews.pump().await;
    assert!(pumped.error.is_none(), "{:?}", pumped.error);
    for done in pumped.started {
        done.await.unwrap();
    }

    let run = reviews.get(run.id).await.unwrap();
    assert_eq!(run.state, ReviewState::Drafted, "{:?}", run.reason);
    assert_eq!(run.draft.unwrap().comments.len(), 1, "anchored to the diff");
    let report = std::fs::read_to_string(&report_file).unwrap();
    assert!(
        !report.contains("is-a-link"),
        "symlinks checked out: {report}"
    );
    assert!(!report.contains("TOP SECRET"), "{report}");
    assert!(report.contains(&secret.display().to_string()), "{report}");
    assert!(
        report.contains(
            &work_dir
                .join(run.id.to_string())
                .join("wt")
                .display()
                .to_string()
        ),
        "{report}"
    );
    assert_eq!(
        std::fs::read_dir(&victim).unwrap().count(),
        0,
        "wrote outside"
    );
    assert_eq!(std::fs::read_to_string(&secret).unwrap(), "TOP SECRET\n");
    assert!(
        !work_dir.join(run.id.to_string()).exists(),
        "worktree and handoff removed: {:?}",
        std::fs::read_dir(&work_dir)
            .map(|d| d.map(|e| e.unwrap().path()).collect::<Vec<PathBuf>>())
    );
}
