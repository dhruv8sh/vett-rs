//! Behaviour every `Store` implementation must have. Call `store_contract` from the
//! adapter's tests with a factory that returns an empty store.

use std::sync::Arc;

use serde_json::json;
use trd_core::error::PortErrorKind;
use trd_core::event::{EventKind, NewEvent};
use trd_core::ids::ProjectId;
use trd_core::ports::Store;
use trd_core::project::Project;
use uuid::Uuid;

use crate::builders::{project, ts};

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
