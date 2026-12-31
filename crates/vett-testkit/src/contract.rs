//! Behaviour every `Store` implementation must have. Call `store_contract` from the
//! adapter's tests with a factory that returns an empty store.

use std::sync::Arc;

use serde_json::json;
use uuid::Uuid;
use vett_core::build::{BuildPriority, BuildState};
use vett_core::error::PortErrorKind;
use vett_core::event::{EventKind, NewEvent};
use vett_core::ids::ProjectId;
use vett_core::ports::{BuildStore, ReviewStore, Store, TaskStore};
use vett_core::project::Project;
use vett_core::review::{
    DraftComment, ReviewDraft, ReviewGuide, ReviewState, Severity, Side, Verdict,
};
use vett_core::settings::Scope;
use vett_core::task::{TaskOwner, TaskStatus};

use crate::builders::{build_job, project, review_run, task, ts};

pub async fn store_contract(make: impl Fn() -> Arc<dyn Store>) {
    projects_round_trip(&*make()).await;
    duplicates_conflict(&*make()).await;
    reinsert_after_delete(&*make()).await;
    events_are_sequenced(&*make()).await;
    settings_round_trip(&*make()).await;
}

async fn settings_round_trip(store: &dyn Store) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    store.insert_project(&widget).await.unwrap();
    store.insert_project(&gadget).await.unwrap();
    let (global, w, g) = (
        Scope::Global,
        Scope::Project(widget.id),
        Scope::Project(gadget.id),
    );
    assert!(store.settings(global).await.unwrap().is_empty());
    assert!(store.settings(w).await.unwrap().is_empty());

    let files = json!([".claude/agents/pr-reviewer.md", "docs/review guide ü.md"]);
    store
        .set_setting(w, "context.review", &files)
        .await
        .unwrap();
    store
        .set_setting(global, "confirm.bulk", &json!(false))
        .await
        .unwrap();
    store
        .set_setting(g, "review.max_comments", &json!(12))
        .await
        .unwrap();
    assert_eq!(store.settings(w).await.unwrap()["context.review"], files);
    assert_eq!(
        store.settings(global).await.unwrap()["confirm.bulk"],
        json!(false)
    );
    assert_eq!(store.settings(g).await.unwrap().len(), 1);

    // Replaced, then removed (twice: the second removes nothing).
    store
        .set_setting(w, "context.review", &json!([]))
        .await
        .unwrap();
    assert_eq!(
        store.settings(w).await.unwrap()["context.review"],
        json!([])
    );
    assert!(store.delete_setting(w, "context.review").await.unwrap());
    assert!(!store.delete_setting(w, "context.review").await.unwrap());
    assert!(store.settings(w).await.unwrap().is_empty());

    // Unknown projects are refused; a deleted project's settings go with it.
    let ghost = Scope::Project(ProjectId(Uuid::from_u128(99)));
    let err = store
        .set_setting(ghost, "confirm.bulk", &json!(true))
        .await
        .unwrap_err();
    assert_eq!(err.kind, PortErrorKind::NotFound);
    assert!(store.delete_project(gadget.id).await.unwrap());
    store.insert_project(&gadget).await.unwrap();
    assert!(store.settings(g).await.unwrap().is_empty());
    assert_eq!(store.settings(global).await.unwrap().len(), 1);
}

async fn projects_round_trip(store: &dyn Store) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    store.insert_project(&widget).await.unwrap();
    store.insert_project(&gadget).await.unwrap();

    let mut all = store.list_projects().await.unwrap();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    assert_eq!(all, vec![gadget.clone(), widget.clone()]);
    assert_eq!(
        store.get_project(widget.id).await.unwrap(),
        Some(widget.clone())
    );

    assert!(store.delete_project(widget.id).await.unwrap());
    assert!(!store.delete_project(widget.id).await.unwrap());
    assert_eq!(store.get_project(widget.id).await.unwrap(), None);
}

