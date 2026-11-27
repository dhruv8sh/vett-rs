use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use vett_core::Timestamp;
use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_core::event::Event;
use vett_core::event::{EventKind, NewEvent};
use vett_core::forge::{ItemState, ListQuery, StateFilter};
use vett_core::ids::ProjectId;
use vett_core::ports::Store;
use vett_core::project::Project;
use vett_core::services::events::EventLog;
use vett_core::services::forge_query::{ForgeQueryService, Scope};
use vett_core::services::projects::ProjectService;
use vett_core::services::worktrees::WorktreeService;
use vett_testkit::builders::{issue, pr, repo_info, worktree};
use vett_testkit::fakes::{FakeForge, FakeVcs, FixedClock, MemStore, RecordingPublisher, SeqIds};

struct World {
    store: Arc<MemStore>,
    forge: Arc<FakeForge>,
    vcs: Arc<FakeVcs>,
    publisher: Arc<RecordingPublisher>,
    events: Arc<EventLog>,
    projects: ProjectService,
}

impl World {
    fn new() -> Self {
        let store = Arc::new(MemStore::default());
        let forge = Arc::new(FakeForge::with_user("me"));
        let vcs = Arc::new(FakeVcs::default());
        let clock = Arc::new(FixedClock::default());
        let publisher = Arc::new(RecordingPublisher::default());
        let events = Arc::new(EventLog::new(
            store.clone(),
            clock.clone(),
            publisher.clone(),
        ));
        let projects = ProjectService::new(
            store.clone(),
            vcs.clone(),
            clock,
            Arc::new(SeqIds::default()),
            events.clone(),
        );
        Self {
            store,
            forge,
            vcs,
            publisher,
            events,
            projects,
        }
    }

    fn forge_query(&self) -> ForgeQueryService {
        ForgeQueryService::new(self.store.clone(), self.forge.clone())
    }

    fn worktrees(&self) -> WorktreeService {
        WorktreeService::new(
            self.store.clone(),
            self.vcs.clone(),
            PathBuf::from("/data/worktrees"),
        )
    }

    async fn with_repo(&self, root: &str, repo: &str) -> vett_core::project::Project {
        self.vcs.add_repo(root, repo_info(root, Some(repo)));
        self.projects.register(Path::new(root)).await.unwrap()
    }
}

/// A store whose `list_projects` yields after reading, so a concurrent
/// `register` can check for an existing project before the first one inserts.
struct YieldingStore(Arc<MemStore>);

#[async_trait]
impl Store for YieldingStore {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError> {
        self.0.insert_project(project).await
    }

    async fn list_projects(&self) -> Result<Vec<Project>, PortError> {
        let projects = self.0.list_projects().await?;
        YieldOnce(false).await;
        Ok(projects)
    }

    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError> {
        self.0.get_project(id).await
    }

    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        self.0.delete_project(id).await
    }

    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError> {
        self.0.append_event(at, event).await
    }

    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError> {
        self.0.events_since(after_seq, limit).await
    }
    async fn settings(
        &self,
        scope: vett_core::settings::Scope,
    ) -> Result<std::collections::BTreeMap<String, serde_json::Value>, PortError> {
        self.0.settings(scope).await
    }
    async fn set_setting(
        &self,
        scope: vett_core::settings::Scope,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<(), PortError> {
        self.0.set_setting(scope, key, value).await
    }
    async fn delete_setting(
        &self,
        scope: vett_core::settings::Scope,
        key: &str,
    ) -> Result<bool, PortError> {
        self.0.delete_setting(scope, key).await
    }
}

struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

fn open(limit: u32) -> ListQuery {
    ListQuery {
        state: StateFilter::Open,
        mine: false,
        limit,
    }
}

#[tokio::test]
async fn register_creates_project_and_emits_event() {
    let w = World::new();
    let p = w.with_repo("/src/widget", "acme/widget").await;
    assert_eq!(p.name, "widget");
    assert_eq!(p.root, PathBuf::from("/src/widget"));
    assert_eq!(p.repo.to_string(), "acme/widget");

    let published = w.publisher.events();
    assert_eq!(published.len(), 1);
    assert_eq!(published[0].kind, EventKind::ProjectRegistered);
    assert_eq!(published[0].project, Some(p.id));
    assert_eq!(w.events.since(0, 10).await.unwrap(), published);
}

#[tokio::test]
async fn register_is_idempotent_for_the_same_root() {
    let w = World::new();
    let first = w.with_repo("/src/widget", "acme/widget").await;
    let again = w
        .projects
        .register(Path::new("/src/widget/src/lib"))
        .await
        .unwrap();
    assert_eq!(first, again);
    assert_eq!(w.projects.list().await.unwrap().len(), 1);
    assert_eq!(w.publisher.events().len(), 1);
}

