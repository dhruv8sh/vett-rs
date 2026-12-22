use std::path::PathBuf;
use std::sync::Arc;

use vett_core::error::CoreError;
use vett_core::event::EventKind;
use vett_core::forge::{
    Blocker, CiCheck, CiConclusion, Dependent, IssueLinks, IssueRef, ItemState, MergeMethod,
    MergeState, PrMergeInfo, ReviewDecision,
};
use vett_core::ports::{Store, TaskStore};
use vett_core::project::{Project, RepoSlug};
use vett_core::services::events::EventLog;
use vett_core::services::pr_merge::{CheckStatus, MergeOpts, MergeReport};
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
    harness_with(|_| {}).await
}

/// A harness whose task is changed by `edit` before it is stored.
async fn harness_with(edit: fn(&mut Task)) -> Harness {
    let store = Arc::new(MemStore::default());
    let widget = project(1, "widget", "/src/widget", REPO);
    store.insert_project(&widget).await.unwrap();
    let mut t = task(1, &widget, "fix-login");
    t.status = TaskStatus::InReview;
    t.pr_number = Some(7);
    edit(&mut t);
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
        base_ref: "main".into(),
        review_decision: Some(ReviewDecision::Approved),
        closing_issues: Vec::new(),
        unresolved_threads: 0,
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

fn target(report: &MergeReport) -> &vett_core::services::pr_merge::MergedPr {
    report.target().expect("merged")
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

    assert_eq!(target(&report).method, Some(MergeMethod::Merge));
    assert_eq!(h.forge.merges(), [(repo(), 7, MergeMethod::Merge)]);
    assert!(target(&report).settled);
    let task = h.store.get_task(h.task.id).await.unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Done);
    assert_eq!(
        target(&report).task.clone().unwrap().status,
        TaskStatus::Done
    );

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
                ..MergeOpts::default()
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
                ..MergeOpts::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(target(&report).method, Some(MergeMethod::Squash));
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
                    ..MergeOpts::default()
                },
            )
            .await
            .unwrap();
        assert!(target(&report).settled, "{why}");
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
    assert_eq!(target(&report).method, None);
    assert!(target(&report).settled);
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
    assert!(target(&report).settled);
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
    assert_eq!(target(&report).task, None);
    assert!(!target(&report).settled);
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

fn issue(number: u64, state: ItemState) -> IssueRef {
    IssueRef {
        repo: repo(),
        number,
        title: format!("issue {number}"),
        state,
        url: format!("https://github.com/{REPO}/issues/{number}"),
    }
}

/// Issue `number`, open, linked to nothing.
fn links(number: u64) -> IssueLinks {
    IssueLinks {
        issue: issue(number, ItemState::Open),
        blocked_by: Vec::new(),
        sub_issues: Vec::new(),
        blocking: Vec::new(),
    }
}

fn blocker(number: u64, state: ItemState, prs: Vec<(u64, ItemState)>) -> Blocker {
    Blocker {
        issue: issue(number, state),
        prs,
    }
}

/// Pull request #7 closes issue #3.
fn closing_3(h: &Harness, l: IssueLinks) {
    let mut i = info(&h.task.branch);
    i.closing_issues = vec![3];
    h.forge.set_merge_info(REPO, i);
    h.forge.set_issue_links(REPO, l);
}

fn dry() -> MergeOpts {
    MergeOpts {
        dry_run: true,
        ..MergeOpts::default()
    }
}

fn status_of(report: &MergeReport, name: &str) -> CheckStatus {
    report
        .checks
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no check {name}: {:?}", report.checks))
        .status
}

#[tokio::test]
async fn refuses_unmet_reviews_and_unresolved_threads() {
    let cases: [Case; 3] = [
        ("changes requested", |i| {
            i.review_decision = Some(ReviewDecision::ChangesRequested);
        }),
        ("required approvals not met", |i| {
            i.review_decision = Some(ReviewDecision::ReviewRequired);
        }),
        ("2 unresolved review thread(s)", |i| {
            i.unresolved_threads = 2;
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
    }
}

#[tokio::test]
async fn refuses_a_linked_issue_with_an_open_blocker_and_says_why() {
    let h = harness().await;
    let mut l = links(3);
    l.blocked_by = vec![
        blocker(1, ItemState::Closed, Vec::new()),
        blocker(2, ItemState::Open, vec![(12, ItemState::Open)]),
    ];
    closing_3(&h, l);

    let err = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Refused { .. }), "{err:?}");
    assert!(
        err.to_string().contains("issue #3: blocked by open #2"),
        "{err}"
    );
    assert_eq!(h.forge.merges(), Vec::new());
}

