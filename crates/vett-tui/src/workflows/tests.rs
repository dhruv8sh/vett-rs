use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vett_api::flow::{TabBaseView, TabConfigFile, TabSpec};

use vett_api::flow::DeepLink;
use vett_client::flow::{load_workflow, save_workflow, set_active_workflow, workflow_json};

use super::draw::tint;
use super::*;
use crate::app::{Action, Modal, ViewId, step};
use crate::msg::Msg;
use crate::views::settings::{Pane, SECTIONS};
use crate::widgets::{ConfirmDialog, InputDialog, TextField};

pub(super) fn key(c: char) -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE))
}

fn enter() -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
}

#[test]
fn workflow_export_delete_import_paste_and_switch_work_in_tui() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::testutil::app();
    app.tabs_path = Some(dir.path().join("tabs.json"));

    // 1. Create custom tab `pr-prep` and save workflow as `work-flow`.
    app.tab_config
        .upsert(TabSpec {
            id: "pr-prep".into(),
            title: "PR Prep".into(),
            position: Some(3),
            base_view: TabBaseView::Prs,
            projects: vec![],
            query: "is:conflicting OR review:changes_requested".into(),
            rules: vec![],
            shortcut: None,
            hidden: false,
        })
        .unwrap();
    let exported_file = dir.path().join("exported-workflow.json");
    let exported_json = serde_json::to_string_pretty(&app.tab_config).unwrap();
    std::fs::write(&exported_file, &exported_json).unwrap();

    // Save workflow as `triage` via `W` menu -> Save current workflow as...
    open_input(&mut app, WorkflowInputKind::SaveAs);
    for ch in "triage".chars() {
        step(&mut app, key(ch));
    }
    step(&mut app, enter());
    assert_eq!(app.active_workflow.as_deref(), Some("triage"));

    // Export via `W` -> Export returns WriteFile effect for the current workflow.
    open_input(&mut app, WorkflowInputKind::Export);
    let fx = step(&mut app, enter());
    assert!(
        matches!(fx.0.first(), Some(Effect::WriteFile { path, .. }) if path == "vett-workflow.json")
    );

    // 2. Delete the custom tab completely!
    assert!(app.tab_config.remove("pr-prep"));
    assert_eq!(app.tab_config.tabs.len(), 0);

    // 3. Import from the exported file via `Import` dialog -> restores `pr-prep`!
    open_input(&mut app, WorkflowInputKind::Import);
    for ch in exported_file.display().to_string().chars() {
        step(&mut app, key(ch));
    }
    step(&mut app, enter());
    assert_eq!(app.tab_config.tabs.len(), 1);
    assert_eq!(app.tab_config.tabs[0].id, "pr-prep");

    // 4. Paste a new workflow (`release`) using a `vett://` workflow link (simulating clipboard paste).
    let mut release_cfg = TabConfigFile::default();
    release_cfg
        .upsert(TabSpec {
            id: "stale-wt".into(),
            title: "Stale WT".into(),
            position: Some(1),
            base_view: TabBaseView::Worktrees,
            projects: vec![],
            query: "is:stale".into(),
            rules: vec![],
            shortcut: None,
            hidden: false,
        })
        .unwrap();
    let uri = DeepLink::Workflow {
        config: Box::new(release_cfg),
    }
    .to_uri();
    app.modal = Some(Modal::WorkflowInput {
        kind: WorkflowInputKind::Paste,
        dialog: InputDialog::new(
            "Paste new workflow",
            vec![
                TextField::new("Save as workflow").with_value("release"),
                TextField::new("Payload (JSON or vett://)").with_value(uri),
            ],
        ),
    });
    step(&mut app, enter());
    assert_eq!(app.active_workflow.as_deref(), Some("release"));
    assert_eq!(app.tab_config.tabs[0].id, "stale-wt");

    // 5. Open `W` menu and switch back to `triage`!
    step(&mut app, key('W'));
    let Some(Modal::Picker { ref picker, .. }) = app.modal else {
        panic!("expected Workflows picker");
    };
    let has_triage = picker
        .options
        .iter()
        .any(|o| o.contains("Switch workflow: triage"));
    assert!(has_triage, "{:?}", picker.options);

    switch(&mut app, "triage");
    assert_eq!(app.active_workflow.as_deref(), Some("triage"));
    assert_eq!(app.tab_config.tabs[0].id, "pr-prep");
}

