use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use futures::future::BoxFuture;
use vett_core::error::{CoreError, CoreResult, PortError, PortErrorKind};
use vett_core::event::EventKind;
use vett_core::ids::{ProjectId, ReviewId};
use vett_core::ports::{Clock, PersonaEntry, ReviewStore, Store, Vcs};
use vett_core::project::Project;
use vett_core::review::{
    DraftComment, Effort, GuideCandidate, GuideChoice, GuideSelection, PostComment, ReviewDraft,
    ReviewGuide, ReviewOutcome, ReviewRun, ReviewSpec, ReviewState, Severity, Side, Verdict,
};
use vett_core::selection::{Origin, PersonaRef, Profile};
use vett_core::services::events::EventLog;
use vett_core::services::reviews::{
    AgentLimits, GuidePlan, MAX_INTERRUPTIONS, Pumped, Recovered, ReviewPaths, ReviewService,
    StartReview,
};
use vett_core::settings::{ProfileOverride, Scope};
use vett_core::task::TaskPriority;
use vett_testkit::builders::{project, review_request, review_run, slug, ts};
use vett_testkit::fakes::{
    FakeForge, FakeReviewAgent, FakeSelectionFiles, FakeVcs, FixedClock, MemStore,
    RecordingPublisher, SeqIds,
};

const ROOT: &str = "/src/widget";

/// A start's profile override that only sets the effort.
fn over(effort: &str) -> ProfileOverride {
    ProfileOverride {
        effort: Some(effort.to_string()),
        ..ProfileOverride::default()
    }
}

/// Review store whose `update_review` fails for the next `fail_posted` writes that set
/// `Posted`.
struct FlakyReviews {
    inner: Arc<MemStore>,
    fail_posted: Mutex<usize>,
    /// Inserts that still succeed before every insert fails; `None` = never fail.
    inserts_left: Mutex<Option<usize>>,
}

#[async_trait::async_trait]
impl ReviewStore for FlakyReviews {
    async fn insert_review(&self, run: &ReviewRun) -> Result<(), PortError> {
        if let Some(left) = self.inserts_left.lock().unwrap().as_mut() {
            if *left == 0 {
                return Err(PortError::internal("disk is full"));
            }
            *left -= 1;
        }
        self.inner.insert_review(run).await
    }
    async fn update_review(&self, run: &ReviewRun) -> Result<bool, PortError> {
        if run.state == ReviewState::Posted {
            let mut left = self.fail_posted.lock().unwrap();
            if *left > 0 {
                *left -= 1;
                return Err(PortError::internal("disk is full"));
            }
        }
        self.inner.update_review(run).await
    }
    async fn get_review(&self, id: ReviewId) -> Result<Option<ReviewRun>, PortError> {
        self.inner.get_review(id).await
    }
    async fn delete_review(&self, id: ReviewId) -> Result<bool, PortError> {
        self.inner.delete_review(id).await
    }
    async fn list_reviews(
        &self,
        states: &[ReviewState],
        limit: u32,
    ) -> Result<Vec<ReviewRun>, PortError> {
        self.inner.list_reviews(states, limit).await
    }
}

struct H {
    store: Arc<MemStore>,
    flaky: Arc<FlakyReviews>,
    forge: Arc<FakeForge>,
    vcs: Arc<FakeVcs>,
    agent: Arc<FakeReviewAgent>,
    guides: Arc<FakeSelectionFiles>,
    clock: Arc<FixedClock>,
    publisher: Arc<RecordingPublisher>,
    reviews: Arc<ReviewService>,
    widget: Project,
    gadget: Project,
}

async fn harness(max: usize) -> H {
    harness_with(max, AgentLimits::default()).await
}

async fn harness_with(max: usize, limits: AgentLimits) -> H {
    let store = Arc::new(MemStore::default());
    let forge = Arc::new(FakeForge::with_user("me"));
    let vcs = Arc::new(FakeVcs::default());
    let agent = Arc::new(FakeReviewAgent::default());
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        clock.clone(),
        publisher.clone(),
    ));
    let widget = project(1, "widget", ROOT, "acme/widget");
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    store.insert_project(&widget).await.unwrap();
    store.insert_project(&gadget).await.unwrap();
    let flaky = Arc::new(FlakyReviews {
        inner: store.clone(),
        fail_posted: Mutex::new(0),
        inserts_left: Mutex::new(None),
    });
    let guides = Arc::new(FakeSelectionFiles::default());
    let reviews = Arc::new(
        ReviewService::new(
            flaky.clone(),
            store.clone(),
            guides.clone(),
            forge.clone(),
            vcs.clone(),
            agent.clone(),
            clock.clone(),
            Arc::new(SeqIds::default()),
            events,
            ReviewPaths {
                work_dir: PathBuf::from("/data/reviews"),
                log_dir: PathBuf::from("/logs/reviews"),
            },
            max,
        )
        .with_limits(limits),
    );
    H {
        store,
        flaky,
        forge,
        vcs,
        agent,
        guides,
        clock,
        publisher,
        reviews,
        widget,
        gadget,
    }
}

impl H {
    /// A widget PR requesting review, fetchable at its head.
    fn request(&self, number: u64, updated: &str) {
        self.forge
            .add_review_request(review_request("acme/widget", number, updated));
        self.vcs
            .set_pr_head(ROOT, number, &format!("head-{number}"));
    }

    async fn start(&self, numbers: &[u64]) -> CoreResult<Vec<ReviewRun>> {
        self.reviews
            .start(StartReview {
                force_over_cap: false,
                agents: None,
                items: numbers.iter().map(|n| (self.widget.id, *n)).collect(),
                profile: over("high"),
                guides: GuidePlan::default(),
                priority: None,
            })
            .await
    }

    async fn get(&self, run: &ReviewRun) -> ReviewRun {
        self.reviews.get(run.id).await.unwrap()
    }

    fn kinds(&self) -> Vec<EventKind> {
        self.publisher.events().iter().map(|e| e.kind).collect()
    }
}

fn url(number: u64) -> String {
    format!("https://github.com/acme/widget/pull/{number}")
}

fn draft() -> ReviewDraft {
    let comment = |path: &str, line, included| DraftComment {
        path: path.into(),
        line,
        side: Side::Right,
        body: format!("about {path}"),
        severity: Severity::Major,
        included,
    };
    ReviewDraft {
        verdict: Verdict::RequestChanges,
        summary: "Two problems.".into(),
        comments: vec![
            comment("src/a.rs", 3, true),
            comment("src/b.rs", 9, false),
            comment("src/c.rs", 1, true),
        ],
    }
}

async fn pump(h: &H) -> Vec<BoxFuture<'static, CoreResult<()>>> {
    let Pumped { started, error } = h.reviews.pump().await;
    assert_eq!(error, None);
    started
}

/// Lets spawned review futures run until `done` holds.
async fn until(mut done: impl FnMut() -> bool) {
    for _ in 0..1000 {
        if done() {
            return;
        }
        tokio::task::yield_now().await;
    }
    panic!("condition never held");
}

/// Starts PR `number`, runs it, and finishes the agent with `draft()`.
async fn drafted(h: &H, number: u64) -> ReviewRun {
    h.request(number, "2026-11-26T08:00:00Z");
    let run = h.start(&[number]).await.unwrap().remove(0);
    let futures = pump(h).await;
    let tasks: Vec<_> = futures.into_iter().map(tokio::spawn).collect();
    until(|| h.agent.running().contains(&url(number))).await;
    h.agent
        .finish(&url(number), ReviewOutcome::Drafted(draft()));
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    let run = h.get(&run).await;
    assert_eq!(run.state, ReviewState::Drafted);
    run
}

#[tokio::test]
async fn start_queues_and_deduplicates_by_head() {
    let h = harness(2).await;
    h.request(7, "2026-11-26T08:00:00Z");
    let first = h.start(&[7, 7]).await.unwrap();
    assert_eq!(first.len(), 2);
    assert_eq!(first[0], first[1], "the same PR twice is one review");
    let run = &first[0];
    assert_eq!(run.state, ReviewState::Queued);
    assert_eq!(
        (run.repo.clone(), run.number, run.head_sha.as_str()),
        (slug("acme/widget"), 7, "head-7")
    );
    assert_eq!(
        (run.effort, run.base_ref.as_str(), run.url.clone()),
        (Effort::High, "main", url(7))
    );
    assert_eq!(h.kinds(), vec![EventKind::ReviewQueued]);
    let event = &h.publisher.events()[0];
    assert_eq!(event.project, Some(h.widget.id));
    assert_eq!(event.payload["review_id"], run.id.to_string());
    assert_eq!(event.payload["repo"], "acme/widget");
    assert_eq!(event.payload["number"], 7);

    let again = h.start(&[7]).await.unwrap();
    assert_eq!(
        again[0].id, run.id,
        "queued review of the same head is reused"
    );
    assert_eq!(h.kinds().len(), 1);

    // A new head is a new review.
    let mut moved = review_request("acme/widget", 7, "2026-11-26T09:00:00Z");
    moved.head_sha = "head-7b".into();
    h.forge.add_review_request(moved);
    let newer = h.start(&[7]).await.unwrap();
    assert_ne!(newer[0].id, run.id);
    assert_eq!(newer[0].head_sha, "head-7b");

    // A finished review does not block a new one.
    h.reviews.cancel(newer[0].id, "nah".into()).await.unwrap();
    let third = h.start(&[7]).await.unwrap();
    assert_ne!(third[0].id, newer[0].id);
}

#[tokio::test]
async fn start_refuses_unknown_prs_and_projects() {
    let h = harness(2).await;
    assert!(matches!(h.start(&[]).await, Err(CoreError::Invalid { .. })));
    assert!(matches!(
        h.start(&[42]).await,
        Err(CoreError::NotFound { .. })
    ));
    let err = h
        .reviews
        .start(StartReview {
            force_over_cap: false,
            agents: None,
            items: vec![(ProjectId(uuid::Uuid::from_u128(99)), 1)],
            profile: over("low"),
            guides: GuidePlan::default(),
            priority: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound { .. }));
    assert_eq!(
        h.reviews.list(&[], 10).await.unwrap(),
        Vec::<ReviewRun>::new()
    );
}

