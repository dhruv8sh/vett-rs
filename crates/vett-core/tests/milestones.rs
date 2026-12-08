//! Managing milestones: create, edit, close, reopen, delete, `next` and rolling items.

use std::sync::Arc;

use serde_json::json;
use vett_core::error::CoreError;
use vett_core::event::EventKind;
use vett_core::forge::{ItemKind, ItemState, MilestoneEdit, MilestoneState, NewMilestone};
use vett_core::milestone::Bump;
use vett_core::ports::Store;
use vett_core::services::events::EventLog;
use vett_core::services::milestones::{CloseOptions, MilestoneService};
use vett_core::services::settings::SettingsService;
use vett_core::settings::Scope;
use vett_testkit::builders::{forge_item, milestone, project, slug, ts};
use vett_testkit::fakes::{
    FakeForge, FakeSelectionFiles, FixedClock, ForgeEdit, MemStore, RecordingPublisher,
};

struct World {
    forge: Arc<FakeForge>,
    publisher: Arc<RecordingPublisher>,
    settings: Arc<SettingsService>,
    service: MilestoneService,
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
    let settings = Arc::new(SettingsService::new(
        store.clone(),
        Arc::new(FakeSelectionFiles::default()),
    ));
    let service = MilestoneService::new(store, forge.clone(), events, settings.clone());
    World {
        forge,
        publisher,
        settings,
        service,
    }
}

async fn semver(w: &World) {
    w.settings
        .set(Scope::Global, "milestones.semver", json!(true))
        .await
        .unwrap();
}

fn new(title: &str) -> NewMilestone {
    NewMilestone {
        title: title.to_string(),
        description: String::new(),
        due_on: None,
    }
}

/// Item `number` of acme/widget in milestone `title`, open or closed.
fn item_in(kind: ItemKind, number: u64, title: &str, open: bool) -> vett_core::forge::ForgeItem {
    let mut i = forge_item("acme/widget", kind, number, "2026-12-01T00:00:00Z");
    i.milestone = Some(title.to_string());
    if !open {
        i.state = ItemState::Closed;
    }
    i
}

fn repo() -> vett_core::project::RepoSlug {
    slug("acme/widget")
}

#[tokio::test]
async fn create_makes_a_milestone_with_its_description_and_due_date() {
    let w = world().await;
    let made = w
        .service
        .create(
            &repo(),
            NewMilestone {
                title: "Q1 polish".into(),
                description: "small things".into(),
                due_on: Some(ts("2027-01-31T12:00:00Z")),
            },
        )
        .await
        .unwrap();
    assert_eq!(made.title, "Q1 polish");
    assert_eq!(made.description, "small things");
    assert_eq!(made.due_on, Some(ts("2027-01-31T12:00:00Z")));
    assert_eq!(w.forge.milestones(), vec![made]);
}

#[tokio::test]
async fn with_semver_on_titles_must_be_versions_and_are_written_with_a_v() {
    let w = world().await;
    semver(&w).await;
    let err = w
        .service
        .create(&repo(), new("Q1 polish"))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    assert_eq!(w.forge.milestones(), []);
    let made = w.service.create(&repo(), new("0.5.0")).await.unwrap();
    assert_eq!(made.title, "v0.5.0");
}

#[tokio::test]
async fn without_semver_any_title_but_an_empty_one_goes() {
    let w = world().await;
    let err = w.service.create(&repo(), new("  ")).await.unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    assert_eq!(
        w.service
            .create(&repo(), new(" 0.5.0 "))
            .await
            .unwrap()
            .title,
        "0.5.0"
    );
}

#[tokio::test]
async fn a_title_already_taken_is_a_conflict() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    let err = w.service.create(&repo(), new("v0.4.0")).await.unwrap_err();
    assert!(matches!(err, CoreError::Conflict { .. }), "{err:?}");
}

#[tokio::test]
async fn milestones_are_found_by_title_or_number() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 7, "v0.4.0"));
    assert_eq!(w.service.find(&repo(), "v0.4.0").await.unwrap().number, 7);
    assert_eq!(w.service.find(&repo(), "7").await.unwrap().number, 7);
    assert_eq!(w.service.find(&repo(), "#7").await.unwrap().number, 7);
    let err = w.service.find(&repo(), "v9.9.9").await.unwrap_err();
    assert!(matches!(err, CoreError::NotFound { .. }), "{err:?}");
}

#[tokio::test]
async fn unregistered_repositories_are_not_touched() {
    let w = world().await;
    let err = w
        .service
        .create(&slug("acme/other"), new("v1.0.0"))
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::NotFound { .. }), "{err:?}");
}