pub(super) fn spec(id: &str, base: TabBaseView, query: &str) -> TabSpec {
    TabSpec {
        id: id.into(),
        title: id.into(),
        position: None,
        base_view: base,
        projects: vec![],
        query: query.into(),
        rules: vec![],
        shortcut: None,
        hidden: false,
    }
}

fn cfg(id: &str, base: TabBaseView, query: &str) -> TabConfigFile {
    let mut c = TabConfigFile::default();
    c.upsert(spec(id, base, query)).unwrap();
    c
}

/// Settings › Workflows with profiles `cleanup` and `triage` (active), list focused.
pub(super) fn manager() -> (tempfile::TempDir, App) {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::testutil::app();
    app.tabs_path = Some(dir.path().join("tabs.json"));
    let wf = dir.path().join("workflows");
    let triage = cfg("pr-prep", TabBaseView::Prs, "is:conflicting");
    save_workflow(&wf, "triage", &triage).unwrap();
    save_workflow(
        &wf,
        "cleanup",
        &cfg("stale-wt", TabBaseView::Worktrees, "is:stale"),
    )
    .unwrap();
    set_active_workflow(&wf, Some("triage")).unwrap();
    app.active_workflow = Some("triage".into());
    app.tab_config = triage;
    app.select_builtin_view(ViewId::Settings);
    let section = SECTIONS
        .iter()
        .position(|(k, _)| *k == "workflows")
        .unwrap();
    crate::views::settings::select_section(&mut app, section);
    app.settings.focus = Pane::Rows;
    crate::views::settings::on_show(&mut app);
    (dir, app)
}

fn screen(app: &App) -> String {
    crate::capture::render_screen_text(app, 120, 30)
}

#[test]
fn list_never_hits_disk_during_draw() {
    let (dir, app) = manager();
    assert_eq!(app.workflows.saved.len(), 2);
    std::fs::remove_dir_all(dir.path().join("workflows")).unwrap();
    let text = screen(&app);
    assert!(text.contains("Current workspace"), "{text}");
    assert!(
        text.contains("cleanup") && text.contains("triage"),
        "{text}"
    );
    assert!(text.contains("JSON — current workspace"), "{text}");
    assert!(text.contains("\"tabs\""), "{text}");
}

#[test]
fn selection_change_loads_preview_once() {
    let (dir, mut app) = manager();
    assert_eq!(app.workflows.preview_for.as_deref(), Some(CURRENT_KEY));
    step(&mut app, key('j'));
    assert_eq!(app.workflows.preview_for.as_deref(), Some("cleanup"));
    assert!(app.workflows.preview_json.contains("stale-wt"));
    // Cached: the file may vanish and the pane still shows it.
    std::fs::remove_dir_all(dir.path().join("workflows")).unwrap();
    let text = screen(&app);
    assert!(text.contains("JSON — cleanup"), "{text}");
    assert!(text.contains("stale-wt"), "{text}");
}

#[test]
fn v_toggles_full_view_and_esc_returns() {
    let (_dir, mut app) = manager();
    let half = screen(&app);
    assert!(half.contains("Workflows (active: triage)"), "{half}");
    step(&mut app, key('v'));
    assert_eq!(app.workflows.preview, PreviewMode::Full);
    let full = screen(&app);
    assert!(full.contains("JSON — current workspace"), "{full}");
    assert!(!full.contains("Workflows (active: triage)"), "{full}");
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
    );
    assert_eq!(app.workflows.preview, PreviewMode::Half);
}

#[test]
fn json_pane_scrolls_and_clamps() {
    let (_dir, mut app) = manager();
    step(&mut app, key('J'));
    assert_eq!(app.workflows.preview_scroll, 1);
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::PageDown, KeyModifiers::NONE)),
    );
    let last = u16::try_from(app.workflows.preview_json.lines().count() - 1).unwrap();
    assert_eq!(app.workflows.preview_scroll, last.min(11));
    step(&mut app, key('K'));
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE)),
    );
    assert_eq!(app.workflows.preview_scroll, 0);
}

