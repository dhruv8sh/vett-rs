//! Settings: sections on the left, the chosen section's settings on the right, for one scope
//! (global, or a project). Each row shows the effective value and where it comes from;
//! `enter` edits it with an editor for its type, `x` resets it to the inherited value. A
//! change is sent at once and the scope is fetched again.
//!
//! The settings fetched here are also what the rest of the TUI reads ([`setting`]): refresh
//! intervals, `confirm.bulk`, the review and launch profiles, opening posted reviews.

use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, List, ListItem, Paragraph};
use serde_json::Value;
use vett_api::{ErrorBody, ProjectDto, SettingDto, SettingsDto};

use crate::app::{Action, App, DefaultFocus};
use crate::effect::Effect;
use crate::msg::describe;
use crate::widgets::{Filter, ListSelection, Nav, PaneId, Picker, SelectableTable, TableRow};

/// Sections, in order: (`section` of [`SettingDto`], title).
pub const SECTIONS: [(&str, &str); 10] = [
    ("context", "Context files"),
    ("agents", "Agents"),
    ("apps", "Apps"),
    ("toggles", "Toggles"),
    ("reviews", "Reviews"),
    ("notifications", "Notifications"),
    ("cost", "Cost"),
    ("ui", "Interface"),
    ("workflows", "Workflows"),
    ("bugreports", "Bug reports"),
];

/// `@` suggestions shown at once in the file list editor.
const SUGGESTIONS: usize = 6;
/// Screen rows of the suggestions.
const SUGGESTION_ROWS: u16 = 6;

pub const KEYS: &[(&str, &str)] = &[
    ("h/l ←/→", "sections / settings"),
    (
        "enter",
        "edit: a toggle flips, a choice opens a picker, text opens an input, files a list",
    ),
    (
        "x",
        "reset to the inherited value (project → global → system)",
    ),
    ("s", "scope: global, or a project's own settings"),
    (
        "  workflows",
        "enter switch/save · n save as · c copy JSON · l link · o edit JSON in $EDITOR · p paste · i import · e export · x delete · v full JSON · J/K PgUp/PgDn scroll",
    ),
    (
        "  bug reports",
        "enter actions · c copy path · y copy JSON · m copy prompt for a model · o open · r reveal · x delete · v full · J/K PgUp/PgDn scroll",
    ),
    ("/", "filter every setting by name, value or description"),
    (
        "  a",
        "in a file list: add a file (@ completes from the project)",
    ),
    ("  d", "in a file list: remove the file"),
    ("  K/J", "in a file list: move the file up / down"),
    ("  enter", "in a file list: save; esc: cancel"),
];

/// The scope shown: global, or a project (`id`, `name`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScopeRef {
    pub project: Option<(String, String)>,
}

impl ScopeRef {
    /// The cache key and the daemon's `?project=`.
    pub fn key(&self) -> String {
        self.project
            .as_ref()
            .map_or_else(|| "global".to_string(), |(id, _)| id.clone())
    }

    pub fn project_id(&self) -> Option<String> {
        self.project.as_ref().map(|(id, _)| id.clone())
    }

    pub fn label(&self) -> String {
        self.project.as_ref().map_or_else(
            || "Global".to_string(),
            |(_, name)| format!("Project {name}"),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Pane {
    #[default]
    Sections,
    Rows,
}

/// An editor open on a setting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Editor {
    /// Text, a number or a command, typed on one line.
    Text { key: String, input: String },
    /// A list of files.
    Files(FilesEditor),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesEditor {
    pub key: String,
    pub files: Vec<String>,
    pub cursor: usize,
    /// The file being typed after `a`.
    pub adding: Option<String>,
    pub ac_cursor: usize,
}

impl FilesEditor {
    /// The completions of the file being typed (`@` optional), from `entries`.
    pub fn suggestions<'a>(&self, entries: Option<&'a [String]>) -> Vec<&'a str> {
        match (&self.adding, entries) {
            (Some(text), Some(entries)) => {
                let query = text.strip_prefix('@').unwrap_or(text);
                vett_launch::files::filter(entries, query, SUGGESTIONS)
            }
            _ => Vec::new(),
        }
    }
}

#[derive(Debug, Default)]
pub struct SettingsState {
    pub scope: ScopeRef,
    pub focus: Pane,
    pub section: usize,
    /// Over [`rows`].
    pub sel: ListSelection,
    pub filter: Filter,
    pub editor: Option<Editor>,
    /// Fetched settings by [`ScopeRef::key`].
    pub cache: HashMap<String, SettingsDto>,
    /// Registered projects, for the scope picker.
    pub projects: Option<Vec<ProjectDto>>,
    /// Files of each project root, for `@` completion.
    pub files: HashMap<String, Vec<String>>,
    /// A fetch of each scope is in flight.
    pub loading: Vec<String>,
    /// Saved bug bundles (Settings › Bug reports), cached.
    pub captures: crate::captures::CapturesState,
}

// ---- reading settings (for the whole TUI) ----

/// `key` for `project` (its own settings when fetched), else the global settings.
pub fn setting<'a>(app: &'a App, project: Option<&str>, key: &str) -> Option<&'a SettingDto> {
    let cache = &app.settings.cache;
    project
        .and_then(|p| cache.get(p))
        .and_then(|s| s.get(key))
        .or_else(|| cache.get("global").and_then(|s| s.get(key)))
}

pub fn flag(app: &App, project: Option<&str>, key: &str, default: bool) -> bool {
    setting(app, project, key)
        .and_then(SettingDto::as_bool)
        .unwrap_or(default)
}

pub fn text(app: &App, project: Option<&str>, key: &str) -> Option<String> {
    setting(app, project, key)
        .and_then(SettingDto::as_text)
        .map(str::to_string)
}

/// The fetch of `project`'s settings (none when cached or in flight).
pub fn ensure(app: &mut App, project: Option<&str>) -> Vec<Effect> {
    let key = project.unwrap_or("global").to_string();
    if app.settings.cache.contains_key(&key) || app.settings.loading.contains(&key) {
        return Vec::new();
    }
    app.settings.loading.push(key);
    vec![Effect::FetchSettings {
        project: project.map(str::to_string),
    }]
}

// ---- the view ----

fn current(app: &App) -> Option<&SettingsDto> {
    app.settings.cache.get(&app.settings.scope.key())
}

fn row_fields(s: &SettingDto) -> [String; 3] {
    [s.key.clone(), show_value(s), s.description.clone()]
}

