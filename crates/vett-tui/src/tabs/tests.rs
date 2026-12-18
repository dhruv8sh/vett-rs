use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vett_api::flow::{FlowAction, FlowRule, TabBaseView, TabConfigFile, TabSpec};
use vett_api::{ItemStateDto, ListDto, PullRequestDto, ReviewStatusDto};
use vett_client::TraceTap;

use super::*;
use crate::app::{App, ViewId, step};
use crate::msg::{Loaded, Msg};

fn key(c: char) -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
}

fn enter() -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
}

fn pr(number: u64, mergeable: &str, review: &str, threads: u32) -> PullRequestDto {
    PullRequestDto {
        repo: "dhruv8sh/vett-rs".into(),
        number,
        title: format!("PR #{number}"),
        author: "alice".into(),
        state: ItemStateDto::Open,
        draft: false,
        url: format!("https://github.com/dhruv8sh/vett-rs/pull/{number}"),
        head_ref: format!("feat/{number}"),
        base_ref: "main".into(),
        milestone: None,
        labels: Vec::new(),
        updated_at: "2026-12-17T00:00:00Z".into(),
        board_status: None,
        review_status: Some(ReviewStatusDto {
            status: review.into(),
            comments: 0,
            changes_requested_by: Vec::new(),
            approved_by: Vec::new(),
            pending_from: Vec::new(),
        }),
        mergeable: mergeable.into(),
        ci_status: None,
        unresolved_threads: Some(threads),
    }
}

#[test]
fn resolve_tabs_orders_custom_and_hides_builtins() {
    let mut cfg = TabConfigFile {
        hide_builtins: vec![TabBaseView::Graph],
        ..TabConfigFile::default()
    };
    cfg.upsert(TabSpec {
        id: "pr-prep".into(),
        title: "PR Prep".into(),
        position: Some(1),
        base_view: TabBaseView::Prs,
        projects: Vec::new(),
        query: String::new(),
        rules: Vec::new(),
        shortcut: None,
        hidden: false,
    })
    .unwrap();

    let tabs = resolve_tabs(&cfg, None);
    assert_eq!(tabs[0].id, "dashboard");
    assert_eq!(tabs[1].id, "pr-prep");
    assert!(tabs[1].is_custom());
    assert!(!tabs.iter().any(|t| t.id == "graph"));
}

#[test]
fn custom_tab_filters_prs_and_carries_rule_prompt() {
    let mut app = crate::testutil::app();
    step(
        &mut app,
        Msg::Loaded(Loaded::MyPrs(ListDto {
            items: vec![
                pr(1, "conflicting", "none", 0),
                pr(2, "mergeable", "changes_requested", 1),
                pr(3, "mergeable", "approved", 0),
            ],
            warnings: Vec::new(),
        })),
    );
    app.tab_config
        .upsert(TabSpec {
            id: "pr-prep".into(),
            title: "PR Prep".into(),
            position: Some(1),
            base_view: TabBaseView::Prs,
            projects: Vec::new(),
            query: String::new(),
            rules: vec![
                FlowRule {
                    name: "Conflicts".into(),
                    query: "is:conflicting".into(),
                    action: Some(FlowAction::Launch),
                    prompt: Some("Resolve merge conflicts first.".into()),
                },
                FlowRule {
                    name: "Changes".into(),
                    query: "review:changes_requested".into(),
                    action: Some(FlowAction::Launch),
                    prompt: Some("Address requested changes.".into()),
                },
            ],
            shortcut: None,
            hidden: false,
        })
        .unwrap();

    assert!(app.select_tab_id("pr-prep"));
    let shown = crate::views::prs::entries(&app);
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[0].number, 1);
    assert_eq!(shown[1].number, 2);

    // Launching PR #1 from this custom tab should include the rule prompt.
    step(&mut app, key('l'));
    let Some(crate::app::Modal::NewTask(form)) = app.modal else {
        panic!("expected NewTask modal, got {:?}", app.modal);
    };
    assert!(
        form.prompt
            .as_deref()
            .is_some_and(|p| p.contains("Resolve merge conflicts first."))
    );
}