async fn duplicates_conflict(store: &dyn Store) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&widget).await.unwrap();

    let same_root = Project {
        id: ProjectId(Uuid::from_u128(9)),
        name: "other".into(),
        ..widget.clone()
    };
    assert_eq!(
        store.insert_project(&same_root).await.unwrap_err().kind,
        PortErrorKind::Conflict
    );

    let same_name = Project {
        id: ProjectId(Uuid::from_u128(10)),
        root: "/elsewhere".into(),
        ..widget.clone()
    };
    assert_eq!(
        store.insert_project(&same_name).await.unwrap_err().kind,
        PortErrorKind::Conflict
    );

    let same_id = Project {
        name: "renamed".into(),
        root: "/renamed".into(),
        ..widget.clone()
    };
    assert_eq!(
        store.insert_project(&same_id).await.unwrap_err().kind,
        PortErrorKind::Conflict
    );
}

async fn reinsert_after_delete(store: &dyn Store) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&widget).await.unwrap();
    assert!(store.delete_project(widget.id).await.unwrap());
    store.insert_project(&widget).await.unwrap();
    assert_eq!(store.list_projects().await.unwrap(), vec![widget]);
}

async fn events_are_sequenced(store: &dyn Store) {
    let first = store
        .append_event(
            ts("2026-11-01T00:00:00Z"),
            &NewEvent {
                kind: EventKind::DaemonStarted,
                project: None,
                payload: json!({ "n": 1 }),
            },
        )
        .await
        .unwrap();
    let second = store
        .append_event(
            ts("2026-11-01T00:00:01.5Z"),
            &NewEvent {
                kind: EventKind::ProjectRegistered,
                project: Some(ProjectId(Uuid::from_u128(1))),
                payload: json!({ "n": 2 }),
            },
        )
        .await
        .unwrap();

    assert!(second.seq > first.seq);
    assert_eq!(
        store.events_since(0, 10).await.unwrap(),
        vec![first.clone(), second.clone()]
    );
    assert_eq!(
        store.events_since(first.seq, 10).await.unwrap(),
        vec![second]
    );
    assert_eq!(store.events_since(0, 1).await.unwrap(), vec![first]);
}

/// Behaviour every `TaskStore` must have. `make` returns an empty store.
pub async fn task_store_contract<S: Store + TaskStore + 'static>(make: impl Fn() -> Arc<S>) {
    tasks_round_trip(&*make()).await;
    task_slugs_are_unique_per_project(&*make()).await;
    projects_with_tasks_cannot_be_deleted(&*make()).await;
}

async fn tasks_round_trip<S: Store + TaskStore>(store: &S) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    store.insert_project(&widget).await.unwrap();
    store.insert_project(&gadget).await.unwrap();

    let mut a = task(10, &widget, "a");
    a.owned_paths = vec!["src/**".into(), "Cargo.toml".into()];
    a.owner = Some(TaskOwner::Human {
        login: "octocat".into(),
    });
    let mut b = task(11, &widget, "b");
    b.created_at = ts("2026-11-26T13:00:00Z");
    b.issue = Some(34);
    let c = task(12, &gadget, "c");
    for t in [&b, &a, &c] {
        store.insert_task(t).await.unwrap();
    }

    assert_eq!(store.get_task(a.id).await.unwrap(), Some(a.clone()));
    assert_eq!(
        store.list_tasks(Some(widget.id)).await.unwrap(),
        vec![a.clone(), b.clone()]
    );
    assert_eq!(store.list_tasks(None).await.unwrap().len(), 3);

    a.status = TaskStatus::Claimed;
    a.owner = Some(TaskOwner::Agent);
    a.owned_paths.clear();
    a.pr_number = Some(42);
    a.priority = vett_core::task::TaskPriority::Urgent;
    a.updated_at = ts("2026-11-26T14:00:00Z");
    assert!(store.update_task(&a).await.unwrap());
    assert_eq!(store.get_task(a.id).await.unwrap(), Some(a.clone()));

    let ghost = task(99, &widget, "ghost");
    assert!(!store.update_task(&ghost).await.unwrap());
    assert_eq!(store.get_task(ghost.id).await.unwrap(), None);
}

