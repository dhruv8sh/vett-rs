use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vett_client::trace::save_bundle;

use super::*;
use crate::testutil::{app_fresh, key};

fn plain(c: KeyCode) -> KeyEvent {
    KeyEvent::new(c, KeyModifiers::NONE)
}

fn app_in(dir: &Path) -> App {
    let mut app = app_fresh();
    app.captures_dir = Some(dir.to_path_buf());
    app
}

fn write(dir: &Path, ms: u64, note: &str) -> PathBuf {
    let mut b = vett_client::TraceTap::new(4).capture_bundle(
        "tui",
        Some(note.into()),
        Some("prs".into()),
        None,
        None,
        Vec::new(),
        None,
        None,
        serde_json::Value::Null,
    );
    b.created_at_ms = ms;
    save_bundle(dir, None, &b).unwrap()
}

fn open_section(app: &mut App) {
    open_browser(app);
}

fn dialog(app: &App) -> &SavedDialog {
    match &app.modal {
        Some(Modal::CaptureSaved(d)) => d,
        other => panic!("no capture dialog: {other:?}"),
    }
}

#[test]
fn bang_flow_ends_with_dialog_showing_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app_in(dir.path());
    crate::app::update(&mut app, key('!'));
    for c in "boom".chars() {
        crate::app::update(&mut app, key(c));
    }
    let fx = crate::app::update(&mut app, crate::testutil::code(KeyCode::Enter));
    let d = dialog(&app);
    assert!(
        matches!(&fx[..], [Effect::ClipboardCopy { text, .. }] if *text == d.path.display().to_string())
    );
    let screen = crate::capture::render_screen_text(&app, 120, 40);
    assert!(screen.contains("Bug report saved"), "{screen}");
    assert!(screen.contains("capture-"), "{screen}");
    assert!(screen.contains("Note: boom"), "{screen}");
}

#[test]
fn dialog_keys_return_the_right_effects() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(dir.path(), 5, "why");
    let mut app = app_in(dir.path());
    let d = SavedDialog::new("Bug report saved", &path, Some("why"), 0, 10);
    let run = |app: &mut App, c: char| {
        app.modal = Some(Modal::CaptureSaved(d.clone()));
        let fx = saved_key(app, d.clone(), plain(KeyCode::Char(c)));
        (fx, app.modal.is_some())
    };
    let (fx, _) = run(&mut app, 'c');
    assert!(
        matches!(&fx[..], [Effect::ClipboardCopy { text, .. }] if *text == path.display().to_string())
    );
    let (fx, _) = run(&mut app, 'y');
    assert!(
        matches!(&fx[..], [Effect::ClipboardCopy { text, .. }] if text.contains("\"created_at_ms\""))
    );
    let (fx, _) = run(&mut app, 'm');
    assert!(matches!(&fx[..], [Effect::ClipboardCopy { text, .. }]
        if text.starts_with("Here is a vett bug report captured with `!`. Note: why.")
            && text.contains(&path.display().to_string())
            && text.contains("```json")));
    let (fx, _) = run(&mut app, 'o');
    assert!(matches!(&fx[..], [Effect::OpenPath { reveal: false, .. }]));
    let (fx, _) = run(&mut app, 'r');
    assert!(matches!(&fx[..], [Effect::OpenPath { reveal: true, .. }]));
    app.modal = None;
    saved_key(&mut app, d.clone(), plain(KeyCode::Esc));
    assert!(app.modal.is_none());
    saved_key(&mut app, d, plain(KeyCode::Char('b')));
    assert!(is_section(&app));
    assert_eq!(list_len(&app), 1);
}

#[test]
fn section_lists_newest_first_previews_and_deletes_with_confirm() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), 100, "older");
    let newer = write(dir.path(), 200, "newer");
    let mut app = app_in(dir.path());
    open_section(&mut app);
    assert_eq!(selected(&app).unwrap().note.as_deref(), Some("newer"));
    assert_eq!(
        app.settings.captures.preview_for.as_deref(),
        Some(newer.as_path())
    );
    let screen = crate::capture::render_screen_text(&app, 140, 40);
    assert!(
        screen.contains("newer") && screen.contains("older"),
        "{screen}"
    );
    assert!(screen.find("newer") < screen.find("older"));
    assert!(screen.contains("\"created_at_ms\": 200"), "{screen}");

    crate::app::update(&mut app, key('j'));
    assert_eq!(selected(&app).unwrap().note.as_deref(), Some("older"));
    assert!(preview_lines(&app) > 6);

    crate::app::update(&mut app, key('x'));
    assert!(dialog(&app).deleting);
    crate::app::update(&mut app, key('n'));
    assert_eq!(list_len(&app), 2);
    crate::app::update(&mut app, key('x'));
    crate::app::update(&mut app, key('y'));
    assert_eq!(list_len(&app), 1);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}

#[test]
fn draw_does_no_disk_io() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), 1, "cached");
    let mut app = app_in(dir.path());
    open_section(&mut app);
    std::fs::remove_dir_all(dir.path()).unwrap();
    let screen = crate::capture::render_screen_text(&app, 140, 40);
    assert!(screen.contains("cached"), "{screen}");
}
