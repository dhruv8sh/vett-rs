use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use vett_api::flow::{TabBaseView, TabSpec};

use crate::app::{App, Modal, nav_of};
use crate::effect::Effect;
use crate::msg::Resource;
use crate::widgets::{ChecklistItem, ChecklistPicker, TextField};

use super::persist::persist_tab_config;
use super::presets::query_presets;
use super::resolve::{from_view, to_view};

/// Which repositories a custom tab shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TabScope {
    /// Follow the session's active `[F]` project focus dynamically (`projects: []`).
    #[default]
    General,
    /// Snapshot the currently focused projects into the custom tab.
    Focused,
    /// Explicit subset of repositories picked by the user.
    Repos,
}

impl TabScope {
    #[must_use]
    pub const fn cycle(self, forward: bool) -> Self {
        match (self, forward) {
            (Self::General, true) | (Self::Repos, false) => Self::Focused,
            (Self::Focused, true) | (Self::General, false) => Self::Repos,
            (Self::Repos, true) | (Self::Focused, false) => Self::General,
        }
    }

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::General => 0,
            Self::Focused => 1,
            Self::Repos => 2,
        }
    }
}

/// Create/edit form for custom tabs (`T` / `E` globally).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveTabForm {
    pub editing_id: Option<String>,
    pub base_view: Option<TabBaseView>,
    pub title: TextField,
    pub position: TextField,
    pub scope: TabScope,
    /// Portable repository/project selectors (`owner/repo` or project name) for [`TabScope::Repos`].
    pub repos: Vec<String>,
    /// Human-readable labels matching [`Self::repos`] (never raw UUIDs when project metadata is loaded).
    pub repo_labels: Vec<String>,
    /// Snapshot of currently focused repo labels shown beside `Focused`.
    pub focused_labels: Vec<String>,
    pub query: TextField,
    pub shortcut: TextField,
    /// `0` title, `1` position, `2` scope, `3` query, `4` shortcut.
    pub focus: usize,
    pub error: Option<String>,
    pub submit: String,
}

impl SaveTabForm {
    #[must_use]
    pub fn new_create(app: &App, query: &str) -> Self {
        let next_pos = app.tabs().len();
        let focused_labels = app.focused_labels();
        let scope = if app.focused_projects.is_empty() {
            TabScope::General
        } else {
            TabScope::Focused
        };
        Self {
            editing_id: None,
            base_view: None,
            title: TextField::new("Tab title").with_hint("e.g. PR Attention"),
            position: TextField::new("Position (0-based, blank=end)")
                .with_value(next_pos.to_string()),
            scope,
            repos: Vec::new(),
            repo_labels: Vec::new(),
            focused_labels,
            query: TextField::new("Query / filter")
                .with_value(query)
                .with_hint("e.g. is:conflicting OR review:changes_requested"),
            shortcut: TextField::new("Shortcut (blank=auto 1-9)").with_hint("optional key"),
            focus: 0,
            error: None,
            submit: "ok".into(),
        }
    }

    #[must_use]
    pub fn new_edit(app: &App, spec: &TabSpec) -> Self {
        let pos_val = spec.position.map_or_else(String::new, |p| p.to_string());
        let sc_val = spec.shortcut.map_or_else(String::new, |c| c.to_string());
        let focused_labels = app.focused_labels();
        let resolved = app.resolve_project_entries(&spec.projects);
        let repos: Vec<String> = resolved.iter().map(|(key, _)| key.clone()).collect();
        let repo_labels: Vec<String> = resolved.iter().map(|(_, label)| label.clone()).collect();
        let scope = if spec.projects.is_empty() {
            TabScope::General
        } else {
            let focused_portable = app.portable_project_names(&app.focused_projects);
            if !focused_portable.is_empty() && same_set(&repos, &focused_portable) {
                TabScope::Focused
            } else {
                TabScope::Repos
            }
        };
        Self {
            editing_id: Some(spec.id.clone()),
            base_view: Some(spec.base_view),
            title: TextField::new("Tab title").with_value(spec.title.clone()),
            position: TextField::new("Position (0-based, blank=end)").with_value(pos_val),
            scope,
            repos,
            repo_labels,
            focused_labels,
            query: TextField::new("Query / filter").with_value(spec.query.clone()),
            shortcut: TextField::new("Shortcut (blank=auto 1-9)").with_value(sc_val),
            focus: 0,
            error: None,
            submit: "save".into(),
        }
    }

