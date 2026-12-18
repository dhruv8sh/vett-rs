use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::tests::{key, manager};
use crate::app::{Modal, ViewId, step};
use crate::msg::Msg;
use vett_client::flow::{load_workflow, workflow_json};

fn ctrl(c: char) -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn code(code: KeyCode) -> Msg {
    Msg::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn editor_text(app: &crate::app::App) -> String {
    app.workflows.editor.as_ref().unwrap().text()
}

/// Replaces the whole editor text (paste after select-all by hand: clear lines, then paste).
fn set_text(app: &mut crate::app::App, text: &str) {
    step(app, ctrl_end());
    // Delete everything with backspace.
    while !editor_text(app).is_empty() {
        step(app, code(KeyCode::Backspace));
    }
    step(app, Msg::Paste(text.to_string()));
}

fn ctrl_end() -> Msg {
    Msg::Key(KeyEvent::new(KeyCode::End, KeyModifiers::CONTROL))
}

#[test]
fn o_opens_the_in_app_editor_with_the_selected_json() {
    let (_dir, mut app) = manager();
    let fx = step(&mut app, key('o')).0;
    assert_eq!(fx, []);
    assert_eq!(editor_text(&app), workflow_json(&app.tab_config));
    let screen = crate::capture::render_screen_text(&app, 120, 30);
    assert!(screen.contains("Editing current workspace"), "{screen}");
    assert!(screen.contains("Ctrl+S save"), "{screen}");
    // Saved profile rows open their own JSON.
    step(&mut app, code(KeyCode::Esc));
    assert!(app.workflows.editor.is_none());
    step(&mut app, key('j'));
    step(&mut app, key('o'));
    assert!(editor_text(&app).contains("stale-wt"));
}

#[test]
fn ctrl_s_saves_valid_json_through_the_write_through() {
    let (dir, mut app) = manager();
    step(&mut app, key('o'));
    let json = edited_json_for("mine");
    set_text(&mut app, &json);
    assert!(app.workflows.editor.as_ref().is_some());
    step(&mut app, ctrl('s'));
    assert!(app.workflows.editor.is_none(), "closed on success");
    assert_eq!(app.tab_config.tabs[0].id, "mine");
    let on_disk = std::fs::read_to_string(dir.path().join("tabs.json")).unwrap();
    assert!(on_disk.contains("mine"), "{on_disk}");
    let wf = dir.path().join("workflows");
    assert_eq!(load_workflow(&wf, "triage").unwrap().tabs[0].id, "mine");
}

fn edited_json_for(id: &str) -> String {
    let mut config = vett_api::flow::TabConfigFile::default();
    config.tabs.push(super::tests::spec(
        id,
        vett_api::flow::TabBaseView::Prs,
        "is:ready",
    ));
    workflow_json(&config)
}

#[test]
fn invalid_json_keeps_the_editor_open_with_error_and_text() {
    let (_dir, mut app) = manager();
    step(&mut app, key('o'));
    set_text(&mut app, "{\n  \"tabs\": [\n    1\n  ]\n}");
    let before = app.tab_config.clone();
    step(&mut app, ctrl('s'));
    let ed = app.workflows.editor.as_ref().expect("still open");
    assert!(ed.error().unwrap().starts_with("line 3, column "));
    assert_eq!(ed.text(), "{\n  \"tabs\": [\n    1\n  ]\n}");
    assert_eq!(app.tab_config, before, "nothing applied");
    let screen = crate::capture::render_screen_text(&app, 120, 30);
    assert!(screen.contains("line 3, column"), "{screen}");
    // Editing clears the stale error.
    step(&mut app, key(' '));
    assert!(app.workflows.editor.as_ref().unwrap().error().is_none());
}

#[test]
fn esc_closes_when_unchanged_and_asks_when_modified() {
    let (_dir, mut app) = manager();
    step(&mut app, key('o'));
    step(&mut app, code(KeyCode::Esc));
    assert!(app.workflows.editor.is_none());

    step(&mut app, key('o'));
    step(&mut app, key('x'));
    step(&mut app, code(KeyCode::Esc));
    assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
    assert!(app.workflows.editor.is_some(), "kept while asking");
    step(&mut app, key('y'));
    assert!(app.workflows.editor.is_none(), "discarded after yes");
}

#[test]
fn global_keys_type_text_while_editing() {
    let (_dir, mut app) = manager();
    step(&mut app, key('o'));
    for c in ['1', 'q', '!', 'Z', '?', '/', 'W'] {
        step(&mut app, key(c));
    }
    step(&mut app, code(KeyCode::Tab));
    step(&mut app, code(KeyCode::BackTab));
    assert!(!app.quit);
    assert_eq!(app.view, ViewId::Settings);
    assert!(app.modal.is_none());
    assert!(
        editor_text(&app).starts_with("1q!Z?/W"),
        "{}",
        editor_text(&app)
    );
}

#[test]
fn bang_records_the_editor_as_workflow_json_field() {
    let (_dir, mut app) = manager();
    step(&mut app, key('o'));
    let ctx = crate::capture_input::before(&mut app);
    assert_eq!(ctx.field.unwrap().name, "workflow-json");
}

#[test]
fn paste_goes_to_the_editor_and_wheel_scrolls_it() {
    let (_dir, mut app) = manager();
    step(&mut app, key('o'));
    step(&mut app, Msg::Paste("a\nb".to_string()));
    assert!(editor_text(&app).starts_with("a\nb{"));
    let screen = crate::capture::render_screen_text(&app, 120, 30);
    assert!(screen.contains("Editing"), "{screen}");
    let (x, y) = (60, 20);
    step(&mut app, crate::testutil::wheel_down(x, y));
    assert!(app.workflows.editor.is_some());
}

#[test]
fn ctrl_e_hands_the_edited_text_to_the_external_editor() {
    let (_dir, mut app) = manager();
    step(&mut app, key('o'));
    step(&mut app, key('Z'));
    let fx = step(&mut app, ctrl('e')).0;
    match fx.first() {
        Some(crate::effect::Effect::Edit {
            initial, target, ..
        }) => {
            assert!(initial.starts_with('Z'));
            assert_eq!(target, &crate::effect::EditTarget::Workflow(None));
        }
        other => panic!("expected Effect::Edit, got {other:?}"),
    }
    assert!(app.workflows.editor.is_none());
}

#[test]
fn paste_without_an_editor_types_like_before() {
    let (_dir, mut app) = manager();
    step(&mut app, key('n'));
    step(&mut app, Msg::Paste("abc".to_string()));
    match &app.modal {
        Some(Modal::WorkflowInput { dialog, .. }) => assert_eq!(dialog.fields[0].value(), "abc"),
        other => panic!("{other:?}"),
    }
}
