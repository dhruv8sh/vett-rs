//! A custom tab and its base tab (or two custom tabs of one base view) share the view's
//! state structs; these prove none of the per-tab state leaks between them.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vett_api::flow::{FlowRule, TabBaseView, TabSpec};
use vett_api::{ItemStateDto, ListDto, PullRequestDto};

use crate::app::{App, ViewId, step};
use crate::msg::{Loaded, Msg};

fn key(c: char) -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
}

fn shift(c: char) -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT))
}

fn spec(id: &str, base: TabBaseView, projects: &[&str], rules: &[(&str, &str)]) -> TabSpec {
    TabSpec {
        id: id.into(),
        title: id.into(),
        position: None,
        base_view: base,
        projects: projects.iter().map(|s| (*s).to_string()).collect(),
        query: String::new(),
        rules: rules
            .iter()
            .map(|(name, query)| FlowRule {
                name: (*name).into(),
                query: (*query).into(),
                action: None,
                prompt: None,
            })
            .collect(),
        shortcut: None,
        hidden: false,
    }
}

fn app_with(specs: Vec<TabSpec>) -> (App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::testutil::app();
    app.tabs_path = Some(dir.path().join("tabs.json"));
    for s in specs {
        app.tab_config.upsert(s).unwrap();
    }
    (app, dir)
}

fn pr(number: u64, draft: bool) -> PullRequestDto {
    PullRequestDto {
        repo: "dhruv8sh/vett-rs".into(),
        number,
        title: format!("PR #{number}"),
        author: "alice".into(),
        state: ItemStateDto::Open,
        draft,
        url: format!("https://github.com/dhruv8sh/vett-rs/pull/{number}"),
        head_ref: format!("feat/{number}"),
        base_ref: "main".into(),
        milestone: None,
        labels: Vec::new(),
        updated_at: "2026-12-17T00:00:00Z".into(),
        board_status: None,
        review_status: None,
        mergeable: "mergeable".into(),
        ci_status: None,
        unresolved_threads: None,
    }
}

fn load_prs(app: &mut App, drafts: &[bool]) {
    let items = drafts
        .iter()
        .enumerate()
        .map(|(i, d)| pr(i as u64 + 1, *d))
        .collect();
    step(
        app,
        Msg::Loaded(Loaded::MyPrs(ListDto {
            items,
            warnings: Vec::new(),
        })),
    );
}

#[test]
fn cursor_and_checks_are_per_tab() {
    let (mut app, _dir) = app_with(vec![spec("alpha", TabBaseView::Prs, &[], &[])]);
    app.select_builtin_view(ViewId::Prs);
    load_prs(&mut app, &[false, false, false]);
    step(&mut app, key('j'));
    step(&mut app, key('j'));
    assert_eq!(app.prs.sel.cursor(), 2);

    assert!(app.select_tab_id("alpha"));
    assert_eq!(app.prs.sel.cursor(), 0, "the custom tab starts at the top");
    step(&mut app, key('j'));
    assert_eq!(app.prs.sel.cursor(), 1);

    app.select_builtin_view(ViewId::Prs);
    assert_eq!(app.prs.sel.cursor(), 2, "the built-in tab kept its cursor");
    assert!(app.select_tab_id("alpha"));
    assert_eq!(app.prs.sel.cursor(), 1);
}

#[test]
fn a_restored_cursor_is_never_past_the_end() {
    let (mut app, _dir) = app_with(vec![spec("alpha", TabBaseView::Prs, &[], &[])]);
    app.select_builtin_view(ViewId::Prs);
    load_prs(&mut app, &[false, false, false]);
    step(&mut app, key('G'));
    assert_eq!(app.prs.sel.cursor(), 2);
    assert!(app.select_tab_id("alpha"));
    // The data shrinks while the built-in tab is away.
    load_prs(&mut app, &[false]);
    app.select_builtin_view(ViewId::Prs);
    assert_eq!(app.prs.sel.cursor(), 0);
}

#[test]
fn worktrees_idle_only_is_per_tab() {
    let (mut app, _dir) = app_with(vec![spec("wt", TabBaseView::Worktrees, &[], &[])]);
    app.select_builtin_view(ViewId::Worktrees);
    assert!(app.select_tab_id("wt"));
    step(&mut app, key('i'));
    assert!(app.worktrees.idle_only);
    app.select_builtin_view(ViewId::Worktrees);
    assert!(!app.worktrees.idle_only, "built-in must not inherit");
    assert!(app.select_tab_id("wt"));
    assert!(app.worktrees.idle_only);
}