#[test]
fn enter_on_saved_profile_switches_and_refreshes() {
    let (dir, mut app) = manager();
    step(&mut app, key('j'));
    step(&mut app, enter());
    assert_eq!(app.active_workflow.as_deref(), Some("cleanup"));
    assert_eq!(app.tab_config.tabs[0].id, "stale-wt");
    let cleanup = app
        .workflows
        .saved
        .iter()
        .find(|w| w.name == "cleanup")
        .unwrap();
    assert!(cleanup.active);
    assert!(
        !app.workflows
            .saved
            .iter()
            .any(|w| w.name == "triage" && w.active)
    );
    let tabs = std::fs::read_to_string(dir.path().join("tabs.json")).unwrap();
    assert!(tabs.contains("stale-wt"), "{tabs}");
    // Already active: no change, just a note.
    step(&mut app, enter());
    assert!(app.status.as_ref().unwrap().text.contains("already active"));
}

#[test]
fn copy_keys_return_clipboard_effects() {
    let (_dir, mut app) = manager();
    let (fx, _) = step(&mut app, key('c'));
    assert!(matches!(&fx[..], [Effect::ClipboardCopy { text, .. }] if text.contains("pr-prep")));
    let (fx, _) = step(&mut app, key('l'));
    assert!(matches!(&fx[..], [Effect::ClipboardCopy { text, .. }] if text.starts_with("vett://")));
    let (fx, _) = step(&mut app, key('p'));
    assert_eq!(fx, vec![Effect::ClipboardPaste]);
}

#[test]
fn clipboard_paste_opens_dialog_with_empty_name() {
    let (_dir, mut app) = manager();
    let json = workflow_json(&cfg("rel", TabBaseView::Builds, "is:failed"));
    step(&mut app, Msg::ClipboardPasted(Ok(json.clone())));
    let Some(Modal::WorkflowInput { kind, dialog }) = &app.modal else {
        panic!("expected paste dialog");
    };
    assert_eq!(*kind, WorkflowInputKind::Paste);
    assert_eq!(dialog.value(0), "");
    assert_eq!(dialog.value(1), json);
    // An empty name is refused, the dialog stays.
    step(&mut app, enter());
    assert!(
        matches!(&app.modal, Some(Modal::WorkflowInput { dialog, .. }) if dialog.error.is_some())
    );
    for ch in "release".chars() {
        step(&mut app, key(ch));
    }
    step(&mut app, enter());
    assert!(app.modal.is_none());
    assert_eq!(app.active_workflow.as_deref(), Some("release"));
    assert!(app.workflows.saved.iter().any(|w| w.name == "release"));
}

#[test]
fn pasted_payload_never_reads_files() {
    let (dir, mut app) = manager();
    let secret = dir.path().join("secret.json");
    std::fs::write(&secret, "{}").unwrap();
    step(
        &mut app,
        Msg::ClipboardPasted(Ok(secret.display().to_string())),
    );
    for ch in "x".chars() {
        step(&mut app, key(ch));
    }
    step(&mut app, enter());
    assert!(
        matches!(&app.modal, Some(Modal::WorkflowInput { dialog, .. }) if dialog.error.is_some())
    );
    assert_eq!(app.active_workflow.as_deref(), Some("triage"));
}

#[test]
fn paste_save_and_export_refuse_to_overwrite_silently() {
    let (dir, mut app) = manager();
    // Save as an existing name asks first.
    step(&mut app, key('n'));
    for ch in "cleanup".chars() {
        step(&mut app, key(ch));
    }
    step(&mut app, enter());
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    assert_eq!(app.active_workflow.as_deref(), Some("triage"));
    step(&mut app, key('y'));
    assert_eq!(app.active_workflow.as_deref(), Some("cleanup"));
    // Paste into an existing name asks first.
    let json = workflow_json(&cfg("rel", TabBaseView::Builds, "is:failed"));
    step(&mut app, Msg::ClipboardPasted(Ok(json)));
    for ch in "triage".chars() {
        step(&mut app, key(ch));
    }
    step(&mut app, enter());
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    assert_eq!(app.active_workflow.as_deref(), Some("cleanup"));
    step(
        &mut app,
        Msg::Key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE)),
    );
    // Export onto an existing file asks first.
    let target = dir.path().join("out.json");
    std::fs::write(&target, "old").unwrap();
    step(&mut app, key('e'));
    let Some(Modal::WorkflowInput { kind, mut dialog }) = app.modal.take() else {
        panic!("expected export dialog");
    };
    dialog.fields[0] = TextField::new("File path").with_value(target.display().to_string());
    app.modal = Some(Modal::WorkflowInput { kind, dialog });
    let (fx, _) = step(&mut app, enter());
    assert_eq!(fx.len(), 0);
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    let (fx, _) = step(&mut app, key('y'));
    assert!(matches!(&fx[..], [Effect::WriteFile { .. }]));
}