#[tokio::test]
async fn max_running_caps_concurrent_reviews() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request(2, "2026-11-26T08:00:00Z");
    let runs = h.start(&[1]).await.unwrap();
    h.clock.advance_secs(1);
    let runs2 = h.start(&[2]).await.unwrap();

    let first = pump(&h).await;
    assert_eq!(first.len(), 1);
    assert_eq!(h.get(&runs[0]).await.state, ReviewState::Running);
    assert_eq!(h.get(&runs2[0]).await.state, ReviewState::Queued);
    assert_eq!(
        (
            h.reviews.running_count().await,
            h.reviews.queued_count().await.unwrap()
        ),
        (1, 1)
    );
    assert!(pump(&h).await.is_empty(), "the only slot is taken");

    let task = tokio::spawn(first.into_iter().next().unwrap());
    until(|| h.agent.running() == vec![url(1)]).await;
    h.agent
        .finish(&url(1), ReviewOutcome::Failed("boom".into()));
    task.await.unwrap().unwrap();

    let second = pump(&h).await;
    assert_eq!(second.len(), 1);
    assert_eq!(h.get(&runs2[0]).await.state, ReviewState::Running);
}

#[tokio::test]
async fn single_starts_are_high_bulk_starts_normal_and_high_goes_first() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request(2, "2026-11-26T08:00:00Z");
    h.request(3, "2026-11-26T08:00:00Z");
    let blocker = h.start(&[1]).await.unwrap();
    assert_eq!(blocker[0].priority, TaskPriority::High);
    let first = pump(&h).await;
    assert_eq!(first.len(), 1, "the only slot");
    // Queued while the slot is full: a bulk start first, then a single one.
    h.clock.advance_secs(1);
    let bulk = h
        .reviews
        .start_pending(None, None, &over("low"), &GuidePlan::default(), None, false)
        .await
        .unwrap();
    let bulk: Vec<_> = bulk.into_iter().filter(|r| r.number != 1).collect();
    assert!(bulk.iter().all(|r| r.priority == TaskPriority::Normal));
    h.clock.advance_secs(1);
    let urgent = h
        .reviews
        .start(StartReview {
            force_over_cap: false,
            agents: None,
            items: vec![(h.widget.id, 3)],
            profile: over("low"),
            guides: GuidePlan::default(),
            priority: Some(TaskPriority::Urgent),
        })
        .await
        .unwrap();
    // #3 was already queued by the bulk start: the existing run is returned.
    assert_eq!(urgent[0].priority, TaskPriority::Normal);

    let task = tokio::spawn(first.into_iter().next().unwrap());
    until(|| h.agent.running() == vec![url(1)]).await;
    h.agent
        .finish(&url(1), ReviewOutcome::Failed("boom".into()));
    task.await.unwrap().unwrap();
    let next = pump(&h).await;
    assert_eq!(next.len(), 1);
    let running = h.reviews.list(&[ReviewState::Running], 10).await.unwrap();
    assert_eq!(running[0].number, 2, "normal FIFO: #2 was queued before #3");
}

#[tokio::test]
async fn a_higher_priority_review_overtakes_older_queued_ones() {
    let h = harness(1).await;
    for n in 1..=3 {
        h.request(n, "2026-11-26T08:00:00Z");
    }
    let low = |n: u64, p: TaskPriority| StartReview {
        force_over_cap: false,
        agents: None,
        items: vec![(h.widget.id, n)],
        profile: over("low"),
        guides: GuidePlan::default(),
        priority: Some(p),
    };
    h.reviews.start(low(1, TaskPriority::Low)).await.unwrap();
    h.clock.advance_secs(1);
    h.reviews.start(low(2, TaskPriority::Normal)).await.unwrap();
    h.clock.advance_secs(1);
    h.reviews.start(low(3, TaskPriority::Urgent)).await.unwrap();
    let started = pump(&h).await;
    assert_eq!(started.len(), 1);
    let running = h.reviews.list(&[ReviewState::Running], 10).await.unwrap();
    assert_eq!(running[0].number, 3);
    drop(started);
}

#[tokio::test]
async fn drafted_review_stores_draft_and_removes_worktree() {
    let h = harness(2).await;
    h.request(7, "2026-11-26T08:00:00Z");
    let run = h.start(&[7]).await.unwrap().remove(0);
    let futures = pump(&h).await;
    let tasks: Vec<_> = futures.into_iter().map(tokio::spawn).collect();
    until(|| !h.agent.running().is_empty()).await;

    let worktree = PathBuf::from(format!("/data/reviews/{}/wt", run.id));
    let entry = h
        .vcs
        .worktree(ROOT, &worktree)
        .expect("worktree while running");
    assert!(entry.detached);
    assert_eq!(entry.head, "head-7");
    assert_eq!(
        h.vcs.fetches(),
        vec![(PathBuf::from(ROOT), 7, "main".to_string())]
    );
    let spec = h.agent.started().remove(0);
    assert_eq!(spec.cwd, worktree);
    assert_eq!(
        spec.input,
        PathBuf::from(format!("/data/reviews/{}/input", run.id)),
        "beside the worktree, not inside it"
    );
    assert_eq!(
        spec.base_rev, "base-of-head-7",
        "pinned by SHA, not a ref name"
    );
    assert_eq!(spec.head_rev, "head-7");
    assert_eq!(spec.effort, Effort::High);
    assert_eq!(spec.pr_url, url(7));
    assert_eq!(spec.pr_title, "PR 7");
    assert_eq!(
        spec.log,
        PathBuf::from(format!("/logs/reviews/{}.log", run.id))
    );
    assert_eq!(h.reviews.paths().log(run.id), spec.log);

    h.agent.finish(&url(7), ReviewOutcome::Drafted(draft()));
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    let run = h.get(&run).await;
    assert_eq!(run.state, ReviewState::Drafted);
    assert_eq!(run.draft, Some(draft()));
    assert_eq!(run.finished_at, Some(h.clock.now()));
    assert!(run.started_at.is_some());
    assert_eq!(
        h.vcs.worktree_paths(ROOT),
        Vec::<PathBuf>::new(),
        "worktree removed"
    );
    assert_eq!(
        h.vcs.deleted_refs(),
        vec![(PathBuf::from(ROOT), format!("refs/vett/review/{}/", run.id))]
    );
    assert_eq!(
        h.vcs.removed_dirs(),
        vec![PathBuf::from(format!("/data/reviews/{}", run.id))]
    );
    assert_eq!(h.reviews.running_count().await, 0);
    assert_eq!(
        h.kinds(),
        vec![
            EventKind::ReviewQueued,
            EventKind::ReviewStarted,
            EventKind::ReviewDrafted
        ]
    );
}

#[tokio::test]
async fn a_moved_head_is_recorded_and_reviewed() {
    let h = harness(2).await;
    h.request(7, "2026-11-26T08:00:00Z");
    h.vcs.set_pr_head(ROOT, 7, "pushed-since");
    let run = h.start(&[7]).await.unwrap().remove(0);
    let task = tokio::spawn(pump(&h).await.remove(0));
    until(|| !h.agent.running().is_empty()).await;
    assert_eq!(h.agent.started()[0].head_rev, "pushed-since");
    assert_eq!(h.get(&run).await.head_sha, "pushed-since");
    h.agent.finish(&url(7), ReviewOutcome::Drafted(draft()));
    task.await.unwrap().unwrap();
    assert_eq!(h.get(&run).await.head_sha, "pushed-since");
}

#[tokio::test]
async fn agent_failures_fail_the_review() {
    let h = harness(2).await;
    h.request(7, "2026-11-26T08:00:00Z");
    h.request(8, "2026-11-26T08:00:00Z");
    let a = h.start(&[7]).await.unwrap().remove(0);
    let task = tokio::spawn(pump(&h).await.remove(0));
    until(|| !h.agent.running().is_empty()).await;
    h.agent
        .finish(&url(7), ReviewOutcome::Failed("claude exited 1".into()));
    task.await.unwrap().unwrap();
    let a = h.get(&a).await;
    assert_eq!(a.state, ReviewState::Failed);
    assert_eq!(a.reason.as_deref(), Some("claude exited 1"));
    assert_eq!(h.kinds().last(), Some(&EventKind::ReviewFailed));
    assert_eq!(h.vcs.worktree_paths(ROOT), Vec::<PathBuf>::new());

    // The agent cannot start at all.
    h.agent
        .fail_next_start(PortError::new(PortErrorKind::Missing, "claude not found"));
    let b = h.start(&[8]).await.unwrap().remove(0);
    pump(&h).await.remove(0).await.unwrap();
    let b = h.get(&b).await;
    assert_eq!(b.state, ReviewState::Failed);
    assert!(b.reason.unwrap().contains("claude not found"));
    assert_eq!(h.vcs.worktree_paths(ROOT), Vec::<PathBuf>::new());

    // An invalid draft is a failure too.
    h.request(9, "2026-11-26T08:00:00Z");
    let c = h.start(&[9]).await.unwrap().remove(0);
    let task = tokio::spawn(pump(&h).await.remove(0));
    until(|| !h.agent.running().is_empty()).await;
    let mut bad = draft();
    bad.comments[0].line = 0;
    h.agent.finish(&url(9), ReviewOutcome::Drafted(bad));
    task.await.unwrap().unwrap();
    let c = h.get(&c).await;
    assert_eq!(c.state, ReviewState::Failed);
    assert!(c.reason.unwrap().contains("invalid draft"));
}