#[test]
fn save_tab_condition_picker_scope_and_capture_bundle_work_end_to_end() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::testutil::app();
    app.tabs_path = Some(dir.path().join("tabs.json"));
    app.captures_dir = Some(dir.path().join("captures"));
    app.trace = Some(TraceTap::new(64));
    app.focused_projects = vec!["proj-1".into()];

    // 1. Go to PRs (`3`) and press `T`: opens interactive condition picker.
    step(&mut app, key('3'));
    step(&mut app, key('T'));
    assert!(matches!(
        app.modal,
        Some(crate::app::Modal::TabQueryPicker { .. })
    ));

    // Toggle 1st condition (`is:conflicting`) and 2nd (`review:changes_requested`), then Enter.
    step(&mut app, key(' '));
    step(&mut app, key('j'));
    step(&mut app, key(' '));
    step(&mut app, enter());

    let Some(crate::app::Modal::SaveTabForm(ref form)) = app.modal else {
        panic!("expected SaveTabForm after picker, got {:?}", app.modal);
    };
    assert_eq!(form.scope, TabScope::Focused);
    assert_eq!(
        form.query.value(),
        "is:conflicting OR review:changes_requested"
    );

    // Type title `PR Attention`, tab to Position -> `3`, tab to Scope -> `1` selects `general`.
    for ch in "PR Attention".chars() {
        step(&mut app, key(ch));
    }
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
    );
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
    );
    step(&mut app, key('3'));
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
    );
    let form_screen = crate::capture::render_screen_text(&app, 120, 24);
    assert!(form_screen.contains("( ) general"), "{form_screen}");
    assert!(form_screen.contains("(●) focused"), "{form_screen}");
    assert!(form_screen.contains("( ) pick repos…"), "{form_screen}");
    step(&mut app, key('1'));
    step(&mut app, enter());

    assert_eq!(app.active_tab.as_deref(), Some("pr-attention"));
    let saved = app
        .tab_config
        .tabs
        .iter()
        .find(|t| t.id == "pr-attention")
        .unwrap();
    assert!(
        saved.projects.is_empty(),
        "general tab should have empty projects"
    );
    assert_eq!(saved.position, Some(3));
    assert!(dir.path().join("tabs.json").is_file());

    // 2. Verify dynamic runtime numbers: `4 *PR Attention` and `5 Builds` (no duplicates);
    // pressing `5` goes to `Builds`, and pressing `4` goes back to `pr-attention`.
    let screen = crate::capture::render_screen_text(&app, 120, 24);
    assert!(screen.contains("4 *PR Attention"), "{screen}");
    assert!(screen.contains("5 Builds"), "{screen}");

    step(&mut app, key('5'));
    assert_eq!(app.view, ViewId::Builds);
    assert!(app.active_tab.is_none());

    step(&mut app, key('4'));
    assert_eq!(app.active_tab.as_deref(), Some("pr-attention"));
    assert_eq!(app.view, ViewId::Prs);

    assert_rename_and_delete(&mut app, dir.path());
}