/// Whether Settings is currently showing the Workflows management section.
#[must_use]
pub fn is_workflows(app: &App) -> bool {
    !app.settings.filter.is_active()
        && SECTIONS
            .get(app.settings.section)
            .is_some_and(|(k, _)| *k == "workflows")
}

/// The rows shown: the section's settings, or with a filter every match.
pub fn rows(app: &App) -> Vec<&SettingDto> {
    let Some(all) = current(app) else {
        return Vec::new();
    };
    let filter = &app.settings.filter;
    if filter.is_active() {
        return all
            .settings
            .iter()
            .filter(|s| {
                let f = row_fields(s);
                filter.matches(f.iter().map(String::as_str))
            })
            .collect();
    }
    let section = SECTIONS[app.settings.section.min(SECTIONS.len() - 1)].0;
    all.settings
        .iter()
        .filter(|s| s.section == section)
        .collect()
}

fn highlighted(app: &App) -> Option<SettingDto> {
    let rows = rows(app);
    app.settings
        .sel
        .selected(rows.len())
        .map(|i| rows[i].clone())
}

/// A value for people.
pub fn show_value(s: &SettingDto) -> String {
    match &s.value {
        Value::Null => s
            .default_hint
            .clone()
            .unwrap_or_else(|| "(unset)".to_string()),
        Value::String(t) if t.is_empty() => "(agent default)".to_string(),
        Value::String(t) => t.clone(),
        Value::Bool(true) => "on".to_string(),
        Value::Bool(false) => "off".to_string(),
        Value::Array(items) if items.is_empty() => "(none)".to_string(),
        Value::Array(items) => items
            .iter()
            .map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string))
            .collect::<Vec<_>>()
            .join(", "),
        other => other.to_string(),
    }
}

fn badge(s: &SettingDto) -> &'static str {
    match (s.source.as_str(), s.from_config) {
        ("project", _) => "project",
        ("global", true) => "config",
        ("global", false) => "global",
        _ => "default",
    }
}

/// The tab opened: fetch what it shows.
pub fn on_show(app: &mut App) -> Vec<Effect> {
    crate::workflows::sync(app);
    crate::captures::on_enter(app);
    let project = app.settings.scope.project_id();
    let mut effects = ensure(app, None);
    effects.extend(ensure(app, project.as_deref()));
    effects
}

fn scope_project(app: &App) -> Option<String> {
    app.settings.scope.project_id()
}

/// Sends `value` for `key` in the current scope.
fn set(app: &mut App, key: String, value: Value) -> Vec<Effect> {
    vec![Effect::SetSetting {
        project: scope_project(app),
        key,
        value,
    }]
}

pub fn on_key(app: &mut App, key: KeyEvent) -> Option<Vec<Effect>> {
    if app.settings.editor.is_some() {
        return Some(editor_key(app, key));
    }
    if key
        .modifiers
        .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return None;
    }
    if is_workflows(app)
        && app.settings.focus == Pane::Rows
        && let Some(effects) = crate::workflows::on_settings_key(app, key)
    {
        return Some(effects);
    }
    if crate::captures::is_section(app)
        && app.settings.focus == Pane::Rows
        && let Some(effects) = crate::captures::on_settings_key(app, key)
    {
        return Some(effects);
    }
    let effects = match key.code {
        KeyCode::Char('h') | KeyCode::Left => {
            app.settings.focus = Pane::Sections;
            Vec::new()
        }
        KeyCode::Char('l') | KeyCode::Right => {
            app.settings.focus = Pane::Rows;
            Vec::new()
        }
        KeyCode::Char('s') => open_scope_picker(app),
        KeyCode::Enter
            if app.settings.focus == Pane::Sections && !app.settings.filter.is_active() =>
        {
            app.settings.focus = Pane::Rows;
            Vec::new()
        }
        KeyCode::Enter => edit(app),
        KeyCode::Char('x') => reset(app),
        _ => return None,
    };
    Some(effects)
}

pub fn nav(app: &mut App, nav: Nav) {
    if app.settings.focus == Pane::Sections && !app.settings.filter.is_active() {
        let mut sections = ListSelection::default();
        sections.set_cursor(app.settings.section, SECTIONS.len());
        sections.nav(nav, SECTIONS.len());
        if sections.cursor() != app.settings.section {
            app.settings.section = sections.cursor();
            app.settings.sel = ListSelection::default();
            crate::captures::on_enter(app);
        }
        return;
    }
    if crate::captures::is_section(app) {
        crate::captures::nav(app, nav);
        return;
    }
    if is_workflows(app) {
        crate::workflows::nav(app, nav);
        return;
    }
    let len = rows(app).len();
    app.settings.sel.nav(nav, len);
}

pub fn pane_len(app: &App, pane: PaneId) -> usize {
    match pane {
        PaneId::SettingsSections => SECTIONS.len(),
        _ if is_workflows(app) => crate::workflows::list_len(app),
        _ if crate::captures::is_section(app) => crate::captures::list_len(app),
        _ => rows(app).len(),
    }
}

/// A click on a section row.
pub fn select_section(app: &mut App, index: usize) {
    app.settings.focus = Pane::Sections;
    if index < SECTIONS.len() && index != app.settings.section {
        app.settings.section = index;
        app.settings.sel = ListSelection::default();
        crate::captures::on_enter(app);
    }
}

fn open_scope_picker(app: &mut App) -> Vec<Effect> {
    let Some(projects) = app.settings.projects.clone() else {
        app.info("loading the projects…");
        return vec![Effect::FetchProjects];
    };
    let mut options = vec!["Global".to_string()];
    let mut actions = vec![Action::SettingsScope(ScopeRef::default())];
    for p in &projects {
        options.push(format!("Project {} ({})", p.name, p.root));
        actions.push(Action::SettingsScope(ScopeRef {
            project: Some((p.id.clone(), p.name.clone())),
        }));
    }
    let cursor = actions
        .iter()
        .position(|a| *a == Action::SettingsScope(app.settings.scope.clone()))
        .unwrap_or(0);
    app.pick(
        Picker::new("Settings of", options).with_cursor(cursor),
        actions,
    );
    Vec::new()
}

/// The scope picker chose `scope`.
pub fn choose_scope(app: &mut App, scope: ScopeRef) -> Vec<Effect> {
    app.settings.scope = scope;
    app.settings.sel = ListSelection::default();
    app.settings.editor = None;
    app.info(format!(
        "showing the {} settings",
        app.settings.scope.label().to_lowercase()
    ));
    on_show(app)
}

