//! Project views: choosing boards, listing table views, and a view's items (filtered by
//! GitHub, sorted here).

use std::collections::HashMap;
use std::sync::Arc;

use vett_core::error::{PortError, PortErrorKind};
use vett_core::forge::{BoardRef, BoardStatus, ItemState, LinkedPr};
use vett_core::ports::Store;
use vett_core::project_view::{
    ContentKind, FieldDef, FieldKind, FieldValue, ProjectEntry, ProjectSnapshot, SortDirection,
    SortField, ViewLayout,
};
use vett_core::services::forge_query::Scope;
use vett_core::services::project_views::{BoardViews, ProjectViewsService};
use vett_testkit::builders::{project, project_entry, slug, view};
use vett_testkit::fakes::{FakeForge, FixedClock, MemStore};

struct World {
    forge: Arc<FakeForge>,
    clock: Arc<FixedClock>,
    service: ProjectViewsService,
}

async fn world() -> World {
    let store = Arc::new(MemStore::default());
    let forge = Arc::new(FakeForge::with_user("me"));
    let clock = Arc::new(FixedClock::at("2026-12-03T12:00:00Z"));
    store
        .insert_project(&project(1, "widget", "/src/widget", "acme/widget"))
        .await
        .unwrap();
    let service = ProjectViewsService::new(store, forge.clone(), clock.clone());
    World {
        forge,
        clock,
        service,
    }
}

fn select(name: &str, color: &str) -> FieldValue {
    FieldValue::SingleSelect {
        name: name.into(),
        color: color.into(),
    }
}

fn select_def(name: &str, options: &[&str]) -> FieldDef {
    FieldDef {
        name: name.into(),
        kind: FieldKind::SingleSelect {
            options: options.iter().map(|o| (*o).to_string()).collect(),
        },
    }
}

fn snapshot(entries: Vec<ProjectEntry>) -> ProjectSnapshot {
    ProjectSnapshot {
        number: 7,
        title: "Roadmap".into(),
        fields: vec![
            select_def("Status", &["Todo", "Done"]),
            select_def("Priority", &["P0", "P1"]),
            select_def("Urgency", &["High", "Low"]),
        ],
        entries,
    }
}

fn issue(number: u64, labels: &[&str]) -> ProjectEntry {
    let mut e = project_entry("acme/widget", ContentKind::Issue, number);
    e.labels = labels.iter().map(|l| (*l).to_string()).collect();
    e
}

/// Board 7 with one table view (number 1) with `filter`, sorted by Priority ascending.
fn bug_view(w: &World, filter: &str) {
    let mut v = view(1, "Bugs", ViewLayout::Table, Some(filter));
    v.sort = vec![SortField {
        field: "Priority".into(),
        direction: SortDirection::Asc,
    }];
    w.forge.add_views("acme/widget", 7, vec![v]);
}

#[tokio::test]
async fn lists_table_views_of_configured_board() {
    let w = world().await;
    w.forge.add_board("acme/widget", 7, "Roadmap", &["Todo"]);
    w.forge.add_views(
        "acme/widget",
        7,
        vec![
            view(1, "Bugs", ViewLayout::Table, None),
            view(2, "Kanban", ViewLayout::Board, None),
            view(3, "Plan", ViewLayout::Roadmap, None),
        ],
    );
    let service = w
        .service
        .with_board_prefs(HashMap::from([(slug("acme/widget"), BoardRef::Number(7))]));
    let listing = service.views(Scope::All).await.unwrap();
    assert_eq!(
        listing.items,
        [BoardViews {
            repo: slug("acme/widget"),
            board: 7,
            title: "Roadmap".into(),
            views: vec![view(1, "Bugs", ViewLayout::Table, None)],
        }]
    );
    assert_eq!(listing.warnings.len(), 0);
}

#[tokio::test]
async fn falls_back_to_linked_boards() {
    let w = world().await;
    w.forge.link_board("acme/widget", 3, "A");
    w.forge.link_board("acme/widget", 4, "B");
    w.forge.add_views(
        "acme/widget",
        3,
        vec![view(1, "a", ViewLayout::Table, None)],
    );
    w.forge.add_views(
        "acme/widget",
        4,
        vec![view(1, "b", ViewLayout::Table, None)],
    );
    let listing = w.service.views(Scope::All).await.unwrap();
    let got: Vec<(u64, &str, &str)> = listing
        .items
        .iter()
        .map(|b| (b.board, b.title.as_str(), b.views[0].name.as_str()))
        .collect();
    assert_eq!(got, [(3, "A", "a"), (4, "B", "b")]);
}

