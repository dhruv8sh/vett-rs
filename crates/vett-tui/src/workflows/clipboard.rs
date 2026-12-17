use vett_api::flow::{DeepLink, MAX_IMPORT_BYTES, TabConfigFile};
use vett_client::flow::{load_workflow, workflow_json};

use crate::app::{App, Modal};
use crate::effect::Effect;
use crate::msg::Msg;
use crate::widgets::{InputDialog, TextField};

use super::WorkflowInputKind;
use super::state::{Entry, selected};

pub(super) fn selected_config(app: &App) -> Result<TabConfigFile, String> {
    match selected(app) {
        Entry::Current => Ok(app.tab_config.clone()),
        Entry::Saved(name) => {
            let dir = app
                .effective_workflows_dir()
                .ok_or("no workflows directory configured")?;
            load_workflow(&dir, &name)
        }
    }
}

pub(super) fn copy_json(app: &mut App) -> Vec<Effect> {
    match selected_config(app) {
        Ok(cfg) => vec![Effect::ClipboardCopy {
            what: format!(
                "workflow JSON ({} custom tab(s) of {})",
                cfg.tabs.len(),
                selected(app).label()
            ),
            text: workflow_json(&cfg),
        }],
        Err(e) => {
            app.error(e);
            Vec::new()
        }
    }
}

pub(super) fn copy_link(app: &mut App) -> Vec<Effect> {
    match selected_config(app) {
        Ok(cfg) => vec![Effect::ClipboardCopy {
            what: format!("vett:// link ({} custom tab(s))", cfg.tabs.len()),
            text: DeepLink::Workflow {
                config: Box::new(cfg),
            }
            .to_uri(),
        }],
        Err(e) => {
            app.error(e);
            Vec::new()
        }
    }
}

/// Answers of the clipboard effects.
pub fn on_clipboard(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::ClipboardCopied { what, result } => match result {
            Ok(()) => app.info(format!("copied {what} to the clipboard")),
            Err(e) => app.error(format!("clipboard copy failed: {e}")),
        },
        Msg::ClipboardPasted(result) => {
            // Something else (a dialog) took over while the clipboard was read.
            if app.modal.is_some() {
                match result {
                    Err(e) => app.error(format!("cannot read the clipboard: {e}")),
                    Ok(_) => app.info("clipboard paste ignored: another dialog is open"),
                }
                return Vec::new();
            }
            match result {
                Ok(text) => open_paste_dialog(app, &text, None),
                Err(e) => {
                    open_paste_dialog(app, "", Some(format!("cannot read the clipboard: {e}")));
                }
            }
        }
        _ => {}
    }
    Vec::new()
}

fn open_paste_dialog(app: &mut App, clip: &str, error: Option<String>) {
    let clip = clip.trim();
    let (payload, error) = if clip.len() > MAX_IMPORT_BYTES {
        (
            "",
            Some(format!(
                "clipboard holds {} KiB; the limit is {} KiB",
                clip.len().div_ceil(1024),
                MAX_IMPORT_BYTES / 1024
            )),
        )
    } else {
        (clip, error)
    };
    let mut payload_field = TextField::new("Payload (JSON or vett://)")
        .with_value(payload)
        .with_hint("paste workflow JSON, tab JSON, or vett:// link");
    if !payload.is_empty() {
        payload_field = payload_field.with_hint(format!(
            "{} KiB from the clipboard",
            payload.len().div_ceil(1024)
        ));
    }
    let mut dialog = InputDialog::new(
        "Paste new workflow",
        vec![
            TextField::new("Save as workflow").with_hint("name of the new profile"),
            payload_field,
        ],
    )
    .with_submit("paste");
    if payload.is_empty() {
        dialog.focus = 1;
    }
    dialog.error = error;
    app.modal = Some(Modal::WorkflowInput {
        kind: WorkflowInputKind::Paste,
        dialog,
    });
}
