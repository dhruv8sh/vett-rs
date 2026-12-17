//! Tab state on [`App`]: resolution, selection, the open/delete tab dialogs.

use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent};
use vett_api::flow::TabSpec;

use crate::app::{Action, App, Modal, ViewId, nav_of, tab_picker_title};
use crate::effect::Effect;
use crate::tabs::view_state::ViewTab;
use crate::views;
use crate::widgets::{ChecklistPicker, ConfirmDialog, Filter, Picker};

/// What a tab owns of its base view's state: the filter text(s), the GUI's query text boxes and
/// rule chip, and the view's cursors, toggles and drill-ins ([`ViewTab`]). Saved when leaving a
/// tab and restored (default: empty) on entering it, so two tabs on the same base view never
/// share any of it.
#[derive(Debug, Default)]
pub struct SavedViewState {
    filters: Vec<Filter>,
    host_queries: std::collections::HashMap<&'static str, String>,
    active_rule: Option<usize>,
    view: ViewTab,
}

impl SavedViewState {
    /// The saved filter texts, in the base view's filter order.
    #[must_use]
    pub fn filter_texts(&self) -> Vec<String> {
        self.filters.iter().map(|f| f.text().to_string()).collect()
    }
}

impl App {
    /// Ordered visible tabs (built-in views + custom tabs + transient deep-link tab).
    #[must_use]
    pub fn tabs(&self) -> Vec<crate::tabs::ResolvedTab> {
        crate::tabs::resolve_tabs(&self.tab_config, self.transient_tab.as_ref())
    }

    /// Index of the currently selected tab in [`Self::tabs`].
    #[must_use]
    pub fn active_tab_index(&self) -> usize {
        let tabs = self.tabs();
        if let Some(id) = &self.active_tab
            && let Some(i) = tabs.iter().position(|t| &t.id == id)
        {
            return i;
        }
        tabs.iter()
            .position(|t| !t.is_custom() && t.base_view == self.view)
            .unwrap_or(0)
    }

    /// Active custom [`TabSpec`], if a custom/transient tab is currently selected.
    #[must_use]
    pub fn active_tab_spec(&self) -> Option<&TabSpec> {
        let id = self.active_tab.as_deref()?;
        self.tab_config
            .tabs
            .iter()
            .find(|t| t.id == id && !t.hidden)
            .or_else(|| self.transient_tab.as_ref().filter(|t| t.id == id))
    }

    #[must_use]
    pub fn active_tab_label(&self) -> String {
        self.active_tab
            .clone()
            .unwrap_or_else(|| crate::tabs::from_view(self.view).as_str().to_string())
    }

    /// Key of the tab being shown: the custom/transient tab id, else `builtin:<view>`.
    fn tab_key_of(view: ViewId, active_tab: Option<&str>) -> String {
        active_tab.map_or_else(|| format!("builtin:{view:?}"), str::to_string)
    }

    /// Key of the tab being shown (custom/transient tab id, else `builtin:<view>`), for host
    /// state that must not be shared between tabs (the GUI's widget ids).
    #[must_use]
    pub fn tab_key(&self) -> String {
        Self::tab_key_of(self.view, self.active_tab.as_deref())
    }

    fn capture_view_state(&mut self) -> SavedViewState {
        let filters = views::view_filters_mut(self, self.view)
            .into_iter()
            .map(|f| {
                let mut f = f.clone();
                f.close();
                f
            })
            .collect();
        SavedViewState {
            filters,
            host_queries: self.host_queries.clone(),
            active_rule: self.active_rule.take(),
            view: ViewTab::capture(self, self.view),
        }
    }

    /// Puts the incoming tab's state in. Returns whether the issue graph's query changed.
    fn restore_view_state(&mut self, saved: Option<SavedViewState>) -> bool {
        let saved = saved.unwrap_or_default();
        let mut stored = saved.filters.into_iter();
        for slot in views::view_filters_mut(self, self.view) {
            *slot = stored.next().unwrap_or_default();
        }
        self.host_queries = saved.host_queries;
        self.active_rule = saved.active_rule;
        ViewTab::restore(self, self.view, Some(saved.view))
    }

