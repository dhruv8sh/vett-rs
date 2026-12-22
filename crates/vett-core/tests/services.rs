use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use vett_core::Timestamp;
use vett_core::agent::AgentProcess;
use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_core::event::Event;
use vett_core::event::{EventKind, NewEvent};
use vett_core::forge::{ItemState, ListQuery, StateFilter};
use vett_core::ids::ProjectId;
use vett_core::ports::{Store, TaskStore, Vcs as _};
use vett_core::project::Project;
use vett_core::services::events::EventLog;
use vett_core::services::forge_query::{ForgeQueryService, Scope};
use vett_core::services::projects::ProjectService;
use vett_core::services::worktrees::{WorktreeKind, WorktreeMap, WorktreeRow, WorktreeService};
use vett_core::task::TaskStatus;
use vett_testkit::builders::{issue, pr, repo_info, slug, worktree};
use vett_testkit::fakes::{
    FakeForge, FakeProcesses, FakeVcs, FixedClock, MemStore, RecordingPublisher, SeqIds,
};

struct World {
    store: Arc<MemStore>,
    forge: Arc<FakeForge>,
    vcs: Arc<FakeVcs>,
    processes: Arc<FakeProcesses>,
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
            processes: Arc::new(FakeProcesses::default()),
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
            self.store.clone(),
            self.vcs.clone(),
            self.processes.clone(),
            PathBuf::from("/data/worktrees"),
            PathBuf::from("/data/reviews"),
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
    assert_eq!(p.repo.as_ref().unwrap().to_string(), "acme/widget");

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
async fn register_without_github_remote_succeeds_as_local_project() {
    let w = World::new();
    w.vcs.add_repo("/src/local", repo_info("/src/local", None));
    let p = w.projects.register(Path::new("/src/local")).await.unwrap();
    assert_eq!(p.name, "local");
    assert_eq!(p.repo, None);
    assert_eq!(p.default_branch, "main");
    // Forge queries skip local-only projects cleanly.
    let prs = w
        .forge_query()
        .list_prs(Scope::All, open(30))
        .await
        .unwrap();
    assert_eq!(prs.items.len(), 0);
    assert_eq!(prs.warnings.len(), 0);
    // Explicit forge operations fail with a clear hint.
    assert!(matches!(p.require_repo(), Err(CoreError::Invalid { .. })));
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

fn agent(pid: u32, cwd: &Path) -> AgentProcess {
    AgentProcess {
        pid,
        parent: None,
        started: "2026-12-04T10:00:00Z".parse().unwrap(),
        cwd: cwd.to_path_buf(),
        vett_task: None,
        launcher: "claude".to_string(),
        status: None,
    }
}

/// A project with a main checkout, a nested worktree inside it, a task worktree (`fix`), a
/// review checkout and a worktree whose directory is gone, all under a temp directory
/// (existence is checked on disk).
struct MapWorld {
    w: World,
    base: PathBuf,
    _dir: tempfile::TempDir,
}

impl MapWorld {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(dir.path()).unwrap();
        let w = World::new();
        let root = base.join("src/widget");
        let project = w
            .with_repo(&root.display().to_string(), "acme/widget")
            .await;
        let mut task = vett_testkit::builders::task(1, &project, "fix");
        task.worktree = base.join("data/worktrees/widget/fix");
        w.store.insert_task(&task).await.unwrap();
        let entries = [
            ("src/widget", Some("main")),
            ("src/widget/nested", Some("nested")),
            ("data/worktrees/widget/fix", Some("vett/fix")),
            ("data/reviews/abc/wt", None),
            ("gone/stray", Some("stray")),
        ];
        for (rel, _) in &entries[..4] {
            std::fs::create_dir_all(base.join(rel)).unwrap();
        }
        w.vcs.set_worktrees(
            &root.display().to_string(),
            entries
                .iter()
                .map(|(rel, b)| worktree(&base.join(rel).display().to_string(), *b))
                .collect(),
        );
        Self { w, base, _dir: dir }
    }

    fn p(&self, rel: &str) -> PathBuf {
        self.base.join(rel)
    }

    fn service(&self, processes: Arc<dyn vett_core::ports::Processes>) -> WorktreeService {
        WorktreeService::new(
            self.w.store.clone(),
            self.w.store.clone(),
            self.w.vcs.clone(),
            processes,
            self.p("data/worktrees"),
            self.p("data/reviews"),
        )
    }

    fn worktrees(&self) -> WorktreeService {
        self.service(self.w.processes.clone())
    }

    fn dirty(&self, rel: &str) {
        self.w.vcs.set_dirty(&self.p(rel).display().to_string());
    }
}

fn row<'a>(map: &'a WorktreeMap, path: &Path) -> &'a WorktreeRow {
    map.rows
        .items
        .iter()
        .find(|r| r.entry.path == path)
        .unwrap()
}

fn pids(map: &WorktreeMap, path: &Path) -> Vec<u32> {
    row(map, path)
        .agents
        .as_ref()
        .unwrap()
        .iter()
        .map(|a| a.pid)
        .collect()
}