async fn task_slugs_are_unique_per_project<S: Store + TaskStore>(store: &S) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    let gadget = project(2, "gadget", "/src/gadget", "acme/gadget");
    store.insert_project(&widget).await.unwrap();
    store.insert_project(&gadget).await.unwrap();
    store.insert_task(&task(10, &widget, "a")).await.unwrap();

    let same_slug = store
        .insert_task(&task(11, &widget, "a"))
        .await
        .unwrap_err();
    assert_eq!(same_slug.kind, PortErrorKind::Conflict);
    let same_id = store
        .insert_task(&task(10, &gadget, "z"))
        .await
        .unwrap_err();
    assert_eq!(same_id.kind, PortErrorKind::Conflict);
    store
        .insert_task(&task(12, &gadget, "a"))
        .await
        .expect("the same slug in another project is fine");
}

async fn projects_with_tasks_cannot_be_deleted<S: Store + TaskStore>(store: &S) {
    let widget = project(1, "widget", "/src/widget", "acme/widget");
    store.insert_project(&widget).await.unwrap();
    store.insert_task(&task(10, &widget, "a")).await.unwrap();
    let err = store.delete_project(widget.id).await.unwrap_err();
    assert_eq!(err.kind, PortErrorKind::Conflict);
    assert!(store.get_project(widget.id).await.unwrap().is_some());
}