#[tokio::test]
async fn view_failure_is_a_board_warning() {
    let w = world().await;
    w.forge.link_board("acme/widget", 3, "A");
    w.forge.fail_views(
        "acme/widget",
        PortError::new(PortErrorKind::Unavailable, "down"),
    );
    let listing = w.service.views(Scope::All).await.unwrap();
    assert_eq!(listing.items.len(), 0);
    assert_eq!(listing.warnings[0].repo, slug("acme/widget"));
    assert!(listing.warnings[0].board);
    let hint = listing.warnings[0].error.hint.as_deref().unwrap();
    assert!(hint.contains("gh auth refresh -s project"), "{hint}");
}

#[tokio::test]
async fn one_failing_board_leaves_the_others() {
    let w = world().await;
    w.forge.link_board("acme/widget", 3, "A");
    w.forge.link_board("acme/widget", 4, "B");
    w.forge.add_views(
        "acme/widget",
        4,
        vec![view(1, "b", ViewLayout::Table, None)],
    );
    w.forge.fail_board_views(
        "acme/widget",
        3,
        PortError::new(PortErrorKind::Unavailable, "down"),
    );
    let listing = w.service.views(Scope::All).await.unwrap();
    assert_eq!(listing.items.len(), 1);
    assert_eq!(listing.items[0].board, 4);
    assert_eq!(listing.warnings.len(), 1);
    assert!(listing.warnings[0].board);
}

#[tokio::test]
async fn view_items_passes_filter_sorts_and_maps() {
    let w = world().await;
    let mut one = issue(1, &["bug"]);
    one.fields.insert("Priority".into(), select("P1", "RED"));
    one.fields.insert("Status".into(), select("Todo", "GRAY"));
    one.assignees = vec!["ann".into(), "bob".into()];
    let mut two = issue(2, &["bug"]);
    two.fields.insert("Priority".into(), select("P0", "RED"));
    two.author = "rep".into();
    two.linked_prs = vec![LinkedPr {
        number: 30,
        title: "fix".into(),
        author: "dev".into(),
        state: ItemState::Open,
        url: String::new(),
        base_ref: String::new(),
        board_status: None,
    }];
    let mut pr = project_entry("acme/widget", ContentKind::Pr, 4);
    pr.labels = vec!["bug".into()];
    let mut draft = project_entry("acme/widget", ContentKind::Draft, 0);
    draft.repo = None;
    draft.labels = vec!["bug".into()];
    w.forge
        .set_snapshot("acme/widget", snapshot(vec![one, two, pr, draft]));
    bug_view(&w, "label:bug");
    let got = w
        .service
        .view_items(&slug("acme/widget"), 7, 1, false)
        .await
        .unwrap();
    assert_eq!(w.forge.snapshot_filters(), [Some("label:bug".to_string())]);
    let numbers: Vec<u64> = got.items.iter().map(|i| i.number).collect();
    assert_eq!(numbers, [2, 1], "issues only, sorted by Priority");
    let row1 = &got.items[1];
    assert_eq!(row1.who, "ann +1");
    assert_eq!(
        row1.status,
        Some(BoardStatus {
            project: "Roadmap".into(),
            name: "Todo".into(),
            color: "GRAY".into(),
        })
    );
    assert_eq!(
        row1.priority,
        Some(BoardStatus {
            project: "Roadmap".into(),
            name: "P1".into(),
            color: "RED".into(),
        })
    );
    let row2 = &got.items[0];
    assert_eq!(row2.who, "rep");
    assert_eq!(row2.linked_prs, [30]);
}