#[tokio::test]
async fn map_classifies_kinds_and_assigns_agents_by_longest_prefix() {
    let m = MapWorld::new().await;
    let mut tagged = agent(3, &m.p("data/worktrees/widget/fix/src"));
    tagged.vett_task = Some("fix".into());
    m.w.processes.set_agents(vec![
        agent(1, &m.p("src/widget/docs")),
        agent(2, &m.p("src/widget/nested/deep")),
        tagged,
        agent(4, Path::new("/somewhere/else")),
    ]);
    m.dirty("src/widget/nested");

    let map = m.worktrees().map(Scope::All).await.unwrap();
    assert!(map.agents_error.is_none());
    let kinds: Vec<_> = map.rows.items.iter().map(|r| r.kind.clone()).collect();
    assert_eq!(
        kinds,
        vec![
            WorktreeKind::Main,
            WorktreeKind::Other,
            WorktreeKind::Task("fix".into()),
            WorktreeKind::Review,
            WorktreeKind::Other,
        ]
    );
    assert_eq!(pids(&map, &m.p("src/widget")), vec![1]);
    assert_eq!(pids(&map, &m.p("src/widget/nested")), vec![2]);
    assert_eq!(pids(&map, &m.p("data/worktrees/widget/fix")), vec![3]);
    assert_eq!(pids(&map, &m.p("data/reviews/abc/wt")), Vec::<u32>::new());
    assert_eq!(row(&map, &m.p("src/widget/nested")).dirty, Some(true));
    assert_eq!(row(&map, &m.p("src/widget")).dirty, Some(false));
    let stray = row(&map, &m.p("gone/stray"));
    assert!(stray.missing);
    assert_eq!(stray.dirty, None, "missing: no dirty check");
}

#[tokio::test]
async fn map_surfaces_active_task_whose_worktree_is_missing_from_git() {
    let m = MapWorld::new().await;
    // Remove `fix` from git's worktree list while keeping the active task row.
    m.w.vcs
        .remove_worktree(&m.p("src/widget"), &m.p("data/worktrees/widget/fix"), true)
        .await
        .unwrap();
    let _ = std::fs::remove_dir_all(m.p("data/worktrees/widget/fix"));

    let map = m.worktrees().map(Scope::All).await.unwrap();
    let missing = row(&map, &m.p("data/worktrees/widget/fix"));
    assert_eq!(missing.kind, WorktreeKind::Task("fix".into()));
    assert!(missing.missing);
}

#[tokio::test]
async fn map_with_failed_scan_has_unknown_agents() {
    let m = MapWorld::new().await;
    m.w.processes.fail(PortError::internal("no /proc"));
    let map = m.worktrees().map(Scope::All).await.unwrap();
    assert_eq!(map.rows.items.len(), 5);
    assert!(map.rows.items.iter().all(|r| r.agents.is_none()));
    assert!(map.agents_error.is_some());
}

#[tokio::test]
async fn map_warns_for_a_failing_project_and_lists_the_rest() {
    let m = MapWorld::new().await;
    m.w.with_repo("/src/gadget", "acme/gadget").await;
    m.w.vcs
        .fail_worktrees("/src/gadget", PortError::internal("git exploded"));
    let map = m.worktrees().map(Scope::All).await.unwrap();
    assert_eq!(map.rows.warnings.len(), 1);
    assert_eq!(map.rows.items.len(), 5);
}

fn names(base: &Path, v: &[PathBuf]) -> Vec<String> {
    v.iter()
        .map(|p| p.strip_prefix(base).unwrap().display().to_string())
        .collect()
}

#[tokio::test]
async fn prune_removes_only_idle_non_main_clean_non_active_worktrees() {
    let m = MapWorld::new().await;
    m.w.processes
        .set_agents(vec![agent(1, &m.p("src/widget/nested"))]);
    m.dirty("data/reviews/abc/wt");
    let report = m
        .worktrees()
        .prune(Scope::All, false, false, None)
        .await
        .unwrap();
    // main never; nested has an agent (kept silently); active planned task `fix` is skipped
    // (managed via TaskService); the review checkout is dirty; the missing one goes.
    assert_eq!(names(&m.base, &report.removed), vec!["gone/stray"]);
    assert_eq!(
        report.skipped,
        vec![
            (
                m.p("data/worktrees/widget/fix"),
                "active task fix".to_string()
            ),
            (m.p("data/reviews/abc/wt"), "local changes".to_string()),
        ]
    );
    assert_eq!(report.failed, vec![]);
    let map = m.worktrees().map(Scope::All).await.unwrap();
    let left: Vec<_> = map
        .rows
        .items
        .iter()
        .map(|r| r.entry.path.clone())
        .collect();
    assert_eq!(
        names(&m.base, &left),
        vec![
            "src/widget",
            "src/widget/nested",
            "data/worktrees/widget/fix",
            "data/reviews/abc/wt",
        ]
    );
}

#[tokio::test]
async fn prune_ignores_plain_vscode_window_and_removes_terminal_task_worktree() {
    let m = MapWorld::new().await;
    let mut fix =
        m.w.store
            .list_tasks(None)
            .await
            .unwrap()
            .into_iter()
            .find(|t| t.slug == "fix")
            .unwrap();
    fix.status = TaskStatus::Abandoned;
    m.w.store.update_task(&fix).await.unwrap();

    let mut vscode_win = agent(99, &m.p("data/worktrees/widget/fix"));
    vscode_win.launcher = "vscode".to_string();
    vscode_win.status = Some("open".to_string());
    m.w.processes.set_agents(vec![vscode_win]);
    let map = m.worktrees().map(Scope::All).await.unwrap();
    let fix_row = map
        .rows
        .items
        .iter()
        .find(|r| r.entry.path == m.p("data/worktrees/widget/fix"))
        .unwrap();
    assert_eq!(fix_row.agents.as_ref().map(Vec::len), Some(1));

    let report = m
        .worktrees()
        .prune(Scope::All, true, false, None)
        .await
        .unwrap();
    assert!(
        names(&m.base, &report.removed).contains(&"data/worktrees/widget/fix".to_string()),
        "{:?}",
        report.removed
    );
}

#[tokio::test]
async fn prune_removes_only_the_confirmed_worktrees() {
    let m = MapWorld::new().await;
    let only = [m.p("gone/stray")];
    let report = m
        .worktrees()
        .prune(Scope::All, false, false, Some(&only))
        .await
        .unwrap();
    assert_eq!(names(&m.base, &report.removed), vec!["gone/stray"]);
    let map = m.worktrees().map(Scope::All).await.unwrap();
    assert_eq!(map.rows.items.len(), 4);
}