fn assert_rename_and_delete(app: &mut App, dir: &std::path::Path) {
    // 3. Edit/rename the custom tab with `E`: `PR Attention` -> `Urgent PRs`,
    // verify Scope shows 3 options + readable repo labels (never raw project UUIDs).
    step(
        app,
        Msg::Loaded(Loaded::Projects(vec![vett_api::ProjectDto {
            id: "uuid-raw-123".into(),
            name: "vett-rs".into(),
            repo: "dhruv8sh/vett-rs".into(),
            root: "/tmp/vett-rs".into(),
            default_branch: "main".into(),
            registered_at: "2026-12-17T00:00:00Z".into(),
        }])),
    );
    // Even if a legacy `tabs.json` stored raw UUIDs, pressing `E` resolves them to repo labels.
    if let Some(t) = app
        .tab_config
        .tabs
        .iter_mut()
        .find(|t| t.id == "pr-attention")
    {
        t.projects = vec!["uuid-raw-123".into()];
    }
    step(app, key('E'));
    let legacy_screen = crate::capture::render_screen_text(app, 120, 24);
    assert!(
        legacy_screen.contains("dhruv8sh/vett-rs"),
        "{legacy_screen}"
    );
    assert!(!legacy_screen.contains("uuid-raw-123"), "{legacy_screen}");
    assert!(matches!(
        app.modal,
        Some(crate::app::Modal::SaveTabForm(ref f))
            if f.editing_id.as_deref() == Some("pr-attention")
    ));
    step(
        app,
        Msg::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
    );
    for ch in "Urgent PRs".chars() {
        step(app, key(ch));
    }
    // Jump to Scope, pick a repo via `p`, confirm with Enter, then save.
    step(
        app,
        Msg::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
    );
    step(
        app,
        Msg::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
    );
    step(app, key('p'));
    assert!(matches!(
        app.modal,
        Some(crate::app::Modal::TabRepoPicker { .. })
    ));
    step(app, key('c'));
    step(app, key(' '));
    step(app, enter());
    let modal_screen = crate::capture::render_screen_text(app, 120, 24);
    assert!(modal_screen.contains("(●) pick repos…"), "{modal_screen}");
    assert!(modal_screen.contains("dhruv8sh/vett-rs"), "{modal_screen}");
    assert!(!modal_screen.contains("uuid-raw-123"), "{modal_screen}");
    step(app, enter());
    assert_eq!(app.active_tab.as_deref(), Some("urgent-prs"));
    assert!(!app.tab_config.tabs.iter().any(|t| t.id == "pr-attention"));

    // Press E again and verify Scope shows `dhruv8sh/vett-rs` + the 3 options cleanly (no UUID).
    step(app, key('E'));
    let edit_screen = crate::capture::render_screen_text(app, 120, 24);
    assert!(edit_screen.contains("dhruv8sh/vett-rs"), "{edit_screen}");
    assert!(!edit_screen.contains("uuid-raw-123"), "{edit_screen}");
    step(
        app,
        Msg::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
    );

    // 4. Verify filtered count + renamed tab title in PRs table header (`Urgent PRs (2/3)`).
    app.focused_projects.clear();
    step(
        app,
        Msg::Loaded(Loaded::MyPrs(ListDto {
            items: vec![
                pr(1, "conflicting", "none", 0),
                pr(2, "mergeable", "changes_requested", 1),
                pr(3, "mergeable", "approved", 0),
            ],
            warnings: Vec::new(),
        })),
    );
    let screen = crate::capture::render_screen_text(app, 120, 24);
    assert!(screen.contains("4 *Urgent PRs"), "{screen}");
    assert!(screen.contains("Urgent PRs (2/3)"), "{screen}");

    // 5. Capture a bug bundle via `!`, then delete the custom tab with `X` + `y`.
    assert_capture_bundle(app, dir);
    step(app, key('X'));
    step(app, key('y'));
    assert_eq!(app.tab_config.tabs.len(), 0);
    assert!(app.active_tab.is_none());
}

fn assert_capture_bundle(app: &mut App, dir: &std::path::Path) {
    step(app, key('!'));
    for ch in "row offset bug".chars() {
        step(app, key(ch));
    }
    step(app, enter());

    let status = app.status.as_ref().expect("status set");
    assert!(!status.error, "unexpected error: {}", status.text);
    let files: Vec<_> = std::fs::read_dir(dir.join("captures"))
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert_eq!(files.len(), 1);
    let json: serde_json::Value =
        serde_json::from_slice(&std::fs::read(files[0].path()).unwrap()).unwrap();
    assert_eq!(json["note"], "row offset bug");
    assert_eq!(json["active_tab"], "urgent-prs");
    assert_ne!(json["events"].as_array().unwrap().len(), 0);
    assert_ne!(json["screen_text"].as_str().unwrap(), "");
    // The "Bug report saved" dialog stays open until dismissed.
    step(app, crate::testutil::code(crossterm::event::KeyCode::Esc));
    assert!(app.modal.is_none());
}