fn edit(app: &mut App) -> Vec<Effect> {
    if is_workflows(app) {
        return crate::workflows::activate(app);
    }
    if crate::captures::is_section(app) {
        return Vec::new();
    }
    let Some(s) = highlighted(app) else {
        app.info("no setting selected");
        return Vec::new();
    };
    match s.kind.as_str() {
        "bool" => {
            let on = s.as_bool().unwrap_or(false);
            set(app, s.key.clone(), Value::Bool(!on))
        }
        "enum" => {
            let options: Vec<String> = s
                .choices
                .iter()
                .map(|c| {
                    if c.is_empty() {
                        "(agent default)".to_string()
                    } else {
                        c.clone()
                    }
                })
                .collect();
            let actions = s
                .choices
                .iter()
                .map(|c| Action::SetSetting {
                    project: scope_project(app),
                    key: s.key.clone(),
                    value: Value::from(c.as_str()),
                })
                .collect();
            let cursor = s
                .choices
                .iter()
                .position(|c| Some(c.as_str()) == s.value.as_str())
                .unwrap_or(0);
            app.pick(
                Picker::new(s.key.clone(), options).with_cursor(cursor),
                actions,
            );
            Vec::new()
        }
        "files" => {
            app.settings.editor = Some(Editor::Files(FilesEditor {
                key: s.key.clone(),
                files: s.files(),
                cursor: 0,
                adding: None,
                ac_cursor: 0,
            }));
            list_files(app)
        }
        _ => {
            let input = match &s.value {
                Value::Null => String::new(),
                Value::String(t) => t.clone(),
                other => other.to_string(),
            };
            app.settings.editor = Some(Editor::Text {
                key: s.key.clone(),
                input,
            });
            Vec::new()
        }
    }
}

/// The project root's files for `@` completion (a project scope only).
fn list_files(app: &mut App) -> Vec<Effect> {
    let Some(root) = current(app).and_then(|s| s.project_root.clone()) else {
        return Vec::new();
    };
    if app.settings.files.contains_key(&root) {
        return Vec::new();
    }
    vec![Effect::ListFiles { worktree: root }]
}

/// Files of a project root arrived.
pub fn on_files(app: &mut App, root: &str, entries: Vec<String>) {
    let wanted = app
        .settings
        .cache
        .values()
        .any(|s| s.project_root.as_deref() == Some(root));
    if wanted {
        app.settings.files.insert(root.to_string(), entries);
    }
}

fn reset(app: &mut App) -> Vec<Effect> {
    if is_workflows(app) || crate::captures::is_section(app) {
        return Vec::new();
    }
    let Some(s) = highlighted(app) else {
        app.info("no setting selected");
        return Vec::new();
    };
    let own = match (&app.settings.scope.project, s.source.as_str()) {
        (Some(_), "project") => true,
        (None, "global") => !s.from_config,
        _ => false,
    };
    if !own {
        app.info(format!(
            "{} is not set here; it is already inherited",
            s.key
        ));
        return Vec::new();
    }
    vec![Effect::UnsetSetting {
        project: scope_project(app),
        key: s.key,
    }]
}

fn editor_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let Some(editor) = app.settings.editor.take() else {
        return Vec::new();
    };
    match editor {
        Editor::Text {
            key: name,
            mut input,
        } => match key.code {
            KeyCode::Esc => Vec::new(),
            KeyCode::Enter => {
                let kind = current(app)
                    .and_then(|s| s.get(&name))
                    .map(|s| s.kind.clone())
                    .unwrap_or_default();
                if input.trim().is_empty() && kind == "command" {
                    // An empty command means the inherited one.
                    return vec![Effect::UnsetSetting {
                        project: scope_project(app),
                        key: name,
                    }];
                }
                set(app, name, Value::from(input.trim()))
            }
            KeyCode::Backspace => {
                input.pop();
                app.settings.editor = Some(Editor::Text { key: name, input });
                Vec::new()
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                input.push(c);
                app.settings.editor = Some(Editor::Text { key: name, input });
                Vec::new()
            }
            _ => {
                app.settings.editor = Some(Editor::Text { key: name, input });
                Vec::new()
            }
        },
        Editor::Files(mut ed) => {
            let effects = files_key(app, &mut ed, key);
            if let Some(effects) = effects {
                return effects;
            }
            app.settings.editor = Some(Editor::Files(ed));
            Vec::new()
        }
    }
}

/// A key in the file list editor; `Some` closes it.
fn files_key(app: &mut App, ed: &mut FilesEditor, key: KeyEvent) -> Option<Vec<Effect>> {
    if let Some(mut text) = ed.adding.take() {
        let entries = current(app)
            .and_then(|s| s.project_root.clone())
            .and_then(|r| app.settings.files.get(&r).cloned());
        match key.code {
            KeyCode::Esc => {}
            KeyCode::Enter | KeyCode::Tab => {
                let typed = text.trim().trim_start_matches('@').to_string();
                let probe = FilesEditor {
                    adding: Some(text.clone()),
                    ..ed.clone()
                };
                let suggestion = probe
                    .suggestions(entries.as_deref())
                    .get(ed.ac_cursor)
                    .map(|s| (*s).to_string());
                let chosen = match suggestion {
                    Some(s) if key.code == KeyCode::Tab || !typed.is_empty() => s,
                    _ => typed,
                };
                if chosen.ends_with('/') && key.code == KeyCode::Tab {
                    ed.adding = Some(chosen);
                    ed.ac_cursor = 0;
                } else if !chosen.is_empty() && !ed.files.contains(&chosen) {
                    ed.files.push(chosen);
                    ed.cursor = ed.files.len() - 1;
                }
            }
            KeyCode::Down => {
                ed.ac_cursor = ed.ac_cursor.saturating_add(1).min(SUGGESTIONS - 1);
                ed.adding = Some(text);
            }
            KeyCode::Up => {
                ed.ac_cursor = ed.ac_cursor.saturating_sub(1);
                ed.adding = Some(text);
            }
            KeyCode::Backspace => {
                text.pop();
                ed.ac_cursor = 0;
                ed.adding = Some(text);
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                text.push(c);
                ed.ac_cursor = 0;
                ed.adding = Some(text);
            }
            _ => ed.adding = Some(text),
        }
        return None;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => return Some(Vec::new()),
        KeyCode::Enter => {
            let value = Value::from(ed.files.clone());
            return Some(set(app, ed.key.clone(), value));
        }
        KeyCode::Char('a') => {
            ed.adding = Some(String::new());
            ed.ac_cursor = 0;
        }
        KeyCode::Char('d') if !ed.files.is_empty() => {
            ed.files.remove(ed.cursor);
            ed.cursor = ed.cursor.min(ed.files.len().saturating_sub(1));
        }
        KeyCode::Char('K') if ed.cursor > 0 => {
            ed.files.swap(ed.cursor, ed.cursor - 1);
            ed.cursor -= 1;
        }
        KeyCode::Char('J') if ed.cursor + 1 < ed.files.len() => {
            ed.files.swap(ed.cursor, ed.cursor + 1);
            ed.cursor += 1;
        }
        KeyCode::Char('j') | KeyCode::Down => {
            ed.cursor = (ed.cursor + 1).min(ed.files.len().saturating_sub(1));
        }
        KeyCode::Char('k') | KeyCode::Up => ed.cursor = ed.cursor.saturating_sub(1),
        _ => {}
    }
    None
}

