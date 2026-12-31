//! One tab instance on a frontend: its model copy, query, focus, cursor, selection and view
//! state, and the view that renders it.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::marker::PhantomData;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use vett_engine::PrimError;
use vett_protocol::{DeltaError, ModelDelta, ModelSnapshot, Row, RowId, TabInfo, Value};
use vett_query::Problem;

use crate::effect::{self, Effect};
use crate::error::ViewError;
use crate::form::{FormError, FormField, Forms};
use crate::groups::Groups;
use crate::host::{View, ViewInput};
use crate::keymap::{Builtin, KeyMap};
use crate::model::{ViewModel, Window};

/// Rows a page key moves when the frontend has not set a window height.
pub const DEFAULT_PAGE: usize = 10;

/// The schema field focus filters on.
pub const PROJECT_FIELD: &str = "project";

/// The built-in view a surface provides for tabs without a package view: a plain table
/// of the tab's columns, so a missing view never means a blank tab.
pub trait DefaultView: Sized {
    fn table(model: &ViewModel<'_>) -> Self;
}

/// A cursor move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    Up,
    Down,
    Top,
    Bottom,
    PageUp,
    PageDown,
    /// To a 0-based index into the filtered rows (clamped).
    To(usize),
}

/// A view key's texts (`help`, the full description, and `short`, its name in a hint bar)
/// and what it acts on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyText {
    pub help: Option<String>,
    pub short: Option<String>,
    /// `item` or `package`; never `global`, which is the shell's.
    pub scope: Scope,
    /// The package whose action it is, when not the tab's own.
    pub from: Option<String>,
    /// A click on a row runs it, to show or hide the row's details.
    pub on_click: bool,
}

/// A key a view or the built-ins bind, for help screens.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyHelp {
    pub key: String,
    /// The full description, for help screens.
    pub help: String,
    /// One or two words for hint bars; `None`: see [`KeyHelp::short_name`].
    pub short: Option<String>,
    pub scope: Scope,
    /// The package that adds it to the tab, when not the tab's own.
    pub from: Option<String>,
}

/// What an action acts on; frontends place it by this.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// The highlighted row (or the selected ones).
    Item,
    /// The package's tab as a whole: create, filter, go elsewhere.
    #[default]
    Package,
    /// The same in every package: the built-in list keys and the shell's own.
    Global,
}

impl KeyHelp {
    /// What the package that adds it is called on screen.
    pub fn added_by(&self) -> Option<String> {
        let mut name = self.from.as_ref()?.replace(['_', '-'], " ");
        if let Some(first) = name.get_mut(..1) {
            first.make_ascii_uppercase();
        }
        Some(name)
    }

    /// Bound by the view (overriding any built-in on the same key).
    pub fn from_view(&self) -> bool {
        self.scope != Scope::Global
    }

    /// The name a hint bar shows: `short`, else the first word of `help`.
    pub fn short_name(&self) -> &str {
        match &self.short {
            Some(s) if !s.is_empty() => s,
            _ => self.help.split_whitespace().next().unwrap_or(""),
        }
    }
}

/// A tab instance. Each owns its state; two instances of a tab share nothing.
#[derive(Debug)]
pub struct TabView<W> {
    /// `None`: the surface's [`DefaultView`].
    view: Option<Arc<dyn View>>,
    info: TabInfo,
    keymap: KeyMap,
    snapshot: ModelSnapshot,
    /// Indices into `snapshot.rows` passing query and focus, in display order.
    order: Vec<usize>,
    /// The groups of the rows in `order`.
    groups: Option<Groups>,
    /// Rows per rule: the model's counts, or with a focus those of the rows passing it.
    rule_counts: BTreeMap<String, u64>,
    cursor: Option<usize>,
    cursor_id: Option<RowId>,
    selected: BTreeSet<RowId>,
    query: String,
    problems: Vec<Problem>,
    focus: Vec<String>,
    height: Option<usize>,
    first: usize,
    state: Json,
    forms: Forms,
    init_error: Option<ViewError>,
    /// The key pressed last was a click on another row: it may show details, not hide them.
    only_shows: bool,
    resync: bool,
    _widget: PhantomData<fn() -> W>,
}

