use std::path::{Path, PathBuf};
use std::sync::Arc;

use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_core::event::EventKind;
use vett_core::forge::ItemState;
use vett_core::ids::ProjectId;
use vett_core::ports::{Store, TaskStore, Vcs};
use vett_core::services::events::EventLog;
use vett_core::services::tasks::{NewTask, TaskService};
use vett_core::task::{TaskKind, TaskStatus};
use vett_testkit::builders::{pr, project, repo_info};
use vett_testkit::fakes::{
    FakeForge, FakeProcesses, FakeVcs, FixedClock, MemStore, RecordingPublisher, SeqIds,
};

struct Harness {
    store: Arc<MemStore>,
    vcs: Arc<FakeVcs>,
    forge: Arc<FakeForge>,
    processes: Arc<FakeProcesses>,
    publisher: Arc<RecordingPublisher>,
    tasks: TaskService,
    widget: ProjectId,
}

async fn harness() -> Harness {
    let store = Arc::new(MemStore::default());
    let vcs = Arc::new(FakeVcs::default());
    vcs.add_repo("/src/widget", repo_info("/src/widget", Some("acme/widget")));
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&widget).await.unwrap();
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        publisher.clone(),
    ));
    let forge = Arc::new(FakeForge::default());
    let processes = Arc::new(FakeProcesses::default());
    let tasks = TaskService::new(
        store.clone(),
        store.clone(),
        vcs.clone(),
        forge.clone(),
        clock,
        Arc::new(SeqIds::default()),
        events,
        PathBuf::from("/data/worktrees"),
    )
    .with_processes(processes.clone());
    Harness {
        store,
        vcs,
        forge,
        processes,
        publisher,
        tasks,
        widget: widget.id,
    }
}

fn new(project: ProjectId, name: &str) -> NewTask {
    NewTask {
        project,
        name: name.to_string(),
        kind: TaskKind::Dev,
        base: None,
        owned_paths: vec!["src/login/**".into()],
        priority: vett_core::task::TaskPriority::Normal,
        issue: None,
        pr: None,
        adopt_pr: None,
    }
}

#[tokio::test]
async fn create_makes_branch_worktree_row_and_events() {
    let h = harness().await;
    let task = h
        .tasks
        .create(new(h.widget, "Fix the Login page"))
        .await
        .unwrap();

    assert_eq!(task.slug, "fix-the-login-page");
    assert_eq!(task.branch, "fix/the-login-page");
    assert_eq!(
        task.base, "main",
        "defaults to the project's default branch"
    );
    assert_eq!(
        task.worktree,
        PathBuf::from("/data/worktrees/widget/fix-the-login-page")
    );
    assert_eq!(task.status, TaskStatus::Planned);
    assert_eq!(
        h.vcs.worktree_paths("/src/widget"),
        vec![task.worktree.clone()]
    );
    assert_eq!(h.store.get_task(task.id).await.unwrap(), Some(task.clone()));

    let kinds: Vec<EventKind> = h.publisher.events().iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![EventKind::WorktreeCreated, EventKind::TaskCreated]
    );
    let created = &h.publisher.events()[1];
    assert_eq!(created.project, Some(h.widget));
    assert_eq!(created.payload["slug"], "fix-the-login-page");
}

#[tokio::test]
async fn default_base_starts_from_origin_when_fetched() {
    let h = harness().await;
    h.vcs
        .set_remote_branches("/src/widget", &["main", "feature"]);
    let task = h.tasks.create(new(h.widget, "fresh")).await.unwrap();
    assert_eq!(task.base, "main", "the recorded base stays the branch name");

    let mut other = new(h.widget, "explicit");
    other.base = Some("feature".into());
    h.vcs.add_branch("/src/widget", "feature");
    h.tasks.create(other).await.unwrap();

    assert_eq!(
        h.vcs.worktree_bases(),
        vec![
            "refs/remotes/origin/main".to_string(),
            "feature".to_string()
        ],
        "the default branch starts from origin's copy; an explicit base keeps its meaning"
    );
}

#[tokio::test]
async fn default_base_falls_back_to_local_without_a_remote() {
    let h = harness().await;
    h.tasks.create(new(h.widget, "offline")).await.unwrap();
    assert_eq!(h.vcs.worktree_bases(), vec!["main".to_string()]);
}

#[tokio::test]
async fn duplicate_slug_is_a_conflict() {
    let h = harness().await;
    h.tasks.create(new(h.widget, "fix login")).await.unwrap();
    let err = h
        .tasks
        .create(new(h.widget, "Fix  Login!"))
        .await
        .unwrap_err();
    match err {
        CoreError::Conflict { message, hint } => {
            assert!(message.contains("fix-login"), "{message}");
            assert!(hint.is_some());
        }
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(h.vcs.worktree_paths("/src/widget").len(), 1);
}

#[tokio::test]
async fn existing_branch_is_a_conflict_and_creates_nothing() {
    let h = harness().await;
    h.vcs.add_branch("/src/widget", "fix/login");
    let err = h
        .tasks
        .create(new(h.widget, "fix login"))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, CoreError::Port(p) if p.kind == PortErrorKind::Conflict),
        "{err:?}"
    );
    assert_eq!(h.store.list_tasks(None).await.unwrap(), Vec::new());
    assert_eq!(h.vcs.worktree_paths("/src/widget"), Vec::<PathBuf>::new());
    assert_eq!(h.publisher.events(), Vec::new());
}

/// A store whose task insert always fails, to exercise rollback.
struct FailingTasks(Arc<MemStore>);