    /// The one place the shown tab changes: saves the outgoing tab's filter state (unless it
    /// no longer exists) and restores the incoming one's.
    fn switch_tab(&mut self, view: ViewId, active_tab: Option<String>, save_outgoing: bool) {
        let from = Self::tab_key_of(self.view, self.active_tab.as_deref());
        let to = Self::tab_key_of(view, active_tab.as_deref());
        if from == to {
            self.view = view;
            self.active_tab = active_tab;
            return;
        }
        if save_outgoing {
            let saved = self.capture_view_state();
            self.tab_view_state.insert(from, saved);
        }
        self.view = view;
        self.active_tab = active_tab;
        let incoming = self.tab_view_state.remove(&to);
        if self.restore_view_state(incoming) {
            // The graph shown was fetched with the other tab's query.
            self.data.issue_graph = None;
            self.refresh.invalidate(crate::msg::Resource::IssueGraph);
        }
        views::refollow(self);
    }

    /// Drops saved state of custom tabs that no longer exist.
    fn prune_tab_view_state(&mut self) {
        let ids: std::collections::HashSet<String> =
            self.tabs().into_iter().map(|t| t.id).collect();
        self.tab_view_state
            .retain(|k, _| k.starts_with("builtin:") || ids.contains(k));
    }

    /// Moves a renamed tab's saved state (and the live state when it is the active tab).
    pub fn rename_tab_state(&mut self, old: &str, new: &str) {
        if let Some(s) = self.tab_view_state.remove(old) {
            self.tab_view_state.insert(new.to_string(), s);
        }
        if self.active_tab.as_deref() == Some(old) {
            self.active_tab = Some(new.to_string());
        }
    }

    pub fn select_builtin_view(&mut self, view: ViewId) {
        self.tab_digit = None;
        self.switch_tab(view, None, true);
    }

    pub fn select_tab_index(&mut self, idx: usize) {
        self.tab_digit = None;
        let tabs = self.tabs();
        if let Some(tab) = tabs.get(idx) {
            self.switch_tab(tab.base_view, tab.is_custom().then(|| tab.id.clone()), true);
            views::on_loaded(self, crate::msg::Resource::MyPrs);
            views::on_loaded(self, crate::msg::Resource::Worktrees);
        }
    }

    #[must_use]
    pub fn effective_workflows_dir(&self) -> Option<PathBuf> {
        self.workflows_dir.clone().or_else(|| {
            self.tabs_path
                .as_deref()
                .and_then(|p| p.parent())
                .map(|d| d.join("workflows"))
        })
    }

    /// Selects a tab by reference. Matching order: exact custom id, built-in view name, then a
    /// case-insensitive custom title (only when exactly one tab has that title).
    pub fn select_tab_id(&mut self, id: &str) -> bool {
        let tabs = self.tabs();
        if let Some(idx) = tabs.iter().position(|t| t.is_custom() && t.id == id) {
            self.select_tab_index(idx);
            return true;
        }
        if let Ok(base) = id.parse::<vett_api::flow::TabBaseView>() {
            self.select_builtin_view(crate::tabs::to_view(base));
            return true;
        }
        let mut by_title = tabs
            .iter()
            .enumerate()
            .filter(|(_, t)| t.is_custom() && t.title.eq_ignore_ascii_case(id));
        if let (Some((idx, _)), None) = (by_title.next(), by_title.next()) {
            self.select_tab_index(idx);
            return true;
        }
        false
    }

