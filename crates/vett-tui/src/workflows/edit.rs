//! Editing a workflow's JSON directly: the text is parsed and validated before anything is
//! saved, and a failed edit is kept so it can be corrected (never lost).

use vett_api::flow::TabConfigFile;
use vett_client::flow::{
    list_workflows, load_workflow, load_workflow_json, save_workflow, workflow_json,
};

use crate::app::{Action, App};
use crate::effect::{EditTarget, Effect};
use crate::widgets::ConfirmDialog;

use super::profiles::{after_replace, restore};
use super::state::{Entry, selected};
use super::{WorkflowAction, workflows_dir_of};

/// Parses and validates edited workflow JSON. Errors read `line L, column C: message` for
/// syntax and type problems, and name the tab (and rule) for validation problems.
///
/// # Errors
/// The syntax, type or validation problem.
pub fn parse_edited(text: &str) -> Result<TabConfigFile, String> {
    let config: TabConfigFile = serde_json::from_str(text).map_err(|e| {
        let msg = e.to_string();
        let msg = msg
            .rsplit_once(" at line ")
            .map_or(msg.as_str(), |(head, _)| head);
        if e.line() == 0 {
            msg.to_string()
        } else {
            format!("line {}, column {}: {msg}", e.line(), e.column())
        }
    })?;
    config.validate()?;
    Ok(config)
}

/// Saves edited JSON for `target`: the live workspace (written through to `tabs.json` and the
/// active profile) or a saved profile (also the live workspace when that profile is active).
/// Returns a summary line; nothing changes on `Err`.
///
/// # Errors
/// Syntax, type or validation problems, or a failed write.
pub fn apply_edited_json(app: &mut App, target: &Entry, text: &str) -> Result<String, String> {
    let config = parse_edited(text)?;
    match target {
        Entry::Current => replace_current(app, config),
        Entry::Saved(name) => {
            let active = app.active_workflow.as_deref() == Some(name.as_str());
            if active {
                return replace_current(app, config).map(|s| s.replace("workspace", name));
            }
            let dir = workflows_dir_of(app)?;
            if list_workflows(&dir)?.contains(name) && load_workflow(&dir, name)? == config {
                return Ok("no changes".to_string());
            }
            save_workflow(&dir, name, &config)?;
            super::refresh(app);
            Ok(format!("saved workflow '{name}'"))
        }
    }
}

fn replace_current(app: &mut App, config: TabConfigFile) -> Result<String, String> {
    if config == app.tab_config {
        return Ok("no changes".to_string());
    }
    let before = (app.tab_config.clone(), app.active_workflow.clone());
    app.tab_config = config;
    if let Err(e) = crate::tabs::persist_tab_config(app) {
        return Err(restore(app, before, e));
    }
    after_replace(app);
    Ok(format!(
        "saved workspace ({} custom tab(s))",
        app.tab_config.tabs.len()
    ))
}

pub(super) fn target_of(entry: &Entry) -> EditTarget {
    EditTarget::Workflow(match entry {
        Entry::Current => None,
        Entry::Saved(name) => Some(name.clone()),
    })
}

pub(super) fn json_of(app: &App, entry: &Entry) -> Result<String, String> {
    match entry {
        Entry::Current => Ok(workflow_json(&app.tab_config)),
        Entry::Saved(name) => load_workflow_json(&workflows_dir_of(app)?, name),
    }
}

/// `o`: open the selected workflow's JSON in `$VISUAL`/`$EDITOR`.
pub fn edit_effect(app: &mut App) -> Vec<Effect> {
    let entry = selected(app);
    match json_of(app, &entry) {
        Ok(initial) => vec![Effect::Edit {
            initial,
            suffix: ".json".to_string(),
            target: target_of(&entry),
        }],
        Err(e) => {
            app.error(e);
            Vec::new()
        }
    }
}

/// The editor returned `text` for workflow `name` (`None`: the current workspace).
pub fn on_edited(app: &mut App, name: Option<&str>, text: &str) -> Vec<Effect> {
    let entry = name.map_or(Entry::Current, |n| Entry::Saved(n.to_string()));
    match apply_edited_json(app, &entry, text) {
        Ok(summary) => {
            app.workflows.pending_edit = None;
            app.info(summary);
        }
        Err(e) => {
            app.workflows.pending_edit = Some((entry.clone(), text.to_string()));
            let dialog = ConfirmDialog::new(
                format!("Cannot save {}", entry.label()),
                e.lines().map(str::to_string).collect(),
            )
            .with_key('e', "re-open editor with my edits")
            .with_esc("discard my edits");
            app.confirm(dialog, Action::Workflow(WorkflowAction::ReopenEditor));
        }
    }
    Vec::new()
}

/// Re-opens the editor on the text of the last failed edit.
pub(super) fn reopen(app: &mut App) -> Vec<Effect> {
    let Some((entry, text)) = app.workflows.pending_edit.clone() else {
        return Vec::new();
    };
    vec![Effect::Edit {
        initial: text,
        suffix: ".json".to_string(),
        target: target_of(&entry),
    }]
}