#[async_trait::async_trait]
impl TaskStore for FailingTasks {
    async fn insert_task(&self, _: &vett_core::task::Task) -> Result<(), PortError> {
        Err(PortError::internal("disk full"))
    }
    async fn update_task(&self, t: &vett_core::task::Task) -> Result<bool, PortError> {
        self.0.update_task(t).await
    }
    async fn get_task(
        &self,
        id: vett_core::ids::TaskId,
    ) -> Result<Option<vett_core::task::Task>, PortError> {
        self.0.get_task(id).await
    }
    async fn list_tasks(
        &self,
        p: Option<ProjectId>,
    ) -> Result<Vec<vett_core::task::Task>, PortError> {
        self.0.list_tasks(p).await
    }
    async fn delete_task(&self, id: vett_core::ids::TaskId) -> Result<bool, PortError> {
        self.0.delete_task(id).await
    }
}

#[tokio::test]
async fn failed_insert_rolls_back_worktree_and_branch() {
    let h = harness().await;
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let tasks = TaskService::new(
        h.store.clone(),
        Arc::new(FailingTasks(h.store.clone())),
        h.vcs.clone(),
        h.forge.clone(),
        clock.clone(),
        Arc::new(SeqIds::default()),
        Arc::new(EventLog::new(h.store.clone(), clock, publisher.clone())),
        PathBuf::from("/data/worktrees"),
    );
    let err = tasks.create(new(h.widget, "fix login")).await.unwrap_err();
    assert!(err.to_string().contains("disk full"));
    assert_eq!(h.vcs.worktree_paths("/src/widget"), Vec::<PathBuf>::new());
    assert_eq!(h.vcs.branches("/src/widget"), vec!["main".to_string()]);
    assert_eq!(publisher.events(), Vec::new());
}

#[tokio::test]
async fn unknown_project_and_bad_names_are_reported() {
    let h = harness().await;
    let missing = ProjectId(uuid::Uuid::from_u128(77));
    assert!(matches!(
        h.tasks.create(new(missing, "x")).await.unwrap_err(),
        CoreError::NotFound { .. }
    ));
    assert!(matches!(
        h.tasks.create(new(h.widget, "???")).await.unwrap_err(),
        CoreError::Invalid { .. }
    ));
}

#[tokio::test]
async fn resolve_by_id_or_slug() {
    let h = harness().await;
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    h.store.insert_project(&gadget).await.unwrap();
    h.vcs
        .add_repo("/src/gadget", repo_info("/src/gadget", Some("acme/gadget")));
    let a = h.tasks.create(new(h.widget, "shared")).await.unwrap();
    let b = h.tasks.create(new(gadget.id, "shared")).await.unwrap();
    let only = h.tasks.create(new(h.widget, "only here")).await.unwrap();

    assert_eq!(h.tasks.resolve(None, &a.id.to_string()).await.unwrap(), a);
    assert_eq!(h.tasks.resolve(None, "only-here").await.unwrap(), only);
    assert_eq!(h.tasks.resolve(Some(gadget.id), "shared").await.unwrap(), b);
    match h.tasks.resolve(None, "shared").await.unwrap_err() {
        CoreError::Invalid { hint, .. } => assert!(hint.unwrap().contains("--project")),
        other => panic!("unexpected {other:?}"),
    }
    assert!(matches!(
        h.tasks.resolve(None, "nope").await.unwrap_err(),
        CoreError::NotFound { .. }
    ));
}

#[tokio::test]
async fn abandon_keeps_or_removes_the_worktree_and_keeps_the_branch() {
    let h = harness().await;
    let keep = h.tasks.create(new(h.widget, "keep")).await.unwrap();
    let drop = h.tasks.create(new(h.widget, "drop")).await.unwrap();

    let kept = h.tasks.abandon(keep.id, false, false).await.unwrap();
    assert_eq!(kept.status, TaskStatus::Abandoned);
    assert!(h.vcs.worktree_paths("/src/widget").contains(&keep.worktree));

    h.vcs.set_dirty(drop.worktree.to_str().unwrap());
    let refused = h.tasks.abandon(drop.id, true, false).await.unwrap_err();
    assert!(matches!(&refused, CoreError::Port(p) if p.kind == PortErrorKind::Conflict));
    assert_eq!(
        h.store.get_task(drop.id).await.unwrap().unwrap().status,
        TaskStatus::Planned,
        "a refused abandon changes nothing"
    );

    h.tasks.abandon(drop.id, true, true).await.unwrap();
    assert!(!h.vcs.worktree_paths("/src/widget").contains(&drop.worktree));
    assert!(h.vcs.branches("/src/widget").contains(&drop.branch));
    assert!(matches!(
        h.tasks.abandon(drop.id, false, false).await.unwrap_err(),
        CoreError::InvalidTransition { .. }
    ));

    let kinds: Vec<EventKind> = h.publisher.events().iter().map(|e| e.kind).collect();
    assert_eq!(
        &kinds[4..],
        &[
            EventKind::TaskUpdated,
            EventKind::TaskUpdated,
            EventKind::WorktreeRemoved
        ]
    );
}

#[tokio::test]
async fn an_abandoned_task_can_have_its_worktree_removed_later() {
    let h = harness().await;
    let task = h.tasks.create(new(h.widget, "later")).await.unwrap();
    let abandoned = h.tasks.abandon(task.id, false, false).await.unwrap();
    assert!(h.vcs.worktree_paths("/src/widget").contains(&task.worktree));
    let before = h.publisher.events().len();

    let again = h.tasks.abandon(task.id, true, false).await.unwrap();
    assert_eq!(again.status, TaskStatus::Abandoned);
    assert_eq!(
        again.updated_at, abandoned.updated_at,
        "not abandoned twice"
    );
    assert!(!h.vcs.worktree_paths("/src/widget").contains(&task.worktree));
    let kinds: Vec<EventKind> = h.publisher.events()[before..]
        .iter()
        .map(|e| e.kind)
        .collect();
    assert_eq!(kinds, [EventKind::WorktreeRemoved]);
}

