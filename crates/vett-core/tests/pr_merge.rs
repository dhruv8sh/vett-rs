use std::path::PathBuf;
use std::sync::Arc;

use vett_core::error::CoreError;
use vett_core::event::EventKind;
use vett_core::forge::{CiCheck, CiConclusion, ItemState, MergeMethod, MergeState, PrMergeInfo};
use vett_core::ports::{Store, TaskStore};
use vett_core::project::{Project, RepoSlug};
use vett_core::services::events::EventLog;
use vett_core::services::pr_merge::MergeOpts;
use vett_core::services::tasks::TaskService;
use vett_core::task::{Task, TaskStatus};
use vett_testkit::builders::{project, task};
use vett_testkit::fakes::{FakeForge, FakeVcs, FixedClock, MemStore, RecordingPublisher, SeqIds};

const REPO: &str = "acme/widget";

/// What a refusal says, and the change to an otherwise mergeable pull request causing it.
type Case = (&'static str, fn(&mut PrMergeInfo));

struct Harness {
    store: Arc<MemStore>,
    forge: Arc<FakeForge>,
    publisher: Arc<RecordingPublisher>,
    tasks: TaskService,
    project: Project,
    task: Task,
}

async fn harness() -> Harness {
    let store = Arc::new(MemStore::default());
    let widget = project(1, "widget", "/src/widget", REPO);
    store.insert_project(&widget).await.unwrap();
    let mut t = task(1, &widget, "fix-login");
    t.status = TaskStatus::InReview;
    t.pr_number = Some(7);
    store.insert_task(&t).await.unwrap();
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        publisher.clone(),
    ));
    let forge = Arc::new(FakeForge::default());
    let tasks = TaskService::new(
        store.clone(),
        store.clone(),
        Arc::new(FakeVcs::default()),
        forge.clone(),
        clock,
        Arc::new(SeqIds::default()),
        events,
        PathBuf::from("/data/worktrees"),
    );
    forge.set_merge_info(REPO, info(&t.branch));
    Harness {
        store,
        forge,
        publisher,
        tasks,
        project: widget,
        task: t,
    }
}

/// An open, mergeable pull request #7 with passing checks; merge commits and squash allowed.
fn info(head: &str) -> PrMergeInfo {
    PrMergeInfo {
        number: 7,
        state: ItemState::Open,
        is_draft: false,
        head_ref: head.to_string(),
        head_sha: "abc123".into(),
        mergeable: MergeState::Mergeable,
        checks: vec![check("test", CiConclusion::Success)],
        methods: vec![MergeMethod::Merge, MergeMethod::Squash],
    }
}

fn check(name: &str, state: CiConclusion) -> CiCheck {
    CiCheck {
        name: name.into(),
        state,
        detail: String::new(),
        url: None,
    }
}

fn repo() -> RepoSlug {
    REPO.parse().unwrap()
}

#[tokio::test]
async fn merges_settles_the_task_caches_the_state_and_emits() {
    let h = harness().await;
    let report = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap();

    assert_eq!(report.method, Some(MergeMethod::Merge));
    assert_eq!(h.forge.merges(), [(repo(), 7, MergeMethod::Merge)]);
    assert!(report.settled);
    let task = h.store.get_task(h.task.id).await.unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Done);
    assert_eq!(report.task.unwrap().status, TaskStatus::Done);

    let cached = h.store.list_cached_prs(Some(h.project.id)).await.unwrap();
    assert!(
        cached
            .iter()
            .any(|p| p.number == 7 && p.state == ItemState::Merged)
    );

    let kinds: Vec<EventKind> = h.publisher.events().iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [EventKind::TaskUpdated, EventKind::PrMerged]);
    let merged = h.publisher.events().pop().unwrap();
    assert_eq!(merged.payload["method"], "merge");
    assert_eq!(merged.payload["number"], 7);
    assert_eq!(merged.payload["task_slug"], "fix-login");
}

