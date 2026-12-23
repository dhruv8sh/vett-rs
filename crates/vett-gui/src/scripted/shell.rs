//! The shell's state machine, without a window: tabs from the catalogue, one [`TabView`] per
//! tab, subscriptions, actions and their confirmation, toasts, focus and diagnostics.
//!
//! The session driver feeds it [`ServerMsg`]s and the window's [`Command`]s, sends what
//! [`Shell::take_outbox`] returns, and hands each [`Shell::frame`] to the window.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use serde_json::{Map, Value as Json};
use vett_api::FocusGroupDto;
use vett_protocol::{
    ActionOutcome, Catalogue, ClientMsg, Column, Confirm, ConfirmToken, Diagnostic, RequestId, Row,
    RowId, ServerMsg, Severity, Surface, TabId, TabInfo,
};
use vett_view::{
    Components, Effect, Focus, FocusDialog, FocusStep, Input, KeyHelp, Launch, Move, Progress,
    Remote, TabView, Theme, UiConfig, ViewEvent, ViewHost,
};

use super::launch::Launcher;
use super::widget::GuiWidget;

/// Builds the view host (again on every catalogue change, so edited packages reload).
pub type HostFactory =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ViewHost> + Send>> + Send + Sync>;

/// What the window asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    SelectTab(TabId),
    /// A key, named as vett-view names keys.
    Key(String),
    SetQuery(String),
    /// Focus these projects (empty: all).
    SetFocus(Vec<String>),
    /// Focus the group with this id.
    FocusGroup(String),
    /// Open the dialog of projects and groups.
    OpenFocus,
    /// The name typed in it.
    GroupName(String),
    /// A table row was clicked (0-based into the shown rows).
    Click {
        row: usize,
        ctrl: bool,
        shift: bool,
    },
    /// The wheel turned over the table: moves its cursor by so many rows (down is positive).
    Wheel(isize),
    FormSet {
        form: String,
        key: String,
        value: Json,
    },
    FormSubmit {
        form: String,
        action: String,
        args: Json,
    },
    /// A `button` was clicked: its effect table.
    Button(Json),
    /// A `tabs` title with `select = { state_key }` was clicked: sets
    /// `state[state_key] = index` (1-based) through the view's effects.
    SelectPage {
        state_key: String,
        index: usize,
    },
    /// Answer the open confirmation.
    Confirm(bool),
    /// Mouse input on a canvas.
    Input(Input),
    /// The area views draw in changed.
    Resize {
        width: f32,
        height: f32,
    },
    DismissToast(u64),
    /// An item of the open focus dialog was clicked.
    PickFocus(usize),
}

/// The shell's own dialog, opened by its help or focus-projects key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Overlay {
    /// `(keys, what they do)`: the shell's, then the active view's.
    Help(Vec<(String, String)>),
    /// The projects and groups to focus.
    Focus(FocusDialog),
}

/// Effects only the window can run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiEffect {
    Copy(String),
    OpenUrl(String),
    FocusQuery,
    ToggleDiagnostics,
    /// Close the window.
    Quit,
    /// `theme.ron` was read.
    Theme(Theme),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    pub id: u64,
    pub level: Level,
    pub text: String,
    pub at: Instant,
}

/// The open confirmation dialog.
#[derive(Debug, Clone, PartialEq)]
pub struct Confirmation {
    pub tab: TabId,
    pub action: String,
    /// `primitive: effect` lines from the preview's `effects`.
    pub effects: Vec<String>,
    /// The whole preview, pretty-printed.
    pub preview: String,
    /// The daemon's token for an action; `None` for a package view's confirmation.
    pub token: Option<ConfirmToken>,
    /// The form whose submit this is, cleared when the confirmed run succeeds.
    pub form: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Connecting { attempt: u32, error: Option<String> },
    Connected,
}

/// What the tab body shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// Packages or the active tab are still loading.
    Loading,
    /// Loaded, and no package offers a tab.
    None,
    Tree(GuiWidget),
    /// A view failed: `ViewError::to_text()`.
    Error(String),
}

/// The active tab's rows, for `table` widgets.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TableData {
    pub columns: Vec<Column>,
    pub rows: Vec<Row>,
    pub cursor: Option<usize>,
    pub selected: BTreeSet<RowId>,
    pub error: Option<String>,
    /// No refresh has arrived yet.
    pub loading: bool,
}

/// Everything the window draws.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub status: Status,
    pub tabs: Vec<(TabId, String)>,
    pub active: Option<TabId>,
    /// The bar tab to highlight: the active tab, or its parent for a sub-tab.
    pub slot: Option<TabId>,
    /// The switcher between the pages of the tab.
    pub pages: vett_view::Pages,
    pub body: Body,
    pub table: TableData,
    pub keys: Vec<KeyHelp>,
    pub forms: BTreeMap<String, Map<String, Json>>,
    pub form_errors: BTreeMap<String, String>,
    /// Forms whose action runs, and what to say in place of their button.
    pub busy_forms: BTreeMap<String, String>,
    /// What runs right now, whatever is shown.
    pub progress: Option<String>,
    pub query: String,
    pub problems: Vec<String>,
    pub projects: Vec<String>,
    pub focus: Vec<String>,
    /// The name of the group they are.
    pub focus_group: Option<String>,
    /// What the packages draw themselves.
    pub components: Option<Components>,
    pub groups: Vec<FocusGroupDto>,
    pub toasts: Vec<Toast>,
    pub confirm: Option<Confirmation>,
    pub overlay: Option<Overlay>,
    pub diagnostics: Vec<String>,
}