/// A store whose task update finds no row, as if it was deleted after the task was read.
struct VanishingTasks(Arc<MemStore>);

#[async_trait::async_trait]
impl TaskStore for VanishingTasks {
    async fn insert_task(&self, t: &vett_core::task::Task) -> Result<(), PortError> {
        self.0.insert_task(t).await
    }
    async fn update_task(&self, _: &vett_core::task::Task) -> Result<bool, PortError> {
        Ok(false)
    }
    async fn get_task(
        &self,
        id: vett_core::ids::TaskId,
    ) -> Result<Option<vett_core::task::Task>, PortError> {
        self.0.get_task(id).await
    }
    async fn list_tasks(
        &self,
        p: Option<ProjectId>,
    ) -> Result<Vec<vett_core::task::Task>, PortError> {
        self.0.list_tasks(p).await
    }
    async fn delete_task(&self, _: vett_core::ids::TaskId) -> Result<bool, PortError> {
        Ok(false)
    }
}

#[tokio::test]
async fn abandon_of_a_vanished_row_is_not_found() {
    let h = harness().await;
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let tasks = TaskService::new(
        h.store.clone(),
        Arc::new(VanishingTasks(h.store.clone())),
        h.vcs.clone(),
        h.forge.clone(),
        clock.clone(),
        Arc::new(SeqIds::default()),
        Arc::new(EventLog::new(h.store.clone(), clock, publisher.clone())),
        PathBuf::from("/data/worktrees"),
    );
    let task = tasks.create(new(h.widget, "gone")).await.unwrap();
    let err = tasks.abandon(task.id, false, false).await.unwrap_err();
    assert!(matches!(err, CoreError::NotFound { .. }), "{err:?}");
    assert_eq!(
        publisher.events().len(),
        2,
        "no task.updated for a missing row"
    );
}