#[test]
fn switching_away_from_unsaved_tabs_asks_first() {
    let (_dir, mut app) = manager();
    app.active_workflow = None;
    app.tab_config = cfg("scratch", TabBaseView::Tasks, "is:in_progress");
    step(&mut app, key('j'));
    step(&mut app, enter());
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    assert_eq!(app.tab_config.tabs[0].id, "scratch");
    step(&mut app, key('d'));
    assert_eq!(app.active_workflow.as_deref(), Some("cleanup"));
    assert_eq!(app.tab_config.tabs[0].id, "stale-wt");
}

#[test]
fn deleting_the_active_profile_clears_it() {
    let (_dir, mut app) = manager();
    step(&mut app, key('x'));
    assert!(
        app.status
            .as_ref()
            .unwrap()
            .text
            .contains("cannot be deleted")
    );
    step(&mut app, key('j'));
    step(&mut app, key('j'));
    step(&mut app, key('x'));
    // Deleting asks first; declining keeps everything.
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    step(&mut app, key('n'));
    assert!(app.modal.is_none());
    assert_eq!(app.workflows.saved.len(), 2);
    assert_eq!(app.active_workflow.as_deref(), Some("triage"));
    step(&mut app, key('x'));
    step(&mut app, key('y'));
    assert_eq!(app.active_workflow, None);
    assert_eq!(app.workflows.saved.len(), 1);
}

#[test]
fn blank_name_import_detaches_instead_of_overwriting_the_active_profile() {
    let (dir, mut app) = manager();
    let wf = dir.path().join("workflows");
    let profile = wf.join("triage.json");
    let before = std::fs::read(&profile).unwrap();
    let payload = workflow_json(&cfg("other", TabBaseView::Builds, "is:failed"));
    match apply_payload(&mut app, "", &payload, false, false) {
        Ok(Applied::Done(_)) => {}
        Ok(Applied::NeedsConfirm(_)) => panic!("unexpected confirm"),
        Err(e) => panic!("{e}"),
    }
    assert_eq!(std::fs::read(&profile).unwrap(), before);
    assert_eq!(app.active_workflow, None);
    assert_eq!(vett_client::flow::active_workflow(&wf), None);
    assert_eq!(app.tab_config.tabs[0].id, "other");
}

#[test]
fn invalid_profile_shows_invalid_not_zero_tabs() {
    let (dir, mut app) = manager();
    std::fs::write(dir.path().join("workflows/broken.json"), "{ nope").unwrap();
    refresh(&mut app);
    let broken = app
        .workflows
        .saved
        .iter()
        .find(|w| w.name == "broken")
        .unwrap();
    assert_eq!(broken.tab_count, None);
    assert!(screen(&app).contains("invalid"));
}

#[test]
fn write_through_refuses_when_another_process_switched_profiles() {
    let (dir, mut app) = manager();
    set_active_workflow(&dir.path().join("workflows"), Some("cleanup")).unwrap();
    let err = crate::tabs::persist_tab_config(&app).unwrap_err();
    assert!(err.contains("changed outside this window"), "{err}");
    app.active_workflow = Some("cleanup".into());
    assert!(crate::tabs::persist_tab_config(&app).is_ok());
}

#[test]
fn clipboard_paste_under_a_modal_is_reported_not_dropped() {
    let (_dir, mut app) = manager();
    app.confirm(
        ConfirmDialog::new("x", vec!["y".into()]),
        Action::Workflow(WorkflowAction::OpenManager),
    );
    on_clipboard(&mut app, Msg::ClipboardPasted(Ok("{}".into())));
    assert!(
        app.status
            .as_ref()
            .unwrap()
            .text
            .contains("another dialog is open")
    );
}