    fn text_field_mut(&mut self, index: usize) -> Option<&mut TextField> {
        match index {
            0 => Some(&mut self.title),
            1 => Some(&mut self.position),
            3 => Some(&mut self.query),
            4 => Some(&mut self.shortcut),
            _ => None,
        }
    }

    pub(super) fn text_field(&self, index: usize) -> Option<&TextField> {
        match index {
            0 => Some(&self.title),
            1 => Some(&self.position),
            3 => Some(&self.query),
            4 => Some(&self.shortcut),
            _ => None,
        }
    }

    #[must_use]
    pub fn scope_detail(&self) -> String {
        match self.scope {
            TabScope::General => "follows [F] project focus (all if unfocused)".into(),
            TabScope::Focused => {
                if self.focused_labels.is_empty() {
                    "all projects (nothing currently focused)".into()
                } else {
                    format!("focused: {}", self.focused_labels.join(", "))
                }
            }
            TabScope::Repos => {
                if self.repo_labels.is_empty() {
                    "no repos chosen — press p to pick".into()
                } else {
                    format!("{}  (p: change)", self.repo_labels.join(", "))
                }
            }
        }
    }

    pub fn build_spec(&self, app: &App) -> Result<TabSpec, String> {
        let title = self.title.value().trim().to_string();
        if title.is_empty() {
            return Err("Tab title cannot be empty".into());
        }
        let slug: String = title
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        let id = if slug.is_empty() {
            "custom-tab".to_string()
        } else {
            slug
        };
        let pos_raw = self.position.value().trim();
        let position = if pos_raw.is_empty() {
            None
        } else {
            Some(
                pos_raw
                    .parse::<usize>()
                    .map_err(|_| "Position must be a non-negative integer".to_string())?,
            )
        };
        let projects = match self.scope {
            TabScope::General => Vec::new(),
            TabScope::Focused => app.portable_project_names(&app.focused_projects),
            TabScope::Repos => {
                if self.repos.is_empty() {
                    return Err(
                        "Pick at least one repo (press p), or select general/focused".into(),
                    );
                }
                self.repos.clone()
            }
        };
        let sc_raw = self.shortcut.value().trim();
        let shortcut = if sc_raw.is_empty() {
            None
        } else {
            let mut chars = sc_raw.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if !('1'..='9').contains(&c) => Some(c),
                _ => return Err("Shortcut must be a single character other than 1-9".into()),
            }
        };
        let existing = self
            .editing_id
            .as_deref()
            .and_then(|old| app.tab_config.tabs.iter().find(|t| t.id == old));
        Ok(TabSpec {
            id,
            title,
            position,
            base_view: existing
                .map(|e| e.base_view)
                .or(self.base_view)
                .unwrap_or_else(|| from_view(app.view)),
            projects,
            query: self.query.value().trim().to_string(),
            rules: existing.map(|e| e.rules.clone()).unwrap_or_default(),
            shortcut,
            hidden: existing.is_some_and(|e| e.hidden),
        })
    }
}

fn same_set(a: &[String], b: &[String]) -> bool {
    a.len() == b.len()
        && a.iter()
            .all(|x| b.iter().any(|y| x.eq_ignore_ascii_case(y)))
}