impl<W> TabView<W>
where
    W: DeserializeOwned + DefaultView,
{
    pub(crate) fn new(view: Option<Arc<dyn View>>, info: TabInfo) -> Self {
        let snapshot = ModelSnapshot::empty(info.id.clone());
        let query = info.initial_query.clone();
        let mut v = TabView {
            view,
            info,
            keymap: KeyMap::default(),
            snapshot,
            order: Vec::new(),
            groups: None,
            rule_counts: BTreeMap::new(),
            cursor: None,
            cursor_id: None,
            selected: BTreeSet::new(),
            query,
            problems: Vec::new(),
            focus: Vec::new(),
            height: None,
            first: 0,
            state: Json::Object(serde_json::Map::new()),
            forms: Forms::default(),
            init_error: None,
            only_shows: false,
            resync: false,
            _widget: PhantomData,
        };
        v.refilter();
        v
    }

    /// Runs the view's `init`. Its result is the initial state.
    pub(crate) async fn init(&mut self) {
        let Some(view) = self.view.clone() else {
            return;
        };
        match view.init(&self.info).await {
            Ok(Json::Null) => {}
            Ok(s) => self.state = s,
            Err(error) => {
                self.init_error = Some(call_error(&*view, "init", error));
            }
        }
    }

    // ---- accessors ----

    pub fn info(&self) -> &TabInfo {
        &self.info
    }

    /// The package view's name, or `None` for the surface's default view.
    pub fn view_name(&self) -> Option<&str> {
        self.view.as_deref().map(View::name)
    }

    pub fn snapshot(&self) -> &ModelSnapshot {
        &self.snapshot
    }

    pub fn state(&self) -> &Json {
        &self.state
    }

    pub fn keymap(&self) -> &KeyMap {
        &self.keymap
    }

    pub fn set_keymap(&mut self, k: KeyMap) {
        self.keymap = k;
    }

    /// The rows passing the query and focus, in display order.
    pub fn rows(&self) -> Vec<&Row> {
        self.order.iter().map(|&i| &self.snapshot.rows[i]).collect()
    }

    /// The cursor, 0-based into [`TabView::rows`].
    pub fn cursor(&self) -> Option<usize> {
        self.cursor
    }

    pub fn focused(&self) -> Option<&Row> {
        self.cursor.map(|c| &self.snapshot.rows[self.order[c]])
    }

    pub fn selected(&self) -> &BTreeSet<RowId> {
        &self.selected
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn query_problems(&self) -> &[Problem] {
        &self.problems
    }

    pub fn focus(&self) -> &[String] {
        &self.focus
    }

    /// The headings over [`TabView::rows`], when they are grouped.
    pub fn groups(&self) -> Option<&Groups> {
        self.groups.as_ref()
    }

    /// The groups, unless one line is all there is: it is a row's.
    fn headings(&self) -> Option<&Groups> {
        self.groups.as_ref().filter(|_| self.height != Some(1))
    }

    /// The window, when a height is set.
    pub fn window(&self) -> Option<Window> {
        self.height.map(|height| Window {
            first: self.first,
            count: match self.headings() {
                Some(g) => g.fitting(self.first, self.order.len(), height),
                None => height,
            },
        })
    }

    /// A delta did not apply; the frontend should send `Resync` and then
    /// [`TabView::apply_snapshot`]. Deltas are refused until then.
    pub fn needs_resync(&self) -> bool {
        self.resync
    }

    // ---- model updates ----

    /// Replaces the model. Clears a pending resync.
    pub fn apply_snapshot(&mut self, snapshot: ModelSnapshot) {
        self.snapshot = snapshot;
        self.resync = false;
        self.refilter();
    }

    /// Applies a delta. On any failure (a revision gap above all) the model is unchanged
    /// and the instance [needs a resync](TabView::needs_resync).
    pub fn apply_delta(&mut self, delta: &ModelDelta) -> Result<(), DeltaError> {
        if self.resync {
            return Err(DeltaError::Gap {
                have: self.snapshot.rev,
                base: delta.base_rev,
            });
        }
        if let Err(e) = self.snapshot.apply(delta) {
            self.resync = true;
            return Err(e);
        }
        self.refilter();
        Ok(())
    }

    /// Sets the query text and refilters. Problems are in [`TabView::query_problems`].
    pub fn set_query(&mut self, text: impl Into<String>) {
        self.query = text.into();
        self.refilter();
    }

    /// Sets the focused projects (empty: all). Rows pass when their `project` cell equals
    /// one of them, ignoring case; rows without one always pass. Ignored when the tab's
    /// schema has no `project` field.
    pub fn set_focus(&mut self, projects: Vec<String>) {
        self.focus = projects;
        self.refilter();
    }

    /// Sets how many rows the frontend shows (`None`: all). With a height, views get only
    /// the rows in the window, which scrolls to keep the cursor visible.
    pub fn set_window_height(&mut self, height: Option<usize>) {
        self.height = height.map(|h| h.max(1));
        self.scroll();
    }

    fn focus_passes(&self, row: &Row) -> bool {
        match row.cells.get(PROJECT_FIELD) {
            None | Some(Value::Null) => true,
            Some(v) => {
                let name = match v {
                    Value::String(s) => s.as_str(),
                    Value::Link { label, .. } => label.as_str(),
                    Value::Badge { text, .. } => text.as_str(),
                    _ => return true,
                };
                self.focus.iter().any(|f| f.eq_ignore_ascii_case(name))
            }
        }
    }

    fn refilter(&mut self) {
        let plan = vett_query::compile(&self.info.schema, &self.query, jiff::Timestamp::now());
        self.problems = plan.problems().to_vec();
        let mut order = plan.apply(&self.snapshot.rows);
        if !self.focus.is_empty() && self.info.schema.field(PROJECT_FIELD).is_some() {
            order.retain(|&i| self.focus_passes(&self.snapshot.rows[i]));
            let mut counts = BTreeMap::new();
            // A row carries the tag of the one rule that counts it.
            for row in self.snapshot.rows.iter().filter(|r| self.focus_passes(r)) {
                if let Some(tag) = &row.tag {
                    *counts.entry(tag.rule.clone()).or_default() += 1;
                }
            }
            self.rule_counts = counts;
        } else {
            self.rule_counts.clone_from(&self.snapshot.rule_counts);
        }
        self.order = order;
        self.groups = Groups::of(&plan, &self.rows());
        let ids: BTreeSet<&RowId> = self.snapshot.rows.iter().map(|r| &r.id).collect();
        self.selected.retain(|id| ids.contains(id));
        // Keep the cursor on the same row; if it went, stay at the same index.
        let by_id = self.cursor_id.as_ref().and_then(|id| {
            self.order
                .iter()
                .position(|&i| &self.snapshot.rows[i].id == id)
        });
        let at = by_id.or_else(|| {
            (!self.order.is_empty()).then(|| self.cursor.unwrap_or(0).min(self.order.len() - 1))
        });
        self.set_cursor(at);
    }

    fn set_cursor(&mut self, at: Option<usize>) {
        self.cursor = at;
        self.cursor_id = at.map(|c| self.snapshot.rows[self.order[c]].id.clone());
        self.scroll();
    }

    fn scroll(&mut self) {
        let Some(h) = self.height else {
            self.first = 0;
            return;
        };
        let first_before = |last: usize| match self.headings() {
            Some(g) => g.first_before(last, h),
            None => (last + 1).saturating_sub(h),
        };
        let mut first = self.first;
        if let Some(c) = self.cursor {
            first = first.min(c).max(first_before(c));
        }
        self.first = first.min(self.order.len().checked_sub(1).map_or(0, first_before));
    }

    // ---- list behaviour ----

    /// Moves the cursor (no-op on an empty list).
    pub fn move_cursor(&mut self, m: Move) {
        if self.order.is_empty() {
            return;
        }
        let last = self.order.len() - 1;
        let c = self.cursor.unwrap_or(0);
        let page = self.height.unwrap_or(DEFAULT_PAGE);
        let to = match m {
            Move::Up => c.saturating_sub(1),
            Move::Down => (c + 1).min(last),
            Move::Top => 0,
            Move::Bottom => last,
            Move::PageUp => c.saturating_sub(page),
            Move::PageDown => (c + page).min(last),
            Move::To(i) => i.min(last),
        };
        self.set_cursor(Some(to));
    }

    /// Moves the cursor to row `id`; stays where it is when that is not shown.
    pub fn highlight(&mut self, id: &RowId) {
        let rows = &self.snapshot.rows;
        if let Some(c) = self.order.iter().position(|&i| &rows[i].id == id) {
            self.set_cursor(Some(c));
        }
    }

    /// Toggles the focused row's selection.
    pub fn toggle_selection(&mut self) {
        if let Some(id) = self.cursor_id.clone()
            && !self.selected.remove(&id)
        {
            self.selected.insert(id);
        }
    }

    /// Selects every row passing the query and focus.
    pub fn select_all(&mut self) {
        let ids: Vec<RowId> = self.rows().iter().map(|r| r.id.clone()).collect();
        self.selected.extend(ids);
    }

    pub fn select_none(&mut self) {
        self.selected.clear();
    }

    /// The rows an action applies to by default: the selection (display order first), else
    /// the focused row.
    pub fn action_rows(&self) -> Vec<RowId> {
        if self.selected.is_empty() {
            return self.cursor_id.iter().cloned().collect();
        }
        let mut out: Vec<RowId> = self
            .rows()
            .iter()
            .filter(|r| self.selected.contains(&r.id))
            .map(|r| r.id.clone())
            .collect();
        for id in &self.selected {
            if !out.contains(id) {
                out.push(id.clone());
            }
        }
        out
    }

    // ---- views ----

    /// No snapshot from a refresh yet (revision 0): the tab's data is still loading.
    pub fn loading(&self) -> bool {
        self.snapshot.rev == 0
    }

    /// The model as the view sees it.
    pub fn model(&self) -> ViewModel<'_> {
        let (rows, window) = match self.window() {
            None => (self.rows(), None),
            Some(w) => {
                let end = (w.first + w.count).min(self.order.len());
                let rows = self.order[w.first.min(end)..end]
                    .iter()
                    .map(|&i| &self.snapshot.rows[i])
                    .collect();
                (rows, Some(w))
            }
        };
        ViewModel {
            tab: &self.snapshot.tab,
            title: &self.info.title,
            columns: &self.snapshot.columns,
            groups: self.headings().map(|g| match window {
                Some(w) => g.window(w.first, rows.len()),
                None => g.clone(),
            }),
            rows,
            window,
            total: self.snapshot.total,
            shown: self.order.len(),
            rule_counts: &self.rule_counts,
            extras: &self.snapshot.extras,
            error: self.snapshot.error.as_ref(),
            query: &self.query,
            query_problems: &self.problems,
            focus: &self.focus,
            cursor: self.cursor,
            selected: &self.selected,
            focused: self.focused(),
            loading: self.loading(),
        }
    }

    // ---- forms ----

    /// Declares the fields of form `id` (from the `form` widget the shell renders), so
    /// values are checked against each field's kind and `required` is enforced at submit.
    /// Values already set are kept.
    pub fn form_declare(&mut self, id: &str, fields: Vec<FormField>) {
        self.forms.declare(id, fields);
    }

    /// Sets field `key` of form `id`; `null` clears it. Text, secret and select take a
    /// string, check a bool, multi a list of strings (undeclared fields: any of those).
    pub fn form_set(&mut self, id: &str, key: &str, value: Json) -> Result<(), FormError> {
        self.forms.set(id, key, value)
    }

    /// The current values of form `id` (empty if none).
    pub fn form_values(&self, id: &str) -> serde_json::Map<String, Json> {
        self.forms.values(id)
    }

    /// Form `id`'s action succeeded: clears its values and closes it where it is a wizard,
    /// shown while `state.mode` is its id.
    pub fn form_done(&mut self, id: &str) {
        self.forms.clear(id);
        if let Some(state) = self.state.as_object_mut()
            && state.get("mode").and_then(Json::as_str) == Some(id)
        {
            state.remove("mode");
        }
    }

    /// The action a submit runs: the form's values merged under `args` (explicit args win),
    /// on the default [action rows](TabView::action_rows). Refused when a required field is
    /// empty. The values are kept; call [`TabView::form_done`] once the action succeeds.
    pub fn form_submit(&self, id: &str, action: &str, args: Json) -> Result<Effect, FormError> {
        Ok(Effect::Action {
            action: action.to_owned(),
            rows: self.action_rows(),
            args: self.forms.submit_args(id, args)?,
            dry_run: false,
        })
    }

    /// Renders the widget tree. Errors (the view's own, or an invalid tree) come back as
    /// [`ViewError`] for the frontend to show in place of the tab.
    pub async fn render(&self) -> Result<W, ViewError> {
        if let Some(e) = &self.init_error {
            return Err(e.clone());
        }
        let Some(view) = &self.view else {
            return Ok(W::table(&self.model()));
        };
        let forms = self.forms.to_json();
        let tree = view
            .render(ViewInput {
                model: self.model(),
                state: &self.state,
                forms: &forms,
            })
            .await
            .map_err(|error| call_error(&**view, "render", error))?;
        decode_tree::<W>(&tree).map_err(|(path, message)| ViewError::Tree {
            view: view.name().to_owned(),
            path,
            message,
        })
    }

    /// Handles a key: the view's own binding first, then the built-ins. `Ok(None)` means
    /// nothing is bound to it (the frontend may use it); so does a binding that returns
    /// only `"pass": true` for a key with no built-in. `state` and `query` effects are
    /// applied here; the returned effects are for the frontend (including `Query`, so it
    /// can update its input).
    pub async fn key(&mut self, key: &str) -> Result<Option<Vec<Effect>>, ViewError> {
        self.only_shows = false;
        self.press(key).await
    }

    /// The key whose command a click on a row runs.
    pub fn click_key(&self) -> Option<&str> {
        let mut keys = self.view.as_ref()?.keys().iter();
        keys.find(|(_, t)| t.on_click).map(|(k, _)| k.as_str())
    }

    /// A plain click on row `row`: highlights it and shows its details, or hides them when
    /// it was the highlighted one and they show.
    pub async fn click(&mut self, row: usize) -> Result<Vec<Effect>, ViewError> {
        let other = self.cursor != Some(row);
        self.move_cursor(Move::To(row));
        let Some(key) = self.click_key().map(str::to_owned) else {
            return Ok(Vec::new());
        };
        self.only_shows = other;
        Ok(self.press(&key).await?.unwrap_or_default())
    }

    async fn press(&mut self, key: &str) -> Result<Option<Vec<Effect>>, ViewError> {
        if let Some(view) = self.view.clone()
            && view.keys().contains_key(key)
        {
            let forms = self.forms.to_json();
            let out = view
                .key(
                    key,
                    ViewInput {
                        model: self.model(),
                        state: &self.state,
                        forms: &forms,
                    },
                )
                .await
                .map_err(|error| call_error(&*view, &format!("key `{key}`"), error))?;
            return self.after_key(key, &out);
        }
        let Some(b) = self.keymap.lookup(key) else {
            return Ok(None);
        };
        Ok(Some(self.builtin(b)))
    }

    /// Applies the effects a view's key binding answered with, running the key's built-in
    /// too when they say `pass`. Also for an answer that arrived late.
    pub fn after_key(
        &mut self,
        key: &str,
        out: &serde_json::Value,
    ) -> Result<Option<Vec<Effect>>, ViewError> {
        if self.only_shows && out["state"]["detail"] == serde_json::Value::Bool(false) {
            return Ok(Some(Vec::new()));
        }
        let name = self.view_name().unwrap_or("default").to_owned();
        let (mut effects, pass) = self.apply_effects(&name, key, out)?;
        if pass {
            match self.keymap.lookup(key) {
                Some(b) => effects.extend(self.builtin(b)),
                // Nothing else here takes it: the frontend may (a digit switching tabs
                // while a view binds digits only in one mode).
                None if effects.is_empty() => return Ok(None),
                None => {}
            }
        }
        Ok(Some(effects))
    }

    /// Runs the view's command `command` (a package opened the tab for it).
    pub async fn command(
        &mut self,
        command: &str,
        args: serde_json::Value,
    ) -> Result<Vec<Effect>, ViewError> {
        let Some(view) = self.view.clone() else {
            return Ok(Vec::new());
        };
        let forms = self.forms.to_json();
        let out = view
            .command(
                command,
                args,
                ViewInput {
                    model: self.model(),
                    state: &self.state,
                    forms: &forms,
                },
            )
            .await
            .map_err(|error| call_error(&*view, &format!("command `{command}`"), error))?;
        self.apply_effects(view.name(), command, &out)
            .map(|(e, _)| e)
    }

    /// Applies an effects object (what a key handler returns, or a GUI button's `effect`):
    /// `state` and `form` change this instance, `query` too; the rest is returned for the
    /// shell. `source` names where it came from, for errors (a key, or `button Merge`).
    pub fn run_effects(
        &mut self,
        source: &str,
        table: &serde_json::Value,
    ) -> Result<Vec<Effect>, ViewError> {
        let name = self.view_name().unwrap_or("default").to_owned();
        self.apply_effects(&name, source, table).map(|(e, _)| e)
    }

    /// Tells the view how an action it started ended, through [`View::on_result`];
    /// `result` is `{ action, ok, value?, error? }`. The returned effects apply like a
    /// key's (close a form: `"state": {}`).
    pub async fn on_result(&mut self, result: serde_json::Value) -> Result<Vec<Effect>, ViewError> {
        let Some(view) = self.view.clone() else {
            return Ok(Vec::new());
        };
        let forms = self.forms.to_json();
        let out = view
            .on_result(
                ViewInput {
                    model: self.model(),
                    state: &self.state,
                    forms: &forms,
                },
                &result,
            )
            .await
            .map_err(|error| call_error(&*view, "on_result", error))?;
        self.apply_effects(view.name(), "on_result", &out)
            .map(|(e, _)| e)
    }

    fn apply_effects(
        &mut self,
        name: &str,
        source: &str,
        out: &serde_json::Value,
    ) -> Result<(Vec<Effect>, bool), ViewError> {
        let err = |message: String| ViewError::Effects {
            view: name.to_owned(),
            key: source.to_owned(),
            message,
        };
        let parsed = effect::parse(out, || self.action_rows()).map_err(err)?;
        if let Some((id, values)) = &parsed.form {
            self.forms
                .set_all(id, values)
                .map_err(|e| err(e.to_string()))?;
        }
        if let Some(s) = parsed.state {
            self.state = s;
        }
        for e in &parsed.effects {
            if let Effect::Query(q) = e {
                self.set_query(q.clone());
            }
        }
        if let Some(id) = &parsed.highlight {
            self.highlight(id);
        }
        Ok((parsed.effects, parsed.pass))
    }

    /// Runs a built-in directly.
    pub fn builtin(&mut self, b: Builtin) -> Vec<Effect> {
        match b {
            Builtin::Up => self.move_cursor(Move::Up),
            Builtin::Down => self.move_cursor(Move::Down),
            Builtin::Top => self.move_cursor(Move::Top),
            Builtin::Bottom => self.move_cursor(Move::Bottom),
            Builtin::PageUp => self.move_cursor(Move::PageUp),
            Builtin::PageDown => self.move_cursor(Move::PageDown),
            Builtin::ToggleSelect => self.toggle_selection(),
            Builtin::SelectAll => self.select_all(),
            Builtin::SelectNone => self.select_none(),
            Builtin::FocusQuery => return vec![Effect::FocusQuery],
        }
        Vec::new()
    }

    /// Every bound key with its help: the view's first, then what other packages add to it,
    /// then built-ins it does not shadow.
    pub fn key_help(&self) -> Vec<KeyHelp> {
        let mut out = Vec::new();
        if let Some(view) = &self.view {
            for (k, t) in view.keys() {
                out.push(KeyHelp {
                    key: k.clone(),
                    help: t.help.clone().unwrap_or_default(),
                    short: t.short.clone(),
                    scope: t.scope,
                    from: t.from.clone(),
                });
            }
        }
        out.sort_by_key(|k| k.from.is_some());
        for b in Builtin::ALL {
            for k in self.keymap.keys_for(b) {
                if !out.iter().any(|h| &h.key == k) {
                    out.push(KeyHelp {
                        key: k.clone(),
                        help: b.help().to_owned(),
                        short: Some(b.short().to_owned()),
                        scope: Scope::Global,
                        from: None,
                    });
                }
            }
        }
        out
    }
}