#[tokio::test]
async fn a_blocker_whose_pull_request_merged_does_not_block() {
    let h = harness().await;
    let mut l = links(3);
    l.blocked_by = vec![blocker(2, ItemState::Open, vec![(12, ItemState::Merged)])];
    closing_3(&h, l);
    let report = h.tasks.merge_pr(&repo(), 7, dry()).await.unwrap();
    assert_eq!(status_of(&report, "issue #3"), CheckStatus::Ok);
}

#[tokio::test]
async fn the_tasks_issue_is_checked_too() {
    let h = harness_with(|t| t.issue = Some(3)).await;
    let mut l = links(3);
    l.blocked_by = vec![blocker(2, ItemState::Open, Vec::new())];
    h.forge.set_issue_links(REPO, l);

    let report = h.tasks.merge_pr(&repo(), 7, dry()).await.unwrap();
    assert_eq!(status_of(&report, "issue #3"), CheckStatus::Blocked);
}

#[tokio::test]
async fn open_sub_issues_only_warn() {
    let h = harness().await;
    let mut l = links(3);
    l.sub_issues = vec![issue(4, ItemState::Open), issue(5, ItemState::Closed)];
    closing_3(&h, l);
    let report = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap();
    let warn = report
        .checks
        .iter()
        .find(|c| c.name == "sub-issues #3")
        .unwrap();
    assert_eq!(warn.status, CheckStatus::Warn);
    assert_eq!(warn.detail, "still open: #4");
    assert_eq!(h.forge.merges().len(), 1);
}

#[tokio::test]
async fn refuses_while_the_stack_base_is_open() {
    let h = harness().await;
    let mut i = info(&h.task.branch);
    i.base_ref = "vett/base".into();
    h.forge.set_merge_info(REPO, i);
    h.forge.open_pr_for(REPO, "vett/base", 6);

    let err = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap_err();
    assert!(
        err.to_string().contains("stack: its base vett/base is #6"),
        "{err}"
    );
    assert_eq!(h.forge.merges(), Vec::new());
}

#[tokio::test]
async fn dry_run_reports_every_check_and_merges_nothing() {
    let h = harness().await;
    let mut l = links(3);
    l.blocked_by = vec![blocker(2, ItemState::Open, Vec::new())];
    closing_3(&h, l);

    let report = h.tasks.merge_pr(&repo(), 7, dry()).await.unwrap();
    assert!(report.dry_run && !report.forced);
    assert_eq!(report.merged, Vec::new());
    let names: Vec<&str> = report.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "draft",
            "conflicts",
            "checks",
            "reviews",
            "threads",
            "stack",
            "issue #3"
        ]
    );
    assert_eq!(report.blocked().count(), 1);
    assert_eq!(h.forge.merges(), Vec::new());
    let task = h.store.get_task(h.task.id).await.unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::InReview);
    assert_eq!(h.publisher.events().len(), 0);
}

#[tokio::test]
async fn force_merges_past_blocked_checks_and_records_them() {
    let h = harness().await;
    let mut l = links(3);
    l.blocked_by = vec![blocker(2, ItemState::Open, Vec::new())];
    closing_3(&h, l);

    let report = h
        .tasks
        .merge_pr(
            &repo(),
            7,
            MergeOpts {
                force: true,
                ..MergeOpts::default()
            },
        )
        .await
        .unwrap();
    assert!(report.forced);
    assert_eq!(h.forge.merges().len(), 1);
    let merged = h.publisher.events().pop().unwrap();
    assert_eq!(merged.kind, EventKind::PrMerged);
    assert_eq!(
        merged.payload["forced"],
        serde_json::json!(["issue #3: blocked by open #2"])
    );
}

#[tokio::test]
async fn reports_dependents_that_are_now_unblocked() {
    let h = harness().await;
    let mut l = links(3);
    l.blocking = vec![
        // Blocked only by #3: free once it closes.
        Dependent {
            issue: issue(8, ItemState::Open),
            blocked_by: vec![issue(3, ItemState::Open)],
        },
        // Still blocked by #4.
        Dependent {
            issue: issue(9, ItemState::Open),
            blocked_by: vec![issue(3, ItemState::Open), issue(4, ItemState::Open)],
        },
    ];
    closing_3(&h, l);

    let report = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap();
    let freed: Vec<u64> = report.unblocked.iter().map(|i| i.number).collect();
    assert_eq!(freed, [8]);
    assert!(target(&report).settled);
    let merged = h.publisher.events().pop().unwrap();
    assert_eq!(merged.payload["unblocked"], serde_json::json!([8]));
}