#[tokio::test]
async fn register_from_worktree_reuses_project() {
    let w = World::new();
    let main = w.with_repo("/src/widget", "acme/widget").await;
    // A linked worktree elsewhere on disk discovers the same main root.
    w.vcs.add_repo(
        "/data/worktrees/widget/task",
        repo_info("/src/widget", Some("acme/widget")),
    );
    let resolved = w
        .projects
        .resolve_current(Path::new("/data/worktrees/widget/task"))
        .await
        .unwrap();
    assert_eq!(resolved, main);
}

#[tokio::test]
async fn register_without_github_remote_is_invalid_with_hint() {
    let w = World::new();
    w.vcs.add_repo("/src/local", repo_info("/src/local", None));
    match w
        .projects
        .register(Path::new("/src/local"))
        .await
        .unwrap_err()
    {
        CoreError::Invalid { message, hint } => {
            assert!(message.contains("no GitHub remote"), "{message}");
            assert!(hint.unwrap().contains("git remote add origin"));
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn register_outside_a_repo_is_not_found() {
    let w = World::new();
    match w
        .projects
        .register(Path::new("/tmp/nowhere"))
        .await
        .unwrap_err()
    {
        CoreError::Port(e) => assert_eq!(e.kind, PortErrorKind::NotFound),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn name_collisions_get_owner_prefix() {
    let w = World::new();
    assert_eq!(w.with_repo("/a/widget", "acme/widget").await.name, "widget");
    assert_eq!(
        w.with_repo("/b/widget", "other/widget").await.name,
        "other-widget"
    );
    assert_eq!(
        w.with_repo("/c/widget", "other/widget").await.name,
        "other-widget-2"
    );
}

#[tokio::test]
async fn find_and_remove_by_name_or_id() {
    let w = World::new();
    let p = w.with_repo("/src/widget", "acme/widget").await;
    assert_eq!(w.projects.find(&p.id.to_string()).await.unwrap(), p);
    assert_eq!(w.projects.remove("widget").await.unwrap(), p);
    assert_eq!(w.projects.list().await.unwrap().len(), 0);
    assert_eq!(
        w.publisher.events().last().unwrap().kind,
        EventKind::ProjectRemoved
    );
    assert!(matches!(
        w.projects.remove("widget").await,
        Err(CoreError::NotFound { .. })
    ));
}

#[tokio::test]
async fn list_prs_merges_sorts_and_limits() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.with_repo("/src/gadget", "acme/gadget").await;
    w.forge.add_pr(pr(
        "acme/widget",
        1,
        "a",
        ItemState::Open,
        "2026-11-01T00:00:00Z",
    ));
    w.forge.add_pr(pr(
        "acme/gadget",
        2,
        "b",
        ItemState::Open,
        "2026-11-03T00:00:00Z",
    ));
    w.forge.add_pr(pr(
        "acme/widget",
        3,
        "c",
        ItemState::Open,
        "2026-11-02T00:00:00Z",
    ));
    w.forge.add_pr(pr(
        "acme/widget",
        4,
        "d",
        ItemState::Merged,
        "2026-11-04T00:00:00Z",
    ));

    let listing = w.forge_query().list_prs(Scope::All, open(2)).await.unwrap();
    let numbers: Vec<u64> = listing.items.iter().map(|p| p.number).collect();
    assert_eq!(numbers, vec![2, 3]);
    assert_eq!(listing.warnings.len(), 0);
}

#[tokio::test]
async fn list_prs_partial_failure_returns_warning() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.with_repo("/src/gadget", "acme/gadget").await;
    w.forge.add_pr(pr(
        "acme/widget",
        1,
        "a",
        ItemState::Open,
        "2026-11-01T00:00:00Z",
    ));
    w.forge.fail_repo(
        "acme/gadget",
        PortError::new(PortErrorKind::NotFound, "repo gone"),
    );

    let listing = w
        .forge_query()
        .list_prs(Scope::All, open(30))
        .await
        .unwrap();
    assert_eq!(listing.items.len(), 1);
    assert_eq!(listing.warnings.len(), 1);
    assert_eq!(listing.warnings[0].repo.to_string(), "acme/gadget");
    assert_eq!(listing.warnings[0].error.kind, PortErrorKind::NotFound);
}

#[tokio::test]
async fn list_prs_all_failing_returns_the_error() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.forge.fail_repo(
        "acme/widget",
        PortError::new(PortErrorKind::Missing, "gh missing"),
    );
    match w
        .forge_query()
        .list_prs(Scope::All, open(30))
        .await
        .unwrap_err()
    {
        CoreError::Port(e) => assert_eq!(e.kind, PortErrorKind::Missing),
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn list_prs_with_no_projects_is_empty() {
    let w = World::new();
    let listing = w
        .forge_query()
        .list_prs(Scope::All, open(30))
        .await
        .unwrap();
    assert_eq!(listing.items.len(), 0);
    assert_eq!(listing.warnings.len(), 0);
}

#[tokio::test]
async fn list_prs_project_scope_and_dedup() {
    let w = World::new();
    let widget = w.with_repo("/src/widget", "acme/widget").await;
    w.with_repo("/src/widget-clone", "acme/widget").await;
    w.with_repo("/src/gadget", "acme/gadget").await;
    w.forge.add_pr(pr(
        "acme/widget",
        1,
        "a",
        ItemState::Open,
        "2026-11-01T00:00:00Z",
    ));
    w.forge.add_pr(pr(
        "acme/gadget",
        2,
        "b",
        ItemState::Open,
        "2026-11-01T00:00:00Z",
    ));

    let all = w
        .forge_query()
        .list_prs(Scope::All, open(30))
        .await
        .unwrap();
    assert_eq!(all.items.len(), 2, "the duplicated repo is queried once");

    let scoped = w
        .forge_query()
        .list_prs(Scope::Project(widget), open(30))
        .await
        .unwrap();
    assert_eq!(
        scoped.items.iter().map(|p| p.number).collect::<Vec<_>>(),
        vec![1]
    );
}

#[tokio::test]
async fn list_issues_closed_and_mine() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.forge.add_issue(issue(
        "acme/widget",
        1,
        &["me"],
        ItemState::Closed,
        "2026-11-01T00:00:00Z",
    ));
    w.forge.add_issue(issue(
        "acme/widget",
        2,
        &["you"],
        ItemState::Closed,
        "2026-11-01T00:00:00Z",
    ));
    w.forge.add_issue(issue(
        "acme/widget",
        3,
        &["me"],
        ItemState::Open,
        "2026-11-01T00:00:00Z",
    ));

    let q = ListQuery {
        state: StateFilter::Closed,
        mine: true,
        limit: 30,
    };
    let listing = w.forge_query().list_issues(Scope::All, q).await.unwrap();
    assert_eq!(
        listing.items.iter().map(|i| i.number).collect::<Vec<_>>(),
        vec![1]
    );
}

#[tokio::test]
async fn worktrees_mark_managed_and_report_failures() {
    let w = World::new();
    w.with_repo("/src/widget", "acme/widget").await;
    w.with_repo("/src/gadget", "acme/gadget").await;
    let mut bare = worktree("/src/widget.git", None);
    bare.bare = true;
    w.vcs.set_worktrees(
        "/src/widget",
        vec![
            worktree("/src/widget", Some("main")),
            worktree("/data/worktrees/widget/t1", Some("vett/1-x/t1")),
            bare,
        ],
    );
    w.vcs
        .fail_worktrees("/src/gadget", PortError::internal("git exploded"));

    let listing = w.worktrees().list(Scope::All).await.unwrap();
    let rows: Vec<(String, bool)> = listing
        .items
        .iter()
        .map(|v| (v.entry.path.display().to_string(), v.managed))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("/src/widget".to_string(), false),
            ("/data/worktrees/widget/t1".to_string(), true)
        ]
    );
    assert_eq!(listing.items[0].project, "widget");
    assert_eq!(listing.warnings.len(), 1);
}

#[tokio::test]
async fn concurrent_register_of_same_root_yields_one_project() {
    let mem = Arc::new(MemStore::default());
    let store = Arc::new(YieldingStore(mem.clone()));
    let vcs = Arc::new(FakeVcs::default());
    vcs.add_repo("/src/widget", repo_info("/src/widget", Some("acme/widget")));
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        publisher.clone(),
    ));
    let projects = ProjectService::new(
        store.clone(),
        vcs,
        clock,
        Arc::new(SeqIds::default()),
        events,
    );

    let (a, b) = futures::future::join(
        projects.register(Path::new("/src/widget")),
        projects.register(Path::new("/src/widget")),
    )
    .await;
    let (a, b) = (a.unwrap(), b.unwrap());
    assert_eq!(a, b);
    assert_eq!(projects.list().await.unwrap().len(), 1);
    assert_eq!(publisher.events().len(), 1);
}