#[test]
fn manage_entry_jumps_to_settings_workflows() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = crate::testutil::app();
    app.tabs_path = Some(dir.path().join("tabs.json"));
    step(&mut app, key('W'));
    let Some(Modal::Picker {
        picker,
        mut actions,
    }) = app.modal.take()
    else {
        panic!("expected picker");
    };
    assert!(picker.options[0].contains("Manage workflows"));
    perform(
        &mut app,
        match actions.swap_remove(0) {
            Action::Workflow(a) => a,
            other => panic!("{other:?}"),
        },
    );
    assert_eq!(app.view, ViewId::Settings);
    assert!(crate::views::settings::is_workflows(&app));
}

#[test]
fn tint_marks_keys_strings_and_numbers() {
    let line = tint("  \"position\": 3,");
    assert_eq!(line.spans[1].style.fg, Some(ratatui::style::Color::Cyan));
    assert_eq!(line.spans[4].style.fg, Some(ratatui::style::Color::Yellow));
    let line = tint("\"q\": \"a \\\" b\"");
    assert_eq!(line.spans[4].content, "\"a \\\" b\"");
}

/// The real startup path: `configure_app` loads `tabs.json`, then plain key presses reach
/// Settings › Workflows. The current workspace JSON must be drawn.
#[test]
fn real_startup_path_shows_current_workspace_json() {
    let dir = tempfile::tempdir().unwrap();
    let tabs = dir.path().join("tabs.json");
    let mut config = cfg("pr-prep", TabBaseView::Prs, "is:conflicting");
    config
        .upsert(spec("stale-wt", TabBaseView::Worktrees, "is:stale"))
        .unwrap();
    std::fs::write(&tabs, workflow_json(&config)).unwrap();

    let mut app = crate::testutil::app();
    let client = vett_client::Client::new(dir.path().join("none.sock"));
    let options = crate::runtime::Options {
        tabs_file: Some(tabs),
        ..Default::default()
    };
    crate::runtime::configure_app(&mut app, &client, &options).unwrap();
    assert_eq!(app.tab_config.tabs.len(), 2);

    step(&mut app, key('8'));
    assert_eq!(app.view, ViewId::Settings);
    // Sections pane has focus: walk down to Workflows (the section before Bug reports) with `j`.
    for _ in 0..SECTIONS.len() - 2 {
        step(&mut app, key('j'));
    }
    assert!(crate::views::settings::is_workflows(&app));
    step(&mut app, key('l'));
    for (w, h) in [(120, 30), (100, 24), (80, 24), (80, 20), (60, 16)] {
        let text = crate::capture::render_screen_text(&app, w, h);
        assert!(text.contains("JSON — current workspace"), "{w}x{h}\n{text}");
        assert!(text.contains("pr-prep"), "{w}x{h}\n{text}");
    }
}

/// `W` → "Manage workflows…" from a custom tab (real startup config).
#[test]
fn manage_workflows_from_menu_shows_current_workspace_json() {
    let dir = tempfile::tempdir().unwrap();
    let tabs = dir.path().join("tabs.json");
    let config = cfg("pr-prep", TabBaseView::Prs, "is:conflicting");
    std::fs::write(&tabs, workflow_json(&config)).unwrap();
    let mut app = crate::testutil::app();
    let client = vett_client::Client::new(dir.path().join("none.sock"));
    let options = crate::runtime::Options {
        tabs_file: Some(tabs),
        ..Default::default()
    };
    crate::runtime::configure_app(&mut app, &client, &options).unwrap();
    assert!(app.select_tab_id("pr-prep"));
    step(&mut app, key('W'));
    step(&mut app, enter());
    assert_eq!(app.view, ViewId::Settings);
    let text = screen(&app);
    assert!(text.contains("JSON — current workspace"), "{text}");
    assert!(text.contains("pr-prep"), "{text}");
}

fn edited_json(id: &str, query: &str) -> String {
    let mut config = TabConfigFile::default();
    config.tabs.push(spec(id, TabBaseView::Prs, query));
    workflow_json(&config)
}