// ---- answers ----

/// The settings of `project` (global when `None`) arrived.
pub fn on_settings(
    app: &mut App,
    project: Option<&str>,
    result: Result<SettingsDto, ErrorBody>,
) -> Vec<Effect> {
    let key = project.unwrap_or("global").to_string();
    app.settings.loading.retain(|k| *k != key);
    match result {
        Ok(s) => {
            let mut fx = Vec::new();
            if project.is_none() {
                apply_global(app, &s);
                if app.default_focus == DefaultFocus::Unread {
                    app.default_focus = DefaultFocus::Pending(
                        s.get("ui.default_projects")
                            .and_then(|v| v.value.as_array())
                            .into_iter()
                            .flatten()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect(),
                    );
                    fx = app.apply_default_focus();
                }
            }
            app.settings.cache.insert(key.clone(), s);
            let len = rows(app).len();
            app.settings.sel.clamp(len);
            super::launch::on_settings(app, &key);
            return fx;
        }
        Err(e) => app.error(format!("cannot load the settings: {}", describe(&e))),
    }
    Vec::new()
}

/// What the global settings change in the TUI itself.
fn apply_global(app: &mut App, s: &SettingsDto) {
    let secs = |key: &str| {
        s.get(key)
            .and_then(SettingDto::as_i64)
            .and_then(|n| u64::try_from(n).ok())
    };
    app.refresh.set_intervals(
        secs("refresh.forge_secs").map(std::time::Duration::from_secs),
        secs("refresh.reviews_secs").map(std::time::Duration::from_secs),
    );
}

/// A setting was set or reset: say so, and fetch its scope again (other rows may inherit it).
pub fn on_saved(
    app: &mut App,
    project: Option<&str>,
    reset: bool,
    result: Result<SettingDto, ErrorBody>,
) -> Vec<Effect> {
    match result {
        Ok(s) => {
            let scope = project.map_or_else(
                || "globally".to_string(),
                |_| {
                    format!(
                        "for {}",
                        app.settings.scope.label().trim_start_matches("Project ")
                    )
                },
            );
            let what = if reset { "reset" } else { "set" };
            app.info(format!(
                "{} {what} {scope}: {} ({})",
                s.key,
                show_value(&s),
                badge(&s)
            ));
        }
        Err(e) => app.error(format!("cannot change the setting: {}", describe(&e))),
    }
    // Every scope may inherit the change: fetch them again.
    let keys: Vec<String> = app.settings.cache.keys().cloned().collect();
    app.settings.cache.clear();
    let mut effects = Vec::new();
    for key in keys {
        let project = (key != "global").then_some(key);
        effects.extend(ensure(app, project.as_deref()));
    }
    effects.extend(on_show(app));
    effects
}

pub fn on_projects(app: &mut App, result: Result<Vec<ProjectDto>, ErrorBody>) -> Vec<Effect> {
    match result {
        Ok(projects) => {
            app.settings.projects = Some(projects);
            open_scope_picker(app)
        }
        Err(e) => {
            app.error(format!("cannot list the projects: {}", describe(&e)));
            Vec::new()
        }
    }
}

// ---- drawing ----

/// Draws the Workflows / Bug reports sections (true when it did).
fn draw_managed(app: &App, frame: &mut Frame, area: Rect) -> bool {
    if is_workflows(app) {
        crate::workflows::draw(app, frame, area);
    } else if crate::captures::is_section(app) {
        crate::captures::draw(app, frame, area);
    } else {
        return false;
    }
    true
}

pub fn draw(app: &App, frame: &mut Frame, area: Rect) {
    let [left, right] =
        Layout::horizontal([Constraint::Length(20), Constraint::Fill(1)]).areas(area);
    let st = &app.settings;
    let sections: Vec<TableRow> = SECTIONS
        .iter()
        .map(|(_, title)| TableRow::new(*title, [Cell::from(*title)]))
        .collect();
    let filtering = st.filter.is_active();
    SelectableTable::new(
        Line::from(format!(" {} ", st.scope.label())),
        &["Section"],
        vec![Constraint::Fill(1)],
        sections,
    )
    .cursor((!filtering).then_some(st.section))
    .focused(st.focus == Pane::Sections && !filtering)
    .record(&app.hits, PaneId::SettingsSections, 0)
    .render(frame, left);

    let editor_height = match &st.editor {
        Some(Editor::Text { .. }) => 3,
        Some(Editor::Files(ed)) => {
            let n = u16::try_from(ed.files.len()).unwrap_or(10).min(10);
            let extra = if ed.adding.is_some() {
                1 + SUGGESTION_ROWS
            } else {
                0
            };
            n + 4 + extra
        }
        None => 0,
    };
    let [table_area, editor_area] =
        Layout::vertical([Constraint::Fill(1), Constraint::Length(editor_height)]).areas(right);
    if draw_managed(app, frame, table_area) {
        return;
    }
    let shown = rows(app);
    let title = if filtering {
        format!(" Settings{} ", st.filter.suffix())
    } else {
        format!(" {} ", SECTIONS[st.section.min(SECTIONS.len() - 1)].1)
    };
    let table_rows: Vec<TableRow> = shown
        .iter()
        .map(|s| {
            let source = badge(s);
            let source_cell = match source {
                "project" => Span::from(source).green(),
                "global" => Span::from(source).cyan(),
                "config" => Span::from(source).yellow(),
                _ => Span::from(source).dim(),
            };
            TableRow::new(
                s.key.clone(),
                [
                    Cell::from(s.key.clone()),
                    Cell::from(show_value(s)),
                    Cell::from(source_cell),
                    Cell::from(Span::from(s.description.clone()).dim()),
                ],
            )
        })
        .collect();
    let empty = if current(app).is_none() {
        "loading…"
    } else {
        "no setting matches"
    };
    SelectableTable::new(
        Line::from(title),
        &["Setting", "Value", "Source", "About"],
        vec![
            Constraint::Length(32),
            Constraint::Length(28),
            Constraint::Length(8),
            Constraint::Fill(1),
        ],
        table_rows,
    )
    .cursor(st.sel.selected(shown.len()))
    .focused(st.focus == Pane::Rows || filtering)
    .empty(empty)
    .record(&app.hits, PaneId::SettingsRows, 0)
    .render(frame, table_area);

    match &st.editor {
        Some(Editor::Text { key, input }) => {
            let block = Block::bordered()
                .title(format!(" {key} — enter saves, esc cancels "))
                .border_style(Style::new().cyan());
            frame.render_widget(
                Paragraph::new(Line::from(vec![Span::from(input.clone()), "▏".into()]))
                    .block(block),
                editor_area,
            );
        }
        Some(Editor::Files(ed)) => draw_files(app, ed, frame, editor_area),
        None => {}
    }
}