#[tokio::test]
async fn record_launch_emits_task_launched_without_the_prompt() {
    let h = harness().await;
    let task = h.tasks.create(new(h.widget, "launch me")).await.unwrap();
    h.tasks
        .record_launch(
            task.id,
            vett_core::services::tasks::Launch {
                mode: "plan".into(),
                effort: Some("high".into()),
                terminal: "kitty".into(),
                launcher: Some("claude".into()),
            },
        )
        .await
        .unwrap();
    let events = h.publisher.events();
    let last = events.last().unwrap();
    assert_eq!(last.kind, EventKind::TaskLaunched);
    assert_eq!(last.project, Some(h.widget));
    assert_eq!(last.payload["task"], serde_json::json!(task.id));
    assert_eq!(last.payload["slug"], "launch-me");
    assert_eq!(last.payload["mode"], "plan");
    assert_eq!(last.payload["effort"], "high");
    assert_eq!(last.payload["terminal"], "kitty");
    assert!(last.payload.get("prompt").is_none());

    let abandoned = h.tasks.abandon(task.id, false, false).await.unwrap();
    let err = h
        .tasks
        .record_launch(
            abandoned.id,
            vett_core::services::tasks::Launch {
                mode: "plan".into(),
                effort: None,
                terminal: "kitty".into(),
                launcher: None,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
}

#[tokio::test]
async fn set_priority_stores_it_and_emits_task_updated() {
    use vett_core::task::TaskPriority;
    let h = harness().await;
    let mut urgent = new(h.widget, "Hotfix");
    urgent.priority = TaskPriority::Urgent;
    let task = h.tasks.create(urgent).await.unwrap();
    assert_eq!(task.priority, TaskPriority::Urgent);
    let before = h.publisher.events().len();
    let task = h
        .tasks
        .set_priority(task.id, TaskPriority::Low)
        .await
        .unwrap();
    assert_eq!(task.priority, TaskPriority::Low);
    assert_eq!(
        h.store.get_task(task.id).await.unwrap().unwrap().priority,
        TaskPriority::Low
    );
    let events = h.publisher.events();
    assert_eq!(events.len(), before + 1);
    assert_eq!(events[before].kind, EventKind::TaskUpdated);
    assert_eq!(events[before].payload["priority"]["to"], "low");
    // The same priority again changes nothing.
    h.tasks
        .set_priority(task.id, TaskPriority::Low)
        .await
        .unwrap();
    assert_eq!(h.publisher.events().len(), before + 1);
}

#[tokio::test]
async fn set_status_moves_forward_and_refuses_going_back() {
    let h = harness().await;
    let task = h.tasks.create(new(h.widget, "Fix login")).await.unwrap();
    let before = h.publisher.events().len();
    let task = h
        .tasks
        .set_status(task.id, TaskStatus::InReview)
        .await
        .unwrap();
    assert_eq!(task.status, TaskStatus::InReview);
    assert_eq!(
        h.store.get_task(task.id).await.unwrap().unwrap().status,
        TaskStatus::InReview
    );
    let events = h.publisher.events();
    assert_eq!(events.len(), before + 1);
    assert_eq!(events[before].kind, EventKind::TaskUpdated);
    assert_eq!(events[before].payload["from"], "planned");
    assert_eq!(events[before].payload["to"], "in_review");
    // The same status again changes nothing.
    h.tasks
        .set_status(task.id, TaskStatus::InReview)
        .await
        .unwrap();
    assert_eq!(h.publisher.events().len(), before + 1);
    let err = h
        .tasks
        .set_status(task.id, TaskStatus::Claimed)
        .await
        .unwrap_err();
    assert!(
        matches!(err, CoreError::InvalidTransition { .. }),
        "{err:?}"
    );
}

fn task_pr(number: u64, state: ItemState, branch: &str) -> vett_core::forge::PullRequest {
    let mut p = pr("acme/widget", number, "me", state, "2026-12-01T00:00:00Z");
    p.head_ref = branch.to_string();
    p
}

#[tokio::test]
async fn sync_prs_follows_pull_requests_to_review_and_done() {
    let h = harness().await;
    let merged = h.tasks.create(new(h.widget, "Merged one")).await.unwrap();
    let open = h.tasks.create(new(h.widget, "Open one")).await.unwrap();
    let closed = h.tasks.create(new(h.widget, "Closed one")).await.unwrap();
    let none = h.tasks.create(new(h.widget, "No PR")).await.unwrap();
    let recorded = h.tasks.create(new(h.widget, "Recorded")).await.unwrap();
    // Opened by `vett pr create`: number recorded, already in review.
    let mut t = h.store.get_task(recorded.id).await.unwrap().unwrap();
    t.pr_number = Some(40);
    t.status = TaskStatus::InReview;
    h.store.update_task(&t).await.unwrap();

    h.forge
        .add_pr(task_pr(10, ItemState::Merged, "feat/merged-one"));
    h.forge
        .add_pr(task_pr(11, ItemState::Open, "feat/open-one"));
    h.forge
        .add_pr(task_pr(12, ItemState::Closed, "feat/closed-one"));
    // Matched by number although its branch is another.
    h.forge.add_pr(task_pr(40, ItemState::Merged, "renamed"));

    let report = h.tasks.sync_prs(None).await.unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    let mut moved: Vec<(String, TaskStatus, TaskStatus, u64)> = report
        .moved
        .iter()
        .map(|m| (m.task.slug.clone(), m.from, m.task.status, m.pr.unwrap()))
        .collect();
    moved.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        moved,
        vec![
            (
                "merged-one".into(),
                TaskStatus::Planned,
                TaskStatus::Done,
                10
            ),
            (
                "open-one".into(),
                TaskStatus::Planned,
                TaskStatus::InReview,
                11
            ),
            (
                "recorded".into(),
                TaskStatus::InReview,
                TaskStatus::Done,
                40
            ),
        ]
    );
    let get = |id| {
        let store = h.store.clone();
        async move { store.get_task(id).await.unwrap().unwrap() }
    };
    assert_eq!(get(merged.id).await.pr_number, Some(10));
    assert_eq!(get(open.id).await.pr_number, Some(11));
    assert_eq!(get(closed.id).await.status, TaskStatus::Planned);
    assert_eq!(get(closed.id).await.pr_number, None);
    assert_eq!(get(none.id).await.status, TaskStatus::Planned);

    // Nothing left to move: a second sync is quiet.
    let before = h.publisher.events().len();
    let report = h.tasks.sync_prs(None).await.unwrap();
    assert_eq!(report.moved, Vec::new());
    assert_eq!(h.publisher.events().len(), before);
}

#[tokio::test]
async fn sync_prs_records_the_pr_of_a_task_already_in_review() {
    let h = harness().await;
    let task = h.tasks.create(new(h.widget, "Fix login")).await.unwrap();
    h.tasks
        .set_status(task.id, TaskStatus::InReview)
        .await
        .unwrap();
    h.forge.add_pr(task_pr(7, ItemState::Open, "fix/login"));
    let report = h.tasks.sync_prs(None).await.unwrap();
    assert_eq!(report.moved, Vec::new());
    let task = h.store.get_task(task.id).await.unwrap().unwrap();
    assert_eq!(task.pr_number, Some(7));
    assert_eq!(task.status, TaskStatus::InReview);
}

#[tokio::test]
async fn sync_prs_skips_a_project_whose_prs_cannot_be_read() {
    let h = harness().await;
    let task = h.tasks.create(new(h.widget, "Fix login")).await.unwrap();
    h.forge.add_pr(task_pr(7, ItemState::Merged, "fix/login"));
    h.forge.fail_repo(
        "acme/widget",
        PortError::new(PortErrorKind::Unavailable, "gh is down"),
    );
    let report = h.tasks.sync_prs(None).await.unwrap();
    assert_eq!(report.moved, Vec::new());
    assert_eq!(report.warnings.len(), 1);
    assert!(
        report.warnings[0].contains("gh is down"),
        "{:?}",
        report.warnings
    );
    assert_eq!(
        h.store.get_task(task.id).await.unwrap().unwrap().status,
        TaskStatus::Planned
    );
}

fn from_issue(project: ProjectId, number: u64) -> NewTask {
    NewTask {
        issue: Some(number),
        ..new(project, "")
    }
}

fn issue_42() -> vett_core::forge::ForgeItem {
    let mut item = vett_testkit::builders::forge_item(
        "acme/widget",
        vett_core::forge::ItemKind::Issue,
        42,
        "2026-01-01T00:00:00Z",
    );
    item.title = "Login fails on Safari".to_string();
    item.body = "Steps: open the page.".to_string();
    item.labels = vec!["bug".to_string(), "web".to_string()];
    item
}

#[tokio::test]
async fn a_task_from_an_issue_takes_its_title_and_keeps_the_link() {
    let h = harness().await;
    h.forge.add_item(issue_42());
    let task = h.tasks.create(from_issue(h.widget, 42)).await.unwrap();

    assert_eq!(task.name, "Login fails on Safari");
    assert_eq!(task.slug, "login-fails-on-safari");
    assert_eq!(task.branch, "fix/login-fails-on-safari");
    assert_eq!(task.issue, Some(42));
    assert_eq!(h.store.get_task(task.id).await.unwrap(), Some(task));
}

#[tokio::test]
async fn a_task_from_an_issue_keeps_a_given_name() {
    let h = harness().await;
    h.forge.add_item(issue_42());
    let task = h
        .tasks
        .create(NewTask {
            issue: Some(42),
            ..new(h.widget, "safari login")
        })
        .await
        .unwrap();
    assert_eq!(task.slug, "safari-login");
    assert_eq!(task.issue, Some(42));
}

#[tokio::test]
async fn a_missing_issue_creates_nothing() {
    let h = harness().await;
    let err = h.tasks.create(from_issue(h.widget, 9)).await.unwrap_err();
    assert!(
        matches!(&err, CoreError::Port(p) if p.kind == PortErrorKind::NotFound),
        "{err:?}"
    );
    assert_eq!(h.store.list_tasks(None).await.unwrap(), Vec::new());
    assert_eq!(h.vcs.worktree_paths("/src/widget"), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn the_issue_context_has_its_title_labels_body_and_comments() {
    let h = harness().await;
    h.forge.add_item(issue_42());
    h.forge.add_issue_comment(
        "acme/widget",
        42,
        vett_core::forge::IssueComment {
            author: "maria".to_string(),
            body: "Also on iOS.".to_string(),
        },
    );
    let task = h.tasks.create(from_issue(h.widget, 42)).await.unwrap();
    let text = h.tasks.issue_context(&task).await.unwrap().unwrap();
    for part in [
        "#42",
        "Login fails on Safari",
        "https://github.com/acme/widget/issues/42",
        "bug, web",
        "Steps: open the page.",
        "maria",
        "Also on iOS.",
    ] {
        assert!(text.contains(part), "{part} missing from:\n{text}");
    }

    let plain = h.tasks.create(new(h.widget, "no issue")).await.unwrap();
    assert_eq!(h.tasks.issue_context(&plain).await.unwrap(), None);
}

#[tokio::test]
async fn a_task_from_pr_fetches_pr_head_cleans_ref_and_keeps_branch_base() {
    let h = harness().await;
    h.vcs.set_pr_head("/src/widget", 7, "fork-pr-head-sha");
    let task = h
        .tasks
        .create(NewTask {
            pr: Some(7),
            ..new(h.widget, "Fix fork PR")
        })
        .await
        .unwrap();
    assert_eq!(task.base, "main");
    assert_eq!(task.pr_number, None);
    assert_eq!(
        h.vcs.fetches(),
        vec![(PathBuf::from("/src/widget"), 7, "HEAD".into())]
    );
    assert_eq!(
        h.vcs.deleted_refs(),
        vec![(PathBuf::from("/src/widget"), "refs/vett/pr/7/".into())]
    );
}

#[tokio::test]
async fn a_review_task_from_a_pr_records_the_pr_it_checks_out() {
    let h = harness().await;
    h.vcs.set_pr_head("/src/widget", 21, "pr-head-sha");
    let task = h
        .tasks
        .create(NewTask {
            pr: Some(21),
            kind: vett_core::task::TaskKind::Review,
            ..new(h.widget, "review #21")
        })
        .await
        .unwrap();
    assert_eq!(task.slug, "review-21");
    assert_eq!(task.pr_number, Some(21));
    // Its head ref stays, for prune to tell the reviewer's commits from the PR's.
    assert!(
        h.vcs.deleted_refs().is_empty(),
        "{:?}",
        h.vcs.deleted_refs()
    );
}

#[tokio::test]
async fn sync_prs_marks_a_task_done_when_its_branch_merged_without_a_pr() {
    let h = harness().await;
    let merged = h.tasks.create(new(h.widget, "Landed")).await.unwrap();
    let abandoned = h.tasks.create(new(h.widget, "Gave up")).await.unwrap();
    let unmerged = h.tasks.create(new(h.widget, "Pending")).await.unwrap();
    h.tasks.abandon(abandoned.id, true, false).await.unwrap();
    h.vcs.set_merged("/src/widget", "feat/landed");
    h.vcs.set_merged("/src/widget", "feat/gave-up");

    let report = h.tasks.sync_prs(None).await.unwrap();
    let mut moved: Vec<(String, TaskStatus, Option<u64>)> = report
        .moved
        .iter()
        .map(|m| (m.task.slug.clone(), m.from, m.pr))
        .collect();
    moved.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        moved,
        vec![
            ("gave-up".into(), TaskStatus::Abandoned, None),
            ("landed".into(), TaskStatus::Planned, None),
        ]
    );
    let get = |id| {
        let store = h.store.clone();
        async move { store.get_task(id).await.unwrap().unwrap() }
    };
    assert_eq!(get(merged.id).await.status, TaskStatus::Done);
    assert_eq!(get(abandoned.id).await.status, TaskStatus::Done);
    assert_eq!(get(unmerged.id).await.status, TaskStatus::Planned);
    assert_eq!(h.tasks.sync_prs(None).await.unwrap().moved, Vec::new());
}

#[tokio::test]
async fn sync_prs_never_reopens_an_abandoned_task_for_an_open_pr() {
    let h = harness().await;
    let task = h.tasks.create(new(h.widget, "Fix login")).await.unwrap();
    h.tasks.abandon(task.id, false, false).await.unwrap();
    h.forge.add_pr(task_pr(7, ItemState::Open, "fix/login"));
    assert_eq!(h.tasks.sync_prs(None).await.unwrap().moved, Vec::new());
    let task = h.store.get_task(task.id).await.unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Abandoned);
    assert_eq!(task.pr_number, None);
}

#[tokio::test]
async fn an_abandoned_task_can_be_marked_done_and_a_done_task_pruned() {
    let h = harness().await;
    let task = h.tasks.create(new(h.widget, "Fix login")).await.unwrap();
    h.tasks.abandon(task.id, false, false).await.unwrap();
    let done = h.tasks.set_status(task.id, TaskStatus::Done).await.unwrap();
    assert_eq!(done.status, TaskStatus::Done);
    assert!(h.vcs.worktree_paths("/src/widget").contains(&task.worktree));

    let pruned = h.tasks.abandon(task.id, true, false).await.unwrap();
    assert_eq!(pruned.status, TaskStatus::Done, "pruning keeps it done");
    assert!(!h.vcs.worktree_paths("/src/widget").contains(&task.worktree));
}

#[tokio::test]
async fn delete_removes_task_worktree_and_optionally_branch() {
    let h = harness().await;
    let keep_wt = h.tasks.create(new(h.widget, "keep wt")).await.unwrap();
    let drop = h.tasks.create(new(h.widget, "drop all")).await.unwrap();

    // Deleting without remove_worktree keeps both worktree and branch.
    let gone = h
        .tasks
        .delete(keep_wt.id, false, false, false)
        .await
        .unwrap();
    assert_eq!(gone.task.id, keep_wt.id);
    assert!(!gone.branch_deleted);
    assert_eq!(gone.branch_error, None);
    assert!(h.store.get_task(keep_wt.id).await.unwrap().is_none());
    assert!(
        h.vcs
            .worktree_paths("/src/widget")
            .contains(&keep_wt.worktree)
    );
    assert!(h.vcs.branches("/src/widget").contains(&keep_wt.branch));

    // Dirty worktree refuses non-forced delete without deleting the task row.
    h.vcs.set_dirty(drop.worktree.to_str().unwrap());
    let refused = h
        .tasks
        .delete(drop.id, true, false, true)
        .await
        .unwrap_err();
    assert!(matches!(&refused, CoreError::Port(p) if p.kind == PortErrorKind::Conflict));
    assert!(h.store.get_task(drop.id).await.unwrap().is_some());

    // Forced delete with delete_branch cleans up worktree, branch, and row.
    h.tasks.delete(drop.id, true, true, true).await.unwrap();
    assert!(h.store.get_task(drop.id).await.unwrap().is_none());
    assert!(!h.vcs.worktree_paths("/src/widget").contains(&drop.worktree));
    assert!(!h.vcs.branches("/src/widget").contains(&drop.branch));

    let kinds: Vec<EventKind> = h.publisher.events().iter().map(|e| e.kind).collect();
    assert!(kinds.contains(&EventKind::TaskDeleted));
    assert!(kinds.contains(&EventKind::WorktreeRemoved));
}

#[tokio::test]
async fn worktree_dir_setting_controls_where_new_task_worktrees_live() {
    use vett_core::services::settings::SettingsService;
    use vett_core::settings::Scope;

    let h = harness().await;
    let settings = Arc::new(SettingsService::new(
        h.store.clone(),
        Arc::new(vett_testkit::fakes::FakeSelectionFiles::default()),
    ));
    let tasks = TaskService::new(
        h.store.clone(),
        h.store.clone(),
        h.vcs.clone(),
        h.forge.clone(),
        Arc::new(FixedClock::default()),
        Arc::new(SeqIds::default()),
        Arc::new(EventLog::new(
            h.store.clone(),
            Arc::new(FixedClock::default()),
            h.publisher.clone(),
        )),
        PathBuf::from("/data/worktrees"),
    )
    .with_settings(settings.clone());

    // Global external path puts worktrees under <dir>/<project>/<slug>.
    settings
        .set(
            Scope::Global,
            "worktree.dir",
            serde_json::json!("/custom/wt"),
        )
        .await
        .unwrap();
    let ext = tasks.create(new(h.widget, "external wt")).await.unwrap();
    assert_eq!(ext.worktree, PathBuf::from("/custom/wt/widget/external-wt"));

    // Per-project relative path puts worktrees directly under <project.root>/<dir>/<slug>.
    settings
        .set(
            Scope::Project(h.widget),
            "worktree.dir",
            serde_json::json!(".worktrees"),
        )
        .await
        .unwrap();
    let rel = tasks.create(new(h.widget, "local wt")).await.unwrap();
    assert_eq!(
        rel.worktree,
        PathBuf::from("/src/widget/.worktrees/local-wt")
    );
}

#[tokio::test]
async fn delete_and_abandon_force_remove_when_worktree_dir_is_missing_on_disk() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("widget");
    let wt_root = tmp.path().join("worktrees");
    std::fs::create_dir_all(&root).unwrap();
    let store = Arc::new(MemStore::default());
    let vcs = Arc::new(FakeVcs::default());
    vcs.add_repo(
        root.to_str().unwrap(),
        repo_info(root.to_str().unwrap(), Some("acme/widget")),
    );
    let p = project(1, "widget", root.to_str().unwrap(), "acme/widget");
    store.insert_project(&p).await.unwrap();
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(store.clone(), clock.clone(), publisher));
    let tasks = TaskService::new(
        store.clone(),
        store.clone(),
        vcs.clone(),
        Arc::new(FakeForge::default()),
        clock,
        Arc::new(SeqIds::default()),
        events,
        wt_root,
    );

    let to_delete = tasks.create(new(p.id, "gone delete")).await.unwrap();
    let to_abandon = tasks.create(new(p.id, "gone abandon")).await.unwrap();
    let intact = tasks.create(new(p.id, "still here")).await.unwrap();
    std::fs::create_dir_all(&intact.worktree).unwrap();
    // Missing dirs still registered in fake VCS must trigger `force = true` so real git removes them.
    assert!(!to_delete.worktree.exists());
    assert!(!to_abandon.worktree.exists());

    tasks.delete(to_delete.id, true, false, true).await.unwrap();
    tasks.abandon(to_abandon.id, true, false).await.unwrap();
    tasks.delete(intact.id, true, false, true).await.unwrap();

    let calls = vcs.remove_calls();
    assert_eq!(
        calls,
        vec![
            (to_delete.worktree, true),
            (to_abandon.worktree, true),
            (intact.worktree, false),
        ]
    );
}