    /// Drops `active_tab` when its id is no longer a visible custom or transient tab (after a
    /// config replacement or removal), falling back to the current built-in view, or the first
    /// visible tab when that view is hidden.
    pub fn normalize_active_tab(&mut self) {
        self.prune_tab_view_state();
        let Some(id) = self.active_tab.as_deref() else {
            return;
        };
        if self.tabs().iter().any(|t| t.id == id) {
            return;
        }
        self.tab_digit = None;
        self.switch_tab(self.view, None, false);
        let tabs = self.tabs();
        if !tabs
            .iter()
            .any(|t| !t.is_custom() && t.base_view == self.view)
            && !tabs.is_empty()
        {
            self.select_tab_index(0);
        }
    }

    pub fn open_transient_tab(&mut self, spec: TabSpec) {
        let id = spec.id.clone();
        let view = crate::tabs::to_view(spec.base_view);
        self.transient_tab = Some(spec);
        self.switch_tab(view, Some(id), true);
        // A replaced transient tab is gone: drop what was saved for it.
        self.prune_tab_view_state();
    }

    pub fn next_tab(&mut self) {
        let tabs = self.tabs();
        if tabs.is_empty() {
            return;
        }
        let next = (self.active_tab_index() + 1) % tabs.len();
        self.select_tab_index(next);
    }

    pub fn prev_tab(&mut self) {
        let tabs = self.tabs();
        if tabs.is_empty() {
            return;
        }
        let cur = self.active_tab_index();
        let prev = (cur + tabs.len() - 1) % tabs.len();
        self.select_tab_index(prev);
    }

    pub fn open_save_tab_modal(&mut self) {
        let presets = crate::tabs::query_presets(self.view);
        if presets.is_empty() {
            let current_q = self.current_query_text();
            self.open_save_tab_form(&current_q);
            return;
        }
        let match_any = true;
        let picker = ChecklistPicker::new(
            tab_picker_title(self.view, match_any),
            presets,
            std::iter::empty::<&str>(),
        );
        self.modal = Some(Modal::TabQueryPicker {
            base_view: self.view,
            picker,
            match_any,
            return_to_form: None,
        });
    }

    pub fn open_save_tab_form(&mut self, query: &str) {
        let form = crate::tabs::SaveTabForm::new_create(self, query);
        self.modal = Some(Modal::SaveTabForm(Box::new(form)));
    }

    pub fn open_edit_tab_modal(&mut self) {
        if let Some(id) = self
            .active_tab_spec()
            .filter(|spec| self.tab_config.tabs.iter().any(|t| t.id == spec.id))
            .map(|spec| spec.id.clone())
        {
            self.open_edit_tab_by_id(&id);
            return;
        }
        if self.tab_config.tabs.is_empty() {
            self.info("no saved custom tabs (press T to create one)");
            return;
        }
        let options: Vec<String> = self
            .tab_config
            .tabs
            .iter()
            .map(|t| format!("{}  ({})", t.title, t.base_view.title()))
            .collect();
        let actions: Vec<Action> = self
            .tab_config
            .tabs
            .iter()
            .map(|t| Action::EditCustomTab(t.id.clone()))
            .collect();
        self.pick(Picker::new("Edit custom tab", options), actions);
    }

    pub fn open_edit_tab_by_id(&mut self, id: &str) {
        let Some(spec) = self.tab_config.tabs.iter().find(|t| t.id == id).cloned() else {
            self.error(format!("custom tab '{id}' is not saved in tabs.json"));
            return;
        };
        let form = crate::tabs::SaveTabForm::new_edit(self, &spec);
        self.modal = Some(Modal::SaveTabForm(Box::new(form)));
    }