#[test]
fn tabs_past_nine_use_switcher_edit_picks_query_and_delete_works_everywhere() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::testutil::app();
    app.tabs_path = Some(dir.path().join("tabs.json"));
    for (id, title) in [("custom-one", "One"), ("custom-two", "Two")] {
        app.tab_config
            .upsert(TabSpec {
                id: id.into(),
                title: title.into(),
                position: None,
                base_view: TabBaseView::Prs,
                projects: Vec::new(),
                query: "is:conflicting OR review:changes_requested".into(),
                rules: Vec::new(),
                shortcut: None,
                hidden: false,
            })
            .unwrap();
    }
    // 9 built-ins + 2 custom tabs => 11 tabs: tab 10/11 show `10` / `11` and `0` opens switcher.
    let screen = crate::capture::render_screen_text(&app, 180, 24);
    assert!(screen.contains("8 Settings"), "{screen}");
    assert!(screen.contains("9 Graph"), "{screen}");
    assert!(screen.contains("10 *One"), "{screen}");
    assert!(screen.contains("11 *Two"), "{screen}");

    assert_multi_digit_tab_debounce(&mut app);

    step(&mut app, key('0'));
    assert!(matches!(app.modal, Some(crate::app::Modal::Picker { .. })));
    // Navigate down to `11 Two` (`custom-two`) and open it.
    step(&mut app, key('G'));
    step(&mut app, enter());
    assert_eq!(app.active_tab.as_deref(), Some("custom-two"));

    // Press `E`, tab 3x to Query/filter, press Ctrl+P -> opens pre-checked filter picker!
    step(&mut app, key('E'));
    for _ in 0..3 {
        step(
            &mut app,
            Msg::Key(KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE)),
        );
    }
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL)),
    );
    let Some(crate::app::Modal::TabQueryPicker { ref picker, .. }) = app.modal else {
        panic!("expected TabQueryPicker inside Edit, got {:?}", app.modal);
    };
    let prechecked = picker.checked();
    assert!(prechecked.contains(&"is:conflicting".to_string()));
    assert!(prechecked.contains(&"review:changes_requested".to_string()));

    // Toggle 3rd item (`threads:>0`) and apply -> returns into SaveTabForm with updated query.
    step(&mut app, key('j'));
    step(&mut app, key('j'));
    step(&mut app, key(' '));
    step(&mut app, enter());
    let Some(crate::app::Modal::SaveTabForm(ref form)) = app.modal else {
        panic!("expected return to SaveTabForm, got {:?}", app.modal);
    };
    assert_eq!(
        form.query.value(),
        "is:conflicting OR review:changes_requested OR threads:>0"
    );

    // Delete directly from Edit via Ctrl+D -> confirm `y`.
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::Char('d'), KeyModifiers::CONTROL)),
    );
    step(&mut app, key('y'));
    assert_eq!(app.tab_config.tabs.len(), 1);
    assert!(app.active_tab.is_none());

    // From built-in view, `X` opens Delete custom tab picker for remaining tab `custom-one`.
    step(&mut app, key('X'));
    assert!(matches!(app.modal, Some(crate::app::Modal::Picker { .. })));
    step(&mut app, enter());
    step(&mut app, key('y'));
    assert_eq!(app.tab_config.tabs.len(), 0);
}