#[tokio::test]
async fn delete_and_abandon_refuse_while_active_agent_runs_unless_forced() {
    let h = harness().await;
    let t = h.tasks.create(new(h.widget, "busy task")).await.unwrap();
    h.processes.set_agents(vec![vett_core::agent::AgentProcess {
        pid: 77,
        parent: None,
        started: "2026-12-10T10:00:00Z".parse().unwrap(),
        cwd: t.worktree.join("src"),
        vett_task: Some(t.slug.clone()),
        launcher: "claude".into(),
        status: None,
    }]);

    let del_err = h.tasks.delete(t.id, true, false, false).await.unwrap_err();
    assert!(matches!(&del_err, CoreError::Port(p) if p.kind == PortErrorKind::Conflict));
    assert!(h.store.get_task(t.id).await.unwrap().is_some());
    assert!(h.vcs.worktree_paths("/src/widget").contains(&t.worktree));

    let ab_err = h.tasks.abandon(t.id, true, false).await.unwrap_err();
    assert!(matches!(&ab_err, CoreError::Port(p) if p.kind == PortErrorKind::Conflict));

    // Forced deletion proceeds even with the active agent check.
    h.tasks.delete(t.id, true, true, true).await.unwrap();
    assert!(h.store.get_task(t.id).await.unwrap().is_none());
}

