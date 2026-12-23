//! Workflow runs, jobs and logs: across projects, reused, and only of registered ones.

use std::sync::Arc;

use vett_core::ci::Job;
use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_core::ports::Store;
use vett_core::services::ci::{CACHE_SECS, CiService};
use vett_core::services::forge_query::Scope;
use vett_testkit::builders::{project, slug, workflow_run};
use vett_testkit::fakes::{FakeForge, FixedClock, MemStore};

struct World {
    forge: Arc<FakeForge>,
    clock: Arc<FixedClock>,
    ci: CiService,
}

async fn world() -> World {
    let store = Arc::new(MemStore::default());
    let forge = Arc::new(FakeForge::default());
    let clock = Arc::new(FixedClock::default());
    for (n, name) in [(1, "widget"), (2, "gadget")] {
        let p = project(n, name, &format!("/src/{name}"), &format!("acme/{name}"));
        store.insert_project(&p).await.unwrap();
    }
    forge.add_run(workflow_run("acme/widget", 1, "2026-11-26T10:00:00Z"));
    forge.add_run(workflow_run("acme/gadget", 2, "2026-11-26T11:00:00Z"));
    let ci = CiService::new(store, forge.clone(), clock.clone());
    World { forge, clock, ci }
}

fn down() -> PortError {
    PortError::new(PortErrorKind::Unavailable, "down")
}

#[tokio::test]
async fn runs_come_newest_first_and_are_reused_for_a_while() {
    let w = world().await;
    let ids = |l: &vett_core::services::forge_query::Listing<vett_core::ci::WorkflowRun>| {
        l.items.iter().map(|r| r.id).collect::<Vec<_>>()
    };
    let first = w.ci.runs(Scope::All, 20, false).await.unwrap();
    assert_eq!(ids(&first), [2, 1]);
    assert_eq!(w.forge.ci_calls().len(), 2, "one call per repository");
    w.ci.runs(Scope::All, 10, false).await.unwrap();
    assert_eq!(w.forge.ci_calls().len(), 2, "reused");
    w.ci.runs(Scope::All, 30, false).await.unwrap();
    assert_eq!(w.forge.ci_calls().len(), 4, "more were asked for");
    w.ci.runs(Scope::All, 30, true).await.unwrap();
    assert_eq!(w.forge.ci_calls().len(), 6);
    w.clock.advance_secs(CACHE_SECS);
    w.ci.runs(Scope::All, 30, false).await.unwrap();
    assert_eq!(w.forge.ci_calls().len(), 8);
}

#[tokio::test]
async fn a_failing_repository_keeps_its_runs_and_hides_no_other() {
    let w = world().await;
    w.forge.fail_repo("acme/widget", down());
    let l = w.ci.runs(Scope::All, 20, false).await.unwrap();
    assert_eq!((l.items.len(), l.warnings.len()), (1, 1));
    assert_eq!(l.warnings[0].repo, slug("acme/widget"));
    w.ci.runs(Scope::All, 20, false).await.unwrap();
    assert_eq!(
        w.forge.ci_calls().len(),
        2,
        "a failure is not retried at once"
    );

    w.forge.restore_repo("acme/widget");
    w.ci.runs(Scope::All, 20, true).await.unwrap();
    for repo in ["acme/widget", "acme/gadget"] {
        w.forge.fail_repo(repo, down());
    }
    let l = w.ci.runs(Scope::All, 20, true).await.unwrap();
    assert_eq!(
        (l.items.len(), l.warnings.len()),
        (2, 2),
        "the earlier runs"
    );

    let w = world().await;
    for repo in ["acme/widget", "acme/gadget"] {
        w.forge.fail_repo(repo, down());
    }
    assert!(w.ci.runs(Scope::All, 20, false).await.is_err());
}

#[tokio::test]
async fn jobs_and_logs_are_reused_until_a_rerun() {
    let w = world().await;
    let repo = slug("acme/widget");
    let job = Job {
        id: 9,
        name: "test".into(),
        status: "completed".into(),
        conclusion: Some("failure".into()),
        started_at: None,
        completed_at: None,
        url: String::new(),
        steps: Vec::new(),
    };
    w.forge.set_jobs("acme/widget", 1, vec![job.clone()]);
    w.forge
        .set_job_log("acme/widget", 9, "one\n\u{1b}[31mtwo\u{1b}[0m\n");
    for _ in 0..2 {
        let jobs = w.ci.jobs(&repo, 1, false).await.unwrap();
        assert_eq!(jobs, std::slice::from_ref(&job));
        assert_eq!(w.ci.log(&repo, 9, 100).await.unwrap().text, "one\ntwo");
    }
    let short = w.ci.log(&repo, 9, 4).await.unwrap();
    assert_eq!((short.text.as_str(), short.truncated), ("two", true));
    assert_eq!(
        w.forge.ci_calls(),
        [("jobs", repo.clone(), 1), ("log", repo.clone(), 9)]
    );

    w.ci.runs(Scope::All, 20, false).await.unwrap();
    w.ci.rerun_failed(&repo, 1).await.unwrap();
    assert_eq!(w.forge.reruns(), [(repo.clone(), 1)]);
    w.ci.jobs(&repo, 1, false).await.unwrap();
    w.ci.runs(Scope::All, 20, false).await.unwrap();
    let after: Vec<_> = w.forge.ci_calls().into_iter().skip(4).collect();
    assert_eq!(after, [("jobs", repo.clone(), 1), ("runs", repo, 20)]);
}

#[tokio::test]
async fn other_repositories_are_refused() {
    let w = world().await;
    let other = slug("nobody/here");
    let refused = |e| matches!(e, CoreError::NotFound { .. });
    assert!(refused(w.ci.jobs(&other, 1, false).await.unwrap_err()));
    assert!(refused(w.ci.log(&other, 1, 100).await.unwrap_err()));
    assert!(refused(w.ci.rerun_failed(&other, 1).await.unwrap_err()));
    assert_eq!(w.forge.ci_calls(), []);
    assert_eq!(w.forge.reruns(), []);
}
