//! Milestones and labels: listing across projects and editing items safely.

use std::sync::Arc;

use vett_core::error::{CoreError, PortError, PortErrorKind};
use vett_core::event::EventKind;
use vett_core::forge::{BoardStatus, ItemKind, ItemState, LabelEdit, LinkedPr, MilestoneState};
use vett_core::ports::Store;
use vett_core::services::events::EventLog;
use vett_core::services::forge_meta::{ForgeMetaService, ItemChange};
use vett_core::services::forge_query::Scope;
use vett_testkit::builders::{forge_item, label, milestone, project, slug, ts};
use vett_testkit::fakes::{FakeForge, FixedClock, ForgeEdit, MemStore, RecordingPublisher};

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
    // A PR in the milestone is not one of its items.
    let mut pr = forge_item("acme/widget", ItemKind::Pr, 9, "2026-11-26T00:00:00Z");
    pr.milestone = Some("v2.1".into());
    w.forge.add_item(pr);
    let items = w
        .service
        .milestone_items(&slug("acme/widget"), 3)
        .await
        .unwrap()
        .items;
    let numbers: Vec<u64> = items.iter().map(|i| i.number).collect();
    assert_eq!(numbers, [3, 2, 1], "issues only, no PR #9");
    assert!(items.iter().all(|i| i.kind == ItemKind::Issue));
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
    // PR #9 is in the milestone and closes issue #1, but is only shown as its linked PR.
    let pr = LinkedPr {
        number: 9,
        title: "Fix".into(),
        author: "bob".into(),
        state: ItemState::Open,
        url: "https://github.com/acme/widget/pull/9".into(),
        base_ref: "main".into(),
        board_status: None,
    };
    w.forge.link_pr("acme/widget", 1, pr.clone());
    let repo = slug("acme/widget");
    let items = w.service.milestone_items(&repo, 3).await.unwrap().items;
    let linked = |n: u64| {
        items
            .iter()
            .find(|i| i.number == n)
            .unwrap()
            .linked_prs
            .clone()
    };
    assert_eq!(linked(1), [pr]);
    assert_eq!(linked(2), []);
    assert!(items.iter().all(|i| i.number != 9), "no PR item");

    w.forge.fail_linked_prs();
    let items = w.service.milestone_items(&repo, 3).await.unwrap().items;
    assert_eq!(items.len(), 2, "items still load without their linked PRs");
    assert!(items.iter().all(|i| i.linked_prs.is_empty()));
}

#[tokio::test]
async fn milestone_items_and_linked_prs_carry_their_board_status_in_one_batch() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 3, "v2.1"));
    for n in [1, 2] {
        let mut item = forge_item("acme/widget", ItemKind::Issue, n, "2026-11-20T00:00:00Z");
        item.milestone = Some("v2.1".into());
        w.forge.add_item(item);
    }
    let pr = |n: u64| LinkedPr {
        number: n,
        title: "Fix".into(),
        author: "bob".into(),
        state: ItemState::Open,
        url: format!("https://github.com/acme/widget/pull/{n}"),
        base_ref: "main".into(),
        board_status: None,
    };
    w.forge.link_pr("acme/widget", 1, pr(9));
    w.forge.link_pr("acme/widget", 1, pr(20));
    w.forge.add_project_item(
        "acme/widget",
        1,
        (3, "Roadmap"),
        Some(("In Progress", "YELLOW")),
    );
    w.forge.add_project_item(
        "acme/widget",
        9,
        (3, "Roadmap"),
        Some(("In Review", "PURPLE")),
    );
    w.forge.add_project_item(
        "acme/widget",
        20,
        (3, "Roadmap"),
        Some(("Backlog", "GREEN")),
    );
    let repo = slug("acme/widget");
    let listing = w.service.milestone_items(&repo, 3).await.unwrap();
    assert!(listing.warnings.is_empty(), "{:?}", listing.warnings);
    let item = |n: u64| listing.items.iter().find(|i| i.number == n).unwrap();
    let status = |s: &Option<BoardStatus>| s.as_ref().map(|s| s.name.clone());
    assert_eq!(
        status(&item(1).board_status).as_deref(),
        Some("In Progress")
    );
    assert_eq!(item(1).board_status.as_ref().unwrap().color, "YELLOW");
    assert_eq!(item(1).board_status.as_ref().unwrap().project, "Roadmap");
    assert_eq!(status(&item(2).board_status), None, "on no board");
    let linked: Vec<Option<String>> = item(1)
        .linked_prs
        .iter()
        .map(|p| status(&p.board_status))
        .collect();
    assert_eq!(
        linked,
        [Some("In Review".to_string()), Some("Backlog".to_string())],
        "PR #9 and #20 are linked PRs of issue #1"
    );
    assert_eq!(
        w.forge.project_item_calls(),
        [(repo.clone(), vec![1, 2, 9, 20])],
        "one batch for the items and their linked PRs"
    );
}