#[tokio::test]
async fn edit_changes_only_what_is_given_and_checks_a_new_title() {
    let w = world().await;
    semver(&w).await;
    let mut m = milestone("acme/widget", 1, "v0.4.0");
    m.description = "keep".into();
    m.due_on = Some(ts("2027-01-01T12:00:00Z"));
    w.forge.add_milestone(m);
    let edited = w
        .service
        .edit(
            &repo(),
            "v0.4.0",
            MilestoneEdit {
                due_on: Some(None),
                ..MilestoneEdit::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(edited.description, "keep");
    assert_eq!(edited.due_on, None);
    let err = w
        .service
        .edit(
            &repo(),
            "v0.4.0",
            MilestoneEdit {
                title: Some("later".into()),
                ..MilestoneEdit::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    let err = w
        .service
        .edit(&repo(), "v0.4.0", MilestoneEdit::default())
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
}

#[tokio::test]
async fn show_lists_the_open_issues_and_prs_and_counts_the_high_priority_ones() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    let mut urgent = item_in(ItemKind::Issue, 10, "v0.4.0", true);
    urgent.labels = vec!["P1".into()];
    w.forge.add_item(urgent);
    w.forge.add_item(item_in(ItemKind::Pr, 11, "v0.4.0", true));
    let mut closed_urgent = item_in(ItemKind::Issue, 12, "v0.4.0", false);
    closed_urgent.labels = vec!["P0".into()];
    w.forge.add_item(closed_urgent);
    w.forge
        .add_item(item_in(ItemKind::Issue, 13, "v0.5.0", true));
    let detail = w.service.show(&repo(), "v0.4.0").await.unwrap();
    let mut open: Vec<u64> = detail.open_items.iter().map(|i| i.number).collect();
    open.sort_unstable();
    assert_eq!(open, vec![10, 11]);
    assert_eq!(detail.open_high_priority, 1);
}

#[tokio::test]
async fn close_refuses_while_items_are_open() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    w.forge
        .add_item(item_in(ItemKind::Issue, 10, "v0.4.0", true));
    let err = w
        .service
        .close(&repo(), "v0.4.0", CloseOptions::default())
        .await
        .unwrap_err();
    let CoreError::Conflict { message, hint } = err else {
        panic!("{err:?}")
    };
    assert!(message.contains("1 open"), "{message}");
    assert!(hint.unwrap().contains("--roll-to"));
    assert_eq!(w.forge.milestones()[0].state, MilestoneState::Open);
}

#[tokio::test]
async fn close_with_force_leaves_open_items_where_they_are() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    w.forge
        .add_item(item_in(ItemKind::Issue, 10, "v0.4.0", true));
    let closed = w
        .service
        .close(
            &repo(),
            "v0.4.0",
            CloseOptions {
                force: true,
                ..CloseOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(closed.milestone.state, MilestoneState::Closed);
    assert!(closed.rolled.is_none());
    assert_eq!(w.forge.edits(), []);
}

#[tokio::test]
async fn close_with_roll_to_moves_the_open_items_first() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    w.forge.add_milestone(milestone("acme/widget", 2, "v0.5.0"));
    w.forge
        .add_item(item_in(ItemKind::Issue, 10, "v0.4.0", true));
    w.forge
        .add_item(item_in(ItemKind::Issue, 12, "v0.4.0", false));
    let closed = w
        .service
        .close(
            &repo(),
            "v0.4.0",
            CloseOptions {
                roll_to: Some("v0.5.0".into()),
                ..CloseOptions::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(closed.milestone.state, MilestoneState::Closed);
    let rolled = closed.rolled.unwrap();
    assert_eq!(rolled.items.len(), 1);
    assert_eq!(
        w.forge.edits(),
        vec![ForgeEdit::Milestone {
            repo: repo(),
            kind: ItemKind::Issue,
            number: 10,
            milestone: Some("v0.5.0".into()),
        }]
    );
}

#[tokio::test]
async fn a_closed_milestone_without_open_items_just_closes_and_reopens() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    w.forge
        .add_item(item_in(ItemKind::Issue, 12, "v0.4.0", false));
    let closed = w
        .service
        .close(&repo(), "v0.4.0", CloseOptions::default())
        .await
        .unwrap();
    assert_eq!(closed.milestone.state, MilestoneState::Closed);
    let reopened = w.service.reopen(&repo(), "v0.4.0").await.unwrap();
    assert_eq!(reopened.state, MilestoneState::Open);
}

#[tokio::test]
async fn roll_moves_only_open_items_and_a_dry_run_moves_nothing() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    w.forge.add_milestone(milestone("acme/widget", 2, "v0.5.0"));
    w.forge
        .add_item(item_in(ItemKind::Issue, 10, "v0.4.0", true));
    w.forge.add_item(item_in(ItemKind::Pr, 11, "v0.4.0", true));
    w.forge
        .add_item(item_in(ItemKind::Issue, 12, "v0.4.0", false));
    let plan = w
        .service
        .roll(&repo(), "v0.4.0", "v0.5.0", None, true)
        .await
        .unwrap();
    assert!(!plan.applied);
    let mut planned: Vec<u64> = plan.items.iter().map(|i| i.number).collect();
    planned.sort_unstable();
    assert_eq!(planned, vec![10, 11]);
    assert_eq!(w.forge.edits(), []);

    let done = w
        .service
        .roll(&repo(), "v0.4.0", "v0.5.0", None, false)
        .await
        .unwrap();
    assert!(done.applied);
    let mut moved: Vec<(ItemKind, u64)> = w
        .forge
        .edits()
        .into_iter()
        .map(|e| match e {
            ForgeEdit::Milestone {
                kind,
                number,
                milestone,
                ..
            } => {
                assert_eq!(milestone.as_deref(), Some("v0.5.0"));
                (kind, number)
            }
            other => panic!("{other:?}"),
        })
        .collect();
    moved.sort_by_key(|(_, n)| *n);
    assert_eq!(moved, vec![(ItemKind::Issue, 10), (ItemKind::Pr, 11)]);
    let updates = w
        .publisher
        .events()
        .iter()
        .filter(|e| e.kind == EventKind::ForgeItemUpdated)
        .count();
    assert_eq!(updates, 2);
}

#[tokio::test]
async fn roll_moves_only_the_confirmed_items() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    w.forge.add_milestone(milestone("acme/widget", 2, "v0.5.0"));
    w.forge
        .add_item(item_in(ItemKind::Issue, 10, "v0.4.0", true));
    // Added after the confirmation was shown: not moved.
    w.forge
        .add_item(item_in(ItemKind::Issue, 14, "v0.4.0", true));
    let done = w
        .service
        .roll(&repo(), "v0.4.0", "v0.5.0", Some(vec![10]), false)
        .await
        .unwrap();
    assert_eq!(done.items.len(), 1);
    assert_eq!(w.forge.edits().len(), 1);
}

#[tokio::test]
async fn roll_needs_an_open_target_other_than_the_source() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    let mut done = milestone("acme/widget", 2, "v0.3.0");
    done.state = MilestoneState::Closed;
    w.forge.add_milestone(done);
    for to in ["v0.4.0", "v0.3.0"] {
        let err = w
            .service
            .roll(&repo(), "v0.4.0", to, None, false)
            .await
            .unwrap_err();
        assert!(matches!(err, CoreError::Invalid { .. }), "{to}: {err:?}");
    }
}