#[tokio::test]
async fn delete_refuses_checked_out_branch_before_mutating() {
    let h = harness().await;
    let keep = h.tasks.create(new(h.widget, "keep wt")).await.unwrap();
    let err = h
        .tasks
        .delete(keep.id, false, false, true)
        .await
        .unwrap_err();
    assert!(matches!(&err, CoreError::Port(p) if p.kind == PortErrorKind::Conflict));
    assert!(h.store.get_task(keep.id).await.unwrap().is_some());
    assert!(h.vcs.branches("/src/widget").contains(&keep.branch));
    assert!(h.vcs.worktree_paths("/src/widget").contains(&keep.worktree));
}

#[tokio::test]
async fn delete_refuses_unmerged_branch_unless_forced() {
    let h = harness().await;
    let t = h.tasks.create(new(h.widget, "unmerged")).await.unwrap();
    h.vcs.set_branch_unmerged("/src/widget", &t.branch);

    let err = h.tasks.delete(t.id, true, false, true).await.unwrap_err();
    assert!(
        matches!(&err, CoreError::Port(p) if p.kind == PortErrorKind::Conflict && p.hint.as_deref().is_some_and(|h| h.contains("--force"))),
        "{err:?}"
    );
    assert!(h.store.get_task(t.id).await.unwrap().is_some());
    assert!(h.vcs.worktree_paths("/src/widget").contains(&t.worktree));
    assert!(h.vcs.branches("/src/widget").contains(&t.branch));

    let gone = h.tasks.delete(t.id, true, true, true).await.unwrap();
    assert!(gone.branch_deleted);
    assert_eq!(gone.branch_error, None);
    assert!(!h.vcs.branches("/src/widget").contains(&t.branch));
}