#[tokio::test]
async fn a_diff_too_large_for_its_agents_fails_saying_how_many_it_takes() {
    let h = harness(2).await;
    h.request(7, "2026-11-26T08:00:00Z");
    let a = h.start(&[7]).await.unwrap().remove(0);
    assert_eq!(a.agents, 1);
    let task = tokio::spawn(pump(&h).await.remove(0));
    until(|| !h.agent.running().is_empty()).await;
    assert_eq!(h.agent.started()[0].agents, 1);
    let too_large = vett_core::review::TooLarge {
        diff_bytes: 19 * 1024 * 1024,
        limit_bytes: 8 * 1024 * 1024,
        agents: 3,
    };
    h.agent.finish(&url(7), ReviewOutcome::TooLarge(too_large));
    task.await.unwrap().unwrap();
    let a = h.get(&a).await;
    assert_eq!(a.state, ReviewState::Failed);
    assert_eq!(a.too_large, Some(too_large));
    assert_eq!(
        a.reason.as_deref(),
        Some(
            "the diff is 19 MiB, more than one agent reviews (8 MiB at most): it takes 3 \
             agents, each reviewing part of the files"
        )
    );
    let events = h.publisher.events();
    let failed = events.last().unwrap();
    assert_eq!(failed.kind, EventKind::ReviewFailed);
    assert_eq!(failed.payload["too_large"]["agents"], 3);

    // Started again with three agents, the agent may split it that far.
    let b = h
        .reviews
        .start(StartReview {
            items: vec![(h.widget.id, 7)],
            profile: over("high"),
            guides: GuidePlan::default(),
            priority: None,
            force_over_cap: false,
            agents: Some(3),
        })
        .await
        .unwrap()
        .remove(0);
    assert_ne!(b.id, a.id);
    assert_eq!((b.agents, b.too_large), (3, None));
    let task = tokio::spawn(pump(&h).await.remove(0));
    until(|| !h.agent.running().is_empty()).await;
    assert_eq!(h.agent.started()[1].agents, 3);
    h.agent.finish(&url(7), ReviewOutcome::Drafted(draft()));
    task.await.unwrap().unwrap();
    assert_eq!(h.get(&b).await.state, ReviewState::Drafted);
}

#[tokio::test]
async fn a_start_takes_one_to_eight_agents() {
    let h = harness(2).await;
    h.request(7, "2026-11-26T08:00:00Z");
    for agents in [0, 9] {
        let err = h
            .reviews
            .start(StartReview {
                items: vec![(h.widget.id, 7)],
                profile: over("high"),
                guides: GuidePlan::default(),
                priority: None,
                force_over_cap: false,
                agents: Some(agents),
            })
            .await
            .unwrap_err();
        assert!(
            matches!(&err, CoreError::Invalid { message, .. } if message == &format!("{agents} agents: a review takes 1 to 8")),
            "{err:?}"
        );
    }
    assert_eq!(h.reviews.list(&[], 10).await.unwrap().len(), 0);
}

#[tokio::test]
async fn fetch_and_checkout_failures_fail_the_review() {
    let h = harness(2).await;
    h.request(7, "2026-11-26T08:00:00Z");
    h.vcs
        .fail_next_fetch(PortError::new(PortErrorKind::Unavailable, "network down"));
    let a = h.start(&[7]).await.unwrap().remove(0);
    pump(&h).await.remove(0).await.unwrap();
    let a = h.get(&a).await;
    assert_eq!(a.state, ReviewState::Failed);
    assert!(a.reason.unwrap().contains("network down"));
    assert_eq!(h.agent.started(), Vec::<ReviewSpec>::new());
    assert_eq!(h.vcs.worktree_paths(ROOT), Vec::<PathBuf>::new());

    h.vcs.fail_next_detached(PortError::internal("disk full"));
    let b = h.start(&[7]).await.unwrap().remove(0);
    assert_ne!(a.id, b.id);
    pump(&h).await.remove(0).await.unwrap();
    let b = h.get(&b).await;
    assert_eq!(b.state, ReviewState::Failed);
    assert!(b.reason.unwrap().contains("disk full"));
    assert_eq!(h.agent.started(), Vec::<ReviewSpec>::new());
}

#[tokio::test]
async fn cancel_queued_running_and_drafted_reviews() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request(2, "2026-11-26T08:00:00Z");
    let a = h.start(&[1]).await.unwrap().remove(0);
    h.clock.advance_secs(1);
    let b = h.start(&[2]).await.unwrap().remove(0);

    let task = tokio::spawn(pump(&h).await.remove(0));
    until(|| !h.agent.running().is_empty()).await;

    // Queued: cancelled at once.
    let cancelled = h.reviews.cancel(b.id, "not now".into()).await.unwrap();
    assert_eq!(cancelled.state, ReviewState::Cancelled);
    assert_eq!(h.kinds().last(), Some(&EventKind::ReviewCancelled));

    // Running: the agent is stopped and the outcome keeps the reason.
    let asked = h
        .reviews
        .cancel(a.id, "changed my mind".into())
        .await
        .unwrap();
    assert_eq!(asked.state, ReviewState::Running);
    task.await.unwrap().unwrap();
    let a = h.get(&a).await;
    assert_eq!(a.state, ReviewState::Cancelled);
    assert_eq!(a.reason.as_deref(), Some("changed my mind"));
    assert_eq!(h.vcs.worktree_paths(ROOT), Vec::<PathBuf>::new());

    // Finished: refused.
    assert!(matches!(
        h.reviews.cancel(a.id, "again".into()).await,
        Err(CoreError::InvalidTransition { .. })
    ));

    // Drafted: discarded.
    let d = drafted(&h, 3).await;
    let d = h.reviews.cancel(d.id, "discard".into()).await.unwrap();
    assert_eq!(d.state, ReviewState::Cancelled);
}

#[tokio::test]
async fn delete_removes_ended_reviews_only() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request(2, "2026-11-26T08:00:00Z");
    let a = h.start(&[1]).await.unwrap().remove(0);
    h.clock.advance_secs(1);
    let b = h.start(&[2]).await.unwrap().remove(0);

    // Queued or running: cancel first.
    for run in [&a, &b] {
        let Err(CoreError::Conflict { message, hint }) = h.reviews.delete(run.id).await else {
            panic!("a queued review was deleted");
        };
        assert!(message.contains("queued"), "{message}");
        assert_eq!(hint.as_deref(), Some("cancel it first, then delete it"));
    }
    let task = tokio::spawn(pump(&h).await.remove(0));
    until(|| !h.agent.running().is_empty()).await;
    assert!(matches!(
        h.reviews.delete(a.id).await,
        Err(CoreError::Conflict { .. })
    ));

    // Cancelled: removed, with an event.
    h.reviews.cancel(b.id, "not now".into()).await.unwrap();
    let gone = h.reviews.delete(b.id).await.unwrap();
    assert_eq!(gone.state, ReviewState::Cancelled);
    assert_eq!(h.kinds().last(), Some(&EventKind::ReviewDeleted));
    assert!(matches!(
        h.reviews.get(b.id).await,
        Err(CoreError::NotFound { .. })
    ));
    assert!(matches!(
        h.reviews.delete(b.id).await,
        Err(CoreError::NotFound { .. })
    ));

    // Drafted: its draft goes with it, nothing is posted.
    h.reviews.cancel(a.id, "stop".into()).await.unwrap();
    task.await.unwrap().unwrap();
    let d = drafted(&h, 3).await;
    let gone = h.reviews.delete(d.id).await.unwrap();
    assert_eq!(gone.state, ReviewState::Drafted);
    assert_eq!(h.forge.posted().len(), 0);
    let left: Vec<_> = h
        .reviews
        .list(&[], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(left, vec![a.id]);
}

#[tokio::test]
async fn cancel_before_the_agent_starts_never_starts_it() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    let a = h.start(&[1]).await.unwrap().remove(0);
    let future = pump(&h).await.remove(0);
    // Running, but its future has not fetched yet.
    h.reviews.cancel(a.id, "too slow".into()).await.unwrap();
    future.await.unwrap();
    let a = h.get(&a).await;
    assert_eq!(a.state, ReviewState::Cancelled);
    assert_eq!(a.reason.as_deref(), Some("too slow"));
    assert_eq!(h.agent.started(), Vec::<ReviewSpec>::new());
    assert_eq!(h.vcs.worktree_paths(ROOT), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn recover_requeues_leftover_running_reviews() {
    let h = harness(1).await;
    let mut stale = review_run(100, 5, "2026-11-26T11:00:00Z");
    stale.state = ReviewState::Running;
    stale.started_at = Some(ts("2026-11-26T11:00:05Z"));
    let queued = review_run(101, 6, "2026-11-26T11:00:01Z");
    let mut kept = review_run(102, 7, "2026-11-26T11:00:02Z");
    kept.state = ReviewState::Drafted;
    kept.draft = Some(draft());
    for run in [&stale, &queued, &kept] {
        h.store.insert_review(run).await.unwrap();
    }
    let leftover = PathBuf::from(format!("/data/reviews/{}/wt", stale.id));
    h.vcs
        .add_detached_worktree(Path::new(ROOT), &leftover, "head-5")
        .await
        .unwrap();

    let recovered = h.reviews.recover().await.unwrap();
    assert_eq!(
        recovered,
        Recovered {
            requeued: 1,
            ..Recovered::default()
        }
    );
    let stale = h.get(&stale).await;
    assert_eq!(stale.state, ReviewState::Queued);
    assert_eq!(stale.interruptions, 1);
    assert_eq!(stale.started_at, None);
    assert_eq!(h.get(&queued).await.state, ReviewState::Queued);
    assert_eq!(h.get(&kept).await.state, ReviewState::Drafted);
    assert!(
        h.vcs.worktree_paths(ROOT).is_empty(),
        "leftover worktree removed"
    );
    assert_eq!(h.kinds(), vec![EventKind::ReviewQueued]);
    assert_eq!(h.reviews.recover().await.unwrap(), Recovered::default());
}

#[tokio::test]
async fn recover_fails_a_review_interrupted_too_often() {
    let h = harness(1).await;
    let mut stale = review_run(100, 5, "2026-11-26T11:00:00Z");
    stale.state = ReviewState::Running;
    stale.interruptions = MAX_INTERRUPTIONS;
    h.store.insert_review(&stale).await.unwrap();

    let recovered = h.reviews.recover().await.unwrap();
    assert_eq!(
        recovered,
        Recovered {
            failed: 1,
            ..Recovered::default()
        }
    );
    let stale = h.get(&stale).await;
    assert_eq!(stale.state, ReviewState::Failed);
    let reason = stale.reason.unwrap();
    assert!(reason.contains("daemon restart"), "{reason}");
    assert!(reason.contains("vett review retry"), "{reason}");
    assert_eq!(h.kinds(), vec![EventKind::ReviewFailed]);
}

#[tokio::test]
async fn recover_stops_the_agent_a_previous_daemon_left_running() {
    let h = harness(1).await;
    let mut stale = review_run(100, 5, "2026-11-26T11:00:00Z");
    stale.state = ReviewState::Running;
    h.store.insert_review(&stale).await.unwrap();

    h.reviews.recover().await.unwrap();
    assert_eq!(
        h.agent.reaped(),
        vec![PathBuf::from(format!("/logs/reviews/{}.log", stale.id))]
    );
}

#[tokio::test]
async fn a_review_requeued_after_a_crash_drafts_again_and_posts_nothing() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    let run = h.start(&[1]).await.unwrap().remove(0);
    // The daemon dies while the agent runs: the row stays `running`.
    let crashed: Vec<_> = pump(&h).await.into_iter().map(tokio::spawn).collect();
    until(|| h.agent.running().contains(&url(1))).await;
    for task in crashed {
        task.abort();
    }
    // Its agent is gone with it.
    h.agent.finish(&url(1), ReviewOutcome::Cancelled);

    let after = h.restarted();
    assert_eq!(after.recover().await.unwrap().requeued, 1);
    let Pumped { started, error } = after.pump().await;
    assert_eq!(error, None);
    let tasks: Vec<_> = started.into_iter().map(tokio::spawn).collect();
    until(|| h.agent.started().len() == 2).await;
    h.agent.finish(&url(1), ReviewOutcome::Drafted(draft()));
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    let run = h.get(&run).await;
    assert_eq!(run.state, ReviewState::Drafted);
    assert_eq!(run.interruptions, 1);
    assert!(
        h.forge.posted().is_empty(),
        "a recovered review never posts"
    );
}