pub fn save_tab_form_key(app: &mut App, mut form: SaveTabForm, key: KeyEvent) -> Vec<Effect> {
    const FIELDS: usize = 5;
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    match key.code {
        KeyCode::Esc => Vec::new(),
        KeyCode::Enter => submit_save_tab_form(app, form),
        KeyCode::Tab | KeyCode::Down => {
            form.focus = (form.focus + 1) % FIELDS;
            app.modal = Some(Modal::SaveTabForm(Box::new(form)));
            Vec::new()
        }
        KeyCode::BackTab | KeyCode::Up => {
            form.focus = (form.focus + FIELDS - 1) % FIELDS;
            app.modal = Some(Modal::SaveTabForm(Box::new(form)));
            Vec::new()
        }
        KeyCode::Char('d') if ctrl => {
            if let Some(id) = form.editing_id.as_deref() {
                app.confirm_delete_tab_by_id(id);
            } else {
                app.modal = Some(Modal::SaveTabForm(Box::new(form)));
            }
            Vec::new()
        }
        KeyCode::Char('p') if ctrl => {
            if form.focus == 2 {
                open_tab_repo_picker(app, form)
            } else {
                open_tab_query_picker_for_form(app, form)
            }
        }
        _ if form.focus == 2 => scope_field_key(app, form, key),
        _ => {
            if let Some(f) = form.text_field_mut(form.focus)
                && f.key(key)
            {
                form.error = None;
            }
            app.modal = Some(Modal::SaveTabForm(Box::new(form)));
            Vec::new()
        }
    }
}

pub fn save_tab_button_click(app: &mut App, form: SaveTabForm, code: KeyCode) -> Vec<Effect> {
    match code {
        KeyCode::Char('p') => {
            if form.focus == 2 {
                open_tab_repo_picker(app, form)
            } else {
                open_tab_query_picker_for_form(app, form)
            }
        }
        KeyCode::Char('d') => {
            if let Some(id) = form.editing_id.as_deref() {
                app.confirm_delete_tab_by_id(id);
            } else {
                app.modal = Some(Modal::SaveTabForm(Box::new(form)));
            }
            Vec::new()
        }
        _ => save_tab_form_key(app, form, KeyEvent::new(code, KeyModifiers::NONE)),
    }
}

pub fn open_tab_query_picker_for_form(app: &mut App, mut form: SaveTabForm) -> Vec<Effect> {
    let base_view = form.base_view.map_or(app.view, to_view);
    let presets = query_presets(base_view);
    if presets.is_empty() {
        form.error = Some(format!(
            "No condition presets for {}; type filter text directly",
            base_view.title()
        ));
        app.modal = Some(Modal::SaveTabForm(Box::new(form)));
        return Vec::new();
    }
    let existing = form.query.value().trim().to_string();
    let tokens: Vec<&str> = existing.split_whitespace().collect();
    let match_any = tokens.contains(&"OR") || tokens.len() <= 1;
    let checked_keys: Vec<String> = presets
        .iter()
        .filter(|p| tokens.iter().any(|t| p.key.eq_ignore_ascii_case(t)))
        .map(|p| p.key.clone())
        .collect();
    let checked: Vec<&str> = checked_keys.iter().map(String::as_str).collect();
    let title = crate::app::tab_picker_title(base_view, match_any);
    app.modal = Some(Modal::TabQueryPicker {
        base_view,
        picker: ChecklistPicker::new(title, presets, checked),
        match_any,
        return_to_form: Some(Box::new(form)),
    });
    Vec::new()
}

fn scope_field_key(app: &mut App, mut form: SaveTabForm, key: KeyEvent) -> Vec<Effect> {
    match key.code {
        KeyCode::Left => {
            form.scope = form.scope.cycle(false);
            form.error = None;
        }
        KeyCode::Right | KeyCode::Char(' ') => {
            form.scope = form.scope.cycle(true);
            form.error = None;
        }
        KeyCode::Char('1') => {
            form.scope = TabScope::General;
            form.error = None;
        }
        KeyCode::Char('2') => {
            form.scope = TabScope::Focused;
            form.error = None;
        }
        KeyCode::Char('3') => {
            form.scope = TabScope::Repos;
            form.error = None;
        }
        KeyCode::Char('p' | 'r') => return open_tab_repo_picker(app, form),
        _ => {}
    }
    app.modal = Some(Modal::SaveTabForm(Box::new(form)));
    Vec::new()
}

