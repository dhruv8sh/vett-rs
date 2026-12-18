//! Workflow profiles: the Settings › Workflows manager (current + saved profiles, JSON preview,
//! switch / save / copy / paste / import / export / delete) and the `W` quick menu.
//!
//! Side effects: clipboard access runs as [`Effect`]s (answered by `Msg::ClipboardCopied` /
//! `Msg::ClipboardPasted`); the small local profile files are read and written only on an
//! explicit user action or [`refresh`], never while drawing.

mod clipboard;
mod dialogs;
mod draw;
mod edit;
mod editor;
#[cfg(test)]
mod editor_tests;
mod keys;
mod profiles;
mod state;
#[cfg(test)]
mod tests;

pub use clipboard::on_clipboard;
pub use dialogs::{input_key, open_input};
pub use draw::draw;
pub(crate) use draw::tint;
pub use edit::{apply_edited_json, edit_effect, on_edited, parse_edited};
pub use editor::{editor_active, editor_key, editor_paste, editor_wheel};
pub use keys::{activate, on_settings_key, open_menu};
pub use profiles::{delete, open_delete_picker, switch};
pub use state::{
    Entry, JsonEdit, PreviewMode, SavedWorkflowSummary, WorkflowsState, list_len, nav, refresh,
    selected, sync,
};

use crate::app::App;
use crate::effect::Effect;
use clipboard::{copy_json, copy_link};
use dialogs::{confirm_delete, export_effect};
use keys::open_manager;
use profiles::{Applied, apply_payload, save_as, switch_inner};

/// The workflows directory, or why there is none.
pub(crate) fn workflows_dir_of(app: &App) -> Result<std::path::PathBuf, String> {
    app.effective_workflows_dir()
        .ok_or_else(|| "no workflows directory configured".to_string())
}

/// Lines a page key scrolls the JSON pane by.
const PAGE: u16 = 10;
/// Cache key of the "Current workspace" entry (profile names cannot contain `@`).
const CURRENT_KEY: &str = "@current";

/// Which [`InputDialog`] mode is currently active for workflows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkflowInputKind {
    Paste,
    Import,
    Export,
    SaveAs,
}

/// Sub-actions triggered from the `W` workflows menu, the page, or its confirmations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkflowAction {
    CopyJson,
    CopyLink,
    OpenInput(WorkflowInputKind),
    Switch(String),
    /// Switch although the current tabs are not saved anywhere.
    SwitchDiscard(String),
    OpenDeletePicker,
    Delete(String),
    /// Ask before deleting the profile (picker, page key and GUI button all land here).
    DeleteConfirmed(String),
    /// Open the selected workflow's JSON in `$EDITOR`.
    EditSelected,
    /// Close the in-app JSON editor, discarding its changes.
    CloseEditor,
    /// Re-open the editor with the text of the last edit that failed validation.
    ReopenEditor,
    /// Jump to Settings › Workflows.
    OpenManager,
    /// Save the current workflow under this name, replacing a profile of that name.
    SaveAsOverwrite(String),
    /// Write the selected workflow's JSON to this path, replacing the file.
    ExportOverwrite(String),
    /// Apply a pasted/imported payload (after confirming it replaces a profile).
    ApplyPayload {
        name: String,
        payload: String,
        untrusted: bool,
    },
}

/// Runs a [`WorkflowAction`].
pub fn perform(app: &mut App, action: WorkflowAction) -> Vec<Effect> {
    match action {
        WorkflowAction::CopyJson => copy_json(app),
        WorkflowAction::CopyLink => copy_link(app),
        WorkflowAction::OpenInput(kind) => open_input(app, kind),
        WorkflowAction::Switch(name) => {
            switch(app, &name);
            Vec::new()
        }
        WorkflowAction::SwitchDiscard(name) => {
            switch_inner(app, &name, true);
            Vec::new()
        }
        WorkflowAction::OpenDeletePicker => {
            open_delete_picker(app);
            Vec::new()
        }
        WorkflowAction::Delete(name) => {
            confirm_delete(app, &name);
            Vec::new()
        }
        WorkflowAction::DeleteConfirmed(name) => {
            delete(app, &name);
            Vec::new()
        }
        WorkflowAction::EditSelected => edit_effect(app),
        WorkflowAction::CloseEditor => {
            app.workflows.editor = None;
            Vec::new()
        }
        WorkflowAction::ReopenEditor => edit::reopen(app),
        WorkflowAction::OpenManager => open_manager(app),
        WorkflowAction::SaveAsOverwrite(name) => {
            if let Err(e) = save_as(app, &name, true) {
                app.error(e);
            }
            Vec::new()
        }
        WorkflowAction::ExportOverwrite(path) => export_effect(app, path),
        WorkflowAction::ApplyPayload {
            name,
            payload,
            untrusted,
        } => {
            match apply_payload(app, &name, &payload, untrusted, true) {
                Ok(Applied::Done(summary)) => app.info(summary),
                Ok(Applied::NeedsConfirm(_)) => {}
                Err(e) => app.error(e),
            }
            Vec::new()
        }
    }
}