impl Default for Frame {
    fn default() -> Self {
        Frame {
            status: Status::Connecting {
                attempt: 0,
                error: None,
            },
            tabs: Vec::new(),
            active: None,
            slot: None,
            pages: vett_view::Pages::default(),
            body: Body::Loading,
            table: TableData::default(),
            keys: Vec::new(),
            forms: BTreeMap::new(),
            form_errors: BTreeMap::new(),
            busy_forms: BTreeMap::new(),
            progress: None,
            query: String::new(),
            problems: Vec::new(),
            projects: Vec::new(),
            focus: Vec::new(),
            focus_group: None,
            components: None,
            groups: Vec::new(),
            toasts: Vec::new(),
            confirm: None,
            overlay: None,
            diagnostics: Vec::new(),
        }
    }
}

#[derive(Debug)]
struct Pending {
    tab: TabId,
    action: String,
    form: Option<String>,
}

/// Toasts kept at most.
const MAX_TOASTS: usize = 8;

pub struct Shell {
    factory: HostFactory,
    host: Option<ViewHost>,
    status: Status,
    catalogue: Option<Catalogue>,
    views: HashMap<TabId, TabView<GuiWidget>>,
    active: Option<TabId>,
    /// Tabs we asked to resync and have not had a snapshot for since.
    resyncing: BTreeSet<TabId>,
    feeds: vett_view::Feeds,
    next_id: u64,
    pending: HashMap<RequestId, Pending>,
    confirm: Option<Confirmation>,
    overlay: Option<Overlay>,
    toasts: Vec<Toast>,
    next_toast: u64,
    diagnostics: Vec<Diagnostic>,
    projects: Vec<String>,
    focus: Focus,
    groups: Vec<FocusGroupDto>,
    form_errors: BTreeMap<String, String>,
    outbox: Vec<ClientMsg>,
    effects: Vec<UiEffect>,
    /// A tab an `open_tab` effect asked for, and the query to give it.
    open_tab: Option<(TabId, Option<String>)>,
    launcher: Arc<dyn Launcher>,
    /// `launch` effects waiting for [`Shell::settle`].
    launches: Vec<Launch>,
    /// The daemon-backed views' connection; `None` in tests.
    remote: Option<Remote>,
    /// What the packages draw themselves.
    components: Option<Components>,
    /// Key bindings and theme.
    ui: UiConfig,
    /// What a confirmation without a token confirms.
    view_confirm: Option<vett_view::Confirmation>,
    /// A command a package asked for, waiting for its tab's rows.
    pending_command: Option<(TabId, String, Json)>,
    /// What packages run by themselves; `pending` has the rest.
    running: Progress,
    /// The forms in popups of the last frame.
    popup_forms: Vec<String>,
    /// The keys the drawn canvases take.
    captured: Vec<String>,
    /// The keys the drawn components take, each with its component.
    component_keys: Vec<(String, String)>,
}

impl Shell {
    pub fn new(factory: HostFactory, launcher: Arc<dyn Launcher>) -> Self {
        Shell {
            launcher,
            launches: Vec::new(),
            factory,
            host: None,
            status: Status::Connecting {
                attempt: 0,
                error: None,
            },
            catalogue: None,
            views: HashMap::new(),
            active: None,
            resyncing: BTreeSet::new(),
            feeds: vett_view::Feeds::default(),
            next_id: 1,
            pending: HashMap::new(),
            confirm: None,
            overlay: None,
            toasts: Vec::new(),
            next_toast: 1,
            diagnostics: Vec::new(),
            projects: Vec::new(),
            focus: Focus::default(),
            groups: Vec::new(),
            form_errors: BTreeMap::new(),
            outbox: Vec::new(),
            effects: Vec::new(),
            open_tab: None,
            remote: None,
            components: None,
            ui: UiConfig::default(),
            view_confirm: None,
            pending_command: None,
            running: Progress::default(),
            popup_forms: Vec::new(),
            captured: Vec::new(),
            component_keys: Vec::new(),
        }
    }

    pub fn set_remote(&mut self, remote: Remote) {
        // The window's thread has no runtime of its own.
        let runtime = tokio::runtime::Handle::current();
        self.components = Some(remote.components().on(runtime));
        self.remote = Some(remote);
    }

    #[cfg(test)]
    pub fn set_components(&mut self, components: Components) {
        self.components = Some(components);
    }

    /// Applies the person's key bindings and theme; reports what in them was ignored.
    pub fn set_ui(&mut self, ui: UiConfig) {
        for p in &ui.problems {
            self.toast(Level::Error, p.clone());
        }
        for v in self.views.values_mut() {
            v.set_keymap(ui.keymap.clone());
        }
        self.effects.push(UiEffect::Theme(ui.theme.clone()));
        self.ui = ui;
    }

    // ---- package events ----

