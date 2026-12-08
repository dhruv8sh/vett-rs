//! Creating labels, linking sub-issues and dependencies, and moving existing items on the
//! configured board.

use std::collections::HashMap;
use std::sync::Arc;

use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_core::event::EventKind;
use vett_core::forge::{BoardRef, ItemKind, NewLabel};
use vett_core::ports::Store;
use vett_core::services::events::EventLog;
use vett_core::services::forge_meta::{ForgeMetaService, ItemChange};
use vett_testkit::builders::{label, project, slug};
use vett_testkit::fakes::{FakeForge, FixedClock, ForgeEdit, MemStore, RecordingPublisher};

struct World {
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
    let prefs = HashMap::from([(slug("acme/widget"), BoardRef::Number(3))]);
    let service =
        ForgeMetaService::new(store.clone(), forge.clone(), events).with_board_prefs(prefs);
    World {
        forge,
        publisher,
        service,
    }
}

fn new_label(name: &str, color: Option<&str>) -> NewLabel {
    NewLabel {
        name: name.into(),
        color: color.map(str::to_string),
        description: "d".into(),
    }
}

#[tokio::test]
async fn create_label_normalises_the_colour_and_lists_it_afterwards() {
    let w = world().await;
    let repo = slug("acme/widget");
    let created = w
        .service
        .create_label(&repo, new_label("  epic ", Some("#A2EEEF")))
        .await
        .unwrap();
    assert_eq!(created.name, "epic");
    assert_eq!(created.color, "a2eeef");
    assert_eq!(created.description, "d");
    let names: Vec<String> = w
        .service
        .list_labels(vett_core::services::forge_query::Scope::All)
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|l| l.name)
        .collect();
    assert_eq!(names, ["epic"]);
    // Without a colour GitHub picks one.
    let plain = w
        .service
        .create_label(&repo, new_label("docs", None))
        .await
        .unwrap();
    assert_eq!(w.forge.created_labels()[1].color, None);
    assert_eq!(plain.name, "docs");
}

#[tokio::test]
async fn create_label_refuses_bad_names_colours_and_existing_labels() {
    let w = world().await;
    w.forge.add_label(label("acme/widget", "Bug"));
    let repo = slug("acme/widget");
    for bad in [
        new_label("", None),
        new_label("   ", None),
        new_label("a,b", None),
        new_label("ok", Some("red")),
        new_label("ok", Some("#12345")),
        new_label("ok", Some("12345g")),
    ] {
        let err = w
            .service
            .create_label(&repo, bad.clone())
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Invalid { .. }), "{bad:?}: {err:?}");
    }
    // GitHub label names are unique ignoring case.
    let err = w
        .service
        .create_label(&repo, new_label("bug", None))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Conflict { .. }), "{err:?}");
    let err = w
        .service
        .create_label(&slug("other/repo"), new_label("x", None))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound { .. }), "{err:?}");
    assert_eq!(w.forge.labels().len(), 1, "nothing was created");
}

#[tokio::test]
async fn set_parent_links_and_unlinks_a_sub_issue() {
    let w = world().await;
    let repo = slug("acme/widget");
    let update = w.service.set_parent(&repo, 12, Some(7)).await.unwrap();
    assert_eq!(update.kind, ItemKind::Issue);
    assert_eq!(update.change, ItemChange::Parent(Some(7)));
    let update = w.service.set_parent(&repo, 12, None).await.unwrap();
    assert_eq!(update.change, ItemChange::Parent(None));
    assert_eq!(
        w.forge.edits(),
        [
            ForgeEdit::Parent {
                repo: repo.clone(),
                child: 12,
                parent: Some(7),
            },
            ForgeEdit::Parent {
                repo: repo.clone(),
                child: 12,
                parent: None,
            },
        ]
    );
    let events = w.publisher.events();
    assert_eq!(events[0].kind, EventKind::ForgeItemUpdated);
    assert_eq!(events[0].payload["parent"], 7);
    assert!(events[1].payload["parent"].is_null());
    let err = w.service.set_parent(&repo, 12, Some(12)).await.unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    assert_eq!(w.forge.edits().len(), 2);
}

#[tokio::test]
async fn set_blocked_by_adds_and_removes_a_dependency() {
    let w = world().await;
    let repo = slug("acme/widget");
    let update = w.service.set_blocked_by(&repo, 12, 9, true).await.unwrap();
    assert_eq!(
        update.change,
        ItemChange::BlockedBy {
            by: 9,
            blocked: true
        }
    );
    w.service.set_blocked_by(&repo, 12, 9, false).await.unwrap();
    assert_eq!(
        w.forge.edits(),
        [
            ForgeEdit::BlockedBy {
                repo: repo.clone(),
                number: 12,
                by: 9,
                blocked: true,
            },
            ForgeEdit::BlockedBy {
                repo: repo.clone(),
                number: 12,
                by: 9,
                blocked: false,
            },
        ]
    );
    let events = w.publisher.events();
    assert_eq!(events[1].payload["blocked_by"], 9);
    assert_eq!(events[1].payload["blocked"], false);
    let err = w
        .service
        .set_blocked_by(&repo, 12, 12, true)
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
}

#[tokio::test]
async fn set_status_moves_an_existing_item_on_the_configured_board() {
    let w = world().await;
    w.forge
        .add_board("acme/widget", 3, "Roadmap", &["Todo", "Ready", "Done"]);
    let repo = slug("acme/widget");
    let update = w
        .service
        .set_board_status(&repo, ItemKind::Pr, 40, "Ready")
        .await
        .unwrap();
    assert_eq!(
        update.change,
        ItemChange::Status {
            board: "Roadmap".into(),
            status: "Ready".into()
        }
    );
    w.service
        .set_board_status(&repo, ItemKind::Issue, 12, "Done")
        .await
        .unwrap();
    assert_eq!(
        w.forge.board_adds(),
        [
            (
                repo.clone(),
                "https://github.com/acme/widget/pull/40".to_string(),
                Some("Ready".to_string())
            ),
            (
                repo.clone(),
                "https://github.com/acme/widget/issues/12".to_string(),
                Some("Done".to_string())
            ),
        ]
    );
    let event = w.publisher.events().pop().unwrap();
    assert_eq!(event.payload["status"], "Done");
    assert_eq!(event.payload["board"], "Roadmap");

    let err = w
        .service
        .set_board_status(&repo, ItemKind::Issue, 12, "Nope")
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    assert_eq!(
        w.forge.board_adds().len(),
        2,
        "an unknown Status adds nothing"
    );
}

#[tokio::test]
async fn set_status_needs_a_configured_board() {
    let w = world().await;
    let store = Arc::new(MemStore::default());
    store
        .insert_project(&project(1, "gadget", "/src/gadget", "acme/gadget"))
        .await
        .unwrap();
    let events = Arc::new(EventLog::new(
        store.clone(),
        Arc::new(FixedClock::default()),
        w.publisher.clone(),
    ));
    let service = ForgeMetaService::new(store, w.forge.clone(), events);
    let err = service
        .set_board_status(&slug("acme/gadget"), ItemKind::Issue, 1, "Ready")
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
}

#[tokio::test]
async fn a_failing_link_is_reported_as_the_forge_error() {
    let w = world().await;
    w.forge.fail_repo(
        "acme/widget",
        PortError::new(PortErrorKind::NotFound, "no issue #99"),
    );
    let err = w
        .service
        .set_parent(&slug("acme/widget"), 12, Some(99))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Port(_)), "{err:?}");
    assert_eq!(w.publisher.events().len(), 0);
}
