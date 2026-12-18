use vett_api::flow::TabConfigFile;
use vett_client::flow::{list_workflows, load_workflow, workflow_json};

use crate::app::{App, ViewId};

use super::{CURRENT_KEY, PAGE};

/// Summary of one saved workflow profile under `<config>/workflows`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedWorkflowSummary {
    pub name: String,
    pub active: bool,
    /// Custom tabs in the profile; `None` when the file fails to load or validate.
    pub tab_count: Option<usize>,
}

/// How much of the Settings › Workflows page the JSON preview takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewMode {
    /// The list on top, the JSON in the lower half.
    #[default]
    Half,
    /// The JSON takes the whole page.
    Full,
}

/// The selected row of Settings › Workflows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    /// The live workspace (`app.tab_config`).
    Current,
    /// A saved profile.
    Saved(String),
}

impl Entry {
    fn key(&self) -> String {
        match self {
            Self::Current => CURRENT_KEY.to_string(),
            Self::Saved(name) => name.clone(),
        }
    }

    /// Name for titles.
    #[must_use]
    pub fn label(&self) -> &str {
        match self {
            Self::Current => "current workspace",
            Self::Saved(name) => name,
        }
    }
}

/// Cached workflow-profile state for Settings › Workflows (refreshed on change, never per frame).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkflowsState {
    /// Saved profiles, refreshed whenever a profile is saved, switched, imported or deleted.
    pub saved: Vec<SavedWorkflowSummary>,
    /// Whether `saved` was read since the section was last entered.
    pub loaded: bool,
    /// Half or full-page JSON.
    pub preview: PreviewMode,
    /// First visible JSON line.
    pub preview_scroll: u16,
    /// The entry `preview_json` belongs to (see [`Entry::key`]).
    pub preview_for: Option<String>,
    /// Pretty JSON of the selected entry.
    pub preview_json: String,
    /// The workspace `preview_json` was last serialized from (skips re-serializing unchanged).
    pub last_serialized: Option<TabConfigFile>,
    /// Text of the last editor session that failed to validate, kept for "re-open with my
    /// edits" (never dropped silently).
    pub pending_edit: Option<(Entry, String)>,
    /// The inline JSON editor of the GUI (`None`: the JSON is read-only).
    pub edit: Option<JsonEdit>,
    /// The in-app JSON editor of the TUI (`o`); `None` when not editing.
    pub editor: Option<super::editor::WorkflowEditor>,
}

/// An inline JSON editing session (GUI): the buffer, and what it was started from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonEdit {
    /// The entry being edited.
    pub entry: Entry,
    /// The JSON as it was when editing started (to tell unsaved changes).
    pub original: String,
    /// The text being edited.
    pub buffer: String,
    /// Why `buffer` cannot be saved (`line L, column C: …`), `None` when it can.
    pub error: Option<String>,
    /// A list row clicked while there were unsaved edits, awaiting a discard decision.
    pub pending_pick: Option<usize>,
}

impl JsonEdit {
    /// Starts editing `entry` whose JSON is `json`.
    #[must_use]
    pub fn new(entry: Entry, json: &str) -> Self {
        let mut edit = Self {
            entry,
            original: json.to_string(),
            buffer: json.to_string(),
            error: None,
            pending_pick: None,
        };
        edit.revalidate();
        edit
    }

    /// Re-checks `buffer` (cheap; call after it changed).
    pub fn revalidate(&mut self) {
        self.error = super::parse_edited(&self.buffer).err();
    }

    /// Whether the buffer differs from what editing started with.
    #[must_use]
    pub fn dirty(&self) -> bool {
        self.buffer != self.original
    }
}

/// Number of rows in the list: the current workspace plus the saved profiles.
#[must_use]
pub fn list_len(app: &App) -> usize {
    app.workflows.saved.len() + 1
}

/// The selected entry of the list.
#[must_use]
pub fn selected(app: &App) -> Entry {
    if app.view != ViewId::Settings || !crate::views::settings::is_workflows(app) {
        return Entry::Current;
    }
    match app
        .settings
        .sel
        .selected(list_len(app))
        .and_then(|i| i.checked_sub(1))
        .and_then(|i| app.workflows.saved.get(i))
    {
        Some(w) => Entry::Saved(w.name.clone()),
        None => Entry::Current,
    }
}