/// Delays the caller of the first append after the row is written, so a second emit can
/// append and publish in between unless `EventLog` serializes append + publish.
struct SlowFirstAppend(Arc<MemStore>);

#[async_trait]
impl Store for SlowFirstAppend {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError> {
        self.0.insert_project(project).await
    }
    async fn list_projects(&self) -> Result<Vec<Project>, PortError> {
        self.0.list_projects().await
    }
    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError> {
        self.0.get_project(id).await
    }
    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        self.0.delete_project(id).await
    }
    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError> {
        let stored = self.0.append_event(at, event).await?;
        if stored.seq == 1 {
            for _ in 0..3 {
                YieldOnce(false).await;
            }
        }
        Ok(stored)
    }
    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError> {
        self.0.events_since(after_seq, limit).await
    }
    async fn settings(
        &self,
        scope: vett_core::settings::Scope,
    ) -> Result<std::collections::BTreeMap<String, serde_json::Value>, PortError> {
        self.0.settings(scope).await
    }
    async fn set_setting(
        &self,
        scope: vett_core::settings::Scope,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<(), PortError> {
        self.0.set_setting(scope, key, value).await
    }
    async fn delete_setting(
        &self,
        scope: vett_core::settings::Scope,
        key: &str,
    ) -> Result<bool, PortError> {
        self.0.delete_setting(scope, key).await
    }
}