#[tokio::test]
async fn shutdown_cancels_queued_and_cancel_running_stops_agents() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request(2, "2026-11-26T08:00:00Z");
    let a = h.start(&[1]).await.unwrap().remove(0);
    h.clock.advance_secs(1);
    let b = h.start(&[2]).await.unwrap().remove(0);
    let task = tokio::spawn(pump(&h).await.remove(0));
    until(|| !h.agent.running().is_empty()).await;

    h.reviews.shutdown().await.unwrap();
    let b = h.get(&b).await;
    assert_eq!(b.state, ReviewState::Cancelled);
    assert_eq!(b.reason.as_deref(), Some("daemon stopped"));
    assert_eq!(h.get(&a).await.state, ReviewState::Running, "left alone");
    let refused = h.start(&[2]).await.unwrap_err();
    assert!(matches!(
        refused,
        CoreError::Port(PortError {
            kind: PortErrorKind::Unavailable,
            ..
        })
    ));
    assert!(pump(&h).await.is_empty());

    assert_eq!(
        h.reviews
            .cancel_running("daemon stopped".into())
            .await
            .unwrap(),
        1
    );
    task.await.unwrap().unwrap();
    let a = h.get(&a).await;
    assert_eq!(a.state, ReviewState::Cancelled);
    assert_eq!(a.reason.as_deref(), Some("daemon stopped"));
    assert_eq!(h.reviews.running_count().await, 0);
}

#[tokio::test]
async fn edit_draft_only_while_drafted() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    let queued = h.start(&[1]).await.unwrap().remove(0);
    assert!(matches!(
        h.reviews.edit_draft(queued.id, draft()).await,
        Err(CoreError::InvalidTransition { .. })
    ));
    h.reviews.cancel(queued.id, "x".into()).await.unwrap();

    let run = drafted(&h, 2).await;
    let mut edited = draft();
    edited.verdict = Verdict::Approve;
    edited.comments[0].included = false;
    let saved = h.reviews.edit_draft(run.id, edited.clone()).await.unwrap();
    assert_eq!(saved.draft, Some(edited.clone()));
    assert_eq!(h.get(&run).await.draft, Some(edited));

    let mut bad = draft();
    bad.comments[1].body = " ".into();
    assert!(matches!(
        h.reviews.edit_draft(run.id, bad).await,
        Err(CoreError::Invalid { .. })
    ));
}

#[tokio::test]
async fn post_refuses_a_moved_head_unless_allowed() {
    let h = harness(1).await;
    let run = drafted(&h, 7).await;
    h.forge.set_pr_head("acme/widget", 7, "force-pushed");
    let err = h.reviews.post(run.id, false, None).await.unwrap_err();
    let CoreError::Conflict { message, .. } = err else {
        panic!("expected a conflict, got {err:?}");
    };
    assert!(message.contains("PR head moved"), "{message}");
    assert_eq!(h.forge.posted().len(), 0);
    assert_eq!(h.get(&run).await.state, ReviewState::Drafted);

    let posted = h.reviews.post(run.id, true, None).await.unwrap();
    assert_eq!(posted.state, ReviewState::Posted);
    assert_eq!(
        h.forge.posted()[0].2.commit_id,
        "head-7",
        "the reviewed commit"
    );
}

#[tokio::test]
async fn post_sends_only_included_comments() {
    let h = harness(1).await;
    let run = drafted(&h, 7).await;
    let posted = h.reviews.post(run.id, false, None).await.unwrap();
    assert_eq!(posted.state, ReviewState::Posted);
    assert_eq!(posted.posted_at, Some(h.clock.now()));
    assert_eq!(h.get(&run).await, posted);

    let sent = h.forge.posted();
    assert_eq!(sent.len(), 1);
    let (repo, number, review) = &sent[0];
    assert_eq!((repo.clone(), *number), (slug("acme/widget"), 7));
    assert_eq!(review.event, Verdict::RequestChanges);
    assert_eq!(review.body, "Two problems.");
    assert_eq!(
        review.comments,
        vec![
            PostComment {
                path: "src/a.rs".into(),
                line: 3,
                side: Side::Right,
                body: "about src/a.rs".into(),
            },
            PostComment {
                path: "src/c.rs".into(),
                line: 1,
                side: Side::Right,
                body: "about src/c.rs".into(),
            },
        ]
    );
    let event = h.publisher.events().pop().unwrap();
    assert_eq!(event.kind, EventKind::ReviewPosted);
    assert!(
        event.payload["url"]
            .as_str()
            .unwrap()
            .contains("pullrequestreview")
    );

    // Posting twice is refused without calling the forge.
    assert!(matches!(
        h.reviews.post(run.id, false, None).await,
        Err(CoreError::InvalidTransition { .. })
    ));
    assert_eq!(h.forge.posted().len(), 1);
}

#[tokio::test]
async fn post_refuses_undrafted_reviews_and_keeps_drafts_on_forge_errors() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    let queued = h.start(&[1]).await.unwrap().remove(0);
    assert!(matches!(
        h.reviews.post(queued.id, true, None).await,
        Err(CoreError::InvalidTransition { .. })
    ));
    h.reviews.cancel(queued.id, "x".into()).await.unwrap();

    let run = drafted(&h, 2).await;
    h.forge
        .fail_next_post(PortError::new(PortErrorKind::Auth, "token expired"));
    assert!(matches!(
        h.reviews.post(run.id, false, None).await,
        Err(CoreError::Port(_))
    ));
    assert_eq!(h.get(&run).await.state, ReviewState::Drafted);
}

#[tokio::test]
async fn requests_span_projects_and_report_failing_repos() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T09:00:00Z");
    h.request(2, "2026-11-26T07:00:00Z");
    h.forge
        .add_review_request(review_request("acme/gadget", 3, "2026-11-26T08:00:00Z"));
    let listing = h.reviews.requests(None).await.unwrap();
    let got: Vec<_> = listing
        .items
        .iter()
        .map(|(p, r)| (p.name.as_str(), r.number))
        .collect();
    assert_eq!(
        got,
        vec![("widget", 2), ("gadget", 3), ("widget", 1)],
        "oldest first"
    );
    assert_eq!(listing.warnings, Vec::new());

    let only = h.reviews.requests(Some(h.gadget.id)).await.unwrap();
    assert_eq!(only.items.len(), 1);

    h.forge.fail_repo(
        "acme/gadget",
        PortError::new(PortErrorKind::Auth, "no token"),
    );
    let partial = h.reviews.requests(None).await.unwrap();
    assert_eq!(partial.items.len(), 2);
    assert_eq!(partial.warnings[0].repo, slug("acme/gadget"));
    h.forge.fail_repo(
        "acme/widget",
        PortError::new(PortErrorKind::Auth, "no token"),
    );
    assert!(h.reviews.requests(None).await.is_err(), "every repo failed");
}