#[tokio::test]
async fn a_deleted_task_can_be_created_again_unless_its_branch_has_work() {
    let h = harness().await;
    let t = h.tasks.create(new(h.widget, "again")).await.unwrap();
    let gone = h.tasks.delete(t.id, true, false, false).await.unwrap();
    assert!(gone.branch_deleted);
    let t = h.tasks.create(new(h.widget, "again")).await.unwrap();

    h.vcs.set_branch_unmerged("/src/widget", &t.branch);
    let gone = h.tasks.delete(t.id, true, false, false).await.unwrap();
    assert!(!gone.branch_deleted);
    assert!(h.vcs.branches("/src/widget").contains(&t.branch));
    assert!(h.store.get_task(t.id).await.unwrap().is_none());
}

#[tokio::test]
async fn delete_reports_branch_error_when_branch_deletion_fails_after_row_delete() {
    let h = harness().await;
    let t = h.tasks.create(new(h.widget, "branch lock")).await.unwrap();
    h.vcs
        .fail_next_branch_delete(PortError::internal("ref lock"));

    let gone = h.tasks.delete(t.id, true, false, true).await.unwrap();
    assert!(!gone.branch_deleted);
    assert_eq!(gone.branch_error.as_deref(), Some("ref lock"));
    assert!(h.store.get_task(t.id).await.unwrap().is_none());
    assert!(!h.vcs.worktree_paths("/src/widget").contains(&t.worktree));
    let kinds: Vec<EventKind> = h.publisher.events().iter().map(|e| e.kind).collect();
    assert!(kinds.contains(&EventKind::WorktreeRemoved));
    assert!(kinds.contains(&EventKind::TaskDeleted));
}

/// Open pull request #21 of acme/widget from its branch `feat/focus`, whose remote head is
/// `abc123`.
fn open_pr_21(h: &Harness) {
    let mut pull =
        vett_testkit::builders::review_request("acme/widget", 21, "2026-12-01T00:00:00Z");
    pull.title = "Focus streaming offline".into();
    pull.head_ref = "feat/focus".into();
    pull.head_sha = "abc123".into();
    pull.base_ref = "release".into();
    h.forge.add_pull(pull);
    h.forge
        .set_merge_info("acme/widget", merge_info(21, ItemState::Open));
    h.vcs.set_remote_head("/src/widget", "feat/focus", "abc123");
}