#[tokio::test]
async fn milestone_items_carry_their_parent_and_open_blockers() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 3, "v2.1"));
    for n in [1, 2] {
        let mut item = forge_item("acme/widget", ItemKind::Issue, n, "2026-11-20T00:00:00Z");
        item.milestone = Some("v2.1".into());
        w.forge.add_item(item);
    }
    w.forge
        .set_issue_relations("acme/widget", 1, Some(7), &[2, 9]);
    let items = w
        .service
        .milestone_items(&slug("acme/widget"), 3)
        .await
        .unwrap()
        .items;
    let item = |n: u64| items.iter().find(|i| i.number == n).unwrap();
    assert_eq!(
        (item(1).parent, item(1).blocked_by.clone()),
        (Some(7), vec![2, 9])
    );
    assert_eq!((item(2).parent, item(2).blocked_by.len()), (None, 0));
}

#[tokio::test]
async fn milestone_items_keep_their_state_and_warn_when_the_board_fetch_fails() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 3, "v2.1"));
    let mut item = forge_item("acme/widget", ItemKind::Issue, 1, "2026-11-20T00:00:00Z");
    item.milestone = Some("v2.1".into());
    w.forge.add_item(item);
    w.forge.fail_project_items(PortError::new(
        PortErrorKind::Internal,
        "gh failed: INSUFFICIENT_SCOPES",
    ));
    let listing = w
        .service
        .milestone_items(&slug("acme/widget"), 3)
        .await
        .unwrap();
    assert_eq!(listing.items.len(), 1);
    assert_eq!(listing.items[0].state, ItemState::Open);
    assert_eq!(listing.items[0].board_status, None);
    assert_eq!(listing.warnings.len(), 1);
    let warning = &listing.warnings[0];
    assert!(warning.board);
    assert!(
        warning
            .error
            .message
            .starts_with("board status unavailable"),
        "{warning:?}"
    );
    assert!(
        warning
            .error
            .hint
            .as_deref()
            .unwrap()
            .contains("gh auth refresh -s project"),
        "{warning:?}"
    );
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

#[tokio::test]
async fn edit_labels_reports_the_items_labels_after_the_edit() {
    let w = world().await;
    for name in ["bug", "wip", "cli"] {
        w.forge.add_label(label("acme/widget", name));
    }
    let mut item = forge_item("acme/widget", ItemKind::Issue, 31, "2026-11-26T00:00:00Z");
    item.labels = vec!["cli".into(), "wip".into()];
    w.forge.add_item(item);
    let edit = LabelEdit {
        add: vec!["bug".into()],
        remove: vec!["wip".into()],
    };
    let update = w
        .service
        .edit_labels(&slug("acme/widget"), ItemKind::Issue, 31, edit.clone())
        .await
        .unwrap();
    assert_eq!(
        update.change,
        ItemChange::Labels {
            edit,
            labels: vec!["cli".into(), "bug".into()],
        }
    );
}

#[tokio::test]
async fn open_milestones_count_their_open_p0_p1_items_and_reuse_the_count() {
    let w = world().await;
    let mut busy = milestone("acme/widget", 1, "v0.4.0");
    busy.open_issues = 3;
    let mut closed = milestone("acme/widget", 2, "v0.3.0");
    closed.state = MilestoneState::Closed;
    closed.open_issues = 1;
    let empty = milestone("acme/widget", 3, "v0.5.0");
    for m in [&busy, &closed, &empty] {
        w.forge.add_milestone(m.clone());
    }
    let add = |n, labels: &[&str], state, title: &str| {
        let mut item = forge_item("acme/widget", ItemKind::Issue, n, "2026-11-20T00:00:00Z");
        item.labels = labels.iter().map(ToString::to_string).collect();
        item.state = state;
        item.milestone = Some(title.to_string());
        w.forge.add_item(item);
    };
    add(10, &["P0"], ItemState::Open, "v0.4.0");
    add(11, &["bug", "p1"], ItemState::Open, "v0.4.0");
    add(12, &["P2"], ItemState::Open, "v0.4.0");
    add(13, &["P0"], ItemState::Closed, "v0.4.0");
    add(14, &["P0"], ItemState::Open, "v0.3.0");
    let milestones = [busy.clone(), closed, empty];
    let counts = w.service.open_high_priority(&milestones).await;
    assert_eq!(counts.get(&(slug("acme/widget"), 1)), Some(&2));
    assert_eq!(counts.get(&(slug("acme/widget"), 2)), None, "closed");
    assert_eq!(counts.get(&(slug("acme/widget"), 3)), Some(&0));
    // Unchanged counts reuse the cached figure even when labels change meanwhile...
    add(15, &["P1"], ItemState::Open, "v0.4.0");
    let counts = w.service.open_high_priority(&milestones).await;
    assert_eq!(counts.get(&(slug("acme/widget"), 1)), Some(&2));
    // ...while a changed item count fetches again.
    busy.open_issues = 4;
    let counts = w.service.open_high_priority(&[busy]).await;
    assert_eq!(counts.get(&(slug("acme/widget"), 1)), Some(&3));
}

#[tokio::test]
async fn a_failing_items_fetch_leaves_the_count_out() {
    let w = world().await;
    let mut m = milestone("acme/gadget", 1, "g1");
    m.open_issues = 1;
    w.forge.add_milestone(m.clone());
    w.forge.fail_repo(
        "acme/gadget",
        PortError::new(PortErrorKind::Unavailable, "down"),
    );
    assert!(w.service.open_high_priority(&[m]).await.is_empty());
}