/// main <- #5 (vett/a) <- #7 (the task's branch), both open and mergeable.
fn stack_of_two(h: &Harness) {
    let mut bottom = info("vett/a");
    bottom.number = 5;
    bottom.head_sha = "s5".into();
    let mut top = info(&h.task.branch);
    top.base_ref = "vett/a".into();
    h.forge.set_merge_info(REPO, bottom);
    h.forge.set_merge_info(REPO, top);
    h.forge.open_pr_for(REPO, "vett/a", 5);
}

fn stacked() -> MergeOpts {
    MergeOpts {
        stack: true,
        ..MergeOpts::default()
    }
}

#[tokio::test]
async fn after_a_retarget_waits_for_github_to_work_out_mergeability() {
    let h = harness().await;
    stack_of_two(&h);
    h.forge.unknown_after_retarget(3);
    let report = h.tasks.merge_pr(&repo(), 7, stacked()).await.unwrap();
    let order: Vec<u64> = h.forge.merges().iter().map(|m| m.1).collect();
    assert_eq!(order, [5, 7]);
    assert!(target(&report).settled);
}

#[tokio::test]
async fn refuses_when_mergeability_stays_unknown_after_a_retarget() {
    let h = harness().await;
    stack_of_two(&h);
    h.forge.unknown_after_retarget(u32::MAX);
    let err = h.tasks.merge_pr(&repo(), 7, stacked()).await.unwrap_err();
    assert!(matches!(err, CoreError::Refused { .. }), "{err:?}");
    assert!(err.to_string().contains("has not worked out"), "{err}");
    assert!(err.to_string().contains("merged so far: #5"), "{err}");
    let order: Vec<u64> = h.forge.merges().iter().map(|m| m.1).collect();
    assert_eq!(order, [5]);
}

#[tokio::test]
async fn stack_merges_three_bottom_up_retargeting_each() {
    let h = harness().await;
    // main <- #5 (vett/a) <- #6 (vett/b) <- #7 (the task's branch)
    let mut bottom = info("vett/a");
    bottom.number = 5;
    bottom.head_sha = "s5".into();
    let mut middle = info("vett/b");
    middle.number = 6;
    middle.head_sha = "s6".into();
    middle.base_ref = "vett/a".into();
    let mut top = info(&h.task.branch);
    top.base_ref = "vett/b".into();
    // #6 closes issue #3, blocked by #2 which #5 closes: merging in the same batch.
    middle.closing_issues = vec![3];
    let mut issue_3 = links(3);
    issue_3.blocked_by = vec![blocker(2, ItemState::Open, vec![(5, ItemState::Open)])];
    h.forge.set_issue_links(REPO, issue_3);
    for i in [bottom, middle, top] {
        h.forge.set_merge_info(REPO, i);
    }
    h.forge.open_pr_for(REPO, "vett/a", 5);
    h.forge.open_pr_for(REPO, "vett/b", 6);

    // Without --stack it is refused.
    let err = h
        .tasks
        .merge_pr(&repo(), 7, MergeOpts::default())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("pass --stack"), "{err}");

    let report = h
        .tasks
        .merge_pr(
            &repo(),
            7,
            MergeOpts {
                stack: true,
                ..MergeOpts::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(report.blocked().count(), 0, "{:?}", report.checks);
    let order: Vec<u64> = h.forge.merges().iter().map(|m| m.1).collect();
    assert_eq!(order, [5, 6, 7]);
    assert_eq!(
        h.forge.retargets(),
        [
            (repo(), 6, "main".to_string()),
            (repo(), 7, "main".to_string())
        ]
    );
    let merged: Vec<u64> = report.merged.iter().map(|m| m.number).collect();
    assert_eq!(merged, [5, 6, 7]);
    assert_eq!(report.merged[1].retargeted.as_deref(), Some("main"));
    assert!(target(&report).settled);
}

#[tokio::test]
async fn refuses_a_head_pushed_to_an_upper_pull_request_after_it_was_checked() {
    for force in [false, true] {
        let h = harness().await;
        stack_of_two(&h);
        h.forge.push_on_retarget(REPO, 7, "unchecked");
        let opts = MergeOpts { force, ..stacked() };
        let err = h.tasks.merge_pr(&repo(), 7, opts).await.unwrap_err();
        assert!(matches!(err, CoreError::Refused { .. }), "{err:?}");
        assert!(err.to_string().contains("new commits"), "{err}");
        assert!(err.to_string().contains("merged so far: #5"), "{err}");
        let order: Vec<u64> = h.forge.merges().iter().map(|m| m.1).collect();
        assert_eq!(order, [5], "force: {force}");
    }
}