#[test]
fn reviews_focus_log_and_checks_are_per_tab() {
    use crate::views::reviews::Pane;
    let (mut app, _dir) = app_with(vec![spec("rv", TabBaseView::Reviews, &[], &[])]);
    app.select_builtin_view(ViewId::Reviews);
    assert!(app.select_tab_id("rv"));
    app.reviews.focus = Pane::Runs;
    app.reviews.log_open = true;
    app.reviews.runs.toggle("rev00001");
    app.select_builtin_view(ViewId::Reviews);
    assert_eq!(app.reviews.focus, Pane::Requests);
    assert!(!app.reviews.log_open);
    assert!(
        app.reviews.runs.checked().next().is_none(),
        "checks must not leak"
    );
    assert!(app.select_tab_id("rv"));
    assert_eq!(app.reviews.focus, Pane::Runs);
    assert!(app.reviews.log_open);
    assert_eq!(app.reviews.runs.checked().count(), 1);
}

#[test]
fn the_draft_editor_stays_with_its_tab() {
    let (mut app, _dir) = app_with(vec![spec("rv", TabBaseView::Reviews, &[], &[])]);
    app.select_builtin_view(ViewId::Reviews);
    step(&mut app, shift('J'));
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
    );
    assert!(app.reviews.editor.is_some(), "{:?}", app.status);
    assert!(app.select_tab_id("rv"));
    assert!(
        app.reviews.editor.is_none(),
        "the editor is the built-in tab's"
    );
    app.select_builtin_view(ViewId::Reviews);
    assert!(app.reviews.editor.is_some());
}

#[test]
fn the_active_rule_is_per_tab_and_reset_by_keyboard_switches() {
    let (mut app, _dir) = app_with(vec![spec(
        "alpha",
        TabBaseView::Prs,
        &[],
        &[("drafts", "is:draft"), ("rest", "")],
    )]);
    app.select_builtin_view(ViewId::Prs);
    assert!(app.select_tab_id("alpha"));
    app.active_rule = Some(1);
    // Tab / BackTab / digits all go through the same switch.
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
    );
    assert_ne!(app.active_tab.as_deref(), Some("alpha"));
    assert_eq!(app.active_rule, None);
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::NONE)),
    );
    assert_eq!(app.active_tab.as_deref(), Some("alpha"));
    assert_eq!(app.active_rule, Some(1), "restored with its tab");
}

#[test]
fn the_active_rule_narrows_the_tab_rows() {
    let (mut app, _dir) = app_with(vec![spec(
        "alpha",
        TabBaseView::Prs,
        &[],
        &[("drafts", "is:draft")],
    )]);
    load_prs(&mut app, &[true, false, true]);
    assert!(app.select_tab_id("alpha"));
    assert_eq!(crate::views::prs::entries(&app).len(), 2);
    app.active_rule = Some(0);
    assert_eq!(crate::views::prs::entries(&app).len(), 2);
    app.active_rule = Some(7);
    assert_eq!(crate::views::prs::entries(&app).len(), 0);
}

#[test]
fn graph_query_is_per_tab_and_a_change_refetches() {
    let (mut app, _dir) = app_with(vec![spec("gr", TabBaseView::Graph, &[], &[])]);
    app.select_builtin_view(ViewId::Graph);
    app.graph.query = "milestone:v1".into();
    assert!(app.select_tab_id("gr"));
    assert_eq!(app.graph.query, "", "the custom tab starts with no query");
    assert!(
        app.data.issue_graph.is_none(),
        "no graph of the other query"
    );
    app.graph.query = "label:bug".into();
    app.select_builtin_view(ViewId::Graph);
    assert_eq!(app.graph.query, "milestone:v1");
    assert!(app.select_tab_id("gr"));
    assert_eq!(app.graph.query, "label:bug");
}

