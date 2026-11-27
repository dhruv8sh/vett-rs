//! Milestones and labels: listing across projects and editing items safely.

use std::sync::Arc;

use trd_core::error::{CoreError, PortError, PortErrorKind};
use trd_core::event::EventKind;
use trd_core::forge::{ItemKind, ItemState, LabelEdit, LinkedPr, MilestoneState};
use trd_core::ports::Store;
use trd_core::services::events::EventLog;
use trd_core::services::forge_meta::{ForgeMetaService, ItemChange};
use trd_core::services::forge_query::Scope;
use trd_testkit::builders::{forge_item, label, milestone, project, slug, ts};
use trd_testkit::fakes::{FakeForge, FixedClock, ForgeEdit, MemStore, RecordingPublisher};

struct World {
    store: Arc<MemStore>,
    forge: Arc<FakeForge>,
    publisher: Arc<RecordingPublisher>,
    service: ForgeMetaService,
}

async fn world() -> World {
    let store = Arc::new(MemStore::default());
    let forge = Arc::new(FakeForge::with_user("me"));
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(
        store.clone(),
        Arc::new(FixedClock::default()),
        publisher.clone(),
    ));
    store
        .insert_project(&project(1, "widget", "/src/widget", "acme/widget"))
        .await
        .unwrap();
    store
        .insert_project(&project(2, "gadget", "/src/gadget", "acme/gadget"))
        .await
        .unwrap();
    let service = ForgeMetaService::new(store.clone(), forge.clone(), events);
    World {
        store,
        forge,
        publisher,
        service,
    }
}

#[tokio::test]
async fn milestones_are_listed_by_repo_open_first_then_due_date() {
    let w = world().await;
    let mut closed = milestone("acme/widget", 1, "v1.0");
    closed.state = MilestoneState::Closed;
    let mut soon = milestone("acme/widget", 3, "v2.1");
    soon.due_on = Some(ts("2026-12-01T00:00:00Z"));
    let mut later = milestone("acme/widget", 4, "v2.0");
    later.due_on = Some(ts("2027-01-01T00:00:00Z"));
    w.forge.add_milestone(closed);
    w.forge
        .add_milestone(milestone("acme/widget", 5, "someday"));
    w.forge.add_milestone(later);
    w.forge.add_milestone(soon);
    w.forge.add_milestone(milestone("acme/gadget", 1, "g1"));
    let listing = w.service.list_milestones(Scope::All).await.unwrap();
    let titles: Vec<&str> = listing.items.iter().map(|m| m.title.as_str()).collect();
    assert_eq!(titles, ["g1", "v2.1", "v2.0", "someday", "v1.0"]);
    assert_eq!(listing.warnings.len(), 0);
}

#[tokio::test]
async fn a_failing_repo_is_a_warning_unless_all_fail() {
    let w = world().await;
    w.forge.add_label(label("acme/widget", "bug"));
    w.forge.fail_repo(
        "acme/gadget",
        PortError::new(PortErrorKind::Unavailable, "down"),
    );
    let listing = w.service.list_labels(Scope::All).await.unwrap();
    assert_eq!(listing.items.len(), 1);
    assert_eq!(listing.warnings[0].repo, slug("acme/gadget"));
    w.forge.fail_repo(
        "acme/widget",
        PortError::new(PortErrorKind::Unavailable, "down"),
    );
    assert!(w.service.list_labels(Scope::All).await.is_err());
}

#[tokio::test]
async fn milestone_items_are_open_first_then_newest() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 3, "v2.1"));
    for (n, state, updated) in [
        (1, ItemState::Closed, "2026-11-25T00:00:00Z"),
        (2, ItemState::Open, "2026-11-20T00:00:00Z"),
        (3, ItemState::Open, "2026-11-22T00:00:00Z"),
    ] {
        let mut item = forge_item("acme/widget", ItemKind::Issue, n, updated);
        item.state = state;
        item.milestone = Some("v2.1".into());
        w.forge.add_item(item);
    }
    w.forge.add_item(forge_item(
        "acme/widget",
        ItemKind::Pr,
        9,
        "2026-11-26T00:00:00Z",
    ));
    let items = w
        .service
        .milestone_items(&slug("acme/widget"), 3)
        .await
        .unwrap();
    let numbers: Vec<u64> = items.iter().map(|i| i.number).collect();
    assert_eq!(numbers, [3, 2, 1]);
    let err = w
        .service
        .milestone_items(&slug("other/repo"), 3)
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound { .. }), "{err:?}");
}