#[tokio::test]
async fn start_pending_filters_by_age_and_skips_draft_prs() {
    let h = harness(1).await;
    // The clock is at 12:00.
    h.request(1, "2026-11-26T07:00:00Z");
    h.request(2, "2026-11-26T11:00:00Z");
    let mut draft_pr = review_request("acme/widget", 3, "2026-11-26T06:00:00Z");
    draft_pr.is_draft = true;
    h.forge.add_review_request(draft_pr);

    let old = h
        .reviews
        .start_pending(
            None,
            Some(Duration::from_secs(4 * 3600)),
            &over("low"),
            &GuidePlan::default(),
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(old.iter().map(|r| r.number).collect::<Vec<_>>(), vec![1]);
    assert_eq!(old[0].effort, Effort::Low);

    let all = h
        .reviews
        .start_pending(
            Some(h.widget.id),
            None,
            &over("low"),
            &GuidePlan::default(),
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(all.iter().map(|r| r.number).collect::<Vec<_>>(), vec![1, 2]);
    assert_eq!(all[0].id, old[0].id, "deduplicated");
    assert_eq!(h.reviews.list(&[], 10).await.unwrap().len(), 2);

    let none = h
        .reviews
        .start_pending(
            None,
            Some(Duration::from_secs(365 * 86_400)),
            &over("low"),
            &GuidePlan::default(),
            None,
            false,
        )
        .await
        .unwrap();
    assert_eq!(none, Vec::<ReviewRun>::new());
}

#[tokio::test]
async fn resolve_by_full_id_prefix_or_suffix() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    let run = h.start(&[1]).await.unwrap().remove(0);
    let id = run.id.to_string();
    assert_eq!(h.reviews.resolve(&id).await.unwrap().id, run.id);
    assert_eq!(
        h.reviews.resolve(&id[id.len() - 8..]).await.unwrap().id,
        run.id
    );
    assert!(matches!(
        h.reviews.resolve("abc").await,
        Err(CoreError::Invalid { .. })
    ));
    assert!(matches!(
        h.reviews.resolve("ffffffff").await,
        Err(CoreError::NotFound { .. })
    ));
}

#[tokio::test]
async fn start_falls_back_to_pull_info_for_prs_not_awaiting_review() {
    let h = harness(1).await;
    // Already reviewed by me: no longer in review_requests, but still a PR.
    h.forge
        .add_pull(review_request("acme/widget", 5, "2026-11-26T08:00:00Z"));
    let run = h.start(&[5]).await.unwrap().remove(0);
    assert_eq!(run.state, ReviewState::Queued);
    assert_eq!((run.number, run.head_sha.as_str()), (5, "head-5"));
    assert_eq!(h.start(&[5]).await.unwrap()[0].id, run.id, "deduplicated");
    assert!(matches!(
        h.start(&[6]).await,
        Err(CoreError::NotFound { .. })
    ));
}

#[tokio::test]
async fn edit_draft_publishes_review_edited() {
    let h = harness(1).await;
    let run = drafted(&h, 3).await;
    h.reviews.edit_draft(run.id, draft()).await.unwrap();
    let event = h.publisher.events().pop().unwrap();
    assert_eq!(event.kind, EventKind::ReviewEdited);
    assert_eq!(event.kind.as_str(), "review.edited");
    assert_eq!(event.payload["review_id"], run.id.to_string());
    assert_eq!(event.payload["repo"], "acme/widget");
    assert_eq!(event.payload["number"], 3);
    assert_eq!(event.payload["state"], "drafted");
}

#[tokio::test]
async fn post_retries_recording_once_then_says_it_was_posted() {
    let h = harness(1).await;
    let run = drafted(&h, 4).await;

    // One failed write is retried.
    *h.flaky.fail_posted.lock().unwrap() = 1;
    let posted = h.reviews.post(run.id, false, None).await.unwrap();
    assert_eq!(posted.state, ReviewState::Posted);
    assert_eq!(h.get(&run).await.state, ReviewState::Posted);

    // Two failed writes: the error says the review is on GitHub, with its URL.
    let run = drafted(&h, 5).await;
    *h.flaky.fail_posted.lock().unwrap() = 2;
    let err = h
        .reviews
        .post(run.id, false, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("already posted"), "{err}");
    assert!(err.contains("do not post it again"), "{err}");
    assert!(err.contains("pullrequestreview"), "{err}");
    assert_eq!(h.get(&run).await.state, ReviewState::Drafted);
    assert_eq!(h.forge.posted().len(), 2);

    // Posting it again never reaches GitHub: it only records the earlier post.
    *h.flaky.fail_posted.lock().unwrap() = 2;
    let err = h
        .reviews
        .post(run.id, false, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(err.contains("already posted"), "{err}");
    let err = h.reviews.edit_draft(run.id, draft()).await.unwrap_err();
    assert!(err.to_string().contains("already posted"), "{err}");
    assert_eq!(h.forge.posted().len(), 2);
    let again = h.reviews.post(run.id, false, None).await.unwrap();
    assert_eq!(again.state, ReviewState::Posted);
    assert_eq!(h.get(&run).await.state, ReviewState::Posted);
    assert_eq!(h.forge.posted().len(), 2, "posted once");
}

#[tokio::test]
async fn git_operations_on_one_repository_never_overlap() {
    let h = harness(3).await;
    for n in 1..=3 {
        h.request(n, "2026-11-26T08:00:00Z");
    }
    h.start(&[1, 2, 3]).await.unwrap();
    let futures = pump(&h).await;
    assert_eq!(futures.len(), 3);
    let tasks: Vec<_> = futures.into_iter().map(tokio::spawn).collect();
    until(|| h.agent.running().len() == 3).await;
    assert_eq!(h.vcs.max_concurrent_git(), 1);
    for cwd in h.agent.running_cwds() {
        h.agent.finish_run(&cwd, ReviewOutcome::Drafted(draft()));
    }
    for task in tasks {
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn two_runs_of_one_pr_are_told_apart_by_the_fake_agent() {
    let h = harness(2).await;
    h.request(7, "2026-11-26T08:00:00Z");
    let first = h.start(&[7]).await.unwrap().remove(0);
    let mut moved = review_request("acme/widget", 7, "2026-11-26T09:00:00Z");
    moved.head_sha = "head-7b".into();
    h.forge.add_review_request(moved);
    let second = h.start(&[7]).await.unwrap().remove(0);
    assert_ne!(first.id, second.id);
    let tasks: Vec<_> = pump(&h).await.into_iter().map(tokio::spawn).collect();
    until(|| h.agent.running_cwds().len() == 2).await;
    h.agent.finish_run(
        &h.reviews.paths().worktree(second.id),
        ReviewOutcome::Failed("boom".into()),
    );
    h.agent.finish_run(
        &h.reviews.paths().worktree(first.id),
        ReviewOutcome::Drafted(draft()),
    );
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    assert_eq!(h.get(&first).await.state, ReviewState::Drafted);
    assert_eq!(h.get(&second).await.state, ReviewState::Failed);
}

#[tokio::test]
async fn a_cancel_requested_during_a_failing_fetch_is_recorded_as_cancelled() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    let run = h.start(&[1]).await.unwrap().remove(0);
    let future = pump(&h).await.remove(0);
    h.vcs
        .fail_next_fetch(PortError::internal("interrupted by signal"));
    h.reviews.cancel(run.id, "too slow".into()).await.unwrap();
    future.await.unwrap();
    let run = h.get(&run).await;
    assert_eq!(run.state, ReviewState::Cancelled);
    assert_eq!(run.reason.as_deref(), Some("too slow"));
    assert_eq!(h.kinds().last(), Some(&EventKind::ReviewCancelled));
}

#[tokio::test]
async fn recover_also_cleans_refs_and_the_review_directory() {
    let h = harness(1).await;
    let mut stale = review_run(100, 5, "2026-11-26T11:00:00Z");
    stale.state = ReviewState::Running;
    h.store.insert_review(&stale).await.unwrap();
    h.reviews.recover().await.unwrap();
    assert_eq!(
        h.vcs.deleted_refs(),
        vec![(
            PathBuf::from(ROOT),
            format!("refs/vett/review/{}/", stale.id)
        )]
    );
    assert_eq!(
        h.vcs.removed_dirs(),
        vec![PathBuf::from(format!("/data/reviews/{}", stale.id))]
    );
}

#[tokio::test]
async fn a_failed_bulk_start_names_the_reviews_already_queued() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request(2, "2026-11-26T08:00:00Z");
    *h.flaky.inserts_left.lock().unwrap() = Some(1);
    let err = h.start(&[1, 2]).await.unwrap_err().to_string();
    assert!(err.contains("queued 1 of 2"), "{err}");
    let queued = h.reviews.list(&[ReviewState::Queued], 10).await.unwrap();
    assert_eq!(queued.len(), 1);
    assert!(err.contains(&queued[0].id.to_string()), "{err}");
    // Failing on the very first item is a plain error.
    *h.flaky.inserts_left.lock().unwrap() = Some(0);
    let err = h.start(&[2]).await.unwrap_err().to_string();
    assert!(!err.contains("queued"), "{err}");
}

#[tokio::test]
async fn post_needs_a_summary_unless_approving() {
    let h = harness(1).await;
    let run = drafted(&h, 8).await;
    let mut empty = draft();
    empty.summary = "  \n".into();
    empty.verdict = Verdict::RequestChanges;
    h.reviews.edit_draft(run.id, empty.clone()).await.unwrap();
    let err = h.reviews.post(run.id, false, None).await.unwrap_err();
    let CoreError::Invalid { message, .. } = err else {
        panic!("expected Invalid, got {err:?}");
    };
    assert!(message.contains("summary"), "{message}");
    assert_eq!(h.forge.posted().len(), 0, "nothing reached the forge");
    let run = drafted(&h, 9).await;
    empty.verdict = Verdict::Approve;
    h.reviews.edit_draft(run.id, empty).await.unwrap();
    assert_eq!(
        h.reviews.post(run.id, false, None).await.unwrap().state,
        ReviewState::Posted
    );
}

#[tokio::test]
async fn a_comment_verdict_is_refused_on_save_and_on_post() {
    let h = harness(1).await;
    let run = drafted(&h, 8).await;
    let mut legacy = draft();
    legacy.verdict = Verdict::Comment;
    let want = "a review must approve or request changes; the comment verdict is not allowed";
    let err = h
        .reviews
        .edit_draft(run.id, legacy.clone())
        .await
        .unwrap_err();
    assert!(
        matches!(&err, CoreError::Invalid { message, .. } if message == want),
        "{err:?}"
    );
    // A legacy stored row (written before the rule) is still refused at post time.
    let mut stored = h.get(&run).await;
    stored.draft = Some(legacy);
    h.store.update_review(&stored).await.unwrap();
    let err = h.reviews.post(run.id, false, None).await.unwrap_err();
    assert!(
        matches!(&err, CoreError::Invalid { message, .. } if message == want),
        "{err:?}"
    );
    assert_eq!(h.forge.posted().len(), 0);
}

#[tokio::test]
async fn post_with_an_expected_draft_refuses_when_it_differs() {
    let h = harness(1).await;
    let run = drafted(&h, 7).await;
    let mut other = draft();
    other.summary = "something else".into();
    let err = h
        .reviews
        .post(run.id, false, Some(other))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Conflict { .. }), "{err}");
    assert_eq!(h.forge.posted().len(), 0);
    let stored = h.get(&run).await.draft.unwrap();
    let posted = h.reviews.post(run.id, false, Some(stored)).await.unwrap();
    assert_eq!(posted.state, ReviewState::Posted);
}

#[tokio::test]
async fn a_slow_agent_start_does_not_block_the_service_and_honours_a_cancel() {
    let h = harness(1).await;
    h.request(1, "2026-11-26T08:00:00Z");
    let run = h.start(&[1]).await.unwrap().remove(0);
    let gate = h.agent.hold_next_start();
    let tasks: Vec<_> = pump(&h).await.into_iter().map(tokio::spawn).collect();
    until(|| h.agent.held_starts() == 1).await;

    // While the agent is starting, the service still answers.
    assert_eq!(
        futures::FutureExt::now_or_never(h.reviews.running_count()),
        Some(1)
    );
    let cancelled = tokio::time::timeout(
        Duration::from_secs(5),
        h.reviews.cancel(run.id, "stop".into()),
    )
    .await
    .expect("cancel waited for the agent to start")
    .unwrap();
    assert_eq!(cancelled.state, ReviewState::Running);

    // The cancel that arrived during the start stops the agent as soon as it started.
    gate.send(()).unwrap();
    for task in tasks {
        tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("the review did not end")
            .unwrap()
            .unwrap();
    }
    let run = h.get(&run).await;
    assert_eq!(run.state, ReviewState::Cancelled);
    assert_eq!(run.reason.as_deref(), Some("stop"));
    assert_eq!(h.agent.running(), Vec::<String>::new());
}