#[tokio::test]
async fn concurrent_emits_publish_in_seq_order() {
    let publisher = Arc::new(RecordingPublisher::default());
    let events = EventLog::new(
        Arc::new(SlowFirstAppend(Arc::new(MemStore::default()))),
        Arc::new(FixedClock::default()),
        publisher.clone(),
    );
    let new = |n: u64| NewEvent {
        kind: EventKind::DaemonStarted,
        project: None,
        payload: serde_json::json!({ "n": n }),
    };
    let (a, b) = futures::join!(events.emit(new(1)), events.emit(new(2)));
    a.unwrap();
    b.unwrap();
    let seqs: Vec<u64> = publisher.events().iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2]);
}

#[tokio::test]
async fn listed_prs_and_issues_carry_the_preferred_board_status_in_one_batch_per_repo() {
    use std::collections::HashMap;

    use vett_core::forge::BoardRef;
    use vett_testkit::builders::slug;

    let w = World::new();
    w.with_repo("/src/a", "o/a").await;
    w.forge
        .add_pr(pr("o/a", 1, "me", ItemState::Open, "2026-11-20T00:00:00Z"));
    w.forge
        .add_pr(pr("o/a", 2, "me", ItemState::Open, "2026-11-21T00:00:00Z"));
    w.forge.add_issue(issue(
        "o/a",
        5,
        &[],
        ItemState::Open,
        "2026-11-21T00:00:00Z",
    ));
    w.forge
        .add_project_item("o/a", 1, (1, "Triage"), Some(("New", "GRAY")));
    w.forge
        .add_project_item("o/a", 1, (4, "Roadmap"), Some(("In Review", "PURPLE")));
    w.forge
        .add_project_item("o/a", 5, (1, "Triage"), Some(("Backlog", "GREEN")));
    let query = ListQuery {
        state: StateFilter::Open,
        mine: false,
        limit: 10,
    };
    let prefs = HashMap::from([(slug("o/a"), BoardRef::Title("Roadmap".into()))]);
    let service = w.forge_query().with_board_prefs(prefs);
    let prs = service.list_prs(Scope::All, query).await.unwrap();
    assert!(prs.warnings.is_empty(), "{:?}", prs.warnings);
    let status: Vec<(u64, Option<String>)> = prs
        .items
        .iter()
        .map(|p| (p.number, p.board_status.as_ref().map(|s| s.name.clone())))
        .collect();
    assert_eq!(status, [(2, None), (1, Some("In Review".to_string()))]);
    let issues = service.list_issues(Scope::All, query).await.unwrap();
    assert_eq!(
        issues.items[0].board_status.as_ref().unwrap().name,
        "Backlog"
    );
    assert_eq!(
        w.forge.project_item_calls(),
        [(slug("o/a"), vec![2, 1]), (slug("o/a"), vec![5])]
    );
}

#[tokio::test]
async fn a_failed_board_fetch_keeps_the_listing_and_adds_one_board_warning() {
    let w = World::new();
    w.with_repo("/src/a", "o/a").await;
    w.forge
        .add_pr(pr("o/a", 1, "me", ItemState::Open, "2026-11-20T00:00:00Z"));
    w.forge.fail_project_items(PortError::new(
        PortErrorKind::Internal,
        "gh failed: Your token has not been granted the required scopes",
    ));
    let query = ListQuery {
        state: StateFilter::Open,
        mine: false,
        limit: 10,
    };
    let prs = w.forge_query().list_prs(Scope::All, query).await.unwrap();
    assert_eq!(prs.items.len(), 1);
    assert_eq!(prs.items[0].board_status, None);
    assert_eq!(prs.warnings.len(), 1);
    assert!(prs.warnings[0].board);
    assert!(
        prs.warnings[0]
            .error
            .message
            .starts_with("board status unavailable: gh failed"),
        "{:?}",
        prs.warnings
    );
}