fn assert_multi_digit_tab_debounce(app: &mut App) {
    // Direct non-prefix digit (`8`) switches immediately (0ms delay), while `1` waits for `10`/`11`
    // without bouncing to Dashboard first!
    step(app, key('8'));
    assert_eq!(app.view, ViewId::Settings);
    assert!(app.active_tab.is_none());

    step(app, key('1'));
    assert_eq!(
        app.view,
        ViewId::Settings,
        "should wait before jumping to 1"
    );
    assert!(app.tab_digit.is_some());
    step(app, key('0'));
    assert_eq!(app.active_tab.as_deref(), Some("custom-one"));
    assert!(app.tab_digit.is_none());

    step(app, key('1'));
    step(app, key('1'));
    assert_eq!(app.active_tab.as_deref(), Some("custom-two"));

    // `1` + Esc cancels pending prefix cleanly.
    step(app, key('1'));
    step(
        app,
        Msg::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
    );
    assert_eq!(app.active_tab.as_deref(), Some("custom-two"));

    // `1` + debounce expiration flushes to tab 1 (`Dashboard`).
    step(app, key('1'));
    assert_eq!(app.active_tab.as_deref(), Some("custom-two"));
    let next_now = app.now + std::time::Duration::from_millis(500);
    let wall = app.wall;
    step(
        app,
        Msg::Tick {
            now: next_now,
            wall,
        },
    );
    assert_eq!(app.view, ViewId::Dashboard);
    assert!(app.active_tab.is_none());
}

fn app_with_custom_tabs(ids: &[(&str, &str)]) -> (App, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::testutil::app();
    app.tabs_path = Some(dir.path().join("tabs.json"));
    for (id, title) in ids {
        app.tab_config
            .upsert(TabSpec {
                id: (*id).into(),
                title: (*title).into(),
                position: None,
                base_view: TabBaseView::Prs,
                projects: Vec::new(),
                query: String::new(),
                rules: Vec::new(),
                shortcut: None,
                hidden: false,
            })
            .unwrap();
    }
    (app, dir)
}

fn retitle(app: &mut App, title: &str) {
    step(app, key('E'));
    step(
        app,
        Msg::Key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL)),
    );
    for ch in title.chars() {
        step(app, key(ch));
    }
    step(app, enter());
}

#[test]
fn renaming_a_tab_onto_an_existing_id_is_rejected_and_changes_nothing() {
    let (mut app, _dir) = app_with_custom_tabs(&[("alpha", "Alpha"), ("beta", "Beta")]);
    assert!(app.select_tab_id("alpha"));
    retitle(&mut app, "Beta");
    let Some(crate::app::Modal::SaveTabForm(ref form)) = app.modal else {
        panic!("form should stay open, got {:?}", app.modal);
    };
    assert_eq!(
        form.error.as_deref(),
        Some("a tab with id `beta` already exists")
    );
    let ids: Vec<_> = app.tab_config.tabs.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["alpha", "beta"]);
    assert_eq!(app.active_tab.as_deref(), Some("alpha"));
}

#[test]
fn renaming_a_tab_replaces_the_old_id() {
    let (mut app, dir) = app_with_custom_tabs(&[("alpha", "Alpha")]);
    assert!(app.select_tab_id("alpha"));
    retitle(&mut app, "Gamma");
    assert!(app.modal.is_none(), "{:?}", app.modal);
    let ids: Vec<_> = app.tab_config.tabs.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["gamma"]);
    assert_eq!(app.active_tab.as_deref(), Some("gamma"));
    let saved = std::fs::read_to_string(dir.path().join("tabs.json")).unwrap();
    assert!(
        saved.contains("gamma") && !saved.contains("alpha"),
        "{saved}"
    );
}

fn tick_after(app: &mut App, ms: u64) {
    let now = app.now + std::time::Duration::from_millis(ms);
    let wall = app.wall;
    step(app, Msg::Tick { now, wall });
}

fn eleven_tab_app() -> (App, tempfile::TempDir) {
    app_with_custom_tabs(&[("custom-one", "One"), ("custom-two", "Two")])
}