// ---- review guides (personas) ----

const GUIDE: &str = ".claude/agents/pr-reviewer.md";
/// A persona as the port returns it: frontmatter already removed.
const GUIDE_TEXT: &str = "# Standards\nBe strict.\n";

impl H {
    async fn start_with(&self, numbers: &[u64], guides: GuidePlan) -> CoreResult<Vec<ReviewRun>> {
        self.reviews
            .start(StartReview {
                force_over_cap: false,
                agents: None,
                items: numbers.iter().map(|n| (self.widget.id, *n)).collect(),
                profile: over("high"),
                guides,
                priority: None,
            })
            .await
    }

    /// Makes `path` a readable file of the widget clone and a persona.
    fn persona(&self, path: &str, text: &str) {
        self.guides.add(ROOT, path, text);
        self.guides.add_persona(path, text);
    }
}

fn path(p: &str) -> GuidePlan {
    GuidePlan::all(GuideSelection::Path(p.into()))
}

#[tokio::test]
async fn a_persona_is_snapshotted_with_the_run_and_given_to_the_agent() {
    let h = harness(1).await;
    h.persona(GUIDE, GUIDE_TEXT);
    h.request(7, "2026-11-26T08:00:00Z");
    let run = h.start_with(&[7], path(GUIDE)).await.unwrap().remove(0);
    let stored = h.get(&run).await;
    assert_eq!(
        stored.guide,
        Some(ReviewGuide {
            path: GUIDE.into(),
            content: GUIDE_TEXT.into()
        })
    );
    // Changing the persona later does not change the run.
    h.guides.add_persona(GUIDE, "changed");
    let tasks: Vec<_> = pump(&h).await.into_iter().map(tokio::spawn).collect();
    until(|| !h.agent.running().is_empty()).await;
    let spec = h.agent.started().remove(0);
    assert_eq!(spec.persona.as_deref(), Some(GUIDE_TEXT));
    assert_eq!(
        spec.guide,
        Some(ReviewGuide {
            path: GUIDE.into(),
            content: GUIDE_TEXT.into()
        })
    );
    h.agent.finish(&url(7), ReviewOutcome::Drafted(draft()));
    for task in tasks {
        task.await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn default_uses_the_remembered_persona_none_uses_none() {
    let h = harness(2).await;
    h.persona(GUIDE, GUIDE_TEXT);
    for n in 1..=4 {
        h.request(n, "2026-11-26T08:00:00Z");
    }
    // Nothing remembered: no persona.
    let run = h
        .start_with(&[1], GuidePlan::default())
        .await
        .unwrap()
        .remove(0);
    assert_eq!(run.guide, None);

    h.reviews
        .remember_guide(h.widget.id, GuideChoice::Always(GUIDE.into()))
        .await
        .unwrap();
    let run = h
        .start_with(&[2], GuidePlan::default())
        .await
        .unwrap()
        .remove(0);
    assert_eq!(run.guide.unwrap().path, GUIDE);
    let run = h
        .start_with(&[3], GuidePlan::all(GuideSelection::None))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(run.guide, None);

    // A remembered persona that is gone fails the start, queueing nothing.
    h.guides.add(ROOT, "gone.md", "x");
    h.reviews
        .remember_guide(h.widget.id, GuideChoice::Always("gone.md".into()))
        .await
        .unwrap();
    let Err(CoreError::Port(e)) = h.start_with(&[4], GuidePlan::default()).await else {
        panic!("expected a port error");
    };
    assert_eq!(e.kind, PortErrorKind::NotFound);
    assert!(e.message.contains("widget"), "{e}");
    assert_eq!(h.reviews.list(&[], 10).await.unwrap().len(), 3);

    // `Never` is no persona.
    h.reviews
        .remember_guide(h.widget.id, GuideChoice::Never)
        .await
        .unwrap();
    assert_eq!(
        h.start_with(&[4], GuidePlan::default()).await.unwrap()[0].guide,
        None
    );
}

#[tokio::test]
async fn a_deduplicated_start_keeps_the_original_persona() {
    let h = harness(1).await;
    h.persona(GUIDE, GUIDE_TEXT);
    h.persona(".vett/prompts/review.md", "other");
    h.request(7, "2026-11-26T08:00:00Z");
    let first = h.start_with(&[7], path(GUIDE)).await.unwrap().remove(0);
    let again = h
        .start_with(&[7], path(".vett/prompts/review.md"))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(again.id, first.id);
    assert_eq!(again.guide.unwrap().path, GUIDE);
    let none = h
        .start_with(&[7], GuidePlan::all(GuideSelection::None))
        .await
        .unwrap()
        .remove(0);
    assert_eq!(none.id, first.id);
    assert_eq!(none.guide.unwrap().path, GUIDE);
}

#[tokio::test]
async fn a_file_missing_in_one_project_fails_the_whole_start() {
    let h = harness(2).await;
    h.persona(GUIDE, GUIDE_TEXT);
    h.guides.add(ROOT, "docs/arch.md", "ARCH");
    h.request(1, "2026-11-26T08:00:00Z");
    h.forge
        .add_review_request(review_request("acme/gadget", 5, "2026-11-26T08:00:00Z"));
    let mut plan = path(GUIDE);
    plan.request.context = vec!["docs/arch.md".into()];
    let err = h
        .reviews
        .start(StartReview {
            force_over_cap: false,
            agents: None,
            items: vec![(h.widget.id, 1), (h.gadget.id, 5)],
            profile: over("low"),
            guides: plan,
            priority: None,
        })
        .await
        .unwrap_err();
    assert!(err.to_string().contains("gadget"), "{err}");
    assert_eq!(h.reviews.list(&[], 10).await.unwrap(), vec![]);

    // A per-project override of the persona is applied project by project.
    let mut plan = path(GUIDE);
    plan.projects.insert(h.gadget.id, GuideSelection::None);
    let runs = h
        .reviews
        .start(StartReview {
            force_over_cap: false,
            agents: None,
            items: vec![(h.widget.id, 1), (h.gadget.id, 5)],
            profile: over("low"),
            guides: plan,
            priority: None,
        })
        .await
        .unwrap();
    assert_eq!(runs[0].guide.as_ref().unwrap().path, GUIDE);
    assert_eq!(runs[1].guide, None);
}

#[tokio::test]
async fn start_pending_reads_personas_per_project() {
    let h = harness(1).await;
    h.persona(GUIDE, GUIDE_TEXT);
    h.request(1, "2026-11-26T08:00:00Z");
    let runs = h
        .reviews
        .start_pending(None, None, &over("low"), &path(GUIDE), None, false)
        .await
        .unwrap();
    assert_eq!(runs[0].guide.as_ref().unwrap().path, GUIDE);
}

#[tokio::test]
async fn remembered_choices_are_validated_listed_and_forgotten() {
    let h = harness(1).await;
    h.guides.add(ROOT, GUIDE, GUIDE_TEXT);
    h.guides
        .add(ROOT, "docs/notes.md", "a persona, if you say so");
    h.guides.add_persona_entry(PersonaEntry {
        name: "pr-reviewer".into(),
        origin: Origin::Project,
        path: PathBuf::from(ROOT).join(GUIDE),
        size: GUIDE_TEXT.len() as u64,
        shadowed: false,
    });
    h.guides.add_persona_entry(PersonaEntry {
        name: "mine".into(),
        origin: Origin::User,
        path: PathBuf::from("/home/me/.config/vett/personas/mine.md"),
        size: 3,
        shadowed: false,
    });
    let info = h.reviews.guides(h.widget.id).await.unwrap();
    assert_eq!(info.project.name, "widget");
    // Only personas of the clone can be remembered by path.
    assert_eq!(
        info.candidates,
        vec![GuideCandidate {
            path: GUIDE.into(),
            size: GUIDE_TEXT.len() as u64
        }]
    );
    assert_eq!(info.remembered, None);
    assert!(info.warnings[0].starts_with("deprecated: use"), "{info:?}");

    let err = h
        .reviews
        .remember_guide(h.widget.id, GuideChoice::Always("nope.md".into()))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Port(ref e) if e.kind == PortErrorKind::NotFound));
    assert!(
        h.store
            .settings(Scope::Project(h.widget.id))
            .await
            .unwrap()
            .is_empty()
    );

    // Stored relative to the root, whichever way it was named.
    let info = h
        .reviews
        .remember_guide(
            h.widget.id,
            GuideChoice::Always(format!("{ROOT}/docs/notes.md")),
        )
        .await
        .unwrap();
    assert_eq!(
        info.remembered,
        Some(GuideChoice::Always("docs/notes.md".into()))
    );
    let info = h.reviews.forget_guide(h.widget.id).await.unwrap();
    assert_eq!(info.remembered, None);
    let missing = ProjectId(uuid::Uuid::from_u128(99));
    assert!(matches!(
        h.reviews.guides(missing).await,
        Err(CoreError::NotFound { .. })
    ));
}

// ---- settings ----

impl H {
    async fn set(&self, scope: Scope, key: &str, value: serde_json::Value) {
        self.store.set_setting(scope, key, &value).await.unwrap();
    }

    /// Starts PR `number` with `profile` and returns the spec the agent got.
    async fn spec_of(&self, number: u64, profile: ProfileOverride) -> (ReviewRun, ReviewSpec) {
        self.request(number, "2026-11-26T08:00:00Z");
        let run = self
            .reviews
            .start(StartReview {
                force_over_cap: false,
                agents: None,
                items: vec![(self.widget.id, number)],
                profile,
                guides: GuidePlan::default(),
                priority: None,
            })
            .await
            .unwrap()
            .remove(0);
        let tasks: Vec<_> = pump(self).await.into_iter().map(tokio::spawn).collect();
        until(|| self.agent.running().contains(&url(number))).await;
        let spec = self
            .agent
            .started()
            .into_iter()
            .find(|s| s.pr_url == url(number))
            .unwrap();
        self.agent
            .finish(&url(number), ReviewOutcome::Drafted(draft()));
        for task in tasks {
            task.await.unwrap().unwrap();
        }
        (run, spec)
    }
}

