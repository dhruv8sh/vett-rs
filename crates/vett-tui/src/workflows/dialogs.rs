use crossterm::event::KeyEvent;
use vett_client::flow::workflow_json;

use crate::app::{Action, App, Modal};
use crate::effect::Effect;
use crate::widgets::{ConfirmDialog, InputDialog, InputKey, TextField};

use super::clipboard::selected_config;
use super::profiles::{Applied, SaveOutcome, apply_payload, save_as};
use super::{WorkflowAction, WorkflowInputKind};

pub(super) fn confirm_delete(app: &mut App, name: &str) {
    let dialog = ConfirmDialog::new(
        format!("Delete workflow `{name}`?"),
        vec![format!("Delete workflow `{name}`? This can't be undone.")],
    )
    .with_key('y', "delete");
    app.confirm(
        dialog,
        Action::Workflow(WorkflowAction::DeleteConfirmed(name.to_string())),
    );
}

/// Opens the dialog of `kind` (paste first reads the clipboard through an effect).
pub fn open_input(app: &mut App, kind: WorkflowInputKind) -> Vec<Effect> {
    let dialog = match kind {
        WorkflowInputKind::Paste => return vec![Effect::ClipboardPaste],
        WorkflowInputKind::Import => InputDialog::new(
            "Import workflow",
            vec![
                TextField::new("Source (file, JSON, or vett://)")
                    .with_hint("e.g. vett-workflow.json or vett://workflow?json=..."),
                TextField::new("Save as workflow (optional)")
                    .with_hint("blank = apply to current tabs (detaches from active workflow)"),
            ],
        )
        .with_submit("import"),
        WorkflowInputKind::Export => InputDialog::new(
            "Export workflow to file",
            vec![TextField::new("File path").with_value("vett-workflow.json")],
        )
        .with_submit("export"),
        WorkflowInputKind::SaveAs => InputDialog::new(
            "Save current workflow as",
            vec![TextField::new("Workflow name").with_hint("e.g. pr-triage")],
        )
        .with_submit("save"),
    };
    app.modal = Some(Modal::WorkflowInput { kind, dialog });
    Vec::new()
}

pub fn input_key(
    app: &mut App,
    kind: WorkflowInputKind,
    mut dialog: InputDialog,
    key: KeyEvent,
) -> Vec<Effect> {
    match dialog.key(key) {
        InputKey::Cancel => Vec::new(),
        InputKey::Handled => {
            app.modal = Some(Modal::WorkflowInput { kind, dialog });
            Vec::new()
        }
        InputKey::Submit => submit_input(app, kind, dialog),
    }
}

fn reopen(app: &mut App, kind: WorkflowInputKind, mut dialog: InputDialog, error: String) {
    dialog.error = Some(error);
    app.modal = Some(Modal::WorkflowInput { kind, dialog });
}

fn submit_input(app: &mut App, kind: WorkflowInputKind, dialog: InputDialog) -> Vec<Effect> {
    match kind {
        WorkflowInputKind::Export => {
            let path = dialog.value(0).trim().to_string();
            if path.is_empty() {
                reopen(app, kind, dialog, "File path cannot be empty".into());
                return Vec::new();
            }
            if std::path::Path::new(&path).exists() {
                let confirm = ConfirmDialog::new(
                    format!("Overwrite {path}?"),
                    vec![format!("{path} already exists and will be replaced.")],
                )
                .with_key('y', "overwrite");
                app.confirm(
                    confirm,
                    Action::Workflow(WorkflowAction::ExportOverwrite(path)),
                );
                return Vec::new();
            }
            export_effect(app, path)
        }
        WorkflowInputKind::SaveAs => {
            let raw = dialog.value(0).to_string();
            match save_as(app, &raw, false) {
                Ok(SaveOutcome::Done | SaveOutcome::Confirming) => {}
                Err(e) => reopen(app, kind, dialog, e),
            }
            Vec::new()
        }
        WorkflowInputKind::Paste => {
            let name = dialog.value(0).trim().to_string();
            if name.is_empty() {
                reopen(app, kind, dialog, "Name the new workflow".into());
                return Vec::new();
            }
            let payload = dialog.value(1).to_string();
            submit_payload(app, kind, dialog, &name, &payload, true)
        }
        WorkflowInputKind::Import => {
            let (name, payload) = (
                dialog.value(1).trim().to_string(),
                dialog.value(0).to_string(),
            );
            submit_payload(app, kind, dialog, &name, &payload, false)
        }
    }
}

fn submit_payload(
    app: &mut App,
    kind: WorkflowInputKind,
    dialog: InputDialog,
    name: &str,
    payload: &str,
    untrusted: bool,
) -> Vec<Effect> {
    match apply_payload(app, name, payload, untrusted, false) {
        Ok(Applied::Done(summary)) => app.info(summary),
        Ok(Applied::NeedsConfirm(safe)) => confirm_overwrite_profile(
            app,
            &safe,
            Action::Workflow(WorkflowAction::ApplyPayload {
                name: safe.clone(),
                payload: payload.to_string(),
                untrusted,
            }),
        ),
        Err(e) => reopen(app, kind, dialog, e),
    }
    Vec::new()
}

pub(super) fn confirm_overwrite_profile(app: &mut App, name: &str, on_yes: Action) {
    let dialog = ConfirmDialog::new(
        format!("Replace workflow '{name}'?"),
        vec![format!(
            "A saved workflow named '{name}' already exists and will be overwritten."
        )],
    )
    .with_key('y', "overwrite");
    app.confirm(dialog, on_yes);
}

pub(super) fn export_effect(app: &mut App, path: String) -> Vec<Effect> {
    match selected_config(app) {
        Ok(cfg) => vec![Effect::WriteFile {
            path,
            text: workflow_json(&cfg),
        }],
        Err(e) => {
            app.error(e);
            Vec::new()
        }
    }
}