    /// Handles what the package views report on their own.
    pub async fn view_event(&mut self, event: ViewEvent) {
        match event {
            // The next frame draws it.
            // The window looks at the components for itself.
            ViewEvent::Redraw(_) | ViewEvent::Drawn => {}
            ViewEvent::Invalidate(tab) => {
                if let Some(r) = &self.remote {
                    r.invalidate(Some(&tab));
                }
            }
            ViewEvent::Changed => {
                let Some(r) = self.remote.clone() else {
                    return;
                };
                r.invalidate(None);
                if r.changed().await
                    && let Some(c) = self.catalogue.clone()
                {
                    self.load_catalogue(c).await;
                }
            }
            ViewEvent::Effects { tab, key, out } => {
                let Some(v) = self.views.get_mut(&tab) else {
                    return;
                };
                let effects = match &key {
                    Some(key) => v.after_key(key, &out),
                    None => v.run_effects("package", &out).map(Some),
                };
                match effects {
                    Ok(Some(list)) => self.run_in(Some(&tab), list, None),
                    Ok(None) => {
                        if let Some(key) = key
                            && self.active.as_ref() == Some(&tab)
                        {
                            self.shell_key(&key).await;
                        }
                    }
                    Err(e) => self.toast(Level::Error, e.to_text()),
                }
            }
            ViewEvent::Confirm(c) => {
                let preview = c.preview();
                self.confirm = Some(Confirmation {
                    tab: c.tab.clone(),
                    action: c.title.clone(),
                    effects: effect_lines(&preview),
                    preview: serde_json::to_string_pretty(&preview).unwrap_or_default(),
                    token: None,
                    form: None,
                });
                self.view_confirm = Some(c);
            }
            ViewEvent::Projects { projects, groups } => {
                if let Some(Overlay::Focus(dialog)) = &mut self.overlay {
                    dialog.update(&groups, &projects);
                }
                self.projects = projects;
                if self.focus.follow(&groups) {
                    self.focus_on(self.focus.clone());
                }
                self.groups = groups;
            }
            ViewEvent::GroupFailed(why) => self.toast(Level::Error, why),
            ViewEvent::Running { title, on } => self.running.set(&title, on),
            ViewEvent::Failed { message, .. } => self.toast(Level::Error, message),
            ViewEvent::Open { tab, command, args } => {
                self.select(tab.clone()).await;
                if self.active.as_ref() == Some(&tab) {
                    self.pending_command = command.map(|c| (tab, c, args));
                    self.run_pending_command().await;
                }
            }
        }
    }

    /// Runs the command a package asked for once its tab has rows.
    async fn run_pending_command(&mut self) {
        let ready = self
            .pending_command
            .as_ref()
            .is_some_and(|(tab, ..)| self.views.get(tab).is_some_and(|v| !v.loading()));
        if !ready {
            return;
        }
        let Some((tab, command, args)) = self.pending_command.take() else {
            return;
        };
        let Some(v) = self.views.get_mut(&tab) else {
            return;
        };
        match v.command(&command, args).await {
            Ok(list) => self.run_in(Some(&tab), list, None),
            Err(e) => self.toast(Level::Error, e.to_text()),
        }
    }

    /// Passes canvas input to the active view and runs what it answers.
    async fn canvas_input(&mut self, input: Input) {
        let Some(v) = self.active_view_mut() else {
            return;
        };
        match v.input(&input).await {
            Ok(list) => self.run(list, None),
            Err(e) => self.toast(Level::Error, e.to_text()),
        }
    }

    /// Messages for the daemon, in order.
    pub fn take_outbox(&mut self) -> Vec<ClientMsg> {
        std::mem::take(&mut self.outbox)
    }

    /// Effects for the window, in order.
    pub fn take_effects(&mut self) -> Vec<UiEffect> {
        std::mem::take(&mut self.effects)
    }

    pub fn active(&self) -> Option<&TabId> {
        self.active.as_ref()
    }

    pub fn view(&self, tab: &str) -> Option<&TabView<GuiWidget>> {
        self.views.get(&TabId::from(tab))
    }

    pub fn toasts(&self) -> &[Toast] {
        &self.toasts
    }

    pub fn confirmation(&self) -> Option<&Confirmation> {
        self.confirm.as_ref()
    }

    pub fn set_projects(&mut self, projects: Vec<String>) {
        self.projects = projects;
    }

    fn toast(&mut self, level: Level, text: impl Into<String>) {
        self.toasts.push(Toast {
            id: self.next_toast,
            level,
            text: text.into(),
            at: Instant::now(),
        });
        self.next_toast += 1;
        if self.toasts.len() > MAX_TOASTS {
            self.toasts.remove(0);
        }
    }

    fn request_id(&mut self) -> RequestId {
        let id = RequestId(self.next_id);
        self.next_id += 1;
        id
    }