#[tokio::test]
async fn next_proposes_the_version_after_the_latest_open_or_closed_one() {
    let w = world().await;
    let mut old = milestone("acme/widget", 1, "v0.9.0");
    old.state = MilestoneState::Closed;
    w.forge.add_milestone(old);
    w.forge
        .add_milestone(milestone("acme/widget", 2, "v0.10.0"));
    w.forge
        .add_milestone(milestone("acme/widget", 3, "backlog"));
    let r = repo();
    let next = |b| w.service.next_version(&r, b);
    assert_eq!(next(Bump::Minor).await.unwrap().to_string(), "v0.11.0");
    assert_eq!(next(Bump::Patch).await.unwrap().to_string(), "v0.10.1");
    assert_eq!(next(Bump::Major).await.unwrap().to_string(), "v1.0.0");
}

#[tokio::test]
async fn delete_removes_the_milestone() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    let gone = w.service.delete(&repo(), "v0.4.0").await.unwrap();
    assert_eq!(gone.number, 1);
    assert_eq!(w.forge.milestones(), []);
}

#[tokio::test]
async fn the_release_brief_keeps_prs_assigned_to_the_milestone_directly() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    w.forge
        .add_item(item_in(ItemKind::Issue, 10, "v0.4.0", false));
    let mut merged = item_in(ItemKind::Pr, 11, "v0.4.0", false);
    merged.state = ItemState::Merged;
    w.forge.add_item(merged);
    // Closed without merging, and still open: neither is in the notes.
    w.forge.add_item(item_in(ItemKind::Pr, 12, "v0.4.0", false));
    w.forge.add_item(item_in(ItemKind::Pr, 13, "v0.4.0", true));
    let (_, brief) = w.service.release_brief(&repo(), "v0.4.0").await.unwrap();
    let issues: Vec<u64> = brief.issues.iter().map(|i| i.number).collect();
    let prs: Vec<u64> = brief.pull_requests.iter().map(|p| p.number).collect();
    assert_eq!(issues, [10]);
    assert_eq!(prs, [11]);
}

#[tokio::test]
async fn a_draft_release_is_tagged_with_the_milestone_title() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    let made = w
        .service
        .draft_release(&repo(), "1", "  ", "## Fixes\n- a\n")
        .await
        .unwrap();
    assert_eq!(made.tag, "v0.4.0");
    assert!(made.draft);
    let releases = w.forge.releases();
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].0, repo());
    assert_eq!(releases[0].1.tag, "v0.4.0");
    assert_eq!(releases[0].1.name, "v0.4.0");
    assert_eq!(releases[0].1.body, "## Fixes\n- a\n");
}

#[tokio::test]
async fn empty_notes_make_no_release() {
    let w = world().await;
    w.forge.add_milestone(milestone("acme/widget", 1, "v0.4.0"));
    let err = w
        .service
        .draft_release(&repo(), "v0.4.0", "v0.4.0", " \n")
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    assert_eq!(w.forge.releases(), []);
}