#[tokio::test]
async fn view_items_carry_a_same_repository_parent_and_blockers() {
    let w = world().await;
    let mut one = issue(1, &[]);
    one.parent = Some("acme/widget#5".into());
    one.blocked_by = vec![8];
    let mut two = issue(2, &[]);
    two.parent = Some("acme/other#5".into());
    w.forge
        .set_snapshot("acme/widget", snapshot(vec![one, two]));
    w.forge.add_views(
        "acme/widget",
        7,
        vec![view(1, "All", ViewLayout::Table, None)],
    );
    let got = w
        .service
        .view_items(&slug("acme/widget"), 7, 1, false)
        .await
        .unwrap();
    let row = |n: u64| got.items.iter().find(|i| i.number == n).unwrap();
    assert_eq!(
        (row(1).parent, row(1).blocked_by.clone()),
        (Some(5), vec![8])
    );
    assert_eq!(
        row(2).parent,
        None,
        "a parent in another repository is not editable here"
    );
}

#[tokio::test]
async fn github_syntax_is_passed_through_and_blank_filter_is_none() {
    let w = world().await;
    w.forge
        .set_snapshot("acme/widget", snapshot(vec![issue(1, &[])]));
    let or = "parent-issue:a/b#1 Or parent-issue:a/c#2";
    w.forge.add_views(
        "acme/widget",
        7,
        vec![
            view(1, "Or", ViewLayout::Table, Some(or)),
            view(2, "Blank", ViewLayout::Table, Some("  ")),
            view(3, "None", ViewLayout::Table, None),
        ],
    );
    let repo = slug("acme/widget");
    for v in [1, 2, 3] {
        let got = w.service.view_items(&repo, 7, v, false).await.unwrap();
        assert_eq!(got.items.len(), 1);
    }
    assert_eq!(w.forge.snapshot_filters(), [Some(or.to_string()), None]);
}

#[tokio::test]
async fn cache_is_per_view_filter() {
    let w = world().await;
    w.forge
        .set_snapshot("acme/widget", snapshot(vec![issue(1, &[])]));
    w.forge.add_views(
        "acme/widget",
        7,
        vec![
            view(1, "Bugs", ViewLayout::Table, Some("label:bug")),
            view(2, "Mine", ViewLayout::Table, Some("assignee:@me")),
        ],
    );
    let repo = slug("acme/widget");
    w.service.view_items(&repo, 7, 1, false).await.unwrap();
    w.service.view_items(&repo, 7, 2, false).await.unwrap();
    w.service.view_items(&repo, 7, 1, false).await.unwrap();
    w.service.view_items(&repo, 7, 2, false).await.unwrap();
    assert_eq!(
        w.forge.snapshot_filters(),
        [Some("label:bug".into()), Some("assignee:@me".into())]
    );
}

#[tokio::test]
async fn priority_field_is_configurable() {
    let w = world().await;
    let mut one = issue(1, &["bug"]);
    one.fields.insert("Urgency".into(), select("High", "RED"));
    w.forge.set_snapshot("acme/widget", snapshot(vec![one]));
    bug_view(&w, "label:bug");
    let service = w
        .service
        .with_priority_fields(HashMap::from([(slug("acme/widget"), "Urgency".into())]));
    let got = service
        .view_items(&slug("acme/widget"), 7, 1, false)
        .await
        .unwrap();
    assert_eq!(got.items[0].priority.as_ref().unwrap().name, "High");
}

#[tokio::test]
async fn snapshot_is_cached_until_refresh_or_ttl() {
    let w = world().await;
    w.forge
        .set_snapshot("acme/widget", snapshot(vec![issue(1, &["bug"])]));
    bug_view(&w, "label:bug");
    let repo = slug("acme/widget");
    w.service.view_items(&repo, 7, 1, false).await.unwrap();
    w.service.view_items(&repo, 7, 1, false).await.unwrap();
    assert_eq!(w.forge.snapshot_calls(), 1);
    w.service.view_items(&repo, 7, 1, true).await.unwrap();
    assert_eq!(w.forge.snapshot_calls(), 2);
    w.clock.advance_secs(31);
    w.service.view_items(&repo, 7, 1, false).await.unwrap();
    assert_eq!(w.forge.snapshot_calls(), 3);
}

#[tokio::test]
async fn unregistered_repo_is_not_found() {
    let w = world().await;
    let err = w
        .service
        .view_items(&slug("acme/other"), 7, 1, false)
        .await
        .unwrap_err();
    assert!(matches!(err, vett_core::error::CoreError::NotFound { .. }));
}