fn call_error(view: &dyn View, phase: &str, error: PrimError) -> ViewError {
    ViewError::Call {
        view: view.name().to_owned(),
        phase: phase.to_owned(),
        error,
    }
}

/// Deserializes a widget tree, or says where it is wrong.
///
/// `serde_path_to_error` tracks the path, but internally tagged and untagged enums (the
/// natural shape for widget sets: `{ type = "text", ... }`) buffer their content and lose
/// it. When the path comes back as the root, the deepest subtree that fails as a widget with
/// the same message is reported instead.
pub(crate) fn decode_tree<W: DeserializeOwned>(tree: &Json) -> Result<W, (String, String)> {
    let err = match serde_path_to_error::deserialize::<_, W>(tree) {
        Ok(w) => return Ok(w),
        Err(e) => e,
    };
    let message = err.inner().to_string();
    let path = err.path().to_string();
    if path != "." {
        return Err((path, explain(message)));
    }
    let mut at = String::new();
    locate::<W>(tree, &message, &mut String::new(), &mut at);
    Err((if at.is_empty() { path } else { at }, explain(message)))
}

/// What to use for the widgets packages had before they drew components.
const REMOVED: [(&str, &str); 6] = [
    ("canvas", "`component`"),
    ("card", "`component`"),
    ("grid", "`component`, or `row` and `col`"),
    ("progress", "`component`"),
    ("sidebar", "`split`"),
    ("tree", "`list` or `component`"),
];