/// Re-reads the saved profiles from disk (on entering the section and after every change).
pub fn refresh(app: &mut App) {
    let keep = selected(app);
    let mut list_error = None;
    let saved = match app.effective_workflows_dir() {
        Some(dir) => list_workflows(&dir)
            .unwrap_or_else(|e| {
                list_error = Some(format!("cannot list workflows: {e}"));
                Vec::new()
            })
            .into_iter()
            .map(|name| SavedWorkflowSummary {
                tab_count: load_workflow(&dir, &name).ok().map(|c| c.tabs.len()),
                active: app.active_workflow.as_deref() == Some(name.as_str()),
                name,
            })
            .collect(),
        None => Vec::new(),
    };
    if let Some(e) = list_error {
        app.error(e);
    }
    app.workflows.saved = saved;
    app.workflows.loaded = true;
    app.workflows.preview_for = None;
    let len = list_len(app);
    let index = match &keep {
        Entry::Current => 0,
        Entry::Saved(n) => app
            .workflows
            .saved
            .iter()
            .position(|w| &w.name == n)
            .map_or(0, |i| i + 1),
    };
    app.settings.sel.set_cursor(index, len);
    sync_preview(app);
}

/// Keeps the cache in step with the page; cheap, runs after every message while Settings shows.
pub fn sync(app: &mut App) {
    if !crate::views::settings::is_workflows(app) {
        app.workflows.loaded = false;
        return;
    }
    if app.workflows.loaded {
        sync_preview(app);
    } else {
        refresh(app);
    }
}

fn sync_preview(app: &mut App) {
    let entry = selected(app);
    let key = entry.key();
    let same = app.workflows.preview_for.as_deref() == Some(key.as_str());
    let json = match &entry {
        // The live config is in memory; re-serialize only when it changed since last time.
        Entry::Current
            if same && app.workflows.last_serialized.as_ref() == Some(&app.tab_config) =>
        {
            return;
        }
        Entry::Current => {
            app.workflows.last_serialized = Some(app.tab_config.clone());
            workflow_json(&app.tab_config)
        }
        Entry::Saved(_) if same => return,
        Entry::Saved(name) => match app.effective_workflows_dir() {
            Some(dir) => vett_client::flow::load_workflow_json(&dir, name)
                .unwrap_or_else(|e| format!("cannot load '{name}': {e}")),
            None => "no workflows directory configured".to_string(),
        },
    };
    if same && json == app.workflows.preview_json {
        return;
    }
    if !same {
        app.workflows.preview_scroll = 0;
    }
    app.workflows.preview_for = Some(key);
    app.workflows.preview_json = json;
    clamp_scroll(app);
}

fn clamp_scroll(app: &mut App) {
    let last = app.workflows.preview_json.lines().count().saturating_sub(1);
    let last = u16::try_from(last).unwrap_or(u16::MAX);
    app.workflows.preview_scroll = app.workflows.preview_scroll.min(last);
}

pub(super) fn scroll(app: &mut App, up: bool, by: u16) {
    let s = &mut app.workflows.preview_scroll;
    *s = if up {
        s.saturating_sub(by)
    } else {
        s.saturating_add(by)
    };
    clamp_scroll(app);
}

/// List navigation: moves the selection, or scrolls the JSON while it fills the page.
pub fn nav(app: &mut App, nav: crate::widgets::Nav) {
    use crate::widgets::Nav;
    if app.workflows.preview == PreviewMode::Full {
        match nav {
            Nav::Up => scroll(app, true, 1),
            Nav::Down => scroll(app, false, 1),
            Nav::PageUp => scroll(app, true, PAGE),
            Nav::PageDown => scroll(app, false, PAGE),
            Nav::Top => app.workflows.preview_scroll = 0,
            Nav::Bottom => scroll(app, false, u16::MAX),
        }
        return;
    }
    let len = list_len(app);
    app.settings.sel.nav(nav, len);
    sync_preview(app);
}