#[tokio::test]
async fn uses_the_method_asked_for_and_refuses_one_the_repository_forbids() {
    let h = harness().await;
    let err = h
        .tasks
        .merge_pr(
            &repo(),
            7,
            MergeOpts {
                method: Some(MergeMethod::Rebase),
                force: false,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    assert!(err.to_string().contains("does not allow rebase"), "{err}");
    assert_eq!(h.forge.merges(), Vec::new());

    let report = h
        .tasks
        .merge_pr(
            &repo(),
            7,
            MergeOpts {
                method: Some(MergeMethod::Squash),
                force: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(report.method, Some(MergeMethod::Squash));
}

#[tokio::test]
async fn refuses_drafts_conflicts_and_failing_or_pending_checks_unless_forced() {
    let cases: [Case; 4] = [
        ("it is a draft", |i| i.is_draft = true),
        ("it has merge conflicts", |i| {
            i.mergeable = MergeState::Conflicting;
        }),
        ("checks failing: lint", |i| {
            i.checks.push(check("lint", CiConclusion::Failure));
        }),
        ("checks pending: build, deploy", |i| {
            i.checks.push(check("build", CiConclusion::Pending));
            i.checks.push(check("deploy", CiConclusion::Pending));
        }),
    ];
    for (why, change) in cases {
        let h = harness().await;
        let mut i = info(&h.task.branch);
        change(&mut i);
        h.forge.set_merge_info(REPO, i);

        let err = h
            .tasks
            .merge_pr(&repo(), 7, MergeOpts::default())
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Refused { .. }), "{why}: {err:?}");
        assert!(err.to_string().contains(why), "{why}: {err}");
        assert_eq!(h.forge.merges(), Vec::new(), "{why}");
        let task = h.store.get_task(h.task.id).await.unwrap().unwrap();
        assert_eq!(task.status, TaskStatus::InReview, "{why}");

        let report = h
            .tasks
            .merge_pr(
                &repo(),
                7,
                MergeOpts {
                    method: None,
                    force: true,
                },
            )
            .await
            .unwrap();
        assert!(report.settled, "{why}");
    }
}

#[tokio::test]
async fn an_already_merged_pull_request_is_not_merged_again_but_settles_its_task() {
    let h = harness().await;
    let mut i = info(&h.task.branch);
    i.state = ItemState::Merged;
    h.forge.set_merge_info(REPO, i);

    let report = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap();
    assert_eq!(report.method, None);
    assert!(report.settled);
    assert_eq!(h.forge.merges(), Vec::new());
    let kinds: Vec<EventKind> = h.publisher.events().iter().map(|e| e.kind).collect();
    assert_eq!(kinds, [EventKind::TaskUpdated]);
}

#[tokio::test]
async fn a_closed_pull_request_is_refused() {
    let h = harness().await;
    let mut i = info(&h.task.branch);
    i.state = ItemState::Closed;
    h.forge.set_merge_info(REPO, i);
    let err = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("is closed"), "{err}");
}

#[tokio::test]
async fn finds_the_task_by_branch_when_no_pull_request_is_recorded() {
    let h = harness().await;
    let mut t = h.store.get_task(h.task.id).await.unwrap().unwrap();
    t.pr_number = None;
    h.store.update_task(&t).await.unwrap();

    let report = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap();
    assert!(report.settled);
    let task = h.store.get_task(h.task.id).await.unwrap().unwrap();
    assert_eq!(task.pr_number, Some(7));
}

#[tokio::test]
async fn a_pull_request_of_no_task_merges_without_settling() {
    let h = harness().await;
    h.forge.set_merge_info(REPO, info("someone/else"));
    let mut t = h.store.get_task(h.task.id).await.unwrap().unwrap();
    t.pr_number = None;
    h.store.update_task(&t).await.unwrap();

    let report = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap();
    assert_eq!(report.task, None);
    assert!(!report.settled);
    assert_eq!(h.forge.merges().len(), 1);
}

#[tokio::test]
async fn an_unregistered_repository_is_not_found() {
    let h = harness().await;
    let err = h
        .tasks
        .merge_pr(&"other/repo".parse().unwrap(), 7, MergeOpts::default())
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound { .. }), "{err:?}");
}