#[test]
fn pending_digit_then_tab_click_never_jumps_later() {
    let (mut app, _dir) = eleven_tab_app();
    step(&mut app, key('8'));
    step(&mut app, key('1'));
    assert!(app.tab_digit.is_some());
    app.select_tab_index(1);
    assert!(app.tab_digit.is_none());
    let view = app.view;
    tick_after(&mut app, 5_000);
    assert_eq!(app.view, view);
}

#[test]
fn pending_digit_then_modal_never_jumps() {
    let (mut app, _dir) = eleven_tab_app();
    step(&mut app, key('8'));
    step(&mut app, key('1'));
    assert!(app.tab_digit.is_some());
    app.modal = Some(crate::app::Modal::Help(crate::widgets::Scroll::default()));
    tick_after(&mut app, 5_000);
    assert!(app.tab_digit.is_none());
    assert_eq!(app.view, crate::app::ViewId::Settings);
}

#[test]
fn pending_digit_survives_tab_removal_without_panic() {
    let (mut app, _dir) = eleven_tab_app();
    step(&mut app, key('1'));
    assert!(app.tab_digit.is_some());
    app.tab_config.tabs.clear();
    tick_after(&mut app, 5_000);
    assert!(app.active_tab.is_none());
}

#[test]
fn select_tab_id_prefers_custom_id_then_builtin_then_unique_title() {
    let (mut app, _dir) = app_with_custom_tabs(&[("prs", "Mine"), ("a", "Dup"), ("b", "Dup")]);
    assert!(app.select_tab_id("prs"));
    assert_eq!(app.active_tab.as_deref(), Some("prs"));
    assert!(app.select_tab_id("settings"));
    assert!(app.active_tab.is_none());
    assert!(!app.select_tab_id("dup"), "ambiguous title must not match");
    assert!(app.select_tab_id("mine"));
    assert_eq!(app.active_tab.as_deref(), Some("prs"));
}

#[test]
fn normalize_active_tab_clears_a_removed_tab() {
    let (mut app, _dir) = app_with_custom_tabs(&[("alpha", "Alpha")]);
    assert!(app.select_tab_id("alpha"));
    app.tab_config.tabs.clear();
    app.normalize_active_tab();
    assert!(app.active_tab.is_none());
}

fn count_spec(query: &str, rules: Vec<FlowRule>, projects: Vec<String>) -> TabSpec {
    TabSpec {
        id: "t".into(),
        title: "T".into(),
        position: None,
        base_view: TabBaseView::Prs,
        projects,
        query: query.into(),
        rules,
        shortcut: None,
        hidden: false,
    }
}

fn app_with_prs() -> App {
    let mut app = crate::testutil::app();
    step(
        &mut app,
        Msg::Loaded(Loaded::MyPrs(ListDto {
            items: vec![
                pr(1, "conflicting", "none", 0),
                pr(2, "mergeable", "changes_requested", 1),
                pr(3, "mergeable", "approved", 0),
            ],
            warnings: Vec::new(),
        })),
    );
    app
}

#[test]
fn tab_match_count_is_none_until_the_base_view_is_loaded() {
    let app = crate::testutil::app();
    assert_eq!(
        tab_match_count(&app, &count_spec("", Vec::new(), Vec::new())),
        None
    );
}

#[test]
fn tab_match_count_is_none_for_views_without_a_list() {
    let app = app_with_prs();
    let mut spec = count_spec("", Vec::new(), Vec::new());
    spec.base_view = TabBaseView::Dashboard;
    assert_eq!(tab_match_count(&app, &spec), None);
}

#[test]
fn tab_match_count_applies_the_query() {
    let app = app_with_prs();
    assert_eq!(
        tab_match_count(&app, &count_spec("", Vec::new(), Vec::new())),
        Some(3)
    );
    assert_eq!(
        tab_match_count(&app, &count_spec("title:\"PR #2\"", Vec::new(), Vec::new())),
        Some(1)
    );
}