#[test]
fn apply_edited_json_reports_line_and_column_for_syntax_errors() {
    let (_dir, mut app) = manager();
    let e = apply_edited_json(&mut app, &Entry::Current, "{\n  \"tabs\": [\n    1\n  ]\n}")
        .unwrap_err();
    assert!(e.starts_with("line 3, column "), "{e}");
    let e = apply_edited_json(&mut app, &Entry::Current, "{\"tabs\": [}").unwrap_err();
    assert!(e.starts_with("line 1, column "), "{e}");
    assert_eq!(app.tab_config.tabs[0].id, "pr-prep", "nothing was applied");
}

#[test]
fn apply_edited_json_rejects_unknown_query_key_naming_the_tab() {
    let (_dir, mut app) = manager();
    let e = apply_edited_json(
        &mut app,
        &Entry::Current,
        &edited_json("mine", "staus:open"),
    )
    .unwrap_err();
    assert!(e.contains("mine") && e.contains("`status`"), "{e}");
    assert_eq!(app.tab_config.tabs[0].id, "pr-prep");
}

#[test]
fn apply_edited_json_current_workspace_replaces_and_persists() {
    let (dir, mut app) = manager();
    let same = workflow_json(&app.tab_config);
    assert_eq!(
        apply_edited_json(&mut app, &Entry::Current, &same),
        Ok("no changes".to_string())
    );
    apply_edited_json(&mut app, &Entry::Current, &edited_json("mine", "is:ready")).unwrap();
    assert_eq!(app.tab_config.tabs[0].id, "mine");
    let on_disk = std::fs::read_to_string(dir.path().join("tabs.json")).unwrap();
    assert!(on_disk.contains("mine"), "{on_disk}");
    // `triage` is active, so the write-through updated the profile as well.
    let wf = dir.path().join("workflows");
    assert_eq!(load_workflow(&wf, "triage").unwrap().tabs[0].id, "mine");
}

#[test]
fn apply_edited_json_saved_non_active_profile_keeps_workspace() {
    let (dir, mut app) = manager();
    let target = Entry::Saved("cleanup".into());
    apply_edited_json(&mut app, &target, &edited_json("other", "is:ready")).unwrap();
    let wf = dir.path().join("workflows");
    assert_eq!(load_workflow(&wf, "cleanup").unwrap().tabs[0].id, "other");
    assert_eq!(app.tab_config.tabs[0].id, "pr-prep");
}

#[test]
fn apply_edited_json_active_profile_replaces_tabs() {
    let (dir, mut app) = manager();
    let target = Entry::Saved("triage".into());
    apply_edited_json(&mut app, &target, &edited_json("fresh", "is:ready")).unwrap();
    assert_eq!(app.tab_config.tabs[0].id, "fresh");
    let wf = dir.path().join("workflows");
    assert_eq!(load_workflow(&wf, "triage").unwrap().tabs[0].id, "fresh");
}

#[test]
fn editor_return_with_error_keeps_text_for_reedit() {
    let (_dir, mut app) = manager();
    let bad = edited_json("mine", "staus:open");
    on_edited(&mut app, None, &bad);
    assert_eq!(
        app.workflows.pending_edit,
        Some((Entry::Current, bad.clone()))
    );
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    let fx = step(&mut app, key('e')).0;
    match fx.first() {
        Some(Effect::Edit {
            initial, target, ..
        }) => {
            assert_eq!(initial, &bad);
            assert_eq!(target, &crate::effect::EditTarget::Workflow(None));
        }
        other => panic!("expected the editor to re-open, got {other:?}"),
    }
}

#[test]
fn capital_o_opens_the_selected_workflow_in_the_external_editor() {
    let (_dir, mut app) = manager();
    let fx = step(&mut app, key('O')).0;
    assert!(matches!(
        fx.first(),
        Some(Effect::Edit {
            target: crate::effect::EditTarget::Workflow(None),
            ..
        })
    ));
    step(&mut app, key('j'));
    let fx = step(&mut app, key('O')).0;
    assert!(matches!(
        fx.first(),
        Some(Effect::Edit { initial, target: crate::effect::EditTarget::Workflow(Some(n)), .. })
            if n == "cleanup" && initial.contains("stale-wt")
    ));
}