#[tokio::test]
async fn the_review_profile_sets_effort_and_model_unless_the_start_overrides_them() {
    let h = harness(1).await;
    // System defaults: medium, the agent's model, 30 comments.
    let (run, spec) = h.spec_of(1, ProfileOverride::default()).await;
    assert_eq!((run.effort, run.model.clone()), (Effort::Medium, None));
    assert_eq!(
        (spec.effort, spec.model, spec.max_comments),
        (Effort::Medium, None, 30)
    );

    // Global, then project values win in turn.
    h.set(Scope::Global, "agent.review.effort", "max".into())
        .await;
    h.set(Scope::Global, "agent.review.model", "opus".into())
        .await;
    h.set(
        Scope::Project(h.widget.id),
        "agent.review.model",
        "sonnet".into(),
    )
    .await;
    h.set(Scope::Project(h.widget.id), "review.max_comments", 5.into())
        .await;
    let (run, spec) = h.spec_of(2, ProfileOverride::default()).await;
    assert_eq!(run.effort, Effort::Max);
    assert_eq!(run.model.as_deref(), Some("sonnet"));
    assert_eq!(
        (spec.model.as_deref(), spec.max_comments),
        (Some("sonnet"), 5)
    );

    // The start's own values win over every layer.
    let over = ProfileOverride {
        agent: Some("claude".into()),
        model: Some("haiku".into()),
        effort: Some("low".into()),
    };
    let (run, spec) = h.spec_of(3, over).await;
    assert_eq!(
        (run.effort, spec.model.as_deref()),
        (Effort::Low, Some("haiku"))
    );

    // A bad override fails the start before anything is queued.
    h.request(4, "2026-11-26T08:00:00Z");
    for bad in [
        ProfileOverride {
            agent: Some("codex".into()),
            ..ProfileOverride::default()
        },
        over_effort("huge"),
        ProfileOverride {
            model: Some("-rf".into()),
            ..ProfileOverride::default()
        },
    ] {
        let err = h
            .reviews
            .start(StartReview {
                force_over_cap: false,
                agents: None,
                items: vec![(h.widget.id, 4)],
                profile: bad,
                guides: GuidePlan::default(),
                priority: None,
            })
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Invalid { .. }), "{err}");
    }
    assert_eq!(h.reviews.list(&[], 10).await.unwrap().len(), 3);
}

fn over_effort(e: &str) -> ProfileOverride {
    over(e)
}

#[tokio::test]
async fn review_context_files_reach_the_agent_and_global_ones_apply_everywhere() {
    let h = harness(1).await;
    h.guides.add(ROOT, GUIDE, GUIDE_TEXT);
    h.guides.add(ROOT, "docs/style.md", "Use tabs.\n");
    h.request(1, "2026-11-26T08:00:00Z");
    h.request(2, "2026-11-26T08:00:00Z");
    // Set globally (relative paths), read from each project's clone.
    h.set(
        Scope::Global,
        "context.review",
        serde_json::json!([GUIDE, "docs/style.md"]),
    )
    .await;
    let (run, spec) = h.spec_of(1, ProfileOverride::default()).await;
    // Context is not a persona: the run has no guide, the agent gets the files whole.
    assert_eq!(run.guide, None);
    assert_eq!(spec.persona, None);
    assert_eq!(
        spec.context,
        vec![
            ReviewGuide {
                path: GUIDE.into(),
                content: GUIDE_TEXT.into()
            },
            ReviewGuide {
                path: "docs/style.md".into(),
                content: "Use tabs.\n".into()
            }
        ]
    );
    // Too much together is refused.
    let big = "x".repeat(600 * 1024);
    h.guides.add(ROOT, "docs/style.md", &big);
    h.guides.add(ROOT, GUIDE, &big);
    let err = h.start_with(&[2], GuidePlan::default()).await.unwrap_err();
    assert!(err.to_string().contains("total"), "{err}");
}

#[tokio::test]
async fn a_review_profile_sets_model_effort_persona_and_context() {
    let h = harness(1).await;
    h.persona("p.md", "Be strict.");
    h.guides.add(ROOT, "docs/arch.md", "ARCH");
    let mut strict = Profile::parse("strict".parse().unwrap(), Origin::Project, "").unwrap();
    strict.model = Some("opus".into());
    strict.effort = Some("high".into());
    strict.persona = Some(PersonaRef {
        origin: None,
        path: "p.md".into(),
    });
    strict.context = vec!["docs/arch.md".into()];
    h.guides.add_profile(strict);
    h.set(
        Scope::Project(h.widget.id),
        "profile.review",
        serde_json::json!("strict"),
    )
    .await;
    let (run, spec) = h.spec_of(1, ProfileOverride::default()).await;
    assert_eq!(
        (run.effort, run.model.as_deref()),
        (Effort::High, Some("opus"))
    );
    assert_eq!(
        (spec.effort, spec.model.as_deref(), spec.persona.as_deref()),
        (Effort::High, Some("opus"), Some("Be strict."))
    );
    assert_eq!(spec.guide.unwrap().path, "p.md");
    assert_eq!(spec.context.len(), 1);
    assert_eq!(spec.context[0].path, "docs/arch.md");

    // The start's own flags still win over the profile.
    let (_, spec) = h
        .spec_of(
            2,
            ProfileOverride {
                model: Some("haiku".into()),
                effort: Some("low".into()),
                ..ProfileOverride::default()
            },
        )
        .await;
    assert_eq!(
        (spec.effort, spec.model.as_deref()),
        (Effort::Low, Some("haiku"))
    );
}

#[tokio::test]
async fn the_review_guides_shim_writes_persona_review() {
    let h = harness(1).await;
    h.guides.add(ROOT, GUIDE, GUIDE_TEXT);
    let scope = Scope::Project(h.widget.id);
    h.set(scope, "profile.review", serde_json::json!("strict"))
        .await;

    let info = h
        .reviews
        .remember_guide(h.widget.id, GuideChoice::Always(GUIDE.into()))
        .await
        .unwrap();
    let stored = h.store.settings(scope).await.unwrap();
    assert_eq!(stored["persona.review"], serde_json::json!(GUIDE));
    // A persona and a profile exclude each other; the shim says what it dropped.
    assert!(!stored.contains_key("profile.review"));
    assert!(
        info.warnings.iter().any(|w| w.contains("profile.review")),
        "{info:?}"
    );
    assert!(
        info.warnings[0].contains("vett profile default review"),
        "{info:?}"
    );
    assert_eq!(info.remembered, Some(GuideChoice::Always(GUIDE.into())));

    h.reviews
        .remember_guide(h.widget.id, GuideChoice::Never)
        .await
        .unwrap();
    let stored = h.store.settings(scope).await.unwrap();
    assert_eq!(stored["persona.review"], serde_json::json!(""));
    h.reviews.forget_guide(h.widget.id).await.unwrap();
    assert!(h.store.settings(scope).await.unwrap().is_empty());
}

#[tokio::test]
async fn allow_stale_post_lets_a_stale_draft_post() {
    let h = harness(1).await;
    let run = drafted(&h, 7).await;
    h.forge.set_pr_head("acme/widget", 7, "force-pushed");
    let err = h.reviews.post(run.id, false, None).await.unwrap_err();
    assert!(matches!(err, CoreError::Conflict { .. }), "{err}");
    h.set(
        Scope::Project(h.widget.id),
        "review.allow_stale_post",
        true.into(),
    )
    .await;
    let posted = h.reviews.post(run.id, false, None).await.unwrap();
    assert_eq!(posted.state, ReviewState::Posted);
}

#[tokio::test]
async fn never_stops_a_global_persona_and_a_global_review_profile() {
    let h = harness(1).await;
    h.persona("g.md", "Global persona.");
    h.guides.add(ROOT, "g.md", "x");
    h.set(Scope::Global, "persona.review", serde_json::json!("g.md"))
        .await;
    // Without a choice of its own the project uses the global persona.
    let (run, spec) = h.spec_of(1, ProfileOverride::default()).await;
    assert_eq!(spec.persona.as_deref(), Some("Global persona."));
    assert_eq!(run.guide.unwrap().path, "g.md");

    h.guides.add(ROOT, GUIDE, GUIDE_TEXT);
    h.reviews
        .remember_guide(h.widget.id, GuideChoice::Never)
        .await
        .unwrap();
    let (run, spec) = h.spec_of(2, ProfileOverride::default()).await;
    assert_eq!((run.guide, spec.persona, spec.guide), (None, None, None));

    // The same holds for a global review profile.
    let mut strict = Profile::parse("strict".parse().unwrap(), Origin::User, "").unwrap();
    strict.persona = Some(PersonaRef {
        origin: None,
        path: "g.md".into(),
    });
    h.guides.add_profile(strict);
    h.set(Scope::Global, "profile.review", serde_json::json!("strict"))
        .await;
    let (_, spec) = h.spec_of(3, ProfileOverride::default()).await;
    assert_eq!(spec.persona, None);
}

impl H {
    /// A second service over the same store, as after a daemon restart: nothing frozen.
    fn restarted(&self) -> Arc<ReviewService> {
        let events = Arc::new(EventLog::new(
            self.store.clone(),
            self.clock.clone(),
            self.publisher.clone(),
        ));
        Arc::new(ReviewService::new(
            self.flaky.clone(),
            self.store.clone(),
            self.guides.clone(),
            self.forge.clone(),
            self.vcs.clone(),
            self.agent.clone(),
            self.clock.clone(),
            Arc::new(SeqIds::default()),
            events,
            ReviewPaths {
                work_dir: PathBuf::from("/data/reviews"),
                log_dir: PathBuf::from("/logs/reviews"),
            },
            1,
        ))
    }
}