#[test]
fn a_milestones_drill_in_stays_with_its_tab() {
    use crate::views::milestones::OpenMilestone;
    let (mut app, _dir) = app_with(vec![spec("ms", TabBaseView::Milestones, &[], &[])]);
    app.select_builtin_view(ViewId::Milestones);
    assert!(app.select_tab_id("ms"));
    app.milestones.open = Some(OpenMilestone {
        repo: "o/r".into(),
        number: 1,
        title: "v1".into(),
        url: String::new(),
        items: None,
        sel: crate::widgets::ListSelection::default(),
        filter: crate::widgets::Filter::default(),
        loading: false,
        fetched_at: None,
        stale: false,
    });
    app.select_builtin_view(ViewId::Milestones);
    assert!(app.milestones.open.is_none());
    assert!(app.select_tab_id("ms"));
    assert!(app.milestones.open.is_some());
}

#[test]
fn settings_section_is_per_tab() {
    let (mut app, _dir) = app_with(vec![spec("st", TabBaseView::Settings, &[], &[])]);
    app.select_builtin_view(ViewId::Settings);
    assert!(app.select_tab_id("st"));
    app.settings.section = 2;
    app.select_builtin_view(ViewId::Settings);
    assert_eq!(app.settings.section, 0);
    assert!(app.select_tab_id("st"));
    assert_eq!(app.settings.section, 2);
}

#[test]
fn a_tabs_project_scope_only_applies_to_its_own_view() {
    let (mut app, _dir) = app_with(vec![spec("wt", TabBaseView::Worktrees, &["nope"], &[])]);
    app.select_builtin_view(ViewId::Prs);
    load_prs(&mut app, &[false, false, false]);
    step(&mut app, key('j'));
    step(&mut app, key('j'));
    assert!(app.select_tab_id("wt"));
    // The Worktrees tab is scoped to a project nothing belongs to ...
    assert!(!app.matches_repo(ViewId::Worktrees, "dhruv8sh/vett-rs"));
    assert!(!app.matches_project_name(ViewId::Worktrees, Some("vett")));
    // ... which must not touch what the hidden views compute.
    assert!(app.matches_repo(ViewId::Prs, "dhruv8sh/vett-rs"));
    assert!(app.matches_project_name(ViewId::Builds, Some("vett")));
    assert_eq!(crate::views::prs::entries(&app).len(), 3);
    app.select_builtin_view(ViewId::Prs);
    assert_eq!(app.prs.sel.cursor(), 2, "the PR cursor did not move");
}

#[test]
fn the_gui_textbox_query_narrows_the_one_list_the_cursor_indexes() {
    let mut app = crate::testutil::app();
    app.select_builtin_view(ViewId::Prs);
    load_prs(&mut app, &[false, true, false, true]);
    step(&mut app, key('j'));
    assert_eq!(crate::views::prs::entries(&app).len(), 4);

    app.host_queries.insert("prs", "is:draft".into());
    crate::views::refollow(&mut app);
    let list = crate::views::prs::entries(&app);
    assert_eq!(list.len(), 2, "only drafts");
    let at = app.prs.sel.selected(list.len()).expect("a row");
    assert!(list[at].draft, "the cursor row is a shown row");

    // Moving walks the shown rows only.
    step(&mut app, key('j'));
    let list = crate::views::prs::entries(&app);
    let at = app.prs.sel.selected(list.len()).expect("a row");
    assert!(list[at].draft);
    assert_eq!(list[at].number, 4);
}

#[test]
fn the_host_query_sort_orders_the_list_and_a_hidden_row_is_not_selectable() {
    let mut app = crate::testutil::app();
    app.select_builtin_view(ViewId::Prs);
    load_prs(&mut app, &[false, false, false]);
    app.host_queries.insert("prs", "sort:number-desc".into());
    let numbers: Vec<u64> = crate::views::prs::entries(&app)
        .iter()
        .map(|p| p.number)
        .collect();
    assert_eq!(numbers, [3, 2, 1]);
    app.host_queries
        .insert("prs", "title:\"nothing\" no:title".into());
    assert_eq!(crate::views::prs::entries(&app).len(), 0);
}

#[test]
fn a_replaced_transient_tab_leaves_no_saved_state() {
    let (mut app, _dir) = app_with(Vec::new());
    app.open_transient_tab(spec("t1", TabBaseView::Prs, &[], &[]));
    app.prs.filter.set_text("draft:true");
    app.open_transient_tab(spec("t2", TabBaseView::Prs, &[], &[]));
    assert!(!app.tab_view_state.contains_key("t1"));
    app.select_builtin_view(ViewId::Prs);
    assert!(app.tab_view_state.contains_key("t2"));
    app.transient_tab = None;
    app.normalize_active_tab();
    assert!(!app.tab_view_state.contains_key("t2"));
}