/// `message`, unless it is about a widget vett no longer has.
fn explain(message: String) -> String {
    let gone = REMOVED
        .iter()
        .find(|(name, _)| message.starts_with(&format!("unknown variant `{name}`")));
    match gone {
        Some((name, instead)) => {
            format!("vett no longer has the widget `{name}`: use {instead}")
        }
        None => message,
    }
}

/// Depth-first: records in `best` the deepest object under `node` that fails as `W` with
/// `message`.
fn locate<W: DeserializeOwned>(node: &Json, message: &str, here: &mut String, best: &mut String) {
    let len = here.len();
    match node {
        Json::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                let _ = write!(here, "[{i}]");
                locate::<W>(item, message, here, best);
                here.truncate(len);
            }
        }
        Json::Object(m) => {
            if !here.is_empty()
                && best.len() < here.len()
                && W::deserialize(node).is_err_and(|e| e.to_string() == message)
            {
                best.clone_from(here);
            }
            for (k, v) in m {
                if !here.is_empty() {
                    here.push('.');
                }
                here.push_str(k);
                locate::<W>(v, message, here, best);
                here.truncate(len);
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code, reason = "only decoded")]
    struct Plain {
        items: Vec<Item>,
    }

    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code, reason = "only decoded")]
    struct Item {
        n: u32,
    }

    #[derive(Debug, serde::Deserialize)]
    #[serde(tag = "type")]
    #[allow(dead_code, reason = "only decoded")]
    enum Tagged {
        Box { inner: Vec<Tagged> },
        Leaf { n: u32 },
    }

    #[test]
    fn plain_trees_keep_the_exact_path() {
        let (path, msg) =
            decode_tree::<Plain>(&json!({ "items": [{ "n": 1 }, { "n": "x" }] })).unwrap_err();
        assert_eq!(path, "items[1].n");
        assert!(msg.contains("invalid type"), "{msg}");
    }

    #[test]
    fn tagged_trees_report_the_deepest_failing_widget() {
        let tree = json!({ "type": "Box", "inner": [{ "type": "Box", "inner": [{ "type": "Leaf", "n": -1 }] }] });
        let (path, _) = decode_tree::<Tagged>(&tree).unwrap_err();
        assert_eq!(path, "inner[0].inner[0]");
        let (path, _) = decode_tree::<Tagged>(&json!({ "type": "Nope" })).unwrap_err();
        assert_eq!(path, "type");
        assert!(decode_tree::<Tagged>(&json!({ "type": "Leaf", "n": 3 })).is_ok());
    }

    #[test]
    fn a_removed_widget_is_named_with_what_to_use() {
        #[derive(Debug, serde::Deserialize)]
        #[serde(tag = "type", rename_all = "snake_case")]
        #[allow(dead_code, reason = "only decoded")]
        enum W {
            Col { children: Vec<W> },
        }
        let tree = json!({ "type": "col", "children": [{ "type": "card", "title": "t" }] });
        let (at, why) = decode_tree::<W>(&tree).unwrap_err();
        assert_eq!(at, "children[0]");
        assert_eq!(why, "vett no longer has the widget `card`: use `component`");
        let other = json!({ "type": "nope" });
        assert!(
            decode_tree::<W>(&other)
                .unwrap_err()
                .1
                .contains("unknown variant `nope`")
        );
    }
}