#[tokio::test]
async fn prune_of_idle_worktrees_can_delete_their_branches() {
    let m = MapWorld::new().await;
    let only = [m.p("gone/stray")];
    let report = m
        .worktrees()
        .prune_with(
            Scope::All,
            vett_core::services::worktrees::PruneOpts {
                delete_branch: true,
                only: Some(&only),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(names(&m.base, &report.removed), vec!["gone/stray"]);
    assert_eq!(report.branches_deleted, ["stray"]);
}

#[tokio::test]
async fn prune_force_removes_dirty_and_dry_run_removes_nothing() {
    let m = MapWorld::new().await;
    m.dirty("data/reviews/abc/wt");
    let dry = m
        .worktrees()
        .prune(Scope::All, false, true, None)
        .await
        .unwrap();
    assert_eq!(dry.removed.len(), 2, "{dry:?}");
    assert_eq!(dry.skipped.len(), 2);
    let map = m.worktrees().map(Scope::All).await.unwrap();
    assert_eq!(map.rows.items.len(), 5);
    let forced = m
        .worktrees()
        .prune(Scope::All, true, false, None)
        .await
        .unwrap();
    assert_eq!(forced.removed.len(), 3, "{forced:?}");
    assert_eq!(
        forced.skipped,
        vec![(
            m.p("data/worktrees/widget/fix"),
            "active task fix".to_string()
        )]
    );
}

#[tokio::test]
async fn prune_skips_everything_when_the_scan_fails() {
    let m = MapWorld::new().await;
    m.w.processes.fail(PortError::internal("no /proc"));
    let report = m
        .worktrees()
        .prune(Scope::All, true, false, None)
        .await
        .unwrap();
    assert_eq!(report.removed, Vec::<PathBuf>::new());
    assert_eq!(report.skipped.len(), 4);
    assert!(
        report
            .skipped
            .iter()
            .all(|(_, why)| why == "agent scan failed")
    );
}

/// Reports no agent on the first scan and one on every later scan.
struct AppearingAgent {
    calls: std::sync::atomic::AtomicUsize,
    then: AgentProcess,
}

#[async_trait]
impl vett_core::ports::Processes for AppearingAgent {
    async fn agents(&self) -> Result<Vec<AgentProcess>, PortError> {
        let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(if n == 0 {
            vec![]
        } else {
            vec![self.then.clone()]
        })
    }
}

#[tokio::test]
async fn prune_skips_a_worktree_that_gets_an_agent_at_the_recheck() {
    let m = MapWorld::new().await;
    let busy = m.p("data/reviews/abc/wt");
    let service = m.service(Arc::new(AppearingAgent {
        calls: std::sync::atomic::AtomicUsize::new(0),
        then: agent(9, &busy),
    }));
    let report = service.prune(Scope::All, false, false, None).await.unwrap();
    assert!(
        report
            .skipped
            .contains(&(busy.clone(), "agent running".to_string())),
        "{report:?}"
    );
    assert!(!report.removed.contains(&busy));
}

#[tokio::test]
async fn prune_reports_failures_and_continues() {
    let m = MapWorld::new().await;
    m.w.vcs.fail_next_remove(PortError::internal("busy"));
    let report = m
        .worktrees()
        .prune(Scope::All, false, false, None)
        .await
        .unwrap();
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(report.removed.len(), 2, "{report:?}");
}

#[tokio::test]
#[allow(clippy::too_many_lines)]
async fn suggests_only_clean_pushed_merged_idle_worktrees_and_reports_skip_reasons() {
    use vett_core::forge::CachedPr;
    use vett_core::ports::Vcs as _;
    use vett_core::services::worktrees::{PruneOpts, RemovalSuggestion};
    use vett_core::task::TaskStatus;
    use vett_core::vcs::WorktreeGitStatus;

    let w = World::new();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let root = base.join("src/widget");
    std::fs::create_dir_all(&root).unwrap();
    let project = w
        .with_repo(&root.display().to_string(), "acme/widget")
        .await;

    let mk_task = |n: u128, slug: &str, status: TaskStatus| {
        let mut t = vett_testkit::builders::task(n, &project, slug);
        t.worktree = base.join(format!("wt/{slug}"));
        t.status = status;
        std::fs::create_dir_all(&t.worktree).unwrap();
        t
    };

    let t_dirty = mk_task(1, "dirty", TaskStatus::InReview);
    let t_unpushed = mk_task(2, "unpushed", TaskStatus::InReview);
    let t_open = mk_task(3, "open", TaskStatus::InReview);
    let t_busy = mk_task(4, "busy", TaskStatus::InReview);
    let t_closed = mk_task(5, "closed", TaskStatus::InReview);
    let t_abandoned = mk_task(6, "abandoned", TaskStatus::Abandoned);
    let t_merged_pr = mk_task(7, "merged-pr", TaskStatus::InReview);
    let t_local_merged = mk_task(8, "local-merged", TaskStatus::InProgress);

    for t in [
        &t_dirty,
        &t_unpushed,
        &t_open,
        &t_busy,
        &t_closed,
        &t_abandoned,
        &t_merged_pr,
        &t_local_merged,
    ] {
        w.store.insert_task(t).await.unwrap();
    }

    let entries = vec![
        worktree(&root.display().to_string(), Some("main")),
        worktree(&t_dirty.worktree.display().to_string(), Some("vett/dirty")),
        worktree(
            &t_unpushed.worktree.display().to_string(),
            Some("vett/unpushed"),
        ),
        worktree(&t_open.worktree.display().to_string(), Some("vett/open")),
        worktree(&t_busy.worktree.display().to_string(), Some("vett/busy")),
        worktree(
            &t_closed.worktree.display().to_string(),
            Some("vett/closed"),
        ),
        worktree(
            &t_abandoned.worktree.display().to_string(),
            Some("vett/abandoned"),
        ),
        worktree(
            &t_merged_pr.worktree.display().to_string(),
            Some("vett/merged-pr"),
        ),
        worktree(
            &t_local_merged.worktree.display().to_string(),
            Some("vett/local-merged"),
        ),
    ];
    w.vcs.set_worktrees(&root.display().to_string(), entries);

    let ts: Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
    w.store
        .upsert_cached_prs(
            project.id,
            &[
                CachedPr {
                    project: project.id,
                    number: 10,
                    head_ref: "vett/merged-pr".into(),
                    state: ItemState::Merged,
                    updated_at: ts,
                },
                CachedPr {
                    project: project.id,
                    number: 11,
                    head_ref: "vett/dirty".into(),
                    state: ItemState::Merged,
                    updated_at: ts,
                },
                CachedPr {
                    project: project.id,
                    number: 12,
                    head_ref: "vett/unpushed".into(),
                    state: ItemState::Merged,
                    updated_at: ts,
                },
                CachedPr {
                    project: project.id,
                    number: 13,
                    head_ref: "vett/open".into(),
                    state: ItemState::Open,
                    updated_at: ts,
                },
                CachedPr {
                    project: project.id,
                    number: 14,
                    head_ref: "vett/busy".into(),
                    state: ItemState::Merged,
                    updated_at: ts,
                },
                CachedPr {
                    project: project.id,
                    number: 15,
                    head_ref: "vett/closed".into(),
                    state: ItemState::Closed,
                    updated_at: ts,
                },
            ],
        )
        .await
        .unwrap();

    w.vcs.set_dirty(&t_dirty.worktree.display().to_string());
    w.vcs
        .set_unpushed(&t_unpushed.worktree.display().to_string(), 2);
    w.vcs
        .set_merged(&root.display().to_string(), "vett/local-merged");
    w.vcs.set_worktree_git_status(
        &t_abandoned.worktree.display().to_string(),
        WorktreeGitStatus {
            has_remotes: false,
            unpushed: 0,
            merged_into_default: false,
        },
    );
    w.processes.set_agents(vec![agent(9, &t_busy.worktree)]);

    let wt_svc = w.worktrees();
    let map = wt_svc.map(Scope::All).await.unwrap();

    assert_eq!(
        row(&map, &t_dirty.worktree).suggestion,
        None,
        "dirty worktree must not be suggested"
    );
    assert_eq!(
        row(&map, &t_dirty.worktree).keep_reason.as_deref(),
        Some("local changes")
    );
    assert_eq!(row(&map, &t_unpushed.worktree).suggestion, None);
    assert_eq!(
        row(&map, &t_unpushed.worktree).keep_reason.as_deref(),
        Some("2 unpushed commit(s)")
    );
    assert_eq!(row(&map, &t_open.worktree).suggestion, None);
    assert_eq!(
        row(&map, &t_open.worktree).keep_reason.as_deref(),
        Some("PR #13 open")
    );
    assert_eq!(row(&map, &t_busy.worktree).suggestion, None);
    assert_eq!(
        row(&map, &t_busy.worktree).keep_reason.as_deref(),
        Some("agent running")
    );
    assert_eq!(
        row(&map, &t_closed.worktree).suggestion,
        Some(RemovalSuggestion::ProbablyDone {
            reason: "PR #15 closed (not merged)".into(),
            pr: Some(15),
        })
    );
    assert_eq!(
        row(&map, &t_abandoned.worktree).suggestion,
        Some(RemovalSuggestion::ProbablyDone {
            reason: "task abandoned".into(),
            pr: None,
        })
    );
    assert_eq!(
        row(&map, &t_merged_pr.worktree).suggestion,
        Some(RemovalSuggestion::Removable {
            reason: "PR #10 merged".into(),
            pr: Some(10),
        })
    );
    assert_eq!(
        row(&map, &t_local_merged.worktree).suggestion,
        Some(RemovalSuggestion::Removable {
            reason: "merged into main".into(),
            pr: None,
        })
    );

    // Even if a task is marked done locally, a cached open PR blocks suggesting it unless
    // local git sees it merged into the default branch.
    let mut t_done_open = vett_testkit::builders::task(9, &project, "done-open");
    t_done_open.worktree = base.join("wt/done-open");
    t_done_open.status = TaskStatus::Done;
    t_done_open.pr_number = Some(16);
    std::fs::create_dir_all(&t_done_open.worktree).unwrap();
    w.store.insert_task(&t_done_open).await.unwrap();
    w.store
        .upsert_cached_prs(
            project.id,
            &[CachedPr {
                project: project.id,
                number: 16,
                head_ref: "vett/done-open".into(),
                state: ItemState::Open,
                updated_at: ts,
            }],
        )
        .await
        .unwrap();
    let mut all_entries = w.vcs.list_worktrees(&root).await.unwrap();
    all_entries.push(worktree(
        &t_done_open.worktree.display().to_string(),
        Some("vett/done-open"),
    ));
    w.vcs
        .set_worktrees(&root.display().to_string(), all_entries);
    let map_open = wt_svc.map(Scope::All).await.unwrap();
    assert_eq!(row(&map_open, &t_done_open.worktree).suggestion, None);
    assert_eq!(
        row(&map_open, &t_done_open.worktree).keep_reason.as_deref(),
        Some("PR #16 open")
    );
    // Restore original worktree list for subsequent assertions.
    let mut restored = w.vcs.list_worktrees(&root).await.unwrap();
    restored.pop();
    w.vcs.set_worktrees(&root.display().to_string(), restored);

    // Dry run matches suggested rows and skips all non-removable ones with reasons.
    let dry = wt_svc
        .prune_with(
            Scope::All,
            PruneOpts {
                dry_run: true,
                suggested: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        dry.removed,
        vec![
            t_merged_pr.worktree.clone(),
            t_local_merged.worktree.clone()
        ]
    );
    assert_eq!(dry.skipped.len(), 6, "{dry:?}");

    // Actual suggested prune with delete_branch removes only those two, deletes branches,
    // and marks both tasks done.
    let done = wt_svc
        .prune_with(
            Scope::All,
            PruneOpts {
                dry_run: false,
                suggested: true,
                delete_branch: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        done.removed,
        vec![
            t_merged_pr.worktree.clone(),
            t_local_merged.worktree.clone()
        ]
    );
    assert_eq!(
        done.branches_deleted,
        vec![
            "vett/merged-pr".to_string(),
            "vett/local-merged".to_string()
        ]
    );
    assert_eq!(
        done.tasks_done,
        vec!["merged-pr".to_string(), "local-merged".to_string()]
    );
    assert_eq!(
        w.store
            .get_task(t_merged_pr.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        TaskStatus::Done
    );
    assert_eq!(
        w.store
            .get_task(t_local_merged.id)
            .await
            .unwrap()
            .unwrap()
            .status,
        TaskStatus::Done
    );
}

#[tokio::test]
async fn auto_remove_merged_and_notifications_respect_settings() {
    use vett_core::services::notify::{NotifyService, Polled};
    use vett_core::services::settings::SettingsService;
    use vett_core::services::worktrees::AUTO_REMOVE_MERGED;
    use vett_core::settings::Scope as SettingScope;
    use vett_core::task::TaskStatus;
    use vett_testkit::fakes::FakeSelectionFiles;

    struct NoopNotifier;
    impl vett_core::ports::Notifier for NoopNotifier {
        fn notify(&self, _n: &vett_core::notify::Notification) -> Result<(), PortError> {
            Ok(())
        }
    }

    let w = World::new();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let root = base.join("src/widget");
    std::fs::create_dir_all(&root).unwrap();
    let project = w
        .with_repo(&root.display().to_string(), "acme/widget")
        .await;

    let mut t = vett_testkit::builders::task(1, &project, "done-one");
    t.worktree = base.join("wt/done-one");
    t.status = TaskStatus::Done;
    std::fs::create_dir_all(&t.worktree).unwrap();
    w.store.insert_task(&t).await.unwrap();
    w.vcs.set_worktrees(
        &root.display().to_string(),
        vec![
            worktree(&root.display().to_string(), Some("main")),
            worktree(&t.worktree.display().to_string(), Some("vett/done-one")),
        ],
    );
    w.vcs
        .set_merged(&root.display().to_string(), "vett/done-one");

    let settings = Arc::new(SettingsService::new(
        w.store.clone(),
        Arc::new(FakeSelectionFiles::default()),
    ));
    let wt_svc = w.worktrees();
    // Auto-remove is off by default.
    let report = wt_svc.auto_remove_merged(&settings).await.unwrap();
    assert_eq!(report.removed, Vec::<PathBuf>::new());

    // Notifications check.
    let notifier = Arc::new(NoopNotifier);
    let notify_svc = NotifyService::new(
        notifier.clone(),
        settings.clone(),
        w.store.clone(),
        Arc::new(FixedClock::default()),
        w.events.clone(),
    );
    assert_eq!(
        notify_svc.poll_removable_worktrees(&wt_svc).await.unwrap(),
        Polled::Off
    );
    settings
        .set(
            SettingScope::Global,
            "notifications.enabled",
            serde_json::json!(true),
        )
        .await
        .unwrap();
    assert_eq!(
        notify_svc.poll_removable_worktrees(&wt_svc).await.unwrap(),
        Polled::New(1)
    );
    // Second poll does not emit again for the same worktree.
    assert_eq!(
        notify_svc.poll_removable_worktrees(&wt_svc).await.unwrap(),
        Polled::New(0)
    );

    // Enabling auto_remove_merged removes it (keeping the branch).
    settings
        .set(
            SettingScope::Project(project.id),
            AUTO_REMOVE_MERGED,
            serde_json::json!(true),
        )
        .await
        .unwrap();
    let report = wt_svc.auto_remove_merged(&settings).await.unwrap();
    assert_eq!(report.removed, vec![t.worktree.clone()]);
    assert_eq!(report.branches_deleted, Vec::<String>::new());
}

#[tokio::test]
async fn stream_prs_iterates_in_waves_until_done() {
    use futures::StreamExt;

    let w = World::new();
    w.vcs
        .add_repo("/src/big", repo_info("/src/big", Some("acme/big")));
    w.projects.register(Path::new("/src/big")).await.unwrap();
    w.vcs
        .add_repo("/src/small", repo_info("/src/small", Some("acme/small")));
    w.projects.register(Path::new("/src/small")).await.unwrap();
    for n in 1..=25_u64 {
        w.forge.add_pr(pr(
            "acme/big",
            n,
            "octocat",
            vett_core::forge::ItemState::Open,
            &format!("2026-04-01T00:{n:02}:00Z"),
        ));
    }
    w.forge.add_pr(pr(
        "acme/small",
        1,
        "octocat",
        vett_core::forge::ItemState::Open,
        "2026-04-01T01:00:00Z",
    ));

    let batches: Vec<_> = w
        .forge_query()
        .stream_prs(Scope::All, open(100))
        .await
        .unwrap()
        .collect()
        .await;

    // `acme/small` finishes in Wave 1 (1 batch), while `acme/big` emits Wave 1 (20) then Wave 2 (25).
    let small_batches: Vec<_> = batches
        .iter()
        .filter(|b| b.repo.to_string() == "acme/small")
        .collect();
    let big_batches: Vec<_> = batches
        .iter()
        .filter(|b| b.repo.to_string() == "acme/big")
        .collect();
    assert_eq!(small_batches.len(), 1);
    assert_eq!(small_batches[0].items.len(), 1);
    assert_eq!(big_batches.len(), 2);
    assert_eq!(big_batches[0].items.len(), 20);
    assert!(!big_batches[0].truncated);
    assert_eq!(big_batches[1].items.len(), 25);
    assert!(!big_batches[1].truncated);
}

#[tokio::test]
async fn my_prs_carry_their_unresolved_review_threads_and_other_listings_do_not() {
    let w = World::new();
    w.with_repo("/src/a", "o/a").await;
    w.forge
        .add_pr(pr("o/a", 1, "me", ItemState::Open, "2026-11-20T00:00:00Z"));
    w.forge
        .add_pr(pr("o/a", 2, "me", ItemState::Open, "2026-11-21T00:00:00Z"));
    w.forge.set_unresolved_threads("o/a", 1, 2);
    let mine = ListQuery {
        state: StateFilter::Open,
        mine: true,
        limit: 10,
    };
    let prs = w.forge_query().list_prs(Scope::All, mine).await.unwrap();
    assert!(prs.warnings.is_empty(), "{:?}", prs.warnings);
    let threads: Vec<(u64, Option<u32>)> = prs
        .items
        .iter()
        .map(|p| (p.number, p.unresolved_threads))
        .collect();
    assert_eq!(threads, [(2, Some(0)), (1, Some(2))]);
    assert_eq!(w.forge.thread_calls(), [(slug("o/a"), vec![2, 1])]);

    let all = ListQuery {
        mine: false,
        ..mine
    };
    let prs = w.forge_query().list_prs(Scope::All, all).await.unwrap();
    assert!(prs.items.iter().all(|p| p.unresolved_threads.is_none()));
    assert_eq!(w.forge.thread_calls().len(), 1, "not fetched for all PRs");
}

#[tokio::test]
async fn a_failed_thread_fetch_keeps_my_prs_and_adds_one_warning() {
    let w = World::new();
    w.with_repo("/src/a", "o/a").await;
    w.forge
        .add_pr(pr("o/a", 1, "me", ItemState::Open, "2026-11-20T00:00:00Z"));
    w.forge
        .fail_unresolved_threads(PortError::new(PortErrorKind::Internal, "gh failed"));
    let mine = ListQuery {
        state: StateFilter::Open,
        mine: true,
        limit: 10,
    };
    let prs = w.forge_query().list_prs(Scope::All, mine).await.unwrap();
    assert_eq!(prs.items.len(), 1);
    assert_eq!(prs.items[0].unresolved_threads, None);
    assert_eq!(prs.warnings.len(), 1);
    assert!(
        prs.warnings[0].board,
        "an annotation, not a listing failure"
    );
    assert!(
        prs.warnings[0]
            .error
            .message
            .starts_with("review threads unavailable: gh failed"),
        "{:?}",
        prs.warnings
    );
}

#[tokio::test]
async fn streamed_my_prs_carry_their_unresolved_review_threads() {
    use futures::StreamExt;

    let w = World::new();
    w.with_repo("/src/a", "o/a").await;
    w.forge
        .add_pr(pr("o/a", 1, "me", ItemState::Open, "2026-11-20T00:00:00Z"));
    w.forge.set_unresolved_threads("o/a", 1, 3);
    let mine = ListQuery {
        state: StateFilter::Open,
        mine: true,
        limit: 10,
    };
    let batches: Vec<_> = w
        .forge_query()
        .stream_prs(Scope::All, mine)
        .await
        .unwrap()
        .collect()
        .await;
    assert_eq!(batches[0].items[0].unresolved_threads, Some(3));
}

mod gc {
    use super::*;
    use serde_json::json;
    use vett_core::services::settings::SettingsService;
    use vett_core::services::worktrees::{
        GC_CLEAN_BUILD_AFTER_DAYS, GC_REMOVE_AFTER_DAYS, GcAction, GcReport,
    };
    use vett_core::settings::Scope as SettingScope;
    use vett_core::task::TaskStatus;
    use vett_testkit::fakes::FakeSelectionFiles;

    const FIX: &str = "data/worktrees/widget/fix";

    /// The task `fix` was last changed 2026-11-26; this is 20 days later.
    fn now() -> Timestamp {
        "2026-12-16T12:00:00Z".parse().unwrap()
    }

    async fn world(status: TaskStatus, remove: i64, clean: i64) -> (MapWorld, SettingsService) {
        let m = MapWorld::new().await;
        let mut task =
            m.w.store
                .list_tasks(None)
                .await
                .unwrap()
                .into_iter()
                .find(|t| t.slug == "fix")
                .unwrap();
        task.status = status;
        m.w.store.update_task(&task).await.unwrap();
        let settings =
            SettingsService::new(m.w.store.clone(), Arc::new(FakeSelectionFiles::default()));
        settings
            .set(SettingScope::Global, GC_REMOVE_AFTER_DAYS, json!(remove))
            .await
            .unwrap();
        settings
            .set(
                SettingScope::Global,
                GC_CLEAN_BUILD_AFTER_DAYS,
                json!(clean),
            )
            .await
            .unwrap();
        (m, settings)
    }

    async fn run(m: &MapWorld, settings: &SettingsService, dry_run: bool) -> GcReport {
        m.worktrees()
            .gc(Scope::All, settings, now(), dry_run, None)
            .await
            .unwrap()
    }

    fn cargo_target(m: &MapWorld) -> PathBuf {
        let target = m.p(FIX).join("target");
        std::fs::create_dir_all(target.join("debug")).unwrap();
        std::fs::write(
            target.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55",
        )
        .unwrap();
        std::fs::write(target.join("debug/big"), vec![0u8; 64 * 1024]).unwrap();
        target
    }

    fn left(m: &MapWorld, map: &WorktreeMap) -> bool {
        map.rows.items.iter().any(|r| r.entry.path == m.p(FIX))
    }

    #[tokio::test]
    async fn off_by_default_does_nothing() {
        let (m, settings) = world(TaskStatus::Done, 0, 0).await;
        cargo_target(&m);
        let report = run(&m, &settings, true).await;
        assert_eq!(report, GcReport::default());
    }

    #[tokio::test]
    async fn dry_run_lists_the_removal_and_why_and_removes_nothing() {
        let (m, settings) = world(TaskStatus::Done, 14, 0).await;
        let report = run(&m, &settings, true).await;
        assert_eq!(report.actions.len(), 1, "{report:?}");
        let item = &report.actions[0];
        assert_eq!(item.path, m.p(FIX));
        assert_eq!(item.action, GcAction::Remove);
        assert_eq!(item.task.as_deref(), Some("fix"));
        assert_eq!(
            item.reason,
            "task done 20 day(s) ago (policy: remove after 14 days)"
        );
        assert_eq!(report.kept, vec![]);
        assert_eq!(report.failed, vec![]);
        let map = m.worktrees().map(Scope::All).await.unwrap();
        assert!(left(&m, &map), "a dry run removes nothing");
    }

    #[tokio::test]
    async fn removes_an_old_done_worktree() {
        let (m, settings) = world(TaskStatus::Abandoned, 14, 0).await;
        let report = run(&m, &settings, false).await;
        assert_eq!(report.actions.len(), 1, "{report:?}");
        let map = m.worktrees().map(Scope::All).await.unwrap();
        assert!(!left(&m, &map));
        // Only the task worktree: no other row is a task's.
        assert_eq!(map.rows.items.len(), 4);
    }

    #[tokio::test]
    async fn too_recent_or_open_tasks_are_not_removed() {
        let (m, settings) = world(TaskStatus::Done, 30, 0).await;
        assert_eq!(run(&m, &settings, false).await, GcReport::default());
        let (m, settings) = world(TaskStatus::InProgress, 14, 0).await;
        assert_eq!(run(&m, &settings, false).await, GcReport::default());
    }

    #[tokio::test]
    async fn dirty_or_unpushed_worktrees_are_never_removed() {
        let (m, settings) = world(TaskStatus::Done, 14, 0).await;
        m.dirty(FIX);
        for dry_run in [true, false] {
            let report = run(&m, &settings, dry_run).await;
            assert_eq!(report.actions, vec![], "{report:?}");
            assert_eq!(report.kept.len(), 1);
            assert!(
                report.kept[0].reason.ends_with("kept: local changes"),
                "{report:?}"
            );
        }

        let (m, settings) = world(TaskStatus::Done, 14, 0).await;
        m.w.vcs.set_unpushed(&m.p(FIX).display().to_string(), 2);
        for dry_run in [true, false] {
            let report = run(&m, &settings, dry_run).await;
            assert_eq!(report.actions, vec![], "{report:?}");
            assert!(
                report.kept[0]
                    .reason
                    .ends_with("kept: 2 unpushed commit(s)"),
                "{report:?}"
            );
        }
        let map = m.worktrees().map(Scope::All).await.unwrap();
        assert!(left(&m, &map));
    }

    #[tokio::test]
    async fn a_running_agent_keeps_the_worktree() {
        let (m, settings) = world(TaskStatus::Done, 14, 0).await;
        m.w.processes.set_agents(vec![agent(1, &m.p(FIX))]);
        let report = run(&m, &settings, false).await;
        assert_eq!(report.actions, vec![]);
        assert_eq!(report.kept[0].reason, "agent running");
    }

    #[tokio::test]
    async fn cleans_only_build_output_of_an_idle_worktree() {
        let (m, settings) = world(TaskStatus::InProgress, 0, 7).await;
        let target = cargo_target(&m);
        let dry = run(&m, &settings, true).await;
        assert_eq!(dry.actions.len(), 1, "{dry:?}");
        assert_eq!(dry.actions[0].action, GcAction::CleanBuild);
        assert!(dry.actions[0].bytes >= 64 * 1024);
        assert!(target.exists(), "a dry run deletes nothing");

        let done = run(&m, &settings, false).await;
        assert_eq!(done.actions.len(), 1, "{done:?}");
        assert!(!target.exists());
        assert!(m.p(FIX).exists(), "the checkout stays");
        // Nothing left to clean.
        assert_eq!(run(&m, &settings, true).await, GcReport::default());
    }

    #[tokio::test]
    async fn an_untagged_target_dir_is_not_build_output() {
        let (m, settings) = world(TaskStatus::InProgress, 0, 7).await;
        std::fs::create_dir_all(m.p(FIX).join("target")).unwrap();
        assert_eq!(run(&m, &settings, false).await, GcReport::default());
        assert!(m.p(FIX).join("target").exists());
    }

    #[tokio::test]
    async fn disk_usage_reports_total_and_build_sizes() {
        let (m, _) = world(TaskStatus::InProgress, 0, 0).await;
        cargo_target(&m);
        let du = m.worktrees().disk_usage(Scope::All).await.unwrap();
        let row = du.items.iter().find(|r| r.path == m.p(FIX)).unwrap();
        assert!(row.sizes.build >= 64 * 1024);
        assert!(row.sizes.total >= row.sizes.build);
        let stray = du
            .items
            .iter()
            .find(|r| r.path == m.p("gone/stray"))
            .unwrap();
        assert!(stray.missing);
        assert_eq!(stray.sizes.total, 0);
    }
}

#[tokio::test]
async fn a_review_checkout_is_removable_once_its_pr_merged_unless_the_reviewer_committed_past_its_head()
 {
    use vett_core::forge::CachedPr;
    use vett_core::services::worktrees::RemovalSuggestion;
    use vett_core::task::{TaskKind, TaskStatus};

    let w = World::new();
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    let root = base.join("src/widget");
    std::fs::create_dir_all(&root).unwrap();
    let project = w
        .with_repo(&root.display().to_string(), "acme/widget")
        .await;
    let mk_task = |n: u128, slug: &str, kind: TaskKind, pr: u64| {
        let mut t = vett_testkit::builders::task(n, &project, slug);
        t.worktree = base.join(format!("wt/{slug}"));
        t.status = TaskStatus::InReview;
        t.kind = kind;
        t.pr_number = Some(pr);
        std::fs::create_dir_all(&t.worktree).unwrap();
        t
    };
    let review = mk_task(1, "review-21", TaskKind::Review, 21);
    let dev = mk_task(2, "dev-work", TaskKind::Dev, 22);
    let open = mk_task(3, "review-23", TaskKind::Review, 23);
    let fixups = mk_task(4, "review-24", TaskKind::Review, 24);
    let no_ref = mk_task(5, "review-25", TaskKind::Review, 25);
    let mut entries = vec![worktree(&root.display().to_string(), Some("main"))];
    for t in [&review, &dev, &open, &fixups, &no_ref] {
        w.store.insert_task(t).await.unwrap();
        entries.push(worktree(&t.worktree.display().to_string(), Some(&t.branch)));
        // The fork's commits are on no remote of the project.
        w.vcs.set_unpushed(&t.worktree.display().to_string(), 3);
    }
    w.vcs.set_worktrees(&root.display().to_string(), entries);
    let path = |t: &vett_core::task::Task| t.worktree.display().to_string();
    w.vcs
        .set_commits_past(&path(&review), "refs/vett/pr/21/head", 0);
    // The reviewer committed fixups on top of the PR head.
    w.vcs
        .set_commits_past(&path(&fixups), "refs/vett/pr/24/head", 2);
    let ts: Timestamp = "2026-12-01T00:00:00Z".parse().unwrap();
    let cached = |number, state| CachedPr {
        project: project.id,
        number,
        head_ref: "fork-feature".into(),
        state,
        updated_at: ts,
    };
    w.store
        .upsert_cached_prs(
            project.id,
            &[
                cached(21, ItemState::Merged),
                cached(22, ItemState::Merged),
                cached(23, ItemState::Open),
                cached(24, ItemState::Merged),
                cached(25, ItemState::Merged),
            ],
        )
        .await
        .unwrap();

    let map = w.worktrees().map(Scope::All).await.unwrap();
    assert_eq!(
        row(&map, &review.worktree).suggestion,
        Some(RemovalSuggestion::Removable {
            reason: "PR #21 merged".into(),
            pr: Some(21),
        })
    );
    assert_eq!(
        row(&map, &dev.worktree).keep_reason.as_deref(),
        Some("3 unpushed commit(s)")
    );
    assert_eq!(
        row(&map, &open.worktree).keep_reason.as_deref(),
        Some("3 unpushed commit(s)")
    );
    assert_eq!(row(&map, &fixups.worktree).suggestion, None);
    assert_eq!(
        row(&map, &fixups.worktree).keep_reason.as_deref(),
        Some("2 unpushed commit(s) past the PR head")
    );
    // Without the head it was checked out at, every unpushed commit is kept.
    assert_eq!(
        row(&map, &no_ref.worktree).keep_reason.as_deref(),
        Some("3 unpushed commit(s)")
    );

    let report = w
        .worktrees()
        .prune_with(
            Scope::All,
            vett_core::services::worktrees::PruneOpts {
                suggested: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(report.removed, vec![review.worktree.clone()]);
}

#[tokio::test]
async fn prune_keeps_a_branch_whose_commits_are_nowhere_else() {
    let m = MapWorld::new().await;
    let root = m.p("src/widget").display().to_string();
    m.w.vcs.set_branch_stats(&root, "stray", 2, 2);
    let only = [m.p("gone/stray")];
    let report = m
        .worktrees()
        .prune_with(
            Scope::All,
            vett_core::services::worktrees::PruneOpts {
                delete_branch: true,
                force: true,
                only: Some(&only),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(names(&m.base, &report.removed), vec!["gone/stray"]);
    assert!(report.branches_deleted.is_empty(), "{report:?}");
    assert!(m.w.vcs.has_branch(&root, "stray"));
    assert_eq!(report.failed.len(), 1);
    assert!(
        report.failed[0].1.message.contains("2 unpushed commit(s)"),
        "{report:?}"
    );
}

#[tokio::test]
async fn prune_keeps_a_detached_worktree_with_commits_on_no_branch() {
    let m = MapWorld::new().await;
    // The review checkout is detached; `head` is the commit the fake gives every worktree.
    let root = m.p("src/widget").display().to_string();
    let mut entries = m.w.vcs.list_worktrees(Path::new(&root)).await.unwrap();
    for e in &mut entries {
        if e.path == m.p("data/reviews/abc/wt") {
            e.detached = true;
            e.head = "only-here".to_string();
        }
    }
    m.w.vcs.set_worktrees(&root, entries);
    m.w.vcs.set_unreferenced("only-here", 3);
    for force in [false, true] {
        let report = m
            .worktrees()
            .prune(Scope::All, force, false, None)
            .await
            .unwrap();
        assert!(
            !names(&m.base, &report.removed).contains(&"data/reviews/abc/wt".to_string()),
            "{report:?}"
        );
        assert!(
            report
                .skipped
                .iter()
                .any(|(p, why)| *p == m.p("data/reviews/abc/wt")
                    && why == "3 commit(s) on no branch"),
            "{report:?}"
        );
    }
}
