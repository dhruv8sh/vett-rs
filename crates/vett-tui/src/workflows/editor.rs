//! The in-app workflow JSON editor of Settings › Workflows (`o`): a [`TextArea`] over the
//! JSON preview. While it is open it takes every key (so `q`, digits, `tab`, `!` and `?` type
//! text); `ctrl+s` saves through [`apply_edited_json`] (the same validation as `$EDITOR` and
//! the GUI) and keeps the text, with the error and its line, when that fails; `esc` closes
//! (asking first when there are unsaved changes); `ctrl+e` hands the text to `$EDITOR`.
//! The editor lives in [`WorkflowsState`](super::WorkflowsState), not per tab: Settings has
//! no custom tabs, and a click elsewhere only hides it until Workflows is shown again.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;

use crate::app::{Action, App, ViewId};
use crate::effect::Effect;
use crate::widgets::hits::{PaneId, TableHit};
use crate::widgets::{ConfirmDialog, TextArea, TextAreaError};

use super::WorkflowAction;
use super::edit::{apply_edited_json, json_of, target_of};
use super::state::{Entry, selected};

/// Rows the wheel scrolls the editor by.
const WHEEL: isize = 3;

/// An editing session: which workflow, the text it started from, the text, the last error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowEditor {
    entry: Entry,
    original: String,
    area: TextArea,
    /// Why the last save failed (`line L, column C: …`); cleared by the next edit.
    error: Option<String>,
}

impl WorkflowEditor {
    fn dirty(&self) -> bool {
        self.area.text() != self.original
    }

    /// Text typed so far.
    #[must_use]
    pub fn text(&self) -> String {
        self.area.text()
    }

    /// The last save error.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The edited workflow.
    #[must_use]
    pub fn entry(&self) -> &Entry {
        &self.entry
    }
}

/// Whether the editor is open and showing (keys, paste and the wheel belong to it).
#[must_use]
pub fn editor_active(app: &App) -> bool {
    app.workflows.editor.is_some()
        && app.view == ViewId::Settings
        && crate::views::settings::is_workflows(app)
}

/// `o`: opens the editor on the selected workflow's JSON.
pub(super) fn open(app: &mut App) -> Vec<Effect> {
    let entry = selected(app);
    match json_of(app, &entry) {
        Ok(json) => {
            app.workflows.editor = Some(WorkflowEditor {
                entry,
                area: TextArea::new(&json),
                original: json,
                error: None,
            });
        }
        Err(e) => app.error(e),
    }
    Vec::new()
}

/// A key while the editor is open; `None` when it is not (the key is not ours).
pub fn editor_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    if !editor_active(app) {
        return None;
    }
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let fx = match key.code {
        KeyCode::Char('s') if ctrl => {
            save(app);
            Vec::new()
        }
        KeyCode::Char('e') if ctrl => external(app),
        KeyCode::Esc => {
            close(app);
            Vec::new()
        }
        _ => {
            if let Some(ed) = app.workflows.editor.as_mut() {
                let before = ed.error.is_some().then(|| ed.area.text());
                if ed.area.key(key) && before.is_some_and(|b| b != ed.area.text()) {
                    ed.error = None;
                }
            }
            Vec::new()
        }
    };
    Some(fx)
}

/// Pasted text into the open editor; false when there is none.
pub fn editor_paste(app: &mut App, text: &str) -> bool {
    if !editor_active(app) {
        return false;
    }
    if let Some(ed) = app.workflows.editor.as_mut() {
        ed.area.paste(text);
        ed.error = None;
    }
    true
}

/// The wheel over the open editor; false when there is none.
pub fn editor_wheel(app: &mut App, up: bool) -> bool {
    if !editor_active(app) {
        return false;
    }
    if let Some(ed) = &app.workflows.editor {
        ed.area.scroll_rows(if up { -WHEEL } else { WHEEL });
    }
    true
}

fn close(app: &mut App) {
    let Some(ed) = &app.workflows.editor else {
        return;
    };
    if ed.dirty() {
        let dialog = ConfirmDialog::new(
            format!("Discard changes to {}?", ed.entry.label()),
            vec!["The edits have not been saved.".to_string()],
        );
        app.confirm(dialog, Action::Workflow(WorkflowAction::CloseEditor));
    } else {
        app.workflows.editor = None;
    }
}

fn save(app: &mut App) {
    let Some((entry, text)) = app
        .workflows
        .editor
        .as_ref()
        .map(|e| (e.entry.clone(), e.area.text()))
    else {
        return;
    };
    match apply_edited_json(app, &entry, &text) {
        Ok(summary) => {
            app.workflows.editor = None;
            // Re-read the preview of what was just saved.
            app.workflows.preview_for = None;
            super::sync(app);
            app.info(summary);
        }
        Err(e) => {
            if let Some(ed) = app.workflows.editor.as_mut() {
                if let Some((row, col)) = error_pos(&e) {
                    ed.area.set_cursor(row, col);
                }
                ed.error = Some(e);
            }
        }
    }
}

/// `ctrl+e`: the text (edits included) goes to `$VISUAL`/`$EDITOR`; the in-app editor closes.
fn external(app: &mut App) -> Vec<Effect> {
    let Some(ed) = app.workflows.editor.take() else {
        return Vec::new();
    };
    vec![Effect::Edit {
        initial: ed.area.text(),
        suffix: ".json".to_string(),
        target: target_of(&ed.entry),
    }]
}

/// The 0-based (row, column) of a `line L, column C: …` error.
fn error_pos(msg: &str) -> Option<(usize, usize)> {
    let rest = msg.strip_prefix("line ")?;
    let (line, rest) = rest.split_once(", column ")?;
    let (col, _) = rest.split_once(':')?;
    Some((
        line.parse::<usize>().ok()?.checked_sub(1)?,
        col.parse::<usize>().ok()?.saturating_sub(1),
    ))
}

/// Draws the editor into `area` (the JSON pane).
pub(super) fn draw(ed: &WorkflowEditor, app: &App, frame: &mut Frame, area: Rect) {
    let (row, _) = ed.area.cursor();
    let title = format!(
        " Editing {}{} · line {}/{} ",
        ed.entry.label(),
        if ed.dirty() { " *" } else { "" },
        row + 1,
        ed.area.lines().len()
    );
    let error = ed.error.as_deref().map(|message| TextAreaError {
        message,
        row: error_pos(message).map(|(r, _)| r),
    });
    ed.area.render(frame, area, Line::from(title), error);
    app.hits.table(TableHit {
        pane: PaneId::SettingsRows,
        area,
        rows: Vec::new(),
        checkbox: None,
    });
}
