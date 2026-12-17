use vett_api::flow::{TabConfigFile, parse_workflow_import};
use vett_client::flow::{
    apply_workflow_import, delete_workflow as remove_saved_workflow, has_unsaved_tabs,
    list_workflows, load_workflow, load_workflow_import, sanitize_workflow_name, save_workflow,
    set_active_workflow,
};

use crate::app::{Action, App, ViewId};
use crate::widgets::{ConfirmDialog, Picker};

use super::dialogs::confirm_overwrite_profile;
use super::state::refresh;
use super::{WorkflowAction, WorkflowInputKind};

pub(super) enum SaveOutcome {
    Done,
    /// An overwrite confirmation was opened instead.
    Confirming,
}

pub(super) enum Applied {
    Done(String),
    NeedsConfirm(String),
}

fn workflows_dir(app: &App) -> Result<std::path::PathBuf, String> {
    app.effective_workflows_dir()
        .ok_or_else(|| "no workflows directory configured".to_string())
}

/// Saves the current workflow as profile `raw` and makes it active.
pub(super) fn save_as(app: &mut App, raw: &str, force: bool) -> Result<SaveOutcome, String> {
    let dir = workflows_dir(app)?;
    let safe = sanitize_workflow_name(raw)?;
    if !force && list_workflows(&dir)?.contains(&safe) {
        confirm_overwrite_profile(
            app,
            &safe,
            Action::Workflow(WorkflowAction::SaveAsOverwrite(safe.clone())),
        );
        return Ok(SaveOutcome::Confirming);
    }
    save_workflow(&dir, &safe, &app.tab_config)?;
    set_active_workflow(&dir, Some(&safe))?;
    app.active_workflow = Some(safe.clone());
    refresh(app);
    app.info(format!("saved active workflow as '{safe}'"));
    Ok(SaveOutcome::Done)
}

pub(super) fn apply_payload(
    app: &mut App,
    name_raw: &str,
    payload: &str,
    untrusted: bool,
    force: bool,
) -> Result<Applied, String> {
    // A pasted payload is untrusted data: parse it only, never open a path it names.
    let import = if untrusted {
        parse_workflow_import(payload)?
    } else {
        load_workflow_import(payload)?
    };
    let name = name_raw.trim();
    let named = if name.is_empty() {
        None
    } else {
        let safe = sanitize_workflow_name(name)?;
        if !force && list_workflows(&workflows_dir(app)?)?.contains(&safe) {
            return Ok(Applied::NeedsConfirm(safe));
        }
        Some(safe)
    };
    let before = (app.tab_config.clone(), app.active_workflow.clone());
    let summary = match store_import(app, import, named.as_deref()) {
        Ok(summary) => summary,
        Err(e) => return Err(restore(app, before, e)),
    };
    after_replace(app);
    Ok(Applied::Done(match named {
        Some(n) => format!("{summary}; saved & activated '{n}'"),
        None => summary,
    }))
}

/// Saves the workspace as profile `safe`, activates it and writes `tabs.json`; a profile this
/// call created is removed again on failure.
fn store_named(app: &mut App, safe: &str) -> Result<(), String> {
    // The profile first, so the write-through lands in it and not in the old one.
    let dir = workflows_dir(app)?;
    let existed = list_workflows(&dir)?.iter().any(|n| n == safe);
    let stored = save_workflow(&dir, safe, &app.tab_config)
        .and_then(|_| set_active_workflow(&dir, Some(safe)))
        .and_then(|()| {
            app.active_workflow = Some(safe.to_string());
            crate::tabs::persist_tab_config(app)
        });
    if stored.is_err() && !existed {
        let _ = remove_saved_workflow(&dir, safe);
    }
    stored
}

fn store_import(
    app: &mut App,
    import: vett_api::flow::WorkflowImport,
    named: Option<&str>,
) -> Result<String, String> {
    let full_replace = matches!(import, vett_api::flow::WorkflowImport::Config(_));
    let summary = apply_workflow_import(&mut app.tab_config, import, false)?;
    if let Some(safe) = named {
        store_named(app, safe)?;
    } else {
        if full_replace && let Some(dir) = app.effective_workflows_dir() {
            // The config no longer matches the active profile: detach before persisting,
            // or the write-through would overwrite that profile.
            set_active_workflow(&dir, None)?;
            app.active_workflow = None;
        }
        crate::tabs::persist_tab_config(app)?;
    }
    Ok(summary)
}