pub fn open_tab_repo_picker(app: &mut App, mut form: SaveTabForm) -> Vec<Effect> {
    let Some(projects) = app.data.projects.as_ref() else {
        form.error = Some("Loading projects… try again in a moment".into());
        app.modal = Some(Modal::SaveTabForm(Box::new(form)));
        return app.request(&[Resource::Projects]);
    };
    if projects.is_empty() {
        form.error = Some("No projects registered yet".into());
        app.modal = Some(Modal::SaveTabForm(Box::new(form)));
        return Vec::new();
    }
    let items: Vec<ChecklistItem> = projects
        .iter()
        .map(|p| {
            let key = if p.repo.is_empty() {
                p.name.clone()
            } else {
                p.repo.clone()
            };
            ChecklistItem {
                key: key.clone(),
                swatch: None,
                text: key,
                detail: format!("{} · {}", p.name, p.root),
            }
        })
        .collect();
    let initial = if !form.repos.is_empty() {
        form.repos.clone()
    } else if !app.focused_projects.is_empty() {
        app.portable_project_names(&app.focused_projects)
    } else {
        Vec::new()
    };
    let checked: Vec<&str> = initial.iter().map(String::as_str).collect();
    app.modal = Some(Modal::TabRepoPicker {
        form: Box::new(form),
        picker: ChecklistPicker::new("Select repos for this tab", items, checked),
    });
    Vec::new()
}

pub fn tab_repo_picker_key(
    app: &mut App,
    mut form: SaveTabForm,
    mut picker: ChecklistPicker,
    key: KeyEvent,
) -> Vec<Effect> {
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            app.modal = Some(Modal::SaveTabForm(Box::new(form)));
            Vec::new()
        }
        KeyCode::Char(' ') => {
            picker.toggle();
            app.modal = Some(Modal::TabRepoPicker {
                form: Box::new(form),
                picker,
            });
            Vec::new()
        }
        KeyCode::Char('c') => {
            picker.selection.clear_checked();
            app.modal = Some(Modal::TabRepoPicker {
                form: Box::new(form),
                picker,
            });
            Vec::new()
        }
        KeyCode::Enter => {
            let selected = picker.checked();
            let resolved = app.resolve_project_entries(&selected);
            form.repos = resolved.iter().map(|(k, _)| k.clone()).collect();
            form.repo_labels = resolved.into_iter().map(|(_, l)| l).collect();
            form.scope = if form.repos.is_empty() {
                TabScope::General
            } else {
                TabScope::Repos
            };
            form.focus = 2;
            form.error = None;
            app.modal = Some(Modal::SaveTabForm(Box::new(form)));
            Vec::new()
        }
        _ => {
            if let Some(nav) = nav_of(key) {
                picker.nav(nav);
            }
            app.modal = Some(Modal::TabRepoPicker {
                form: Box::new(form),
                picker,
            });
            Vec::new()
        }
    }
}

pub fn click_save_tab_option(form: &mut SaveTabForm, option: usize) {
    if option < 5 {
        if form.focus == 2 && option == 2 {
            form.scope = form.scope.cycle(true);
            form.error = None;
        } else {
            form.focus = option;
        }
    }
}

fn submit_save_tab_form(app: &mut App, mut form: SaveTabForm) -> Vec<Effect> {
    let spec = match form.build_spec(app) {
        Ok(spec) => spec,
        Err(msg) => {
            form.error = Some(msg);
            app.modal = Some(Modal::SaveTabForm(Box::new(form)));
            return Vec::new();
        }
    };
    let id = spec.id.clone();
    let is_edit = form.editing_id.is_some();
    let snapshot = app.tab_config.clone();
    let old_id = form.editing_id.clone().filter(|old| *old != id);
    let result = (|| {
        if old_id.is_some() && app.tab_config.tabs.iter().any(|t| t.id == id) {
            return Err(format!("a tab with id `{id}` already exists"));
        }
        // Upsert the new id first; the old one goes only once that succeeded.
        app.tab_config.upsert(spec)?;
        if let Some(old) = &old_id {
            app.tab_config.remove(old);
        }
        persist_tab_config(app)
    })();
    if let Err(e) = result {
        app.tab_config = snapshot;
        form.error = Some(e);
        app.modal = Some(Modal::SaveTabForm(Box::new(form)));
        return Vec::new();
    }
    if let Some(old) = &old_id {
        app.rename_tab_state(old, &id);
    }
    app.normalize_active_tab();
    if is_edit {
        app.info(format!("updated custom tab '{id}'"));
    } else {
        app.info(format!("saved custom tab '{id}'"));
    }
    app.select_tab_id(&id);
    Vec::new()
}