fn merge_info(number: u64, state: ItemState) -> vett_core::forge::PrMergeInfo {
    vett_core::forge::PrMergeInfo {
        number,
        state,
        is_draft: false,
        head_ref: "feat/focus".into(),
        head_sha: "abc123".into(),
        mergeable: vett_core::forge::MergeState::Unknown,
        checks: Vec::new(),
        methods: Vec::new(),
        base_ref: "main".into(),
        review_decision: None,
        closing_issues: Vec::new(),
        unresolved_threads: 0,
    }
}

fn adopt(project: ProjectId, number: u64) -> NewTask {
    NewTask {
        adopt_pr: Some(number),
        owned_paths: Vec::new(),
        ..new(project, "")
    }
}

#[tokio::test]
async fn a_task_on_a_pr_works_on_its_head_branch_and_records_it() {
    let h = harness().await;
    open_pr_21(&h);
    let task = h.tasks.create(adopt(h.widget, 21)).await.unwrap();
    assert_eq!(task.name, "Focus streaming offline");
    assert_eq!(task.slug, "focus-streaming-offline");
    assert_eq!(task.branch, "feat/focus");
    assert_eq!(task.base, "release");
    assert_eq!(task.pr_number, Some(21));
    assert_eq!(task.status, TaskStatus::InReview);
    assert!(h.vcs.worktree_paths("/src/widget").contains(&task.worktree));
    assert!(
        h.vcs
            .branch_exists(Path::new("/src/widget"), "feat/focus")
            .await
            .unwrap()
    );
    let stored = h.store.get_task(task.id).await.unwrap().unwrap();
    assert_eq!(stored, task);

    // Its status follows that pull request.
    h.forge.add_pr(task_pr(21, ItemState::Merged, "feat/focus"));
    let report = h.tasks.sync_prs(None).await.unwrap();
    assert_eq!(report.moved.len(), 1, "{report:?}");
    let done = h.store.get_task(task.id).await.unwrap().unwrap();
    assert_eq!(done.status, TaskStatus::Done);
}

#[tokio::test]
async fn a_task_on_a_pr_is_refused_twice_and_when_the_branch_is_taken() {
    let h = harness().await;
    open_pr_21(&h);
    let first = h.tasks.create(adopt(h.widget, 21)).await.unwrap();
    let err = h
        .tasks
        .create(NewTask {
            name: "again".into(),
            ..adopt(h.widget, 21)
        })
        .await
        .unwrap_err();
    assert!(
        matches!(&err, CoreError::Conflict { message, .. } if message.contains(&first.slug)),
        "{err:?}"
    );

    let h = harness().await;
    open_pr_21(&h);
    h.vcs.add_branch("/src/widget", "feat/focus");
    let err = h.tasks.create(adopt(h.widget, 21)).await.unwrap_err();
    assert!(
        matches!(&err, CoreError::Conflict { message, .. } if message.contains("feat/focus")),
        "{err:?}"
    );
    assert_eq!(h.store.list_tasks(None).await.unwrap().len(), 0);
}

#[tokio::test]
async fn a_task_on_a_pr_needs_an_open_pr_from_this_repository() {
    let h = harness().await;
    open_pr_21(&h);
    h.forge
        .set_merge_info("acme/widget", merge_info(21, ItemState::Merged));
    let err = h.tasks.create(adopt(h.widget, 21)).await.unwrap_err();
    assert!(
        matches!(&err, CoreError::Conflict { message, .. } if message.contains("merged")),
        "{err:?}"
    );

    // A fork's pull request: this repository's branch of that name is another commit, or
    // there is none.
    let h = harness().await;
    open_pr_21(&h);
    h.vcs.set_remote_head("/src/widget", "feat/focus", "other");
    let err = h.tasks.create(adopt(h.widget, 21)).await.unwrap_err();
    assert!(matches!(&err, CoreError::Invalid { .. }), "{err:?}");
    assert!(
        !h.vcs
            .branch_exists(Path::new("/src/widget"), "feat/focus")
            .await
            .unwrap()
    );

    let h = harness().await;
    open_pr_21(&h);
    let mut pull =
        vett_testkit::builders::review_request("acme/widget", 22, "2026-12-01T00:00:00Z");
    pull.head_ref = "only-on-fork".into();
    h.forge.add_pull(pull);
    h.forge
        .set_merge_info("acme/widget", merge_info(22, ItemState::Open));
    let err = h.tasks.create(adopt(h.widget, 22)).await.unwrap_err();
    assert!(matches!(&err, CoreError::Invalid { .. }), "{err:?}");

    let err = h
        .tasks
        .create(NewTask {
            base: Some("main".into()),
            ..adopt(h.widget, 21)
        })
        .await
        .unwrap_err();
    assert!(matches!(&err, CoreError::Invalid { .. }), "{err:?}");
    let err = h
        .tasks
        .create(NewTask {
            issue: Some(42),
            ..adopt(h.widget, 21)
        })
        .await
        .unwrap_err();
    assert!(matches!(&err, CoreError::Invalid { .. }), "{err:?}");
    assert_eq!(h.store.list_tasks(None).await.unwrap().len(), 0);
}

#[tokio::test]
async fn sync_prs_ignores_a_pull_request_merged_before_the_task_existed() {
    let h = harness().await;
    let task = h.tasks.create(new(h.widget, "Fix login")).await.unwrap();
    // An earlier task of the same name had this branch.
    let mut old = task_pr(9, ItemState::Merged, &task.branch);
    old.updated_at = "2020-01-01T00:00:00Z".parse().unwrap();
    h.forge.add_pr(old);

    let report = h.tasks.sync_prs(None).await.unwrap();
    assert_eq!(report.moved, Vec::new());
    let task = h.store.get_task(task.id).await.unwrap().unwrap();
    assert_eq!(task.status, TaskStatus::Planned);
    assert_eq!(task.pr_number, None);
}
