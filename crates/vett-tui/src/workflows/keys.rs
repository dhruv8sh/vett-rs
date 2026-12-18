use crossterm::event::{KeyCode, KeyEvent};
use vett_client::flow::list_workflows;

use crate::app::{Action, App, ViewId};
use crate::effect::Effect;
use crate::views::settings::{Pane, SECTIONS};
use crate::widgets::{ListSelection, Picker};

use super::clipboard::{copy_json, copy_link};
use super::dialogs::{confirm_delete, open_input};
use super::profiles::switch;
use super::state::{Entry, PreviewMode, refresh, scroll, selected};
use super::{PAGE, WorkflowAction, WorkflowInputKind};

/// Keys of Settings › Workflows (list focused). `None` leaves the key to the caller.
pub fn on_settings_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    let fx = match key.code {
        KeyCode::Enter => activate(app),
        KeyCode::Char('n') => open_input(app, WorkflowInputKind::SaveAs),
        KeyCode::Char('o') => super::editor::open(app),
        KeyCode::Char('O') => super::edit_effect(app),
        KeyCode::Char('c') => copy_json(app),
        KeyCode::Char('l') => copy_link(app),
        KeyCode::Char('p') => open_input(app, WorkflowInputKind::Paste),
        KeyCode::Char('i') => open_input(app, WorkflowInputKind::Import),
        KeyCode::Char('e') => open_input(app, WorkflowInputKind::Export),
        KeyCode::Char('x') => {
            delete_selected(app);
            Vec::new()
        }
        KeyCode::Char('v') => {
            app.workflows.preview = match app.workflows.preview {
                PreviewMode::Half => PreviewMode::Full,
                PreviewMode::Full => PreviewMode::Half,
            };
            Vec::new()
        }
        KeyCode::Esc if app.workflows.preview == PreviewMode::Full => {
            app.workflows.preview = PreviewMode::Half;
            Vec::new()
        }
        KeyCode::PageUp => {
            scroll(app, true, PAGE);
            Vec::new()
        }
        KeyCode::PageDown => {
            scroll(app, false, PAGE);
            Vec::new()
        }
        KeyCode::Char('K') => {
            scroll(app, true, 1);
            Vec::new()
        }
        KeyCode::Char('J') => {
            scroll(app, false, 1);
            Vec::new()
        }
        _ => return None,
    };
    Some(fx)
}

/// Enter on the selected row: save the workspace as a profile, or switch to the profile.
pub fn activate(app: &mut App) -> Vec<Effect> {
    match selected(app) {
        Entry::Current => open_input(app, WorkflowInputKind::SaveAs),
        Entry::Saved(name) => {
            switch(app, &name);
            Vec::new()
        }
    }
}

fn delete_selected(app: &mut App) {
    match selected(app) {
        Entry::Current => app.info("the current workspace cannot be deleted"),
        Entry::Saved(name) => confirm_delete(app, &name),
    }
}

/// Opens the `W` workflows menu (manage, copy, paste, export, import, save, switch, delete).
pub fn open_menu(app: &mut App) {
    let mut options = vec![
        "Manage workflows… (Settings › Workflows)".to_string(),
        "Copy workflow JSON to clipboard".to_string(),
        "Copy shareable vett:// workflow link".to_string(),
        "Paste new workflow (from clipboard / vett://)".to_string(),
        "Save current workflow as…".to_string(),
        "Export workflow to file…".to_string(),
        "Import workflow from file / JSON / vett://…".to_string(),
    ];
    let mut actions = vec![
        Action::Workflow(WorkflowAction::OpenManager),
        Action::Workflow(WorkflowAction::CopyJson),
        Action::Workflow(WorkflowAction::CopyLink),
        Action::Workflow(WorkflowAction::OpenInput(WorkflowInputKind::Paste)),
        Action::Workflow(WorkflowAction::OpenInput(WorkflowInputKind::SaveAs)),
        Action::Workflow(WorkflowAction::OpenInput(WorkflowInputKind::Export)),
        Action::Workflow(WorkflowAction::OpenInput(WorkflowInputKind::Import)),
    ];

    if let Some(dir) = app.effective_workflows_dir() {
        let saved = list_workflows(&dir).unwrap_or_else(|e| {
            app.error(format!("cannot list workflows: {e}"));
            Vec::new()
        });
        for name in &saved {
            let active = if app.active_workflow.as_deref() == Some(name.as_str()) {
                "  (active)"
            } else {
                ""
            };
            options.push(format!("Switch workflow: {name}{active}"));
            actions.push(Action::Workflow(WorkflowAction::Switch(name.clone())));
        }
        if !saved.is_empty() {
            options.push("Delete saved workflow…".to_string());
            actions.push(Action::Workflow(WorkflowAction::OpenDeletePicker));
        }
    }

    let title = match &app.active_workflow {
        Some(name) => format!("Workflows (active: {name})"),
        None => "Workflows (copy, paste, import, export, switch)".to_string(),
    };
    app.pick(Picker::new(title, options), actions);
}

/// Jumps to Settings › Workflows.
pub(super) fn open_manager(app: &mut App) -> Vec<Effect> {
    app.select_builtin_view(ViewId::Settings);
    if let Some(i) = SECTIONS.iter().position(|(k, _)| *k == "workflows") {
        app.settings.section = i;
    }
    app.settings.focus = Pane::Rows;
    app.settings.sel = ListSelection::default();
    app.settings.filter = crate::widgets::Filter::default();
    app.workflows.loaded = false;
    app.workflows.preview = PreviewMode::Half;
    refresh(app);
    crate::views::settings::on_show(app)
}