    /// The tab bar (no sub-tabs).
    fn bar(&self) -> Vec<TabInfo> {
        self.catalogue
            .as_ref()
            .map(|c| c.bar(&Surface::Gui).into_iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The bar tab the active tab shows in: its parent for a sub-tab.
    fn active_slot(&self) -> Option<TabId> {
        let a = self.active.as_ref()?;
        Some(self.catalogue.as_ref().map_or(a, |c| c.slot(a)).clone())
    }

    /// The switcher between the pages of the active tab.
    fn pages(&self) -> vett_view::Pages {
        let (Some(c), Some(a)) = (&self.catalogue, &self.active) else {
            return vett_view::Pages::default();
        };
        let used = self.views.get(a).map(TabView::key_help);
        let used = used.unwrap_or_default();
        vett_view::Pages::of(c, a, &Surface::Gui, &self.ui.global, &used)
    }

    /// Every tab this surface can open, sub-tabs included.
    fn tabs(&self) -> Vec<TabInfo> {
        self.catalogue
            .as_ref()
            .map(|c| c.for_surface(&Surface::Gui).into_iter().cloned().collect())
            .unwrap_or_default()
    }

    // ---- connection ----

    /// A session opened: build the host, open the tabs, subscribe the active one. View
    /// state (queries, cursors, forms) survives a reconnect.
    pub async fn connected(&mut self, catalogue: Catalogue, diagnostics: Vec<Diagnostic>) {
        self.status = Status::Connected;
        self.pending.clear();
        self.confirm = None;
        self.resyncing.clear();
        self.diagnostics = diagnostics;
        self.load_catalogue(catalogue).await;
    }

    pub fn disconnected(&mut self, attempt: u32, error: Option<String>) {
        if self.status == Status::Connected {
            self.toast(Level::Error, "lost the daemon; reconnecting");
        }
        self.status = Status::Connecting { attempt, error };
        self.pending.clear();
        self.confirm = None;
    }

    /// Replaces the catalogue, rebuilds the host and loads every page; reopened views keep
    /// their query.
    async fn load_catalogue(&mut self, catalogue: Catalogue) {
        let host = (self.factory)().await;
        self.host = Some(host);
        self.catalogue = Some(catalogue);
        let tabs = self.tabs();
        let queries: HashMap<TabId, String> = self
            .views
            .drain()
            .map(|(id, v)| (id, v.query().to_owned()))
            .collect();
        let keep = self
            .active
            .take()
            .filter(|a| tabs.iter().any(|t| &t.id == a));
        let active = keep.or_else(|| self.bar().first().map(|t| t.id.clone()));
        for tab in &tabs {
            self.open_view(&tab.id).await;
            if let (Some(q), Some(v)) = (queries.get(&tab.id), self.views.get_mut(&tab.id)) {
                v.set_query(q.clone());
            }
        }
        self.feeds.stop();
        if let Some(a) = &active {
            let pages = tabs.into_iter().map(|t| t.id);
            self.outbox.extend(self.feeds.restart(a, pages));
        }
        self.active = active;
    }

    /// A page that only loaded in the background: ends its subscription and has it drawn, so
    /// going there shows it at once.
    async fn let_go_if_loaded(&mut self, tab: &TabId) {
        let Some(v) = self.views.get(tab).filter(|v| !v.loading()) else {
            return;
        };
        if let Some(m) = self.feeds.has_loaded(tab) {
            self.outbox.push(m);
            // The view keeps the drawing; an error shows when somebody looks.
            let _ = v.render().await;
        }
    }

    async fn open_view(&mut self, tab: &TabId) {
        if self.views.contains_key(tab) {
            return;
        }
        let (Some(host), Some(info)) = (
            self.host.as_ref(),
            self.tabs().into_iter().find(|t| &t.id == tab),
        ) else {
            return;
        };
        let mut v: TabView<GuiWidget> = host.open(info).await;
        v.set_keymap(self.ui.keymap.clone());
        v.set_focus(self.focus.projects.clone());
        self.views.insert(tab.clone(), v);
    }

    // ---- server messages ----

    pub async fn server(&mut self, msg: ServerMsg) {
        match msg {
            ServerMsg::Catalogue(c) => {
                self.load_catalogue(c).await;
                // Each gets a snapshot; deltas before it are of the old models.
                self.resyncing = self.views.keys().cloned().collect();
                self.toast(Level::Info, "packages reloaded");
            }
            ServerMsg::Snapshot(s) => {
                self.resyncing.remove(&s.tab);
                if let Some(v) = self.views.get_mut(&s.tab) {
                    let tab = s.tab.clone();
                    v.apply_snapshot(s);
                    self.let_go_if_loaded(&tab).await;
                }
                self.run_pending_command().await;
            }
            ServerMsg::Delta(d) => {
                if let Some(v) = self.views.get_mut(&d.tab) {
                    if v.apply_delta(&d).is_ok() {
                        self.let_go_if_loaded(&d.tab).await;
                    } else if self.resyncing.insert(d.tab.clone()) {
                        self.outbox.push(ClientMsg::Resync { tab: d.tab });
                    }
                }
                self.run_pending_command().await;
            }
            ServerMsg::ActionResponse(r) => {
                let Some(p) = self.pending.remove(&r.id) else {
                    return;
                };
                let (tab, action) = (p.tab.clone(), p.action.clone());
                if let Some(result) = self.outcome(p, r.outcome) {
                    self.on_result(&tab, &action, result).await;
                }
            }
            ServerMsg::Diagnostics { diagnostics } => self.diagnostics = diagnostics,
            ServerMsg::Error(e) => self.toast(Level::Error, e.message),
            _ => {}
        }
    }

    /// Shows how an action ended; returns its `on_result` table (`{ action, ok, value?,
    /// error? }`), or `None` while it waits for a confirmation.
    fn outcome(&mut self, p: Pending, outcome: ActionOutcome) -> Option<Json> {
        let action = p.action.clone();
        let result = |ok: bool, key: &str, v: Json| {
            let mut m = Map::new();
            m.insert("action".into(), Json::String(action.clone()));
            m.insert("ok".into(), Json::Bool(ok));
            if !v.is_null() {
                m.insert(key.into(), v);
            }
            Some(Json::Object(m))
        };
        match outcome {
            ActionOutcome::Done { result: value } => {
                if let Some(form) = &p.form {
                    if let Some(v) = self.views.get_mut(&p.tab) {
                        v.form_done(form);
                    }
                    self.form_errors.remove(form);
                }
                self.toast(Level::Success, format!("{} done", p.action));
                result(true, "value", value)
            }
            ActionOutcome::Preview { preview } => {
                let lines = effect_lines(&preview);
                self.toast(
                    Level::Info,
                    format!("{} (dry run): {}", p.action, lines.join("; ")),
                );
                result(true, "value", preview)
            }
            ActionOutcome::NeedsConfirmation { preview, token } => {
                self.confirm = Some(Confirmation {
                    tab: p.tab,
                    action: p.action,
                    effects: effect_lines(&preview),
                    preview: serde_json::to_string_pretty(&preview).unwrap_or_default(),
                    token: Some(token),
                    form: p.form,
                });
                None
            }
            ActionOutcome::Failed { error } => {
                self.toast(
                    Level::Error,
                    format!("{} failed: {}", p.action, error.message),
                );
                result(false, "error", Json::String(error.message.into_owned()))
            }
            _ => {
                self.toast(Level::Info, format!("{}: unknown outcome", p.action));
                result(false, "error", Json::String("unknown outcome".into()))
            }
        }
    }

    /// Tells the view that started an action how it ended, and runs what it returns.
    async fn on_result(&mut self, tab: &TabId, action: &str, result: Json) {
        let Some(v) = self.views.get_mut(tab) else {
            return;
        };
        match v.on_result(result).await {
            Ok(effects) => self.run_in(Some(tab), effects, None),
            Err(e) => self.toast(Level::Error, format!("{action}: {}", e.to_text())),
        }
    }

    // ---- commands ----

    pub async fn command(&mut self, cmd: Command) {
        match cmd {
            Command::SelectTab(t) => self.select(t).await,
            Command::Key(k) => self.key(&k).await,
            Command::SetQuery(q) => {
                if let Some(v) = self.active_view_mut() {
                    v.set_query(q);
                }
            }
            Command::SetFocus(f) => self.focus_on(Focus::on(f)),
            Command::FocusGroup(id) => {
                let group = self.groups.iter().find(|g| g.id == id);
                if let Some(focus) = group.and_then(Focus::group) {
                    self.focus_on(focus);
                }
            }
            Command::OpenFocus => self.open_focus(),
            Command::GroupName(name) => {
                if let Some(Overlay::Focus(dialog)) = &mut self.overlay {
                    dialog.set_name(&name);
                }
            }
            Command::PickFocus(i) => {
                if let Some(Overlay::Focus(mut dialog)) = self.overlay.take() {
                    let step = dialog.pick(i);
                    self.focus_step(dialog, step);
                }
            }
            Command::Click { row, ctrl, shift } => self.click(row, ctrl, shift),
            Command::Wheel(rows) => self.wheel(rows),
            Command::FormSet { form, .. } | Command::FormSubmit { form, .. }
                if self.busy_forms().contains_key(&form) => {}
            Command::Button(_) if self.popup_busy() => {}
            Command::FormSet { form, key, value } => {
                let r = self
                    .active_view_mut()
                    .map(|v| v.form_set(&form, &key, value));
                match r {
                    Some(Err(e)) => {
                        self.form_errors.insert(form, e.to_string());
                    }
                    Some(Ok(())) => {
                        self.form_errors.remove(&form);
                    }
                    None => {}
                }
            }
            Command::FormSubmit { form, action, args } => {
                let Some(v) = self.active_view_mut() else {
                    return;
                };
                match v.form_submit(&form, &action, args) {
                    Ok(e) => {
                        self.form_errors.remove(&form);
                        self.run(vec![e], Some(&form));
                    }
                    Err(e) => {
                        self.form_errors.insert(form, e.to_string());
                    }
                }
            }
            Command::Button(effect) => {
                let Some(v) = self.active_view_mut() else {
                    return;
                };
                match v.run_effects("button", &effect) {
                    Ok(list) => self.run(list, None),
                    Err(e) => self.toast(Level::Error, e.to_text()),
                }
            }
            Command::SelectPage { state_key, index } => {
                let Some(v) = self.active_view_mut() else {
                    return;
                };
                let mut state = match v.state() {
                    Json::Object(m) => m.clone(),
                    _ => Map::new(),
                };
                state.insert(state_key, Json::from(index));
                match v.run_effects("tabs", &serde_json::json!({ "state": state })) {
                    Ok(list) => self.run(list, None),
                    Err(e) => self.toast(Level::Error, e.to_text()),
                }
            }
            Command::Confirm(yes) => self.answer(yes),
            Command::Input(input) => self.canvas_input(input).await,
            Command::Resize { width, height } => {
                if let Some(r) = &self.remote {
                    r.set_size(width, height);
                }
            }
            Command::DismissToast(id) => self.toasts.retain(|t| t.id != id),
        }
    }

    fn focus_on(&mut self, focus: Focus) {
        self.focus = focus;
        for v in self.views.values_mut() {
            v.set_focus(self.focus.projects.clone());
        }
    }

    fn open_focus(&mut self) {
        let dialog = FocusDialog::new(&self.groups, &self.projects, &self.focus);
        self.overlay = Some(Overlay::Focus(dialog));
    }

    /// Goes on from a key or click in the focus dialog.
    fn focus_step(&mut self, dialog: FocusDialog, step: Option<FocusStep>) {
        match step {
            Some(FocusStep::Close) => return,
            Some(FocusStep::Focus(focus)) => return self.focus_on(focus),
            Some(FocusStep::Change(change)) => match &self.remote {
                Some(r) => r.change_group(change),
                None => self.toast(Level::Error, "not connected to the daemon"),
            },
            None => {}
        }
        self.overlay = Some(Overlay::Focus(dialog));
    }

    /// Keys of the open dialog, as in the terminal.
    fn overlay_key(&mut self, key: &str, overlay: Overlay) {
        // Any key closes the help.
        if let Overlay::Focus(mut dialog) = overlay {
            let step = dialog.key(key);
            self.focus_step(dialog, step);
        }
    }

    fn help_rows(&self) -> Vec<(String, String)> {
        let g = &self.ui.global;
        let view = self
            .active
            .as_ref()
            .and_then(|a| self.views.get(a))
            .map(TabView::key_help)
            .unwrap_or_default();
        let mut rows: Vec<(String, String)> = [
            (&g.next_tab, "next tab"),
            (&g.prev_tab, "previous tab"),
            (&g.focus_projects, "focus projects"),
            (&g.diagnostics, "package diagnostics"),
            (&g.refresh, "reload the tab"),
            (&g.help, "this help"),
            (&g.quit, "quit"),
        ]
        .into_iter()
        .map(|(keys, help)| {
            // A view's own binding shadows the shell's key there.
            let free: Vec<&str> = keys
                .iter()
                .filter(|k| !view.iter().any(|h| h.from_view() && h.key == **k))
                .map(String::as_str)
                .collect();
            (free.join(", "), help.to_owned())
        })
        .filter(|(keys, _)| !keys.is_empty())
        .collect();
        if let Some(keys) = self.pages().keys {
            rows.push((keys, "previous / next page of the tab".to_owned()));
        }
        rows.push(("ctrl+1-9".to_owned(), "go to tab".to_owned()));
        rows.extend(view.into_iter().map(|h| (h.key, h.help)));
        rows
    }

    fn active_view_mut(&mut self) -> Option<&mut TabView<GuiWidget>> {
        self.active.as_ref().and_then(|a| self.views.get_mut(a))
    }

    async fn select(&mut self, tab: TabId) {
        if self.active.as_ref() == Some(&tab) || !self.tabs().iter().any(|t| t.id == tab) {
            return;
        }
        self.open_view(&tab).await;
        if self.status == Status::Connected {
            self.outbox.extend(self.feeds.show(&tab));
        }
        self.active = Some(tab);
    }

    /// The active tab's forms whose action runs, and what each says meanwhile.
    fn busy_forms(&self) -> BTreeMap<String, String> {
        let active = self.active.as_ref();
        let here = self.pending.values().filter(|p| Some(&p.tab) == active);
        here.filter_map(|p| Some((p.form.clone()?, vett_view::in_progress(&p.action))))
            .collect()
    }

    /// Whether the window shows a popup whose action runs: it takes nothing but `esc`.
    fn popup_busy(&self) -> bool {
        let busy = self.busy_forms();
        self.popup_forms.iter().any(|f| busy.contains_key(f))
    }

    async fn key(&mut self, key: &str) {
        if self.confirm.is_some() {
            match key {
                "y" | "enter" => self.answer(true),
                "n" | "esc" => self.answer(false),
                _ => {}
            }
            return;
        }
        if let Some(overlay) = self.overlay.take() {
            self.overlay_key(key, overlay);
            return;
        }
        // Tab chords (ctrl+2, ctrl+p; Cmd on macOS) come before the view's keys.
        let bar = self.bar();
        let chord = vett_view::tab_chord(key, &bar.iter().collect::<Vec<_>>());
        if let Some(id) = chord {
            self.select(id).await;
            return;
        }
        if key != "esc" && self.popup_busy() {
            return;
        }
        if let Some((_, id)) = self.component_keys.iter().find(|(k, _)| k == key) {
            if let (Some(components), Some(tab)) = (&self.components, &self.active) {
                components.send(&tab.0, id, super::keys::event(key));
            }
            return;
        }
        if self.captured.iter().any(|k| k == key) {
            self.canvas_input(Input::Key {
                key: key.to_owned(),
            })
            .await;
            return;
        }
        let result = match self.active_view_mut() {
            Some(v) => v.key(key).await,
            None => Ok(None),
        };
        match result {
            Ok(Some(effects)) => self.run(effects, None),
            Ok(None) => self.shell_key(key).await,
            Err(e) => self.toast(Level::Error, e.to_text()),
        }
    }

    /// Keys no view or built-in took: the shell's own. (Picking a tab by name is a chord:
    /// [`vett_view::tab_chord`].)
    async fn shell_key(&mut self, key: &str) {
        let global = &self.ui.global;
        let is = |keys: &[String]| keys.iter().any(|k| k == key);
        if is(&global.diagnostics) {
            self.effects.push(UiEffect::ToggleDiagnostics);
            return;
        }
        if is(&global.quit) {
            // An open wizard would be lost.
            let wizard = self
                .active
                .as_ref()
                .and_then(|a| self.views.get(a))
                .is_some_and(|v| v.state()["mode"].is_string());
            if !wizard {
                self.effects.push(UiEffect::Quit);
            }
            return;
        }
        if is(&global.help) {
            self.overlay = Some(Overlay::Help(self.help_rows()));
            return;
        }
        if is(&global.focus_projects) {
            self.open_focus();
            return;
        }
        if is(&global.refresh) {
            if let Some(tab) = self.active.clone() {
                self.outbox.push(ClientMsg::Refresh { tab });
            }
            return;
        }
        if let Some(page) = self.pages().go(key, global).cloned() {
            self.select(page).await;
            return;
        }
        let (next, prev) = (is(&global.next_tab), is(&global.prev_tab));
        let tabs = self.bar();
        if tabs.is_empty() || !(next || prev) {
            return;
        }
        let slot = self.active_slot();
        let at = slot
            .as_ref()
            .and_then(|a| tabs.iter().position(|t| &t.id == a))
            .unwrap_or(0);
        let step = if next { 1 } else { tabs.len() - 1 };
        self.select(tabs[(at + step) % tabs.len()].id.clone()).await;
    }

    fn wheel(&mut self, rows: isize) {
        // Behind a question the table stays put.
        if self.confirm.is_some() || self.overlay.is_some() {
            return;
        }
        let step = if rows < 0 { Move::Up } else { Move::Down };
        if let Some(v) = self.active_view_mut() {
            for _ in 0..rows.unsigned_abs().min(v.rows().len()) {
                v.move_cursor(step);
            }
        }
    }

    fn click(&mut self, row: usize, ctrl: bool, shift: bool) {
        let Some(v) = self.active_view_mut() else {
            return;
        };
        if shift {
            let from = v.cursor().unwrap_or(0);
            let (lo, hi) = (from.min(row), from.max(row));
            for i in lo..=hi {
                v.move_cursor(Move::To(i));
                let id = v.focused().map(|r| r.id.clone());
                if id.is_some_and(|id| !v.selected().contains(&id)) {
                    v.toggle_selection();
                }
            }
        }
        v.move_cursor(Move::To(row));
        if ctrl && !shift {
            v.toggle_selection();
        }
    }

    /// Runs the active tab's effects; `form` is the form an action submits.
    fn run(&mut self, effects: Vec<Effect>, form: Option<&str>) {
        let tab = self.active.clone();
        self.run_in(tab.as_ref(), effects, form);
    }

    /// Runs effects of `tab`'s view (actions and refreshes go to that tab).
    fn run_in(&mut self, tab: Option<&TabId>, effects: Vec<Effect>, form: Option<&str>) {
        for e in effects {
            match e {
                Effect::Action { .. } => {
                    let Some(tab) = tab.cloned() else {
                        continue;
                    };
                    let id = self.request_id();
                    if let Some(req) = e.to_request(id, &tab) {
                        self.pending.insert(
                            id,
                            Pending {
                                tab,
                                action: req.action.clone(),
                                form: form.map(str::to_owned),
                            },
                        );
                        self.outbox.push(ClientMsg::Action(req));
                    }
                }
                Effect::OpenTab(t) => self.queue_tab(&t, None),
                Effect::OpenTabQuery { tab: t, query } => self.queue_tab(&t, Some(query)),
                Effect::Refresh => {
                    if let Some(tab) = tab.cloned() {
                        self.outbox.push(ClientMsg::Refresh { tab });
                    }
                }
                Effect::Launch(l) => self.launches.push(l),
                Effect::Notify(t) => self.toast(Level::Info, t),
                Effect::Copy(t) => {
                    self.effects.push(UiEffect::Copy(t));
                    self.toast(Level::Info, "copied");
                }
                Effect::OpenUrl(u) => self.effects.push(UiEffect::OpenUrl(u)),
                Effect::FocusQuery => self.effects.push(UiEffect::FocusQuery),
                // Applied by the view already.
                _ => {}
            }
        }
    }

    /// Selecting needs the async host: the switch waits for [`Shell::settle`].
    fn queue_tab(&mut self, t: &str, query: Option<String>) {
        let there = |id: &str| self.tabs().iter().any(|i| i.id.0 == id);
        let moved = vett_api::moved::page(t).filter(|now| !there(t) && there(now));
        let tab = TabId::from(moved.as_deref().unwrap_or(t));
        if there(&tab.0) {
            self.open_tab = Some((tab, query));
        } else {
            self.toast(Level::Error, vett_view::page_not_shown(t));
        }
    }

    fn answer(&mut self, yes: bool) {
        let Some(c) = self.confirm.take() else {
            return;
        };
        let view = self.view_confirm.take();
        if !yes {
            self.toast(Level::Info, format!("{} cancelled", c.action));
            return;
        }
        let Some(token) = c.token else {
            if let Some(v) = view {
                v.confirm();
            }
            return;
        };
        let id = self.request_id();
        self.pending.insert(
            id,
            Pending {
                tab: c.tab,
                action: c.action,
                form: c.form,
            },
        );
        self.outbox.push(ClientMsg::Confirm(Confirm { id, token }));
    }

    /// Switches to a tab an `open_tab` effect asked for (setting its query), and runs the
    /// queued launches, toasting how each went.
    pub async fn settle(&mut self) {
        if let Some((t, query)) = self.open_tab.take() {
            self.select(t.clone()).await;
            if let (Some(q), Some(v)) = (query, self.views.get_mut(&t)) {
                v.set_query(q);
            }
        }
        for l in std::mem::take(&mut self.launches) {
            match self.launcher.launch(l).await {
                Ok(m) => self.toast(Level::Success, m),
                Err(e) => self.toast(Level::Error, e),
            }
        }
    }

    // ---- frame ----

    /// Renders the active tab and gathers what the window draws. Declares every rendered
    /// form's fields, seeding their initial values.
    pub async fn frame(&mut self) -> Frame {
        self.settle().await;
        let tabs = self.bar();
        let mut f = Frame {
            status: self.status.clone(),
            tabs: tabs
                .iter()
                .map(|t| (t.id.clone(), t.bar_name().to_owned()))
                .collect(),
            active: self.active.clone(),
            slot: self.active_slot(),
            pages: self.pages(),
            projects: self.projects.clone(),
            focus: self.focus.projects.clone(),
            focus_group: self.focus.group.as_ref().map(|g| g.name.clone()),
            groups: self.groups.clone(),
            components: self.components.clone(),
            toasts: self.toasts.clone(),
            confirm: self.confirm.clone(),
            overlay: self.overlay.clone(),
            form_errors: self.form_errors.clone(),
            busy_forms: self.busy_forms(),
            progress: {
                let mut sent: Vec<_> = self.pending.iter().collect();
                sent.sort_by_key(|(id, _)| **id);
                self.running
                    .text(sent.iter().map(|(_, p)| p.action.as_str()))
            },
            diagnostics: self.diagnostic_lines(),
            ..Frame::default()
        };
        let Some(v) = self.active.as_ref().and_then(|a| self.views.get_mut(a)) else {
            if self.catalogue.is_some() && tabs.is_empty() {
                f.body = Body::None;
            }
            self.captured.clear();
            self.component_keys.clear();
            return f;
        };
        f.body = match v.render().await {
            Ok(tree) => {
                for (id, fields) in tree.forms() {
                    v.form_declare(
                        id,
                        fields
                            .iter()
                            .map(super::widget::Field::declaration)
                            .collect(),
                    );
                    let have = v.form_values(id);
                    for field in fields {
                        if let Some(init) = &field.value
                            && !have.contains_key(&field.key)
                        {
                            let _ = v.form_set(id, &field.key, init.clone());
                        }
                    }
                    f.forms.insert(id.to_owned(), v.form_values(id));
                }
                self.captured = tree.captured_keys();
                self.component_keys = tree.component_keys();
                self.popup_forms = tree.popup_forms().into_iter().map(str::to_owned).collect();
                Body::Tree(tree)
            }
            Err(e) => Body::Error(e.to_text()),
        };
        f.table = TableData {
            columns: v.snapshot().columns.clone(),
            rows: v.rows().into_iter().cloned().collect(),
            cursor: v.cursor(),
            selected: v.selected().clone(),
            error: v.snapshot().error.as_ref().map(|e| e.message.clone()),
            loading: v.loading(),
        };
        f.keys = v.key_help();
        f.query = v.query().to_owned();
        f.problems = v
            .query_problems()
            .iter()
            .map(|p| p.message.clone())
            .collect();
        f
    }

    fn diagnostic_lines(&self) -> Vec<String> {
        let views = self
            .host
            .as_ref()
            .map(ViewHost::diagnostics)
            .unwrap_or_default();
        let daemon = self
            .diagnostics
            .iter()
            .map(|d| diagnostic_line("daemon", d));
        daemon
            .chain(views.iter().map(|d| diagnostic_line("view", d)))
            .collect()
    }
}

fn diagnostic_line(origin: &str, d: &Diagnostic) -> String {
    let sev = match d.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
        _ => "info",
    };
    let at = match (&d.package, &d.file, d.line) {
        (Some(p), Some(f), Some(l)) => format!(" {p}/{f}:{l}"),
        (Some(p), Some(f), None) => format!(" {p}/{f}"),
        (Some(p), None, _) => format!(" {p}"),
        _ => String::new(),
    };
    format!("{origin} {sev} [{}]{at}: {}", d.source, d.message)
}

/// `primitive: effect` for each entry of a preview's `effects`.
fn effect_lines(preview: &Json) -> Vec<String> {
    preview
        .get("effects")
        .and_then(Json::as_array)
        .map(|a| {
            a.iter()
                .map(|e| {
                    let s = |k: &str| e.get(k).and_then(Json::as_str).unwrap_or("?").to_owned();
                    format!("{} ({})", s("primitive"), s("effect"))
                })
                .collect()
        })
        .unwrap_or_default()
}