/// Behaviour every `BuildStore` must have. `make` returns an empty store.
pub async fn build_store_contract<S: BuildStore + 'static>(make: impl Fn() -> Arc<S>) {
    let store = make();
    let mut a = build_job(1, "make a", "2026-11-26T12:00:00Z");
    a.project = Some(ProjectId(Uuid::from_u128(7)));
    a.task = Some(vett_core::ids::TaskId(Uuid::from_u128(8)));
    a.priority = BuildPriority::Background;
    let b = build_job(2, "make b", "2026-11-26T12:00:01Z");
    let c = build_job(3, "make c", "2026-11-26T12:00:02Z");
    for job in [&a, &b, &c] {
        store.insert_build(job).await.unwrap();
    }
    assert_eq!(store.get_build(a.id).await.unwrap(), Some(a.clone()));
    let dup = store.insert_build(&a).await.unwrap_err();
    assert_eq!(dup.kind, PortErrorKind::Conflict);

    let all: Vec<_> = store
        .list_builds(&[], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    assert_eq!(all, vec![c.id, b.id, a.id], "newest first");
    assert_eq!(store.list_builds(&[], 2).await.unwrap().len(), 2);

    let mut done = b.clone();
    done.state = BuildState::Failed;
    done.started_at = Some(ts("2026-11-26T12:00:05Z"));
    done.finished_at = Some(ts("2026-11-26T12:00:09Z"));
    done.exit_code = Some(2);
    done.reason = Some("why".into());
    assert!(store.update_build(&done).await.unwrap());
    assert_eq!(store.get_build(b.id).await.unwrap(), Some(done.clone()));

    let queued: Vec<_> = store
        .list_builds(&[BuildState::Queued], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    assert_eq!(queued, vec![c.id, a.id]);
    let finished = store
        .list_builds(&[BuildState::Failed, BuildState::Succeeded], 10)
        .await
        .unwrap();
    assert_eq!(finished, vec![done.clone()]);

    let ghost = build_job(99, "x", "2026-11-26T12:00:00Z");
    assert!(!store.update_build(&ghost).await.unwrap());

    // Only the changeable fields are persisted by `update_build`.
    let mut tampered = done.clone();
    tampered.command = "rm -rf /".into();
    tampered.requested_by = "mallory".into();
    tampered.queued_at = ts("2030-01-01T00:00:00Z");
    tampered.reason = Some("changed".into());
    assert!(store.update_build(&tampered).await.unwrap());
    let mut expected = done;
    expected.reason = Some("changed".into());
    assert_eq!(store.get_build(b.id).await.unwrap(), Some(expected));

    // A remote job keeps its target; where it was staged and any fallback are changeable.
    let mut remote = build_job(4, "make r", "2026-11-26T12:00:03Z");
    remote.target = vett_core::build::BuildTarget::Remote {
        host: "buildbox".into(),
    };
    store.insert_build(&remote).await.unwrap();
    assert_eq!(
        store.get_build(remote.id).await.unwrap(),
        Some(remote.clone())
    );
    let mut moved = remote.clone();
    moved.remote_source = Some("/var/tmp/vett-builds/widget/4/source".into());
    moved.fallback = Some("ran locally".into());
    moved.target = vett_core::build::BuildTarget::Local;
    assert!(store.update_build(&moved).await.unwrap());
    let mut expected = moved;
    expected.target = remote.target.clone();
    assert_eq!(store.get_build(remote.id).await.unwrap(), Some(expected));

    ordering_within_one_second(&*make()).await;
}

/// Builds queued in the same second, with and without fractions, sort by instant then id.
async fn ordering_within_one_second<S: BuildStore>(store: &S) {
    let whole = build_job(10, "w", "2026-11-26T12:00:00Z");
    let half = build_job(11, "h", "2026-11-26T12:00:00.5Z");
    let tenth = build_job(12, "t", "2026-11-26T12:00:00.1Z");
    let tie = build_job(13, "tie", "2026-11-26T12:00:00.5Z");
    for job in [&whole, &half, &tenth, &tie] {
        store.insert_build(job).await.unwrap();
    }
    let order: Vec<_> = store
        .list_builds(&[], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|j| j.id)
        .collect();
    assert_eq!(order, vec![tie.id, half.id, tenth.id, whole.id]);
    assert_eq!(store.get_build(half.id).await.unwrap(), Some(half));
}

/// Behaviour every `ReviewStore` must have. `make` returns an empty store.
pub async fn review_store_contract<S: ReviewStore + 'static>(make: impl Fn() -> Arc<S>) {
    let store = make();
    let mut a = review_run(1, 10, "2026-11-26T12:00:00Z");
    a.guide = Some(ReviewGuide {
        path: ".claude/agents/pr-reviewer.md".into(),
        content: "---\nname: x\n---\n# Standards ü\n{title}\n".into(),
    });
    let mut b = review_run(2, 11, "2026-11-26T12:00:01Z");
    b.priority = vett_core::task::TaskPriority::High;
    let c = review_run(3, 12, "2026-11-26T12:00:02Z");
    for run in [&a, &b, &c] {
        store.insert_review(run).await.unwrap();
    }
    assert_eq!(store.get_review(a.id).await.unwrap(), Some(a.clone()));
    assert_eq!(store.get_review(b.id).await.unwrap(), Some(b.clone()));
    let dup = store.insert_review(&a).await.unwrap_err();
    assert_eq!(dup.kind, PortErrorKind::Conflict);

    let all: Vec<_> = store
        .list_reviews(&[], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(all, vec![c.id, b.id, a.id], "newest first");
    assert_eq!(store.list_reviews(&[], 2).await.unwrap().len(), 2);

    let mut drafted = b.clone();
    drafted.state = ReviewState::Drafted;
    drafted.head_sha = "moved".into();
    drafted.started_at = Some(ts("2026-11-26T12:00:05Z"));
    drafted.finished_at = Some(ts("2026-11-26T12:00:09.25Z"));
    drafted.reason = Some("why".into());
    drafted.draft = Some(ReviewDraft {
        verdict: Verdict::RequestChanges,
        summary: "Needs work.\nSee comments — ünïcode too.".into(),
        comments: vec![
            DraftComment {
                path: "src/lib.rs".into(),
                line: 42,
                side: Side::Right,
                body: "This panics on empty input.".into(),
                severity: Severity::Blocker,
                included: true,
            },
            DraftComment {
                path: "README.md".into(),
                line: 1,
                side: Side::Left,
                body: "nit".into(),
                severity: Severity::Nit,
                included: false,
            },
        ],
    });
    assert!(store.update_review(&drafted).await.unwrap());
    assert_eq!(store.get_review(b.id).await.unwrap(), Some(drafted.clone()));

    let active: Vec<_> = store
        .list_reviews(&[ReviewState::Queued], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(active, vec![c.id, a.id]);
    assert_eq!(
        store
            .list_reviews(&[ReviewState::Drafted, ReviewState::Posted], 10)
            .await
            .unwrap(),
        vec![drafted.clone()]
    );

    let mut posted = drafted.clone();
    posted.state = ReviewState::Posted;
    posted.posted_at = Some(ts("2026-11-26T13:00:00Z"));
    posted.draft = None;
    posted.reason = None;
    posted.interruptions = 2;
    assert!(store.update_review(&posted).await.unwrap());
    assert_eq!(store.get_review(b.id).await.unwrap(), Some(posted.clone()));

    let ghost = review_run(99, 1, "2026-11-26T12:00:00Z");
    assert!(!store.update_review(&ghost).await.unwrap());
    assert_eq!(store.get_review(ghost.id).await.unwrap(), None);

    // Only the changeable fields are persisted by `update_review`.
    let mut tampered = posted.clone();
    tampered.title = "evil".into();
    tampered.number = 666;
    tampered.url = "https://evil.example".into();
    tampered.queued_at = ts("2030-01-01T00:00:00Z");
    tampered.reason = Some("changed".into());
    tampered.guide = Some(ReviewGuide {
        path: "evil.md".into(),
        content: "evil".into(),
    });
    assert!(store.update_review(&tampered).await.unwrap());
    let mut expected = posted;
    expected.reason = Some("changed".into());
    assert_eq!(store.get_review(b.id).await.unwrap(), Some(expected));

    delete_review_rows(&*store, &a, &b, &c).await;

    guide_is_a_snapshot(&*store, &a).await;

    review_ordering_within_one_second(&*make()).await;
}

/// After the contract's updates (`b` posted, `a` and `c` queued): a run's agents and its
/// too-large failure round trip, and deleting removes the row and only it.
async fn delete_review_rows<S: ReviewStore>(
    store: &S,
    a: &vett_core::review::ReviewRun,
    b: &vett_core::review::ReviewRun,
    c: &vett_core::review::ReviewRun,
) {
    let ghost = review_run(99, 1, "2026-11-26T12:00:00Z");
    // A run that may use several agents keeps that number.
    let mut wide = review_run(98, 5, "2026-11-26T11:00:00Z");
    wide.agents = 4;
    store.insert_review(&wide).await.unwrap();
    assert_eq!(store.get_review(wide.id).await.unwrap(), Some(wide.clone()));
    assert!(store.delete_review(wide.id).await.unwrap());
    // A run that failed as too large for its agents keeps saying how many it takes.
    let mut split = failed_too_large(c);
    assert!(store.update_review(&split).await.unwrap());
    assert_eq!(store.get_review(c.id).await.unwrap(), Some(split.clone()));

    // Deleting removes the row and only it.
    assert!(store.delete_review(c.id).await.unwrap());
    assert_eq!(store.get_review(c.id).await.unwrap(), None);
    assert!(!store.delete_review(c.id).await.unwrap());
    assert!(!store.delete_review(ghost.id).await.unwrap());
    split.state = ReviewState::Cancelled;
    assert!(!store.update_review(&split).await.unwrap(), "gone");
    let left: Vec<_> = store
        .list_reviews(&[], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(left, vec![b.id, a.id]);
}

/// `run` failed because its diff takes three agents.
fn failed_too_large(run: &vett_core::review::ReviewRun) -> vett_core::review::ReviewRun {
    let too_large = vett_core::review::TooLarge {
        diff_bytes: 19_275_002,
        limit_bytes: 8 * 1024 * 1024,
        agents: 3,
    };
    let mut failed = run.clone();
    failed.state = ReviewState::Failed;
    failed.reason = Some(too_large.reason());
    failed.too_large = Some(too_large);
    failed
}

/// The guide is a snapshot: never changed by `update_review`.
async fn guide_is_a_snapshot<S: ReviewStore>(store: &S, a: &vett_core::review::ReviewRun) {
    let mut started = a.clone();
    started.state = ReviewState::Running;
    started.guide = None;
    assert!(store.update_review(&started).await.unwrap());
    let mut expected = started;
    expected.guide.clone_from(&a.guide);
    assert_eq!(store.get_review(a.id).await.unwrap(), Some(expected));
}

/// Reviews queued in the same second sort by instant, then id.
async fn review_ordering_within_one_second<S: ReviewStore>(store: &S) {
    let whole = review_run(10, 1, "2026-11-26T12:00:00Z");
    let half = review_run(11, 2, "2026-11-26T12:00:00.5Z");
    let tenth = review_run(12, 3, "2026-11-26T12:00:00.1Z");
    let tie = review_run(13, 4, "2026-11-26T12:00:00.5Z");
    for run in [&whole, &half, &tenth, &tie] {
        store.insert_review(run).await.unwrap();
    }
    let order: Vec<_> = store
        .list_reviews(&[], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(order, vec![tie.id, half.id, tenth.id, whole.id]);
    assert_eq!(store.get_review(half.id).await.unwrap(), Some(half));
}

/// `StateStore`: values round-trip, are replaced, and are removed by `None`.
pub async fn state_store_contract<S: vett_core::ports::StateStore + 'static>(
    make: impl Fn() -> Arc<S>,
) {
    let store = make();
    assert_eq!(store.get_state("notify.seen").await.unwrap(), None);
    let seen = json!(["acme/widget#7", "acme/gadget#1"]);
    store.put_state("notify.seen", Some(&seen)).await.unwrap();
    assert_eq!(store.get_state("notify.seen").await.unwrap(), Some(seen));
    store
        .put_state("notify.seen", Some(&json!([])))
        .await
        .unwrap();
    assert_eq!(
        store.get_state("notify.seen").await.unwrap(),
        Some(json!([]))
    );
    store
        .put_state("other", Some(&json!({"day": "2026-11-28"})))
        .await
        .unwrap();
    store.put_state("notify.seen", None).await.unwrap();
    assert_eq!(store.get_state("notify.seen").await.unwrap(), None);
    assert_eq!(
        store.get_state("other").await.unwrap(),
        Some(json!({"day": "2026-11-28"}))
    );
    // Removing what is not there is fine.
    store.put_state("missing", None).await.unwrap();
}

/// `CostStore`: entries round-trip (unknown token counts stay unknown), come back oldest
/// first, from `since` on (inclusive), and only of `project` when one is given.
pub async fn cost_store_contract<S: vett_core::ports::CostStore + 'static>(
    make: impl Fn() -> Arc<S>,
) {
    use vett_core::cost::{AgentUsage, CostEntry};
    use vett_core::ids::ProjectId;
    use vett_core::settings::AgentClass;
    let store = make();
    let at = |s: &str| -> vett_core::Timestamp { s.parse().unwrap() };
    let widget: ProjectId = "0192aaaa-bbbb-7ccc-8ddd-000000000001".parse().unwrap();
    let gadget: ProjectId = "0192aaaa-bbbb-7ccc-8ddd-000000000002".parse().unwrap();
    let entry = |ts: &str, project: Option<ProjectId>, action, micros| CostEntry {
        ts: at(ts),
        project,
        action,
        reference: format!("ref-{micros}"),
        usage: AgentUsage {
            model: Some("claude-opus-4-5".into()),
            input_tokens: Some(10),
            output_tokens: Some(20),
            cache_read_tokens: None,
            cache_write_tokens: Some(5),
            cost_micros: micros,
        },
    };
    let late = entry(
        "2026-11-28T12:00:00Z",
        Some(widget),
        AgentClass::Review,
        1_250_000,
    );
    let early = entry(
        "2026-11-27T09:00:00Z",
        Some(gadget),
        AgentClass::Helper,
        30_000,
    );
    let mut bare = entry("2026-11-28T08:00:00Z", None, AgentClass::PrIssue, 0);
    bare.usage = AgentUsage::default();
    for e in [&late, &early, &bare] {
        store.insert_cost(e).await.unwrap();
    }
    let all = store
        .list_costs(at("2026-01-01T00:00:00Z"), None)
        .await
        .unwrap();
    assert_eq!(all, vec![early.clone(), bare.clone(), late.clone()]);
    assert_eq!(
        store
            .list_costs(at("2026-11-28T08:00:00Z"), None)
            .await
            .unwrap(),
        vec![bare, late.clone()]
    );
    assert_eq!(
        store
            .list_costs(at("2026-01-01T00:00:00Z"), Some(widget))
            .await
            .unwrap(),
        vec![late]
    );
}

/// `WorkflowStore`: workflows and runs round-trip, are replaced by id and listed in order; a
/// workflow's name is unique, and deleting it leaves its runs.
pub async fn workflow_store_contract<S: Store + vett_core::ports::WorkflowStore + 'static>(
    make: impl Fn() -> Arc<S>,
) {
    use vett_core::workflow::{Attempt, NodeState, RunState};
    let store = make();
    let p = project(1, "widget", "/src/widget", "acme/widget");
    let q = project(2, "gadget", "/src/gadget", "acme/gadget");
    store.insert_project(&p).await.unwrap();
    store.insert_project(&q).await.unwrap();

    let mut fix = crate::builders::workflow(1, "fix");
    let all = crate::builders::workflow(2, "all");
    store.save_workflow(&fix).await.unwrap();
    store.save_workflow(&all).await.unwrap();
    fix.description = "Fix a bug".into();
    store.save_workflow(&fix).await.unwrap();
    assert_eq!(store.get_workflow(fix.id).await.unwrap(), Some(fix.clone()));
    assert_eq!(
        store.list_workflows().await.unwrap(),
        [all.clone(), fix.clone()]
    );
    let mut taken = crate::builders::workflow(3, "fix");
    let refused = store.save_workflow(&taken).await.unwrap_err();
    assert_eq!(refused.kind, PortErrorKind::Conflict);
    taken.name = "other".into();
    taken.id = all.id;
    store.save_workflow(&taken).await.unwrap();

    let (a, b) = (task(1, &p, "one"), task(2, &q, "two"));
    let mut first = crate::builders::task_run(1, &a, &p, fix.graph.clone());
    first.workflow = Some(fix.id.to_string());
    let mut second = crate::builders::task_run(2, &a, &p, fix.graph.clone());
    second.created_at = ts("2026-12-01T00:00:01Z");
    let other = crate::builders::task_run(3, &b, &q, fix.graph.clone());
    for run in [&first, &second, &other] {
        store.save_run(run).await.unwrap();
    }
    first.state = RunState::Waiting;
    first.cost_usd = 0.25;
    first.node_mut("a").state = NodeState::Waiting;
    first.node_mut("a").attempts.push(Attempt {
        findings: vec!["no test".into()],
        cost_usd: Some(0.25),
        ..Attempt::default()
    });
    store.save_run(&first).await.unwrap();
    assert_eq!(store.get_run(first.id).await.unwrap(), Some(first.clone()));
    assert_eq!(
        store.list_runs(Some(p.id), None).await.unwrap(),
        [second.clone(), first.clone()]
    );
    assert_eq!(store.list_runs(None, Some(b.id)).await.unwrap(), [other]);
    assert_eq!(store.list_runs(None, None).await.unwrap().len(), 3);

    assert!(store.delete_workflow(fix.id).await.unwrap());
    assert!(!store.delete_workflow(fix.id).await.unwrap());
    assert_eq!(store.get_workflow(fix.id).await.unwrap(), None);
    assert_eq!(store.get_run(first.id).await.unwrap(), Some(first));
}
