//! Flight-recorder helpers: tracing UI/state transitions and capturing diagnostic bundles.

use std::path::{Path, PathBuf};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEventKind};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use serde_json::json;
use vett_api::trace::{CaptureBundle, TraceKind, TraceSource, redact_input};
use vett_client::TraceTap;
use vett_client::trace::save_bundle;

use crate::app::{App, ViewId};
use crate::effect::Effect;
use crate::msg::Msg;
use crate::tabs::from_view;
use crate::ui;

const SNAPSHOT_COLS: u16 = 120;
const SNAPSHOT_ROWS: u16 = 38;

/// Renders `app`'s current frame into plain text using [`TestBackend`] for bug capture and script assertions.
#[must_use]
pub fn render_screen_text(app: &App, width: u16, height: u16) -> String {
    let backend = TestBackend::new(width.max(40), height.max(12));
    // infallible: TestBackend's error type is `Infallible`.
    let mut terminal = Terminal::new(backend).expect("TestBackend terminal init is infallible");
    let _ = terminal.draw(|frame| ui::draw(app, frame));
    let buf = terminal.backend().buffer();
    let mut lines = Vec::with_capacity(usize::from(buf.area.height));
    for y in 0..buf.area.height {
        let mut line = String::with_capacity(usize::from(buf.area.width));
        for x in 0..buf.area.width {
            line.push_str(buf[(x, y)].symbol());
        }
        lines.push(line.trim_end().to_string());
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
    lines.join("\n")
}

/// Records a `step` transition (input/message/navigation/effects) into `tap`, skipping high-frequency noise.
pub fn record_step(
    tap: &TraceTap,
    before_tab: &str,
    msg: &Msg,
    effects: &[Effect],
    after_tab: &str,
    text_input: bool,
) {
    match msg {
        Msg::Tick { .. } => return,
        Msg::Mouse { event, .. }
            if matches!(event.kind, MouseEventKind::Moved | MouseEventKind::Drag(_)) =>
        {
            return;
        }
        Msg::Key(k) => {
            tap.record(
                TraceSource::Tui,
                TraceKind::Input {
                    surface: "tui".into(),
                    input: key_input(k, text_input),
                },
            );
        }
        Msg::Mouse { event, .. } => {
            tap.record(
                TraceSource::Tui,
                TraceKind::Input {
                    surface: "tui".into(),
                    input: format!("{:?}@{},{}", event.kind, event.column, event.row),
                },
            );
        }
        other => {
            let (name, detail) = summarize_msg(other);
            tap.record(
                TraceSource::Tui,
                TraceKind::Msg {
                    name: name.to_string(),
                    detail,
                },
            );
        }
    }

    if before_tab != after_tab {
        tap.record(
            TraceSource::Tui,
            TraceKind::Navigation {
                from: before_tab.to_string(),
                to: after_tab.to_string(),
            },
        );
    }

    for fx in effects {
        tap.record(
            TraceSource::Tui,
            TraceKind::Effect {
                name: format!("{fx:?}")
                    .split([' ', '{', '('])
                    .next()
                    .unwrap_or("Effect")
                    .to_string(),
                detail: None,
            },
        );
    }
}

/// A readable key description ("Ctrl+c", "Enter", "a") passed through [`redact_input`], so typed
/// text never lands in a trace. While `text_input` (a modal, filter or editor is open) every plain
/// character is recorded as `<text>`; only Ctrl/Alt chords keep their key.
fn key_input(k: &KeyEvent, text_input: bool) -> String {
    let chord = k
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
    if text_input && !chord && matches!(k.code, KeyCode::Char(_)) {
        return "<text>".to_string();
    }
    let mut out = String::new();
    if k.modifiers.contains(KeyModifiers::CONTROL) {
        out.push_str("Ctrl+");
    }
    if k.modifiers.contains(KeyModifiers::ALT) {
        out.push_str("Alt+");
    }
    let name = match k.code {
        KeyCode::Char(' ') => "Space".to_string(),
        KeyCode::Char(c) => c.to_string(),
        KeyCode::Enter => "Enter".into(),
        KeyCode::Esc => "Esc".into(),
        KeyCode::Tab => "Tab".into(),
        KeyCode::BackTab => "BackTab".into(),
        KeyCode::Backspace => "Backspace".into(),
        KeyCode::Delete => "Delete".into(),
        KeyCode::Insert => "Insert".into(),
        KeyCode::Up => "Up".into(),
        KeyCode::Down => "Down".into(),
        KeyCode::Left => "Left".into(),
        KeyCode::Right => "Right".into(),
        KeyCode::Home => "Home".into(),
        KeyCode::End => "End".into(),
        KeyCode::PageUp => "PageUp".into(),
        KeyCode::PageDown => "PageDown".into(),
        KeyCode::F(n) => format!("F{n}"),
        _ => return "<text>".to_string(),
    };
    out.push_str(&name);
    redact_input(&out)
}

/// `app.captures_dir`, else the platform captures directory (never the working directory).
#[must_use]
pub fn captures_dir_or_default(app: &App) -> PathBuf {
    // Tests must set `captures_dir` (see `testutil::app_fresh`); never fall back to the real one.
    debug_assert!(
        !cfg!(test) || app.captures_dir.is_some(),
        "a test captured without app.captures_dir; it would write to the user's real directory"
    );
    app.captures_dir.clone().unwrap_or_else(|| {
        vett_paths::Paths::resolve().map_or_else(
            |_| std::env::temp_dir().join("vett-captures"),
            |p| p.captures_dir(),
        )
    })
}

fn summarize_msg(msg: &Msg) -> (&'static str, Option<String>) {
    match msg {
        Msg::Loaded(l) => ("Loaded", Some(l.resource().label().to_string())),
        Msg::FetchFailed { resource, error } => (
            "FetchFailed",
            Some(format!("{}: {error}", resource.label())),
        ),
        Msg::Failed { what, error } => ("Failed", Some(format!("{what}: {}", error.message))),
        Msg::Event(ev) => ("Event", Some(ev.kind.clone())),
        Msg::Connection(c) => ("Connection", Some(format!("{c:?}"))),
        Msg::Done(d) => (
            "Done",
            Some(
                format!("{d:?}")
                    .split([' ', '{', '('])
                    .next()
                    .unwrap_or("Done")
                    .to_string(),
            ),
        ),
        other => (
            "Msg",
            Some(
                format!("{other:?}")
                    .split([' ', '{', '('])
                    .next()
                    .unwrap_or("Msg")
                    .to_string(),
            ),
        ),
    }
}

/// Builds a [`CaptureBundle`] from the current [`App`] state.
#[must_use]
pub fn build_bundle(
    app: &App,
    surface: &str,
    note: Option<String>,
    query_override: Option<String>,
    screenshot_path: Option<String>,
) -> CaptureBundle {
    let tap = app.trace.clone().unwrap_or_default();
    let active_view = from_view(app.view).as_str().to_string();
    let active_tab = app.active_tab.clone().or_else(|| Some(active_view.clone()));
    let query = query_override.or_else(|| app.active_tab_spec().map(|t| t.query.clone()));
    // The settings view shows values (tokens, paths): never put its screen in a bundle.
    let screen_text = Some(if app.view == ViewId::Settings {
        "<redacted: settings view>".to_string()
    } else {
        render_screen_text(app, SNAPSHOT_COLS, SNAPSHOT_ROWS)
    });
    let state_summary = json!({
        "connection": format!("{:?}", app.connection),
        "status": app.status.as_ref().map(|s| json!({ "text": s.text, "error": s.error })),
        "modal": app.modal.as_ref().map(|m| format!("{m:?}").split([' ', '{', '(']).next().unwrap_or("Modal").to_string()),
        "counts": {
            "projects": app.data.projects.as_ref().map(Vec::len),
            "prs": app.data.my_prs.as_ref().map(|l| l.items.len()),
            "reviews": app.data.reviews.as_ref().map(Vec::len),
            "tasks": app.data.tasks.as_ref().map(Vec::len),
            "builds": app.data.builds.as_ref().map(Vec::len),
            "worktrees": app.data.worktrees.as_ref().map(|w| w.items.len()),
        },
        "script_errors": app.script_errors.iter().collect::<Vec<_>>(),
    });
    tap.capture_bundle(
        surface,
        note,
        active_tab,
        Some(active_view),
        query,
        app.focused_projects.clone(),
        screen_text,
        screenshot_path,
        state_summary,
    )
}

/// Builds and writes a [`CaptureBundle`] to `captures_dir` (or `exact_path`).
pub fn write_bundle(
    app: &App,
    surface: &str,
    note: Option<String>,
    captures_dir: &Path,
    exact_path: Option<&Path>,
    query_override: Option<String>,
    screenshot_path: Option<String>,
) -> std::io::Result<PathBuf> {
    let bundle = build_bundle(app, surface, note, query_override, screenshot_path);
    save_bundle(captures_dir, exact_path, &bundle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::step;
    use crate::testutil::{code, key};

    fn input_records(app: &App) -> Vec<String> {
        app.trace
            .as_ref()
            .unwrap()
            .snapshot()
            .into_iter()
            .filter_map(|e| match e.kind {
                TraceKind::Input { input, .. } => Some(input),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn typing_into_a_modal_records_no_text() {
        let mut app = crate::testutil::app();
        app.trace = Some(vett_client::TraceTap::new(64));
        step(&mut app, key('!'));
        assert!(app.modal.is_some());
        for c in "secret".chars() {
            step(&mut app, key(c));
        }
        step(&mut app, code(KeyCode::Enter));
        // The bundle must land in the test scratch directory, not the user's real one.
        let status = match &app.modal {
            Some(crate::app::Modal::CaptureSaved(d)) => d.path.display().to_string(),
            _ => String::new(),
        };
        let scratch = crate::testutil::test_captures_dir();
        assert!(
            status.contains(&scratch.display().to_string()),
            "capture left the test dir: {status}"
        );
        let records = input_records(&app);
        let joined = records.join("|");
        assert!(!joined.contains("secret"), "{joined}");
        assert!(!records.iter().any(|r| r == "s" || r == "e"), "{joined}");
        assert!(records.iter().any(|r| r == "<text>"), "{joined}");
        assert!(records.iter().any(|r| r == "Enter"), "{joined}");
        let all = format!("{:?}", app.trace.as_ref().unwrap().snapshot());
        assert!(!all.contains("secret"), "{all}");
    }

    #[test]
    fn key_input_names_chords_and_redacts_plain_chars() {
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(key_input(&ctrl_c, true), "Ctrl+c");
        let a = KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE);
        assert_eq!(key_input(&a, false), "<text>");
        assert_eq!(key_input(&a, true), "<text>");
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert_eq!(key_input(&esc, true), "Esc");
    }

    #[test]
    fn settings_view_bundle_redacts_screen() {
        let mut app = crate::testutil::app();
        app.view = ViewId::Settings;
        let bundle = build_bundle(&app, "tui", None, None, None);
        assert_eq!(
            bundle.screen_text.as_deref(),
            Some("<redacted: settings view>")
        );
    }
}