#[tokio::test]
async fn milestone_items_carry_the_prs_linked_to_each_issue() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 3, "v2.1"));
    for (kind, n) in [
        (ItemKind::Issue, 1),
        (ItemKind::Issue, 2),
        (ItemKind::Pr, 9),
    ] {
        let mut item = forge_item("acme/widget", kind, n, "2026-11-20T00:00:00Z");
        item.milestone = Some("v2.1".into());
        w.forge.add_item(item);
    }
    let pr = LinkedPr {
        number: 9,
        title: "Fix".into(),
        author: "bob".into(),
        state: ItemState::Open,
        url: "https://github.com/acme/widget/pull/9".into(),
    };
    w.forge.link_pr("acme/widget", 1, pr.clone());
    let repo = slug("acme/widget");
    let items = w.service.milestone_items(&repo, 3).await.unwrap();
    let linked = |n: u64| {
        items
            .iter()
            .find(|i| i.number == n)
            .unwrap()
            .linked_prs
            .clone()
    };
    assert_eq!(linked(1), [pr]);
    assert!(linked(2).is_empty());
    assert!(linked(9).is_empty());

    w.forge.fail_linked_prs();
    let items = w.service.milestone_items(&repo, 3).await.unwrap();
    assert_eq!(items.len(), 3, "items still load without their linked PRs");
    assert!(items.iter().all(|i| i.linked_prs.is_empty()));
}

#[tokio::test]
async fn set_milestone_only_to_an_existing_open_one_and_emits_an_event() {
    let w = world().await;
    let mut closed = milestone("acme/widget", 1, "v1.0");
    closed.state = MilestoneState::Closed;
    w.forge.add_milestone(closed);
    w.forge.add_milestone(milestone("acme/widget", 3, "v2.1"));
    let repo = slug("acme/widget");
    for bad in ["v1.0", "v9"] {
        let err = w
            .service
            .set_milestone(&repo, ItemKind::Issue, 1613, Some(bad.into()))
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Invalid { .. }), "{bad}: {err:?}");
    }
    assert_eq!(w.forge.edits(), vec![]);
    let update = w
        .service
        .set_milestone(&repo, ItemKind::Issue, 1613, Some("v2.1".into()))
        .await
        .unwrap();
    assert_eq!(update.change, ItemChange::Milestone(Some("v2.1".into())));
    w.service
        .set_milestone(&repo, ItemKind::Pr, 7, None)
        .await
        .unwrap();
    assert_eq!(
        w.forge.edits(),
        [
            ForgeEdit::Milestone {
                repo: repo.clone(),
                kind: ItemKind::Issue,
                number: 1613,
                milestone: Some("v2.1".into()),
            },
            ForgeEdit::Milestone {
                repo: repo.clone(),
                kind: ItemKind::Pr,
                number: 7,
                milestone: None,
            },
        ]
    );
    let events = w.publisher.events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].kind, EventKind::ForgeItemUpdated);
    assert_eq!(events[0].payload["number"], 1613);
    assert_eq!(events[0].payload["milestone"], "v2.1");
    assert_eq!(events[1].payload["kind"], "pr");
    assert!(events[1].payload["milestone"].is_null());
    assert!(events[0].project.is_some());
    let _ = &w.store;
}

#[tokio::test]
async fn edit_labels_refuses_unknown_duplicate_or_empty_edits() {
    let w = world().await;
    w.forge.add_label(label("acme/widget", "bug"));
    w.forge.add_label(label("acme/widget", "wip"));
    let repo = slug("acme/widget");
    let edit = |add: &[&str], remove: &[&str]| LabelEdit {
        add: add.iter().map(ToString::to_string).collect(),
        remove: remove.iter().map(ToString::to_string).collect(),
    };
    for bad in [
        edit(&[], &[]),
        edit(&["bug"], &["bug"]),
        edit(&["nope"], &[]),
        edit(&[], &["nope"]),
    ] {
        let err = w
            .service
            .edit_labels(&repo, ItemKind::Pr, 1, bad.clone())
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Invalid { .. }), "{bad:?}: {err:?}");
    }
    assert_eq!(w.forge.edits(), vec![]);
    let mut item = forge_item("acme/widget", ItemKind::Pr, 1, "2026-11-26T00:00:00Z");
    item.labels = vec!["wip".into()];
    w.forge.add_item(item);
    w.service
        .edit_labels(&repo, ItemKind::Pr, 1, edit(&["bug"], &["wip"]))
        .await
        .unwrap();
    assert_eq!(w.forge.items()[0].labels, ["bug"]);
    let event = w.publisher.events().pop().unwrap();
    assert_eq!(event.payload["add"], serde_json::json!(["bug"]));
    assert_eq!(event.payload["remove"], serde_json::json!(["wip"]));
    let err = w
        .service
        .edit_labels(&slug("other/repo"), ItemKind::Pr, 1, edit(&["bug"], &[]))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound { .. }));
}