#[test]
fn tab_match_count_applies_the_rules() {
    let app = app_with_prs();
    let rule = FlowRule {
        name: "two".into(),
        query: "title:\"PR #2\"".into(),
        action: None,
        prompt: None,
    };
    assert_eq!(
        tab_match_count(&app, &count_spec("", vec![rule], Vec::new())),
        Some(1)
    );
}

#[test]
fn tab_match_count_applies_the_tab_project_scope() {
    let app = app_with_prs();
    let spec = count_spec("", Vec::new(), vec!["dhruv8sh/vett-rs".into()]);
    assert_eq!(tab_match_count(&app, &spec), Some(3));
    let other = count_spec("", Vec::new(), vec!["someone/else".into()]);
    assert_eq!(tab_match_count(&app, &other), Some(0));
}

/// Every filter preset offered by the save-tab form must pass the same validation a save
/// runs; a preset with a value the rows never carry would match nothing and refuse to save.
#[test]
fn every_query_preset_passes_validation() {
    for view in [
        ViewId::Prs,
        ViewId::Worktrees,
        ViewId::Tasks,
        ViewId::Builds,
        ViewId::Reviews,
    ] {
        let presets = query_presets(view);
        assert!(!presets.is_empty(), "{view:?}");
        for p in presets {
            assert_eq!(
                vett_api::query::validate_query(&p.key, from_view(view)),
                Ok(()),
                "{view:?} preset `{}`",
                p.key
            );
        }
    }
}

#[test]
fn filter_text_is_per_tab_not_per_view() {
    let (mut app, _dir) = app_with_custom_tabs(&[("alpha", "Alpha"), ("beta", "Beta")]);
    app.select_builtin_view(ViewId::Prs);
    assert!(app.select_tab_id("alpha"));
    app.prs.filter.set_text("is:conflicting AND sort:updated");

    app.select_builtin_view(ViewId::Prs);
    assert_eq!(app.prs.filter.text(), "", "built-in PRs must not inherit");
    app.prs.filter.set_text("author:bob");

    assert!(app.select_tab_id("beta"));
    assert_eq!(app.prs.filter.text(), "", "never-visited tab starts empty");

    assert!(app.select_tab_id("alpha"));
    assert_eq!(app.prs.filter.text(), "is:conflicting AND sort:updated");
    app.select_builtin_view(ViewId::Prs);
    assert_eq!(app.prs.filter.text(), "author:bob");
}

#[test]
fn filter_state_follows_a_renamed_tab_and_dies_with_a_removed_one() {
    let (mut app, _dir) = app_with_custom_tabs(&[("alpha", "Alpha")]);
    assert!(app.select_tab_id("alpha"));
    app.prs.filter.set_text("draft:true");
    retitle(&mut app, "Gamma");
    assert_eq!(app.active_tab.as_deref(), Some("gamma"));
    assert_eq!(app.prs.filter.text(), "draft:true");

    app.select_builtin_view(ViewId::Prs);
    assert_eq!(app.prs.filter.text(), "");
    assert!(app.tab_view_state.contains_key("gamma"));
    app.tab_config.remove("gamma");
    app.normalize_active_tab();
    assert!(!app.tab_view_state.contains_key("gamma"));
}

#[test]
fn gui_query_text_is_per_tab_too() {
    let (mut app, _dir) = app_with_custom_tabs(&[("alpha", "Alpha")]);
    app.select_builtin_view(ViewId::Prs);
    assert!(app.select_tab_id("alpha"));
    app.host_queries.insert("prs", "is:conflicting".into());
    app.select_builtin_view(ViewId::Prs);
    assert!(app.host_queries.get("prs").is_none_or(String::is_empty));
    assert!(app.select_tab_id("alpha"));
    assert_eq!(app.host_queries["prs"], "is:conflicting");
}