#[tokio::test]
async fn a_review_queued_before_a_restart_reads_its_context_again() {
    let h = harness(1).await;
    h.guides.add(ROOT, "docs/style.md", "Use tabs.\n");
    h.set(
        Scope::Project(h.widget.id),
        "context.review",
        serde_json::json!(["docs/style.md"]),
    )
    .await;
    h.request(1, "2026-11-26T08:00:00Z");
    let run = h.start(&[1]).await.unwrap().remove(0);
    let after = h.restarted();
    let Pumped { started, error } = after.pump().await;
    assert_eq!(error, None);
    let tasks: Vec<_> = started.into_iter().map(tokio::spawn).collect();
    until(|| h.agent.running().contains(&url(1))).await;
    let spec = h.agent.started().remove(0);
    assert_eq!(spec.context.len(), 1);
    assert_eq!(spec.context[0].path, "docs/style.md");
    assert_eq!(spec.context[0].content, "Use tabs.\n");
    h.agent.finish(&url(1), ReviewOutcome::Drafted(draft()));
    for task in tasks {
        task.await.unwrap().unwrap();
    }
    assert_eq!(h.get(&run).await.state, ReviewState::Drafted);
}

#[tokio::test]
async fn a_review_that_cannot_reread_its_context_after_a_restart_fails_visibly() {
    let h = harness(1).await;
    h.guides.add(ROOT, "docs/style.md", "Use tabs.\n");
    h.set(
        Scope::Project(h.widget.id),
        "context.review",
        serde_json::json!(["docs/style.md"]),
    )
    .await;
    h.request(1, "2026-11-26T08:00:00Z");
    let run = h.start(&[1]).await.unwrap().remove(0);
    h.guides.remove(ROOT, "docs/style.md");
    let after = h.restarted();
    let Pumped { started, error } = after.pump().await;
    assert_eq!(error, None);
    for f in started {
        f.await.unwrap();
    }
    let run = h.get(&run).await;
    assert_eq!(run.state, ReviewState::Failed);
    let reason = run.reason.unwrap();
    assert!(reason.contains("context"), "{reason}");
    assert!(reason.contains("docs/style.md"), "{reason}");
    assert_eq!(h.agent.started(), Vec::<ReviewSpec>::new());
    assert_eq!(h.vcs.worktree_paths(ROOT), Vec::<PathBuf>::new());
}

#[tokio::test]
async fn requests_without_a_limit_keep_every_request_newest_included() {
    let h = harness(1).await;
    for n in 1..=120_u64 {
        let minute = n % 60;
        let hour = n / 60;
        h.forge.add_review_request(review_request(
            "acme/widget",
            n,
            &format!("2026-11-26T{hour:02}:{minute:02}:00Z"),
        ));
    }
    // `requests` (behind `review requests`, `review start --pending` and notifications) has
    // no overall cap: the newest request is not cut off.
    let all = h.reviews.requests(None).await.unwrap();
    assert_eq!(all.items.len(), 120);
    assert_eq!(all.items.last().unwrap().1.number, 120, "oldest first");
    let quiet = h.reviews.requests_without_boards(None).await.unwrap();
    assert_eq!(quiet.items.len(), 120);

    let page = h.reviews.requests_page(None, Some(50), 10).await.unwrap();
    let numbers: Vec<u64> = page.items.iter().map(|(_, r)| r.number).collect();
    assert_eq!(numbers, (11..=60).collect::<Vec<_>>());
}

#[tokio::test]
async fn post_records_a_review_already_on_github_instead_of_posting_it_again() {
    use vett_core::ports::Forge;
    use vett_core::review::PostReview;
    let h = harness(1).await;
    let run = drafted(&h, 4).await;
    let d = draft();
    // The daemon died after GitHub took this review, before the run was marked posted.
    let review = PostReview {
        commit_id: run.head_sha.clone(),
        event: d.verdict,
        body: d.summary.clone(),
        comments: d.included().map(PostComment::from).collect(),
    };
    h.forge
        .post_review(&run.repo, run.number, &review)
        .await
        .unwrap();
    assert_eq!(h.get(&run).await.state, ReviewState::Drafted);

    let posted = h.reviews.post(run.id, false, None).await.unwrap();
    assert_eq!(posted.state, ReviewState::Posted);
    assert_eq!(h.forge.posted().len(), 1, "not posted a second time");
}

// ---- concurrency limits ----

impl H {
    /// A gadget PR requesting review, fetchable at its head.
    fn request_gadget(&self, number: u64) {
        self.forge.add_review_request(review_request(
            "acme/gadget",
            number,
            "2026-11-26T08:00:00Z",
        ));
        self.vcs
            .set_pr_head("/src/gadget", number, &format!("head-{number}"));
    }

    async fn start_in(&self, project: ProjectId, number: u64) -> ReviewRun {
        self.clock.advance_secs(1);
        self.reviews
            .start(StartReview {
                force_over_cap: false,
                agents: None,
                items: vec![(project, number)],
                profile: over("high"),
                guides: GuidePlan::default(),
                priority: None,
            })
            .await
            .unwrap()
            .remove(0)
    }

    /// Finishes the running review of `url` and waits for its future.
    async fn finish_one(&self, url: &str, task: tokio::task::JoinHandle<CoreResult<()>>) {
        until(|| self.agent.running().iter().any(|u| u == url)).await;
        self.agent.finish(url, ReviewOutcome::Failed("done".into()));
        task.await.unwrap().unwrap();
    }
}

fn gadget_url(number: u64) -> String {
    format!("https://github.com/acme/gadget/pull/{number}")
}

#[tokio::test]
async fn a_project_limit_of_one_queues_the_second_review_until_the_first_ends() {
    let h = harness(4).await;
    h.set(
        Scope::Project(h.widget.id),
        "agent.max_concurrent",
        serde_json::json!(1),
    )
    .await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request(2, "2026-11-26T08:00:00Z");
    h.request_gadget(3);
    let first = h.start_in(h.widget.id, 1).await;
    let second = h.start_in(h.widget.id, 2).await;
    let other = h.start_in(h.gadget.id, 3).await;

    let started = pump(&h).await;
    assert_eq!(started.len(), 2, "widget's first and gadget's");
    assert_eq!(h.get(&first).await.state, ReviewState::Running);
    assert_eq!(h.get(&second).await.state, ReviewState::Queued);
    assert_eq!(h.get(&other).await.state, ReviewState::Running);
    let queue = h.reviews.queue().await.unwrap();
    assert_eq!(queue.len(), 1);
    assert_eq!(
        queue[0].held_by.as_deref(),
        Some("project widget: 1 of 1 running (agent.max_concurrent)")
    );
    assert!(pump(&h).await.is_empty());

    let mut tasks: Vec<_> = started.into_iter().map(tokio::spawn).collect();
    let widget_task = tasks.remove(0);
    h.finish_one(&url(1), widget_task).await;
    let next = pump(&h).await;
    assert_eq!(next.len(), 1);
    assert_eq!(h.get(&second).await.state, ReviewState::Running);
}

#[tokio::test]
async fn provider_and_model_limits_apply_across_projects() {
    let limits = AgentLimits([("claude".to_string(), 1)].into_iter().collect());
    let h = harness_with(4, limits).await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request_gadget(2);
    let first = h.start_in(h.widget.id, 1).await;
    let other = h.start_in(h.gadget.id, 2).await;

    let started = pump(&h).await;
    assert_eq!(started.len(), 1);
    assert_eq!(h.get(&first).await.state, ReviewState::Running);
    assert_eq!(h.get(&other).await.state, ReviewState::Queued);
    let queue = h.reviews.queue().await.unwrap();
    assert_eq!(
        queue[0].held_by.as_deref(),
        Some("claude: 1 of 1 running (agents.limits)")
    );

    let task = tokio::spawn(started.into_iter().next().unwrap());
    h.finish_one(&url(1), task).await;
    assert_eq!(pump(&h).await.len(), 1);
    assert_eq!(h.get(&other).await.state, ReviewState::Running);
}

#[tokio::test]
async fn a_global_limit_lowers_max_running() {
    let h = harness(4).await;
    h.set(Scope::Global, "agent.max_concurrent", serde_json::json!(1))
        .await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request_gadget(2);
    h.start_in(h.widget.id, 1).await;
    h.start_in(h.gadget.id, 2).await;
    let started = pump(&h).await;
    assert_eq!(started.len(), 1);
    let queue = h.reviews.queue().await.unwrap();
    assert_eq!(
        queue[0].held_by.as_deref(),
        Some("all 1 agent slots are busy")
    );
    // A global value is not a per-project limit: the free slot goes to the queue.
    let task = tokio::spawn(started.into_iter().next().unwrap());
    h.finish_one(&url(1), task).await;
    assert_eq!(pump(&h).await.len(), 1);
}

#[tokio::test]
async fn equal_priority_prefers_the_project_running_the_fewest() {
    let h = harness(2).await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request(2, "2026-11-26T08:00:00Z");
    h.request_gadget(3);
    h.start_in(h.widget.id, 1).await;
    let first = pump(&h).await;
    assert_eq!(first.len(), 1);
    // Widget's second review was queued before gadget's, but widget already runs one.
    let widget_two = h.start_in(h.widget.id, 2).await;
    let gadget = h.start_in(h.gadget.id, 3).await;
    let second = pump(&h).await;
    assert_eq!(second.len(), 1);
    assert_eq!(h.get(&gadget).await.state, ReviewState::Running);
    assert_eq!(h.get(&widget_two).await.state, ReviewState::Queued);
    for f in first.into_iter().chain(second) {
        tokio::spawn(f);
    }
    until(|| h.agent.running().len() == 2).await;
    h.agent.finish(&url(1), ReviewOutcome::Failed("x".into()));
    h.agent
        .finish(&gadget_url(3), ReviewOutcome::Failed("x".into()));
}

#[tokio::test]
async fn another_providers_limit_does_not_hold_claude_reviews() {
    let limits = AgentLimits([("codex".to_string(), 1)].into_iter().collect());
    let h = harness_with(4, limits).await;
    h.request(1, "2026-11-26T08:00:00Z");
    h.request_gadget(2);
    h.start_in(h.widget.id, 1).await;
    h.start_in(h.gadget.id, 2).await;
    let started = pump(&h).await;
    assert_eq!(
        started.len(),
        2,
        "both run on claude, which `codex` does not limit"
    );
    for f in started {
        tokio::spawn(f);
    }
    until(|| h.agent.running().len() == 2).await;
    h.agent.finish(&url(1), ReviewOutcome::Failed("x".into()));
    h.agent
        .finish(&gadget_url(2), ReviewOutcome::Failed("x".into()));
}