    pub fn open_tab_switcher(&mut self) {
        let tabs = self.tabs();
        if tabs.is_empty() {
            return;
        }
        let options: Vec<String> = tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let kind = if t.is_custom() {
                    format!("*custom · {}", t.base_view.title())
                } else {
                    "built-in".to_string()
                };
                let sc = t
                    .shortcut
                    .filter(|c| !('1'..='9').contains(c))
                    .map_or_else(String::new, |c| format!(" [{c}]"));
                format!("{:>2}  {}{sc}  ({kind})", i + 1, t.title)
            })
            .collect();
        let actions: Vec<Action> = tabs.into_iter().map(|t| Action::SwitchTab(t.id)).collect();
        let mut picker = Picker::new("Switch tab (enter opens)", options);
        picker.set_cursor(self.active_tab_index());
        self.pick(picker, actions);
    }

    pub fn confirm_delete_tab(&mut self) {
        if let Some(spec) = self.active_tab_spec().cloned() {
            if !self.tab_config.tabs.iter().any(|t| t.id == spec.id) {
                self.transient_tab = None;
                self.select_builtin_view(crate::tabs::to_view(spec.base_view));
                self.prune_tab_view_state();
                self.info("closed transient tab");
                return;
            }
            self.confirm_delete_tab_by_id(&spec.id);
            return;
        }
        if self.tab_config.tabs.is_empty() {
            self.info("no saved custom tabs to delete");
            return;
        }
        let options: Vec<String> = self
            .tab_config
            .tabs
            .iter()
            .map(|t| format!("{}  ({})", t.title, t.base_view.title()))
            .collect();
        let actions: Vec<Action> = self
            .tab_config
            .tabs
            .iter()
            .map(|t| Action::ConfirmDeleteCustomTab(t.id.clone()))
            .collect();
        self.pick(Picker::new("Delete custom tab", options), actions);
    }

    pub fn confirm_delete_tab_by_id(&mut self, id: &str) {
        let Some(spec) = self.tab_config.tabs.iter().find(|t| t.id == id).cloned() else {
            self.error(format!("custom tab '{id}' is not saved in tabs.json"));
            return;
        };
        let dialog = ConfirmDialog::new(
            format!("Remove custom tab '{}'?", spec.title),
            vec![format!(
                "Removes '{}' ({}) from tabs.json.",
                spec.title, spec.id
            )],
        )
        .with_key('y', "remove");
        self.confirm(dialog, Action::DeleteCustomTab(spec.id));
    }
}

pub(crate) fn tab_query_picker_key(
    app: &mut App,
    base_view: ViewId,
    mut picker: ChecklistPicker,
    mut match_any: bool,
    return_to_form: Option<Box<crate::tabs::SaveTabForm>>,
    key: KeyEvent,
) -> Vec<Effect> {
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => {
            if let Some(form) = return_to_form {
                app.modal = Some(Modal::SaveTabForm(form));
            }
            Vec::new()
        }
        KeyCode::Char(' ') => {
            picker.toggle();
            app.modal = Some(Modal::TabQueryPicker {
                base_view,
                picker,
                match_any,
                return_to_form,
            });
            Vec::new()
        }
        KeyCode::Char('o') => {
            match_any = !match_any;
            picker.title = tab_picker_title(base_view, match_any);
            app.modal = Some(Modal::TabQueryPicker {
                base_view,
                picker,
                match_any,
                return_to_form,
            });
            Vec::new()
        }
        KeyCode::Char('c') => {
            picker.selection.clear_checked();
            app.modal = Some(Modal::TabQueryPicker {
                base_view,
                picker,
                match_any,
                return_to_form,
            });
            Vec::new()
        }
        KeyCode::Enter => {
            if let Some(mut form) = return_to_form {
                let presets = crate::tabs::query_presets(base_view);
                let extra = crate::tabs::strip_preset_tokens(form.query.value(), &presets);
                let query = crate::tabs::build_picker_query(&picker.checked(), match_any, &extra);
                form.query.set_value(&query);
                form.focus = 3;
                form.error = None;
                app.modal = Some(Modal::SaveTabForm(form));
            } else {
                let query = crate::tabs::build_picker_query(
                    &picker.checked(),
                    match_any,
                    &app.current_query_text(),
                );
                app.open_save_tab_form(&query);
            }
            Vec::new()
        }
        _ => {
            if let Some(nav) = nav_of(key) {
                picker.nav(nav);
            }
            app.modal = Some(Modal::TabQueryPicker {
                base_view,
                picker,
                match_any,
                return_to_form,
            });
            Vec::new()
        }
    }
}