fn draw_files(app: &App, ed: &FilesEditor, frame: &mut Frame, area: Rect) {
    let block = Block::bordered()
        .title(format!(
            " {} — a add, d remove, K/J move, enter saves, esc cancels ",
            ed.key
        ))
        .border_style(Style::new().cyan());
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let mut items: Vec<ListItem> = if ed.files.is_empty() {
        vec![ListItem::new("(no files)".dim())]
    } else {
        ed.files
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let line = format!("{}. {f}", i + 1);
                if i == ed.cursor && ed.adding.is_none() {
                    ListItem::new(Span::from(line).reversed())
                } else {
                    ListItem::new(line)
                }
            })
            .collect()
    };
    if let Some(text) = &ed.adding {
        items.push(ListItem::new(Line::from(vec![
            "add: ".bold(),
            Span::from(text.clone()),
            "▏".into(),
        ])));
        let entries = current(app)
            .and_then(|s| s.project_root.as_ref())
            .and_then(|r| app.settings.files.get(r));
        for (i, s) in ed
            .suggestions(entries.map(Vec::as_slice))
            .into_iter()
            .enumerate()
        {
            let line = format!("  @{s}");
            items.push(if i == ed.ac_cursor {
                ListItem::new(Span::from(line).reversed())
            } else {
                ListItem::new(Span::from(line).dim())
            });
        }
    }
    frame.render_widget(List::new(items), inner);
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::app::{Modal, ViewId, update};
    use crate::msg::Msg;
    use crate::testutil::*;

    const P1: (&str, &str, &str) = ("p1", "vett", "/src/trd");

    fn loaded(project: Option<&str>, dto: SettingsDto) -> Msg {
        Msg::Settings {
            project: project.map(str::to_string),
            result: Ok(dto),
        }
    }

    /// On the Settings tab with the global settings loaded.
    fn on_settings() -> App {
        let mut app = app();
        let fx = update(&mut app, key('8'));
        assert_eq!(app.view, ViewId::Settings);
        assert!(
            fx.contains(&Effect::FetchSettings { project: None })
                || app.settings.loading.contains(&"global".to_string()),
            "{fx:?}"
        );
        update(&mut app, loaded(None, settings_dto(None)));
        app
    }

    /// Moves to `section` and its row `key`, focusing the rows.
    fn goto(app: &mut App, section: usize, key_name: &str) {
        app.settings.section = section;
        app.settings.focus = Pane::Rows;
        let i = rows(app).iter().position(|s| s.key == key_name).unwrap();
        app.settings.sel.set_cursor(i, rows(app).len());
    }

    fn set_effect(project: Option<&str>, key: &str, value: Value) -> Effect {
        Effect::SetSetting {
            project: project.map(str::to_string),
            key: key.into(),
            value,
        }
    }

    #[test]
    fn init_fetches_the_global_settings() {
        let mut app = app_fresh();
        assert!(
            app.init()
                .contains(&Effect::FetchSettings { project: None })
        );
    }

    #[test]
    fn sections_list_their_settings_and_render_value_source_and_description() {
        let mut app = on_settings();
        assert_eq!(rows(&app)[0].key, "context.review");
        update(&mut app, key('j'));
        assert_eq!(app.settings.section, 1);
        assert!(rows(&app).iter().all(|s| s.section == "agents"));
        let dto = with_setting(settings_dto(None), "agent.review.model", json!("opus"));
        update(&mut app, loaded(None, dto));
        let screen = render(&app, 160, 30);
        assert!(screen.contains("8 Settings"), "{screen}");
        assert!(
            screen.contains("Context files") && screen.contains("Reviews"),
            "{screen}"
        );
        assert!(screen.contains("agent.review.model"), "{screen}");
        assert!(
            screen.contains("opus") && screen.contains("global"),
            "{screen}"
        );
        assert!(screen.contains("about agent.review.model"), "{screen}");
        assert!(screen.contains("(agent default)"), "{screen}");
        update(&mut app, key('j'));
        let screen = render(&app, 160, 30);
        assert!(
            screen.contains("$VISUAL, $EDITOR, vi"),
            "the system default shows: {screen}"
        );
    }

    #[test]
    fn enter_flips_a_toggle() {
        let mut app = on_settings();
        goto(&mut app, 3, "confirm.bulk");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&set_effect(None, "confirm.bulk", json!(false))),
            "{fx:?}"
        );
    }

    #[test]
    fn notifications_have_their_own_section() {
        let mut app = on_settings();
        goto(&mut app, 5, "notifications.enabled");
        let screen = render(&app, 160, 30);
        assert!(screen.contains("Notifications"), "{screen}");
        assert!(screen.contains("notifications.review_drafted"), "{screen}");
        assert!(screen.contains("notifications.poll_secs"), "{screen}");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&set_effect(None, "notifications.enabled", json!(true))),
            "{fx:?}"
        );
    }

    #[test]
    fn keep_awake_is_picked_from_its_modes() {
        let mut app = on_settings();
        goto(&mut app, 3, "power.keep_awake");
        let screen = render(&app, 160, 30);
        assert!(screen.contains("power.keep_awake"), "{screen}");
        assert!(screen.contains("while_busy"), "{screen}");
        update(&mut app, code(KeyCode::Enter));
        let Some(Modal::Picker { picker, .. }) = &app.modal else {
            panic!("no picker: {:?}", app.modal);
        };
        assert_eq!(picker.chosen(), Some(1), "at while_busy");
        update(&mut app, key('j'));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&set_effect(None, "power.keep_awake", json!("always"))),
            "{fx:?}"
        );
    }

    #[test]
    fn enter_on_a_choice_opens_a_picker_at_the_value() {
        let mut app = on_settings();
        goto(&mut app, 1, "agent.review.effort");
        update(&mut app, code(KeyCode::Enter));
        let Some(Modal::Picker { picker, .. }) = &app.modal else {
            panic!("no picker: {:?}", app.modal);
        };
        assert_eq!(picker.options[0], "(agent default)");
        assert_eq!(picker.chosen(), Some(2), "at medium");
        update(&mut app, key('j'));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&set_effect(None, "agent.review.effort", json!("high"))),
            "{fx:?}"
        );
    }

    #[test]
    fn text_is_typed_inline_and_esc_cancels() {
        let mut app = on_settings();
        goto(&mut app, 1, "agent.review.model");
        update(&mut app, code(KeyCode::Enter));
        type_text(&mut app, "opux");
        update(&mut app, code(KeyCode::Backspace));
        type_text(&mut app, "s");
        // Keys type into the input: q does not quit, digits do not switch tabs.
        assert!(!app.quit);
        let screen = render(&app, 160, 30);
        assert!(screen.contains("opus▏"), "{screen}");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&set_effect(None, "agent.review.model", json!("opus"))),
            "{fx:?}"
        );
        assert_eq!(app.settings.editor, None);

        goto(&mut app, 4, "review.max_comments");
        update(&mut app, code(KeyCode::Enter));
        update(&mut app, code(KeyCode::Backspace));
        update(&mut app, code(KeyCode::Backspace));
        type_text(&mut app, "12");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&set_effect(None, "review.max_comments", json!("12"))),
            "{fx:?}"
        );

        goto(&mut app, 2, "apps.editor");
        update(&mut app, code(KeyCode::Enter));
        type_text(&mut app, "vim");
        assert_eq!(update(&mut app, code(KeyCode::Esc)), vec![]);
        assert_eq!(app.settings.editor, None);
        // An emptied command goes back to the inherited one.
        update(&mut app, code(KeyCode::Enter));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&Effect::UnsetSetting {
                project: None,
                key: "apps.editor".into()
            }),
            "{fx:?}"
        );
    }

    #[test]
    fn a_file_list_adds_with_completion_removes_and_reorders() {
        let mut app = on_settings();
        app.settings.scope = ScopeRef {
            project: Some(("p1".into(), "vett".into())),
        };
        update(&mut app, loaded(Some("p1"), settings_dto(Some(P1))));
        goto(&mut app, 0, "context.launch");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&Effect::ListFiles {
                worktree: "/src/trd".into()
            }),
            "{fx:?}"
        );
        update(
            &mut app,
            Msg::Files {
                worktree: "/src/trd".into(),
                entries: vec!["docs/".into(), "docs/plan.md".into(), "README.md".into()],
            },
        );
        update(&mut app, key('a'));
        type_text(&mut app, "@plan");
        let screen = render(&app, 160, 40);
        assert!(screen.contains("@docs/plan.md"), "{screen}");
        update(&mut app, code(KeyCode::Enter));
        update(&mut app, key('a'));
        type_text(&mut app, "READ");
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, key('a'));
        type_text(&mut app, "x.md");
        update(&mut app, code(KeyCode::Down));
        update(&mut app, code(KeyCode::Enter));
        let Some(Editor::Files(ed)) = &app.settings.editor else {
            panic!("no file editor");
        };
        assert_eq!(ed.files, ["docs/plan.md", "README.md", "x.md"]);
        // d removes the highlighted one, K moves it up.
        update(&mut app, key('d'));
        update(&mut app, key('K'));
        let Some(Editor::Files(ed)) = &app.settings.editor else {
            panic!("no file editor");
        };
        assert_eq!(ed.files, ["README.md", "docs/plan.md"]);
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(
            fx.contains(&set_effect(
                Some("p1"),
                "context.launch",
                json!(["README.md", "docs/plan.md"])
            )),
            "{fx:?}"
        );
    }

    #[test]
    fn x_resets_only_what_is_set_in_this_scope() {
        let mut app = on_settings();
        goto(&mut app, 4, "review.max_comments");
        assert_eq!(update(&mut app, key('x')), vec![]);
        assert!(
            app.status
                .as_ref()
                .unwrap()
                .text
                .contains("already inherited")
        );
        let dto = with_setting(settings_dto(None), "review.max_comments", json!(12));
        update(&mut app, loaded(None, dto));
        let fx = update(&mut app, key('x'));
        assert!(
            fx.contains(&Effect::UnsetSetting {
                project: None,
                key: "review.max_comments".into()
            }),
            "{fx:?}"
        );
    }

    #[test]
    fn a_saved_change_is_confirmed_and_the_scopes_are_fetched_again() {
        let mut app = on_settings();
        let mut saved = setting_dto("confirm.bulk", "toggles", "bool", json!(false));
        saved.source = "global".into();
        let fx = update(
            &mut app,
            Msg::SettingSaved {
                project: None,
                reset: false,
                result: Ok(saved),
            },
        );
        let status = app.status.clone().unwrap();
        assert!(!status.error);
        assert!(
            status
                .text
                .contains("confirm.bulk set globally: off (global)"),
            "{}",
            status.text
        );
        assert!(
            fx.contains(&Effect::FetchSettings { project: None }),
            "{fx:?}"
        );
        update(
            &mut app,
            Msg::SettingSaved {
                project: None,
                reset: false,
                result: Err(ErrorBody::new(vett_api::ErrorCode::Invalid, "bad value")),
            },
        );
        assert!(app.status.as_ref().unwrap().error);
    }

    #[test]
    fn s_switches_the_scope_through_a_project_picker() {
        let mut app = on_settings();
        let fx = update(&mut app, key('s'));
        assert_eq!(fx, vec![Effect::FetchProjects]);
        let project = vett_api::ProjectDto {
            id: "p1".into(),
            name: "vett".into(),
            root: "/src/trd".into(),
            repo: "o/trd".into(),
            default_branch: "main".into(),
            registered_at: "2026-11-26T10:00:00Z".into(),
        };
        update(&mut app, Msg::Projects(Ok(vec![project])));
        let Some(Modal::Picker { picker, .. }) = &app.modal else {
            panic!("no picker");
        };
        assert_eq!(picker.options[0], "Global");
        update(&mut app, key('j'));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert_eq!(app.settings.scope.project_id().as_deref(), Some("p1"));
        assert!(fx.contains(&Effect::FetchSettings {
            project: Some("p1".into())
        }));
        let dto = with_setting(settings_dto(Some(P1)), "confirm.bulk", json!(false));
        update(&mut app, loaded(Some("p1"), dto));
        goto(&mut app, 3, "confirm.bulk");
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(fx.contains(&set_effect(Some("p1"), "confirm.bulk", json!(true))));
        let screen = render(&app, 160, 30);
        assert!(
            screen.contains("Project vett") && screen.contains("project"),
            "{screen}"
        );
    }

    #[test]
    fn slash_filters_every_section() {
        let mut app = on_settings();
        update(&mut app, key('/'));
        type_text(&mut app, "model");
        update(&mut app, code(KeyCode::Enter));
        let keys: Vec<&str> = rows(&app).iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["agent.review.model", "agent.launch.model"]);
    }

    #[test]
    fn the_mouse_picks_sections_and_rows() {
        let mut app = on_settings();
        render(&app, 160, 30);
        let buffer = render_buffer(&app, 160, 30);
        let (x, y) = find_text(&buffer, "Toggles").unwrap();
        update(&mut app, click(x, y));
        assert_eq!(app.settings.section, 3);
        let buffer = render_buffer(&app, 160, 30);
        let (x, y) = find_text(&buffer, "refresh.forge_secs").unwrap();
        update(&mut app, click(x, y));
        assert_eq!(app.settings.focus, Pane::Rows);
        assert_eq!(highlighted(&app).unwrap().key, "refresh.forge_secs");
    }

    #[test]
    fn the_global_refresh_settings_set_the_intervals() {
        let mut app = on_settings();
        let dto = with_setting(settings_dto(None), "refresh.reviews_secs", json!(3));
        update(&mut app, loaded(None, dto));
        for r in crate::msg::Resource::ALL {
            app.refresh.done(r);
        }
        tick(&mut app, std::time::Duration::from_secs(1));
        let fx = tick(&mut app, std::time::Duration::from_secs(3));
        assert!(
            fx.contains(&Effect::Fetch(crate::msg::Resource::Reviews)),
            "{fx:?}"
        );
        assert!(
            !fx.contains(&Effect::Fetch(crate::msg::Resource::Builds)),
            "{fx:?}"
        );
    }

    #[test]
    fn help_lists_the_settings_keys() {
        let mut app = on_settings();
        update(&mut app, key('?'));
        let screen = render(&app, 160, 50);
        assert!(screen.contains("reset to the inherited value"), "{screen}");
    }

    // ---- the settings elsewhere in the TUI ----

    fn with_project_settings(app: &mut App, dto: SettingsDto) {
        update(app, loaded(Some("p1"), dto));
    }

    #[test]
    fn the_launch_form_is_prefilled_from_the_profile_and_context_files() {
        let mut app = on_settings();
        let mut dto = settings_dto(Some(P1));
        for (k, v) in [
            ("agent.launch.permission_mode", json!("plan")),
            ("agent.launch.effort", json!("high")),
            ("agent.launch.model", json!("opus")),
            ("context.launch", json!(["docs/plan.md"])),
        ] {
            dto = with_setting(dto, k, v);
        }
        update(&mut app, key('5'));
        // The project's settings are not known yet: fetched, then filled in.
        let fx = update(&mut app, key('l'));
        assert!(fx.contains(&Effect::FetchSettings {
            project: Some("p1".into())
        }));
        with_project_settings(&mut app, dto);
        let Some(Modal::Launch(form)) = &app.modal else {
            panic!("no launch form");
        };
        assert_eq!(form.mode, vett_launch::Mode::Plan);
        assert_eq!(form.effort, Some("high"));
        assert_eq!(form.model.as_deref(), Some("opus"));
        assert_eq!(form.context, ["docs/plan.md"]);
        let screen = render(&app, 120, 30);
        assert!(screen.contains("model opus"), "{screen}");
        // The files can still be removed for this launch: the defaults are turned off.
        update(&mut app, code(KeyCode::Tab));
        update(&mut app, code(KeyCode::Tab));
        let fx = update(&mut app, key('d'));
        assert!(
            fx.iter().any(|e| matches!(
                e,
                Effect::LaunchPlan { selection, .. } if selection.no_context_defaults
            )),
            "{fx:?}"
        );
        let Some(Modal::Launch(form)) = &app.modal else {
            panic!("no launch form");
        };
        assert_eq!(form.context, Vec::<String>::new());
        // Reopened, it is prefilled at once from the cache.
        update(&mut app, code(KeyCode::Esc));
        app.modal = None;
        let fx = update(&mut app, key('l'));
        assert!(!fx.iter().any(|e| matches!(e, Effect::FetchSettings { .. })));
        let Some(Modal::Launch(form)) = &app.modal else {
            panic!("no launch form");
        };
        assert_eq!(form.context, ["docs/plan.md"]);
    }

    #[test]
    fn the_effort_picker_starts_at_the_review_profile() {
        let mut app = on_settings();
        with_project_settings(
            &mut app,
            with_setting(
                settings_dto(Some(P1)),
                "agent.review.effort",
                json!("xhigh"),
            ),
        );
        update(&mut app, key('2'));
        update(
            &mut app,
            Msg::Loaded(crate::msg::Loaded::ReviewRequests(requests())),
        );
        update(&mut app, key('s'));
        let Some(Modal::ReviewStart(form)) = &app.modal else {
            panic!("no start dialog: {:?}", app.modal);
        };
        assert_eq!(vett_api::REVIEW_EFFORTS[form.effort], "xhigh");
    }

    #[test]
    fn a_posted_review_opens_when_after_review_post_is_on() {
        let mut app = on_settings();
        let mut run = review("rev00009", "posted", "o/b", 9);
        run.project_id = "p1".into();
        let fx = update(
            &mut app,
            Msg::Done(crate::msg::Done::ReviewPosted(Box::new(run.clone()))),
        );
        assert!(
            !fx.iter().any(|e| matches!(e, Effect::OpenUrl(_))),
            "off by default"
        );
        with_project_settings(
            &mut app,
            with_setting(
                settings_dto(Some(P1)),
                "open_in_browser.after_review_post",
                json!(true),
            ),
        );
        let fx = update(
            &mut app,
            Msg::Done(crate::msg::Done::ReviewPosted(Box::new(run.clone()))),
        );
        assert!(fx.contains(&Effect::OpenUrl(run.url)), "{fx:?}");
    }

    fn bulk_item(id: &str, n: u64) -> crate::effect::BulkPostItem {
        crate::effect::BulkPostItem {
            id: id.into(),
            short_id: id.into(),
            pr: format!("o/b#{n}"),
            title: "t".into(),
            expected: draft(),
        }
    }

    #[test]
    fn a_bulk_post_asks_once_to_open_the_posted_ones() {
        let mut app = on_settings();
        update(
            &mut app,
            loaded(
                None,
                with_setting(
                    settings_dto(None),
                    "open_in_browser.after_review_post",
                    json!(true),
                ),
            ),
        );
        let items = vec![bulk_item("a", 1), bulk_item("b", 2)];
        crate::app::perform(
            &mut app,
            Action::PostReviews {
                items,
                allow_stale: false,
            },
        );
        for (index, id, n) in [(0, "a", 1), (1, "b", 2)] {
            let posted = review(id, "posted", "o/b", n);
            update(
                &mut app,
                Msg::BulkPostProgress {
                    index,
                    id: id.into(),
                    result: Ok(Box::new(posted)),
                },
            );
        }
        update(&mut app, Msg::BulkPostFinished { error: None });
        let Some(Modal::Confirm { dialog, .. }) = &app.modal else {
            panic!("no question: {:?}", app.modal);
        };
        assert!(
            dialog
                .lines
                .iter()
                .any(|l| l.contains("Open the 2 posted pull requests"))
        );
        let fx = update(&mut app, key('y'));
        assert_eq!(
            fx.iter()
                .filter(|e| matches!(e, Effect::OpenUrl(_)))
                .count(),
            2,
            "{fx:?}"
        );
        assert!(fx.contains(&Effect::OpenUrl("https://github.com/o/b/pull/2".into())));
    }

    #[test]
    fn confirm_bulk_off_posts_several_drafts_without_the_dialog() {
        let mut app = on_settings();
        let drafted = |id: &str, n| {
            let mut r = review(id, "drafted", "o/b", n);
            r.draft = Some(draft());
            r
        };
        update(
            &mut app,
            Msg::Loaded(crate::msg::Loaded::Reviews(vec![
                drafted("r1", 1),
                drafted("r2", 2),
            ])),
        );
        update(&mut app, key('2'));
        app.reviews.focus = super::super::reviews::Pane::Runs;
        app.reviews.runs.toggle("review-r1");
        app.reviews.runs.toggle("review-r2");
        update(&mut app, key('P'));
        assert!(
            matches!(app.modal, Some(Modal::Confirm { .. })),
            "asks by default"
        );
        app.modal = None;
        update(
            &mut app,
            loaded(
                None,
                with_setting(settings_dto(None), "confirm.bulk", json!(false)),
            ),
        );
        let fx = update(&mut app, key('P'));
        assert!(app.modal.is_none());
        assert!(
            fx.iter().any(|e| matches!(e, Effect::PostReviews { items, allow_stale: false } if items.len() == 2)),
            "{fx:?}"
        );
    }

    #[test]
    fn workflows_section_shows_current_available_and_switches() {
        let dir = tempfile::tempdir().unwrap();
        let mut app = on_settings();
        app.tabs_path = Some(dir.path().join("tabs.json"));

        let mut wf_a = vett_api::flow::TabConfigFile::default();
        wf_a.upsert(vett_api::flow::TabSpec {
            id: "pr-prep".into(),
            title: "PR Prep".into(),
            position: Some(2),
            base_view: vett_api::flow::TabBaseView::Prs,
            projects: Vec::new(),
            query: "is:conflicting".into(),
            rules: Vec::new(),
            shortcut: None,
            hidden: false,
        })
        .unwrap();
        let wf_dir = dir.path().join("workflows");
        vett_client::flow::save_workflow(&wf_dir, "triage", &wf_a).unwrap();
        let mut wf_b = vett_api::flow::TabConfigFile::default();
        wf_b.upsert(vett_api::flow::TabSpec {
            id: "stale-wt".into(),
            title: "Stale WT".into(),
            position: None,
            base_view: vett_api::flow::TabBaseView::Worktrees,
            projects: Vec::new(),
            query: "is:stale".into(),
            rules: Vec::new(),
            shortcut: None,
            hidden: false,
        })
        .unwrap();
        vett_client::flow::save_workflow(&wf_dir, "cleanup", &wf_b).unwrap();
        vett_client::flow::set_active_workflow(&wf_dir, Some("triage")).unwrap();
        app.active_workflow = Some("triage".into());
        app.tab_config = wf_a;

        let wf_section = SECTIONS
            .iter()
            .position(|(k, _)| *k == "workflows")
            .unwrap();
        select_section(&mut app, wf_section);
        assert!(is_workflows(&app));
        crate::workflows::refresh(&mut app);
        let screen = crate::capture::render_screen_text(&app, 120, 30);
        assert!(screen.contains("Workflows (active: triage)"), "{screen}");
        assert!(screen.contains("Current workspace"), "{screen}");
        assert!(
            screen.contains("triage") && screen.contains("cleanup"),
            "{screen}"
        );
        assert!(screen.contains("JSON — current workspace"), "{screen}");
        assert!(screen.contains("pr-prep"), "{screen}");
        assert!(!screen.contains("Copy workflow JSON"), "{screen}");

        // Into the list, down to `cleanup` (row 1; profiles sort alphabetically): its JSON shows.
        update(&mut app, code(KeyCode::Right));
        update(&mut app, code(KeyCode::Down));
        let screen = crate::capture::render_screen_text(&app, 120, 30);
        assert!(screen.contains("JSON — cleanup"), "{screen}");
        assert!(screen.contains("stale-wt"), "{screen}");
        update(&mut app, code(KeyCode::Enter));
        assert_eq!(app.active_workflow.as_deref(), Some("cleanup"));
        assert_eq!(app.tab_config.tabs[0].id, "stale-wt");
    }
}
