//! Behaviour every `Store` implementation must have. Call `store_contract` from the
//! adapter's tests with a factory that returns an empty store.

use std::sync::Arc;

use serde_json::json;
use trd_core::build::{BuildPriority, BuildState};
use trd_core::error::PortErrorKind;
use trd_core::event::{EventKind, NewEvent};
use trd_core::ids::ProjectId;
use trd_core::ports::{BuildStore, Store, TaskStore};
use trd_core::project::Project;
use trd_core::task::{TaskOwner, TaskStatus};
use uuid::Uuid;

use crate::builders::{build_job, project, task, ts};

pub async fn store_contract(make: impl Fn() -> Arc<dyn Store>) {
    projects_round_trip(&*make()).await;
    duplicates_conflict(&*make()).await;
    reinsert_after_delete(&*make()).await;
    events_are_sequenced(&*make()).await;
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
    a.task = Some(trd_core::ids::TaskId(Uuid::from_u128(8)));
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