/// Puts the config and active profile back after a failed change (including `tabs.json`).
/// Returns `e` with any secondary rollback failure appended.
pub(super) fn restore(
    app: &mut App,
    (config, active): (TabConfigFile, Option<String>),
    e: String,
) -> String {
    app.tab_config = config;
    let mut secondary = None;
    if app.active_workflow != active
        && let Some(dir) = app.effective_workflows_dir()
        && let Err(err) = set_active_workflow(&dir, active.as_deref())
    {
        secondary = Some(err);
    }
    app.active_workflow = active;
    if secondary.is_none()
        && let Err(err) = crate::tabs::persist_tab_config(app)
    {
        secondary = Some(err);
    }
    match secondary {
        Some(err) => format!("{e} (rollback also failed: {err})"),
        None => e,
    }
}

/// Bookkeeping after `tab_config` was replaced.
pub(super) fn after_replace(app: &mut App) {
    app.transient_tab = None;
    app.normalize_active_tab();
    if app.view != ViewId::Settings {
        focus_first_tab(app);
    }
    refresh(app);
}

/// Switches to profile `name`; unsaved tabs ask first.
pub fn switch(app: &mut App, name: &str) {
    switch_inner(app, name, false);
}

pub(super) fn switch_inner(app: &mut App, name: &str, discard: bool) {
    let dir = match workflows_dir(app) {
        Ok(d) => d,
        Err(e) => return app.error(e),
    };
    let Ok(safe) = sanitize_workflow_name(name) else {
        return app.error(format!("invalid workflow name '{name}'"));
    };
    if app.active_workflow.as_deref() == Some(safe.as_str()) {
        return app.info(format!("workflow '{safe}' is already active"));
    }
    if !discard && has_unsaved_tabs(&app.tab_config, &dir, app.active_workflow.as_deref()) {
        let dialog = ConfirmDialog::new(
            "Current tabs aren't saved",
            vec![format!(
                "Switching to '{safe}' replaces your {} unsaved custom tab(s).",
                app.tab_config.tabs.len()
            )],
        )
        .with_key('d', "discard & switch")
        .with_extra('s', "save as…");
        app.confirm_with(
            dialog,
            Action::Workflow(WorkflowAction::SwitchDiscard(safe)),
            vec![(
                's',
                Action::Workflow(WorkflowAction::OpenInput(WorkflowInputKind::SaveAs)),
            )],
        );
        return;
    }
    let loaded = match load_workflow(&dir, &safe) {
        Ok(cfg) => cfg,
        Err(e) => return app.error(e),
    };
    let before = (app.tab_config.clone(), app.active_workflow.clone());
    app.tab_config = loaded;
    // Active first: the write-through then rewrites the target profile with itself.
    let result = set_active_workflow(&dir, Some(&safe)).and_then(|()| {
        app.active_workflow = Some(safe.clone());
        crate::tabs::persist_tab_config(app)
    });
    if let Err(e) = result {
        let e = restore(app, before, e);
        return app.error(e);
    }
    after_replace(app);
    app.info(format!(
        "switched to workflow '{safe}' ({} custom tab(s))",
        app.tab_config.tabs.len()
    ));
}

pub fn open_delete_picker(app: &mut App) {
    let Some(dir) = app.effective_workflows_dir() else {
        app.info("no saved workflows");
        return;
    };
    let saved = match list_workflows(&dir) {
        Ok(saved) => saved,
        Err(e) => return app.error(format!("cannot list workflows: {e}")),
    };
    if saved.is_empty() {
        app.info("no saved workflows to delete");
        return;
    }
    let actions = saved
        .iter()
        .cloned()
        .map(|name| Action::Workflow(WorkflowAction::Delete(name)))
        .collect();
    app.pick(Picker::new("Delete saved workflow", saved), actions);
}

pub fn delete(app: &mut App, name: &str) {
    let Some(dir) = app.effective_workflows_dir() else {
        return;
    };
    match remove_saved_workflow(&dir, name) {
        Ok(true) => {
            let mut note = format!("deleted workflow '{name}'");
            if app.active_workflow.as_deref() == Some(name) {
                app.active_workflow = None;
                if let Err(e) = set_active_workflow(&dir, None) {
                    refresh(app);
                    return app.error(format!(
                        "deleted '{name}', but cannot clear the active profile: {e}"
                    ));
                }
                note.push_str(" (it was active; tabs kept as unsaved)");
            }
            refresh(app);
            app.info(note);
        }
        Ok(false) => app.info(format!("workflow '{name}' not found")),
        Err(e) => app.error(e),
    }
}

fn focus_first_tab(app: &mut App) {
    if let Some(first) = app.tab_config.tabs.first().map(|t| t.id.clone()) {
        app.select_tab_id(&first);
    } else {
        app.select_builtin_view(app.view);
    }
}
