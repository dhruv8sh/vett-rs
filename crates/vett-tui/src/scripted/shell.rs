//! The scripted shell as a state machine: server messages and key presses in, client
//! messages and local effects ([`Out`]) out. No terminal and no socket here; the runtime
//! ([`super::run`]) does the I/O, tests drive it directly.
//!
//! The shell owns only what the spec gives it: the tab bar, the query bar, project focus,
//! the confirmation dialog, notifications, the diagnostics panel and the effects `copy`,
//! `open_url` and `open_tab`. Everything inside a tab is its view.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use futures::FutureExt as _;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Wrap};
use serde_json::{Map, Value as Json};
use vett_api::{FocusGroupDto, FrameEvent, Mods};
use vett_protocol::{
    ActionOutcome, Catalogue, ClientMsg, Confirm, ConfirmToken, Diagnostic, RequestId, Row, RowId,
    ServerMsg, Severity, Surface, TabId, TabInfo, Value,
};
use vett_view::{
    Components, Confirmation, Effect, Feeds, Focus, FocusAsk, FocusDialog, FocusItem, FocusStep,
    FormField, GroupChange, Move, Pages, Place, Progress, Scope, Shown, TabView, UiConfig,
    ViewError, ViewEvent, ViewHost, in_progress,
};

use super::form::{
    Focusable, FormUi, Popup, Target, field_value, focusables, form_fields, insert_char, line_of,
    next_line, remove_char,
};
use super::keys::key_name;
use super::mouse::{self, Click, Hit};
use super::render::{self, Ctx, Drawn};
use super::widget::{FieldKind, FormFieldSpec, TuiWidget};
use crate::theme::{chosen_style, key_style};

/// Builds the view host (again after a reload, so changed packages take effect).
pub type HostFactory =
    Arc<dyn Fn() -> Pin<Box<dyn Future<Output = ViewHost> + Send>> + Send + Sync>;

/// Something for the runtime to do.
#[derive(Debug, Clone, PartialEq)]
pub enum Out {
    Send(ClientMsg),
    Copy(String),
    OpenUrl(String),
    /// Open a terminal, the editor or an agent session; report back with
    /// [`ScriptedApp::launched`].
    Launch(vett_view::Launch),
    /// Change a focus group.
    Group(GroupChange),
    Quit,
}

/// The keys that send a form from any of its fields. Terminals that cannot tell ctrl+enter
/// from enter send `ctrl+j` for it, or have alt+enter.
const SEND_KEYS: [&str; 3] = ["ctrl+enter", "ctrl+j", "alt+enter"];

/// How long a success or information message stays.
pub const NOTICE_TTL: Duration = Duration::from_secs(3);
/// Two clicks on a row within this are a double click.
pub(super) const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// How long an error stays.
pub const ERROR_TTL: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub kind: NoticeKind,
    pub until: Instant,
}

/// What has the keyboard besides the tab.
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Normal,
    /// Editing the query; `prev` comes back on esc.
    Query {
        prev: String,
    },
    /// `NeedsConfirmation`: y sends [`Confirm`].
    Confirm {
        tab: TabId,
        action: String,
        form: Option<String>,
        /// What the action was run on, by name; empty when it names no row.
        subject: String,
        preview: Json,
        token: ConfirmToken,
    },
    /// A package asks to run something destructive: y sends it again, confirmed.
    ViewConfirm {
        title: String,
        preview: Json,
    },
    /// An agent session that would skip every permission check: y launches it.
    LaunchConfirm(Box<vett_view::AgentLaunch>),
    /// A dry run's preview; any key closes.
    Preview {
        action: String,
        preview: Json,
    },
    /// The key help (`?`); any key closes.
    Help,
    /// Choosing the focused projects.
    Focus(FocusDialog),
}

#[derive(Debug, Clone)]
struct Pending {
    tab: TabId,
    action: String,
    form: Option<String>,
    /// What it says while it runs, if the form has its own text.
    said: Option<String>,
    subject: String,
}

/// One open tab instance.
#[derive(Debug)]
pub struct Tab {
    pub view: TabView<TuiWidget>,
    pub tree: Result<TuiWidget, ViewError>,
    /// The last key handler's error, shown in place of the tab until the next key.
    pub key_error: Option<ViewError>,
    pub ui: FormUi,
}

impl Tab {
    /// What the tab shows: a view error, else its tree.
    pub fn shown(&self) -> Result<&TuiWidget, &ViewError> {
        if let Some(e) = &self.key_error {
            return Err(e);
        }
        self.tree.as_ref()
    }
}

/// The shell.
pub struct ScriptedApp {
    factory: HostFactory,
    host: ViewHost,
    catalogue: Option<Catalogue>,
    diagnostics: Vec<Diagnostic>,
    show_diagnostics: bool,
    tabs: BTreeMap<TabId, Tab>,
    active: Option<TabId>,
    feeds: Feeds,
    mode: Mode,
    focus: Focus,
    groups: Vec<FocusGroupDto>,
    /// What the end of the status line says.
    standing: vett_view::Standing,
    components: Option<Components>,
    /// The component pressed last, and its page.
    component: Option<(TabId, String)>,
    projects: Vec<String>,
    notice: Option<Notice>,
    pending: BTreeMap<RequestId, Pending>,
    next_id: u64,
    connected: bool,
    height: Option<usize>,
    prefix: Option<String>,
    /// The last clicked row and when, to tell a double click.
    clicked: Option<(usize, Instant)>,
    quit: bool,
    now: jiff::Timestamp,
    /// Key bindings (`keymaps.ron`).
    ui: UiConfig,
    /// What [`Mode::ViewConfirm`] confirms.
    view_confirm: Option<Confirmation>,
    /// A command a package asked for, waiting for its tab's rows.
    pending_command: Option<(TabId, String, Json)>,
    /// What packages run by themselves; [`ScriptedApp::pending`] has the rest.
    running: Progress,
}

impl ScriptedApp {
    /// A shell over the host `factory` builds. Not connected yet.
    pub async fn new(factory: HostFactory) -> Self {
        let host = factory().await;
        ScriptedApp {
            factory,
            host,
            catalogue: None,
            diagnostics: Vec::new(),
            show_diagnostics: false,
            tabs: BTreeMap::new(),
            active: None,
            feeds: Feeds::default(),
            mode: Mode::Normal,
            focus: Focus::default(),
            groups: Vec::new(),
            standing: vett_view::Standing::default(),
            components: None,
            component: None,
            projects: Vec::new(),
            notice: None,
            pending: BTreeMap::new(),
            next_id: 0,
            connected: false,
            height: None,
            prefix: None,
            clicked: None,
            quit: false,
            now: jiff::Timestamp::now(),
            ui: UiConfig::default(),
            view_confirm: None,
            pending_command: None,
            running: Progress::default(),
        }
    }

    /// Applies the person's key bindings; reports what in them was ignored.
    pub async fn set_ui(&mut self, ui: UiConfig) {
        if let Some(first) = ui.problems.first() {
            let more = ui.problems.len() - 1;
            let more = if more == 0 {
                String::new()
            } else {
                format!(" (and {more} more)")
            };
            self.say(NoticeKind::Error, format!("{first}{more}"));
        }
        for t in self.tabs.values_mut() {
            t.view.set_keymap(ui.keymap.clone());
        }
        self.ui = ui;
        self.refresh().await;
    }

    /// Rebuilds the views (packages changed their tabs or keys), keeping queries.
    pub async fn reload_views(&mut self) -> Vec<Out> {
        match self.catalogue.clone() {
            Some(c) => self.apply_catalogue(c, true).await,
            None => Vec::new(),
        }
    }

    // ---- accessors (for the runtime and tests) ----

    pub fn quit(&self) -> bool {
        self.quit
    }
    pub fn mode(&self) -> &Mode {
        &self.mode
    }
    pub fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }
    pub fn active(&self) -> Option<&TabId> {
        self.active.as_ref()
    }
    pub fn tab(&self, id: &str) -> Option<&Tab> {
        self.tabs.get(&TabId::from(id))
    }
    pub fn active_tab(&self) -> Option<&Tab> {
        self.active.as_ref().and_then(|a| self.tabs.get(a))
    }
    pub fn focus(&self) -> &[String] {
        &self.focus.projects
    }
    pub fn connected(&self) -> bool {
        self.connected
    }
    pub fn diagnostics(&self) -> &[Diagnostic] {
        &self.diagnostics
    }
    pub fn showing_diagnostics(&self) -> bool {
        self.show_diagnostics
    }
    pub fn host(&self) -> &ViewHost {
        &self.host
    }

    /// The tabs of the bar, in order (no sub-tabs).
    pub fn bar(&self) -> Vec<&TabInfo> {
        self.catalogue
            .as_ref()
            .map(|c| c.bar(&Surface::Tui))
            .unwrap_or_default()
    }

    /// Every tab this surface can open, sub-tabs included.
    fn all_tabs(&self) -> Vec<&TabInfo> {
        self.catalogue
            .as_ref()
            .map(|c| c.for_surface(&Surface::Tui))
            .unwrap_or_default()
    }

    /// What `action` of `tab` is called.
    fn called(&self, tab: &TabId, action: &str) -> String {
        let c = self.catalogue.as_ref();
        c.map_or_else(|| action.to_owned(), |c| c.action_label(tab, action))
    }

    /// The bar tab the active tab shows in: its parent for a sub-tab.
    fn active_slot(&self) -> Option<TabId> {
        let a = self.active.as_ref()?;
        Some(self.catalogue.as_ref().map_or(a, |c| c.slot(a)).clone())
    }

    /// The switcher between the pages of the active tab.
    fn pages(&self) -> Pages {
        let (Some(c), Some(a)) = (&self.catalogue, &self.active) else {
            return Pages::default();
        };
        Pages::of(c, a, &Surface::Tui, &self.ui.global)
    }

    /// The registered projects for the focus picker.
    pub fn set_projects(&mut self, projects: Vec<String>) {
        self.projects = projects;
    }

    /// The wall clock for ages in tables (tests pin it).
    pub fn set_now(&mut self, now: jiff::Timestamp) {
        self.now = now;
    }

    // ---- notices ----

    fn say(&mut self, kind: NoticeKind, text: impl Into<String>) {
        let ttl = if kind == NoticeKind::Error {
            ERROR_TTL
        } else {
            NOTICE_TTL
        };
        self.notice = Some(Notice {
            text: vett_view::tilde(&text.into()).into_owned(),
            kind,
            until: Instant::now() + ttl,
        });
    }

    /// Expires the notice. Returns whether the screen changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        if self.notice.as_ref().is_some_and(|n| n.until <= now) {
            self.notice = None;
            return true;
        }
        false
    }

    fn request_id(&mut self) -> RequestId {
        self.next_id += 1;
        RequestId(self.next_id)
    }

    // ---- connection ----

    /// A session opened: its handshake catalogue and diagnostics. Subscribes the active tab.
    pub async fn connect(
        &mut self,
        catalogue: Catalogue,
        diagnostics: Vec<Diagnostic>,
    ) -> Vec<Out> {
        let reconnect = self.catalogue.is_some();
        self.connected = true;
        self.feeds.stop();
        self.diagnostics = diagnostics;
        if reconnect {
            self.say(NoticeKind::Success, "reconnected to the daemon");
        }
        self.apply_catalogue(catalogue, reconnect).await
    }

    /// The session ended; the runtime reconnects.
    pub fn disconnect(&mut self) {
        self.connected = false;
        self.feeds.stop();
        self.pending.clear();
        if matches!(self.mode, Mode::Confirm { .. }) {
            self.mode = Mode::Normal;
        }
        self.say(NoticeKind::Error, "lost the daemon; reconnecting");
    }

    /// Replaces the catalogue and opens every tab that is not. With `reload`, the view host
    /// is rebuilt and the open ones reopened (keeping their query), so changed packages take
    /// effect.
    async fn apply_catalogue(&mut self, catalogue: Catalogue, reload: bool) -> Vec<Out> {
        let first = self.catalogue.is_none();
        self.catalogue = Some(catalogue);
        let infos: BTreeMap<TabId, TabInfo> = self
            .all_tabs()
            .into_iter()
            .map(|t| (t.id.clone(), t.clone()))
            .collect();
        if reload {
            self.host = (self.factory)().await;
        }
        let open: Vec<TabId> = self.tabs.keys().cloned().collect();
        for id in open {
            match infos.get(&id) {
                None => {
                    self.tabs.remove(&id);
                }
                Some(info) => {
                    let changed = self.tabs[&id].view.info() != info;
                    if reload || changed {
                        let query = self.tabs[&id].view.query().to_owned();
                        let mut t = self.open_view(info.clone()).await;
                        t.view.set_query(query);
                        self.tabs.insert(id, t);
                    }
                }
            }
        }
        for (id, info) in &infos {
            if !self.tabs.contains_key(id) {
                let t = self.open_view(info.clone()).await;
                self.tabs.insert(id.clone(), t);
            }
        }
        if self.active.as_ref().is_some_and(|a| !infos.contains_key(a)) {
            self.active = None;
        }
        let target = self
            .active
            .clone()
            .or_else(|| self.bar().first().map(|t| t.id.clone()));
        let mut out = Vec::new();
        if let Some(t) = target {
            // A new connection has no subscriptions, and a reload replaced the models.
            if self.connected && (reload || first) {
                let pages: Vec<TabId> = self.all_tabs().iter().map(|t| t.id.clone()).collect();
                out.extend(self.feeds.restart(&t, pages).into_iter().map(Out::Send));
            }
            out.extend(self.switch(&t).await);
        }
        self.refresh().await;
        out
    }

    async fn open_view(&self, info: TabInfo) -> Tab {
        let mut view: TabView<TuiWidget> = self.host.open(info).await;
        view.set_keymap(self.ui.keymap.clone());
        view.set_focus(self.focus.projects.clone());
        view.set_window_height(self.height);
        Tab {
            view,
            tree: Ok(TuiWidget::Empty {
                text: "loading".into(),
            }),
            key_error: None,
            ui: FormUi::default(),
        }
    }

    /// Makes `id` the active tab: opens it if needed, moves the subscription.
    pub async fn switch(&mut self, id: &TabId) -> Vec<Out> {
        let there = |id: &str| self.all_tabs().into_iter().any(|t| t.id.0 == id);
        let moved = vett_api::moved::page(&id.0).filter(|now| !there(&id.0) && there(now));
        let id = &moved.map_or_else(|| id.clone(), TabId::from);
        let Some(info) = self.all_tabs().into_iter().find(|t| &t.id == id).cloned() else {
            self.say(NoticeKind::Error, vett_view::page_not_shown(&id.0));
            return Vec::new();
        };
        if !self.tabs.contains_key(id) {
            let t = self.open_view(info).await;
            self.tabs.insert(id.clone(), t);
        }
        self.active = Some(id.clone());
        self.mode = Mode::Normal;
        let out = if self.connected {
            self.feeds.show(id).into_iter().map(Out::Send).collect()
        } else {
            Vec::new()
        };
        self.refresh().await;
        out
    }

    /// Asks for the active tab's tree and goes on with the one there is, for a highlight that
    /// only moved: the table shows that by itself. A late answer comes as a redraw.
    fn refresh_soon(&mut self) {
        let _ = self.refresh().now_or_never();
    }

    /// Re-renders the active tab and declares its forms.
    pub async fn refresh(&mut self) {
        let Some(id) = self.active.clone() else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(&id) else {
            return;
        };
        tab.tree = tab.view.render().await;
        // What draws the rows itself, without a table, scrolls them itself and needs them all.
        let height = match &tab.tree {
            Ok(tree) if tree.has_component() && !tree.has_table() => None,
            _ => self.height,
        };
        if tab.view.window().map(|w| w.count) != height {
            tab.view.set_window_height(height);
            tab.tree = tab.view.render().await;
        }
        if let Ok(tree) = &tab.tree {
            for f in tree.forms() {
                if let TuiWidget::Form { id, fields, .. } = f {
                    let decl = fields
                        .iter()
                        .map(|f| FormField {
                            key: f.key.clone(),
                            kind: f.kind.into(),
                            required: f.required,
                        })
                        .collect();
                    tab.view.form_declare(id, decl);
                }
            }
            tab.ui.sync(tree);
        }
    }

    /// The table body height the last draw found; sets every view's window. Returns
    /// whether to draw again.
    pub async fn set_table_height(&mut self, h: Option<u16>) -> bool {
        let h = h.map(usize::from);
        if h == self.height || h.is_none() {
            return false;
        }
        self.height = h;
        for t in self.tabs.values_mut() {
            t.view.set_window_height(h);
        }
        self.refresh().await;
        true
    }

    // ---- server messages ----

    /// Handles one message from the daemon.
    pub async fn server(&mut self, msg: ServerMsg) -> Vec<Out> {
        let mut out = Vec::new();
        match msg {
            ServerMsg::Catalogue(c) => {
                let reload = self.catalogue.as_ref().is_some_and(|old| old.rev != c.rev);
                out = self.apply_catalogue(c, reload).await;
                if reload {
                    self.say(NoticeKind::Info, "packages reloaded");
                }
            }
            ServerMsg::Diagnostics { diagnostics } => {
                let errors = diagnostics
                    .iter()
                    .filter(|d| d.severity == Severity::Error)
                    .count();
                if errors > 0 {
                    self.say(
                        NoticeKind::Error,
                        format!("{errors} package error(s); press D for diagnostics"),
                    );
                }
                self.diagnostics = diagnostics;
            }
            ServerMsg::Snapshot(s) => {
                let id = s.tab.clone();
                if let Some(t) = self.tabs.get_mut(&id) {
                    t.view.apply_snapshot(s);
                    out.extend(self.let_go_if_loaded(&id));
                    self.refresh_if_active(&id).await;
                    out.extend(self.run_pending_command().await);
                }
            }
            ServerMsg::Delta(d) => {
                let id = d.tab.clone();
                if let Some(t) = self.tabs.get_mut(&id) {
                    let waiting = t.view.needs_resync();
                    if t.view.apply_delta(&d).is_err() {
                        if !waiting && t.view.needs_resync() {
                            out.push(Out::Send(ClientMsg::Resync { tab: id }));
                        }
                    } else {
                        out.extend(self.let_go_if_loaded(&id));
                        self.refresh_if_active(&id).await;
                        out.extend(self.run_pending_command().await);
                    }
                }
            }
            ServerMsg::ActionResponse(r) => {
                let p = self.pending.remove(&r.id);
                out = self.outcome(p, r.outcome).await;
            }
            ServerMsg::Error(e) => self.say(NoticeKind::Error, e.message),
            _ => {}
        }
        out
    }

    // ---- package events ----

    /// Handles what the package views report on their own.
    pub async fn view_event(&mut self, event: ViewEvent) -> Vec<Out> {
        match event {
            ViewEvent::Redraw(tab) | ViewEvent::Invalidate(tab) => {
                self.refresh_if_active(&tab).await;
                Vec::new()
            }
            ViewEvent::Effects { tab, key, out } => {
                let Some(t) = self.tabs.get_mut(&tab) else {
                    return Vec::new();
                };
                let effects = match &key {
                    Some(key) => t.view.after_key(key, &out),
                    None => t.view.run_effects("package", &out).map(Some),
                };
                match effects {
                    Ok(Some(effects)) => {
                        let outs = self.effects(&tab, effects).await;
                        self.refresh().await;
                        outs
                    }
                    Ok(None) => match key {
                        Some(key) if self.active.as_ref() == Some(&tab) => self.shell_key(&key),
                        _ => Vec::new(),
                    },
                    Err(e) => {
                        self.say(NoticeKind::Error, e.to_text());
                        Vec::new()
                    }
                }
            }
            ViewEvent::Confirm(c) => {
                self.mode = Mode::ViewConfirm {
                    title: self.called(&c.tab, &c.title),
                    preview: c.preview(),
                };
                self.view_confirm = Some(c);
                Vec::new()
            }
            ViewEvent::Failed { message, .. } => {
                self.say(NoticeKind::Error, message);
                Vec::new()
            }
            ViewEvent::Open { tab, command, args } => {
                let mut out = self.switch(&tab).await;
                if self.active.as_ref() == Some(&tab) {
                    self.pending_command = command.map(|c| (tab, c, args));
                    out.extend(self.run_pending_command().await);
                }
                out
            }
            ViewEvent::Projects { projects, groups } => {
                if let Mode::Focus(dialog) = &mut self.mode {
                    dialog.update(&groups, &projects);
                }
                self.projects = projects;
                let changed = self.focus.follow(&groups);
                self.groups = groups;
                if changed {
                    self.apply_focus().await;
                }
                Vec::new()
            }
            ViewEvent::Standing(standing) => {
                self.standing = standing;
                Vec::new()
            }
            // Every event draws again.
            ViewEvent::Drawn => Vec::new(),
            ViewEvent::GroupFailed(why) => {
                self.say(NoticeKind::Error, why);
                Vec::new()
            }
            ViewEvent::Running { title, on } => {
                self.running.set(&title, on);
                Vec::new()
            }
            // The runtime rebuilds the views when they differ.
            ViewEvent::Changed => {
                self.refresh().await;
                Vec::new()
            }
        }
    }

    /// Ends the subscription of a page that only loaded in the background.
    fn let_go_if_loaded(&mut self, id: &TabId) -> Option<Out> {
        if self.tabs.get(id)?.view.loading() {
            return None;
        }
        self.feeds.has_loaded(id).map(Out::Send)
    }

    /// Runs the command a package asked for once its tab has rows.
    async fn run_pending_command(&mut self) -> Vec<Out> {
        let ready = self
            .pending_command
            .as_ref()
            .is_some_and(|(tab, ..)| self.tabs.get(tab).is_some_and(|t| !t.view.loading()));
        if !ready {
            return Vec::new();
        }
        let Some((id, command, args)) = self.pending_command.take() else {
            return Vec::new();
        };
        let Some(tab) = self.tabs.get_mut(&id) else {
            return Vec::new();
        };
        match tab.view.command(&command, args).await {
            Ok(effects) => {
                let out = self.effects(&id, effects).await;
                self.refresh().await;
                out
            }
            Err(e) => {
                tab.key_error = Some(e);
                Vec::new()
            }
        }
    }

    /// Whether a component takes `key`: the one being typed in takes every one but `ctrl+c`.
    fn component_key(&mut self, key: &str) -> bool {
        let (Some(components), Some(tab)) = (&self.components, &self.active) else {
            return false;
        };
        let tree = self.active_tab().and_then(|t| t.shown().ok());
        let typed = self
            .component
            .as_ref()
            .filter(|(at, id)| at == tab && key != "ctrl+c" && components.wants_keys(&tab.0, id));
        let takes = tree
            .filter(|_| !self.ui.global.turns_pages(key))
            .and_then(|t| t.component_for(key));
        let Some(id) = typed.map(|(_, id)| id.as_str()).or(takes) else {
            return false;
        };
        let event = FrameEvent::Key {
            key: key.to_owned(),
            down: true,
            repeat: false,
            mods: Mods::default(),
        };
        components.send(&tab.0, id, event);
        true
    }

    /// Passes the pointer on to component `id`.
    fn component_press(&mut self, id: &str, x: u16, y: u16, button: u8) {
        let (Some(components), Some(tab)) = (&self.components, &self.active) else {
            return;
        };
        for down in [true, false] {
            let event = FrameEvent::Button {
                x: f32::from(x),
                y: f32::from(y),
                button,
                down,
                mods: Mods::default(),
            };
            components.send(&tab.0, id, event);
        }
        self.component = Some((tab.clone(), id.to_owned()));
    }

    fn component_wheel(&self, id: &str, dy: f32) -> Vec<Out> {
        if let (Some(components), Some(tab)) = (&self.components, &self.active) {
            let event = FrameEvent::Wheel {
                dx: 0.0,
                dy,
                mods: Mods::default(),
            };
            components.send(&tab.0, id, event);
        }
        Vec::new()
    }

    /// What the packages draw themselves.
    pub fn set_components(&mut self, components: Components) {
        self.components = Some(components);
    }

    async fn refresh_if_active(&mut self, id: &TabId) {
        if self.active.as_ref() == Some(id) {
            self.refresh().await;
        }
    }

    /// Shows how an action ended, then tells the view that started it (`on_result`) and
    /// runs what it returns.
    async fn outcome(&mut self, p: Option<Pending>, outcome: ActionOutcome) -> Vec<Out> {
        let action = p
            .as_ref()
            .map_or("action", |p| p.action.as_str())
            .to_owned();
        let result = match &outcome {
            ActionOutcome::Done { result } => {
                Some(serde_json::json!({ "action": action, "ok": true, "value": result }))
            }
            ActionOutcome::Preview { preview } => Some(
                serde_json::json!({ "action": action, "ok": true, "value": preview, "dry_run": true }),
            ),
            ActionOutcome::Failed { error } => {
                Some(serde_json::json!({ "action": action, "ok": false, "error": error.message }))
            }
            // Not a result yet: the confirmed request answers again.
            _ => None,
        };
        let tab = p.as_ref().map(|p| p.tab.clone());
        self.show_outcome(p, &action, outcome).await;
        match (tab, result) {
            (Some(tab), Some(result)) => self.view_result(&tab, result).await,
            _ => Vec::new(),
        }
    }

    /// Calls `tab`'s `on_result` and applies its effects.
    async fn view_result(&mut self, id: &TabId, result: Json) -> Vec<Out> {
        let Some(tab) = self.tabs.get_mut(id) else {
            return Vec::new();
        };
        match tab.view.on_result(result).await {
            Ok(effects) => {
                let out = self.effects(id, effects).await;
                self.refresh().await;
                out
            }
            Err(e) => {
                tab.key_error = Some(e);
                Vec::new()
            }
        }
    }

    async fn show_outcome(&mut self, p: Option<Pending>, action: &str, outcome: ActionOutcome) {
        let action = action.to_owned();
        match outcome {
            ActionOutcome::Done { .. } => {
                if let Some(Pending {
                    tab,
                    form: Some(form),
                    ..
                }) = &p
                    && let Some(t) = self.tabs.get_mut(tab)
                {
                    t.view.form_done(form);
                    t.ui.errors.remove(form);
                    t.ui.cursors.retain(|(f, _), _| f != form);
                }
                self.say(NoticeKind::Success, format!("{action}: done"));
                self.refresh().await;
            }
            ActionOutcome::Preview { preview } => {
                self.mode = Mode::Preview { action, preview };
            }
            ActionOutcome::NeedsConfirmation { preview, token } => match p {
                Some(p) => {
                    self.mode = Mode::Confirm {
                        subject: p.subject,
                        tab: p.tab,
                        action: p.action,
                        form: p.form,
                        preview,
                        token,
                    };
                }
                None => self.say(NoticeKind::Error, "a confirmation for an unknown request"),
            },
            ActionOutcome::Failed { error } => {
                self.say(
                    NoticeKind::Error,
                    format!("{action} failed: {}", error.message),
                );
            }
            _ => {}
        }
    }

    /// Hands `l` to the runtime; opening an agent takes a moment, so it is said.
    fn launch(&mut self, l: vett_view::Launch) -> Out {
        if matches!(l, vett_view::Launch::Agent(_)) {
            self.say(NoticeKind::Info, "opening the agent…");
        }
        Out::Launch(l)
    }

    /// How a [`Out::Launch`] went: the runtime's notice, or the error.
    pub fn launched(&mut self, result: Result<String, String>) {
        match result {
            Ok(t) => self.say(NoticeKind::Success, t),
            Err(e) => self.say(NoticeKind::Error, e),
        }
    }

    /// How opening an agent session went; one that skips every permission check asks first.
    pub fn agent_launched(&mut self, result: Result<String, vett_view::NotLaunched>) {
        match result {
            Err(vett_view::NotLaunched::AskBypass(l)) => self.mode = Mode::LaunchConfirm(l),
            Err(vett_view::NotLaunched::Failed(e)) => self.launched(Err(e)),
            Ok(t) => self.launched(Ok(t)),
        }
    }

    // ---- keys ----

    /// Handles a key press.
    pub async fn key(&mut self, ev: KeyEvent) -> Vec<Out> {
        if ev.code == KeyCode::Char('c') && ev.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return vec![Out::Quit];
        }
        let Some(name) = key_name(ev) else {
            return Vec::new();
        };
        match self.mode.clone() {
            Mode::Normal => {}
            Mode::Query { prev } => {
                self.query_key(ev, &prev).await;
                return Vec::new();
            }
            Mode::Confirm {
                tab,
                action,
                form,
                token,
                ..
            } => {
                self.mode = Mode::Normal;
                if matches!(name.as_str(), "y" | "Y") {
                    let id = self.request_id();
                    let subject = String::new();
                    self.pending.insert(
                        id,
                        Pending {
                            tab,
                            action,
                            form,
                            said: None,
                            subject,
                        },
                    );
                    return vec![Out::Send(ClientMsg::Confirm(Confirm { id, token }))];
                }
                self.say(NoticeKind::Info, format!("{action}: cancelled"));
                return Vec::new();
            }
            Mode::ViewConfirm { title, .. } => {
                self.mode = Mode::Normal;
                let confirm = self.view_confirm.take();
                if matches!(name.as_str(), "y" | "Y") {
                    if let Some(c) = confirm {
                        c.confirm();
                    }
                } else {
                    self.say(NoticeKind::Info, format!("{title}: cancelled"));
                }
                return Vec::new();
            }
            Mode::LaunchConfirm(mut l) => {
                self.mode = Mode::Normal;
                if matches!(name.as_str(), "y" | "Y") {
                    l.understood = true;
                    return vec![self.launch(vett_view::Launch::Agent(*l))];
                }
                self.say(NoticeKind::Info, "launch: cancelled");
                return Vec::new();
            }
            Mode::Preview { .. } | Mode::Help => {
                self.mode = Mode::Normal;
                return Vec::new();
            }
            Mode::Focus(mut dialog) => {
                let step = dialog.key(&name);
                return self.focus_step(dialog, step).await;
            }
        }
        // Tab chords (ctrl+2, ctrl+p, or alt+…) come before forms and views.
        let chord = vett_view::tab_chord(&name, &self.bar());
        if let Some(id) = chord {
            self.prefix = None;
            return self.switch(&id).await;
        }
        if let Some(out) = self.form_key(ev, &name).await {
            return out;
        }
        if self.component_key(&name) {
            return Vec::new();
        }
        // Multi-key tab shortcuts ("g p"): wait for the next key.
        let seq = match self.prefix.take() {
            Some(p) => format!("{p} {name}"),
            None => name.clone(),
        };
        if let Some(id) = self.shortcut(&seq) {
            return self.switch(&id).await;
        }
        if self.is_prefix(&seq) {
            self.prefix = Some(seq);
            return Vec::new();
        }
        // An abandoned sequence: replay its keys as plain presses.
        let keys: Vec<String> = seq.split(' ').map(str::to_owned).collect();
        let mut out = Vec::new();
        for k in keys {
            out.extend(self.plain_key(&k).await);
        }
        out
    }

    fn shortcut(&self, seq: &str) -> Option<TabId> {
        self.bar()
            .into_iter()
            .find(|t| t.shortcut.as_deref() == Some(seq) && seq.contains(' '))
            .map(|t| t.id.clone())
    }

    fn is_prefix(&self, seq: &str) -> bool {
        self.bar().iter().any(|t| {
            t.shortcut
                .as_deref()
                .is_some_and(|s| s.len() > seq.len() && s.starts_with(&format!("{seq} ")))
        })
    }

    async fn plain_key(&mut self, name: &str) -> Vec<Out> {
        if self.ui.global.turns_pages(name) {
            let (c, a) = (self.catalogue.as_ref(), self.active.as_ref());
            let page = c
                .zip(a)
                .and_then(|(c, a)| vett_view::turn(c, a, &Surface::Tui, &self.ui.global, name));
            return match page {
                Some(page) => self.switch(&page).await,
                None => Vec::new(),
            };
        }
        let Some(id) = self.active.clone() else {
            return self.shell_key(name);
        };
        let Some(tab) = self.tabs.get_mut(&id) else {
            return Vec::new();
        };
        tab.key_error = None;
        let before = (tab.view.cursor(), tab.view.state().clone());
        let answer = tab.view.key(name).await;
        self.answered(&id, name, before, answer).await
    }

    /// A plain click on row `row`: shows or hides its details, where the page has such.
    async fn open_row(&mut self, row: usize) -> Vec<Out> {
        let Some(id) = self.active.clone() else {
            return Vec::new();
        };
        let Some(tab) = self.tabs.get_mut(&id) else {
            return Vec::new();
        };
        tab.ui.focus = None;
        tab.key_error = None;
        let before = (tab.view.cursor(), tab.view.state().clone());
        let answer = tab.view.click(row).await.map(Some);
        self.answered(&id, "", before, answer).await
    }

    /// Goes on with what the view of tab `id` said to key `name`; `before` are its cursor
    /// and state from before.
    async fn answered(
        &mut self,
        id: &TabId,
        name: &str,
        before: (Option<usize>, Json),
        answer: Result<Option<Vec<Effect>>, ViewError>,
    ) -> Vec<Out> {
        let Some(tab) = self.tabs.get_mut(id) else {
            return Vec::new();
        };
        match answer {
            Ok(Some(effects)) => {
                let moved = effects.is_empty()
                    && tab.view.cursor() != before.0
                    && *tab.view.state() == before.1;
                let out = self.effects(id, effects).await;
                if moved {
                    self.refresh_soon();
                } else {
                    self.refresh().await;
                }
                out
            }
            Ok(None) => self.shell_key(name),
            Err(e) => {
                tab.key_error = Some(e);
                Vec::new()
            }
        }
    }

    /// Keys no view and no built-in took.
    fn shell_key(&mut self, name: &str) -> Vec<Out> {
        let is = |keys: &[String]| keys.iter().any(|k| k == name);
        let global = &self.ui.global;
        if is(&global.quit) {
            self.quit = true;
            return vec![Out::Quit];
        }
        if is(&global.focus_projects) {
            let dialog = FocusDialog::new(&self.groups, &self.projects, &self.focus);
            self.mode = Mode::Focus(dialog);
        } else if is(&global.help) {
            self.mode = Mode::Help;
        } else if is(&global.diagnostics) {
            self.show_diagnostics = !self.show_diagnostics;
        } else if is(&global.refresh)
            && self.connected
            && let Some(tab) = self.active.clone()
        {
            self.say(NoticeKind::Info, "refreshing");
            return vec![Out::Send(ClientMsg::Refresh { tab })];
        }
        Vec::new()
    }

    // ---- mouse ----

    /// A mouse event, over what the last draw said can be clicked.
    pub async fn mouse(&mut self, ev: MouseEvent, hits: &[Hit]) -> Vec<Out> {
        self.turn(ev, 1, hits).await
    }

    /// As [`Self::mouse`]; a turn of the wheel counts `turns` times.
    pub async fn turn(&mut self, ev: MouseEvent, turns: u16, hits: &[Hit]) -> Vec<Out> {
        let on = mouse::at(hits, ev.column, ev.row);
        match ev.kind {
            kind if matches!(on, Some(Click::Component { .. })) && self.mode == Mode::Normal => {
                let Some(Click::Component { id, x, y }) = on else {
                    return Vec::new();
                };
                let (x, y) = (ev.column.saturating_sub(*x), ev.row.saturating_sub(*y));
                let rows = f32::from(WHEEL_ROWS.saturating_mul(turns));
                let button = match kind {
                    MouseEventKind::Down(MouseButton::Left) => 1,
                    MouseEventKind::Down(MouseButton::Right) => 2,
                    MouseEventKind::Down(MouseButton::Middle) => 3,
                    MouseEventKind::ScrollUp => return self.component_wheel(id, rows),
                    MouseEventKind::ScrollDown => return self.component_wheel(id, -rows),
                    _ => return Vec::new(),
                };
                self.component_press(id, x, y, button);
                Vec::new()
            }
            MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
                let on = mouse::under_wheel(hits, ev.column, ev.row);
                let up = ev.kind == MouseEventKind::ScrollUp;
                self.wheel(if up { KeyCode::Up } else { KeyCode::Down }, turns, on)
                    .await
            }
            MouseEventKind::Down(MouseButton::Left) => {
                let on = on.cloned().unwrap_or(Click::Nothing);
                self.click(on, ev).await
            }
            _ => Vec::new(),
        }
    }

    /// The wheel moves like the arrow keys: over the table always its cursor, even while a
    /// form has focus. Over a pane beside it, it scrolls the pane.
    async fn wheel(&mut self, code: KeyCode, turns: u16, on: Option<&Click>) -> Vec<Out> {
        match (&self.mode, on) {
            // Any key answers or closes these; scrolling must not.
            (
                Mode::Confirm { .. }
                | Mode::ViewConfirm { .. }
                | Mode::LaunchConfirm(_)
                | Mode::Preview { .. }
                | Mode::Help,
                _,
            ) => Vec::new(),
            (Mode::Normal | Mode::Query { .. }, Some(Click::Scroll { key, at, max })) => {
                let rows = WHEEL_ROWS.saturating_mul(turns);
                let to = if code == KeyCode::Up {
                    at.saturating_sub(rows)
                } else {
                    at.saturating_add(rows).min(*max)
                };
                if let Some(tab) = self.active.as_ref().and_then(|a| self.tabs.get_mut(a))
                    && *max > 0
                {
                    // Only the shown row's places are kept.
                    let row = key.rsplit_once('#').map_or("", |(row, _)| row);
                    let same = |k: &String| k.rsplit_once('#').is_some_and(|(r, _)| r == row);
                    tab.ui.scrolls.retain(|k, _| same(k));
                    tab.ui.scrolls.insert(key.clone(), to);
                }
                Vec::new()
            }
            (Mode::Normal, Some(Click::Row(_) | Click::Check(_))) => {
                let step = if code == KeyCode::Up {
                    Move::Up
                } else {
                    Move::Down
                };
                if let Some(tab) = self.active.as_ref().and_then(|a| self.tabs.get_mut(a)) {
                    tab.key_error = None;
                    for _ in 0..usize::from(turns).min(tab.view.rows().len()) {
                        tab.view.move_cursor(step);
                    }
                }
                self.refresh_soon();
                Vec::new()
            }
            _ => {
                let mut out = Vec::new();
                for _ in 0..turns {
                    out.extend(self.key(KeyEvent::new(code, KeyModifiers::NONE)).await);
                }
                out
            }
        }
    }

    #[allow(clippy::too_many_lines, reason = "one arm per click target")]
    async fn click(&mut self, click: Click, ev: MouseEvent) -> Vec<Out> {
        let last = self.clicked.take();
        if matches!(self.mode, Mode::Query { .. }) {
            // Clicking elsewhere keeps the query, as `enter` does.
            self.mode = Mode::Normal;
        }
        // An open select list closes on a click outside it.
        if !matches!(click, Click::Pick(_) | Click::Tab(_) | Click::Dialog(_))
            && let Some(tab) = self.active.as_ref().and_then(|a| self.tabs.get_mut(a))
            && tab.ui.popup.take().is_some()
        {
            return Vec::new();
        }
        // A popup whose action runs takes nothing but its `esc`.
        let leaves = matches!(&click, Click::Tab(_) | Click::Dialog(_))
            || matches!(&click, Click::Key(k) if k == "esc");
        if !leaves && self.mode == Mode::Normal && self.popup_busy() {
            return Vec::new();
        }
        match click {
            // A component takes its presses in `turn`.
            Click::Nothing | Click::Scroll { .. } | Click::Component { .. } => {}
            Click::Tab(id) => return self.switch(&id).await,
            Click::Key(k) => return self.plain_key(&k).await,
            Click::Shell(k) => return self.shell_key(&k),
            Click::Dialog(k) => {
                let code = match k.as_str() {
                    "enter" => KeyCode::Enter,
                    "esc" => KeyCode::Esc,
                    "space" => KeyCode::Char(' '),
                    k => KeyCode::Char(k.chars().next().unwrap_or(' ')),
                };
                return self.key(KeyEvent::new(code, KeyModifiers::NONE)).await;
            }
            Click::Project(i) => {
                if let Mode::Focus(dialog) = &self.mode {
                    let mut dialog = dialog.clone();
                    let step = dialog.pick(i);
                    return self.focus_step(dialog, step).await;
                }
            }
            Click::Query => {
                if let Some(t) = self.active_tab() {
                    self.mode = Mode::Query {
                        prev: t.view.query().to_owned(),
                    };
                }
            }
            Click::Row(i) => {
                let now = Instant::now();
                let plain = ev.modifiers.is_empty();
                let double = last.is_some_and(|(r, t)| r == i && now - t < DOUBLE_CLICK);
                if plain && double {
                    let click = self.active_tab().and_then(|t| t.view.click_key());
                    return match click {
                        // The first click did it.
                        Some("enter") => Vec::new(),
                        _ => self.plain_key("enter").await,
                    };
                }
                if plain {
                    self.clicked = Some((i, now));
                    return self.open_row(i).await;
                }
                self.click_row(i, ev.modifiers).await;
            }
            Click::Check(i) => self.click_row(i, KeyModifiers::CONTROL).await,
            Click::Effect(e) => return self.run_table("list", &e).await,
            Click::Page { state_key, index } => {
                let Some(tab) = self.active_tab() else {
                    return Vec::new();
                };
                let mut state = match tab.view.state() {
                    Json::Object(m) => m.clone(),
                    _ => Map::new(),
                };
                state.insert(state_key, Json::from(index));
                let table = serde_json::json!({ "state": state });
                return self.run_table("tabs", &table).await;
            }
            Click::Form {
                form,
                target,
                text_x,
                from,
            } => {
                let cell = ev.column.checked_sub(text_x);
                return self.click_form(&form, target, cell, from).await;
            }
            Click::Option {
                form,
                field,
                option,
            } => {
                let target = Target::Field(field);
                if let Some((tab, Some(f))) = self.focus_form(&form, target) {
                    tab.ui.options.insert((form, f.key), option);
                    return self.form_press(KeyCode::Char(' '), "space").await;
                }
            }
            Click::Pick(i) => {
                if let Some(tab) = self.active.as_ref().and_then(|a| self.tabs.get_mut(a))
                    && let Some(p) = &mut tab.ui.popup
                {
                    p.cursor = i;
                    return self.form_press(KeyCode::Enter, "enter").await;
                }
            }
        }
        Vec::new()
    }

    /// Highlights row `i`; with ctrl it is toggled, with shift every row up to it selected.
    async fn click_row(&mut self, i: usize, mods: KeyModifiers) {
        let Some(tab) = self.active.as_ref().and_then(|a| self.tabs.get_mut(a)) else {
            return;
        };
        tab.ui.focus = None;
        let v = &mut tab.view;
        if mods.contains(KeyModifiers::SHIFT) {
            let from = v.cursor().unwrap_or(0);
            for r in from.min(i)..=from.max(i) {
                v.move_cursor(Move::To(r));
                let id = v.focused().map(|r| r.id.clone());
                if id.is_some_and(|id| !v.selected().contains(&id)) {
                    v.toggle_selection();
                }
            }
        }
        v.move_cursor(Move::To(i));
        if mods.contains(KeyModifiers::CONTROL) && !mods.contains(KeyModifiers::SHIFT) {
            v.toggle_selection();
        }
        self.refresh().await;
    }

    /// Runs an effect table of the active view.
    async fn run_table(&mut self, source: &str, table: &Json) -> Vec<Out> {
        let Some(id) = self.active.clone() else {
            return Vec::new();
        };
        let Some(tab) = self.tabs.get_mut(&id) else {
            return Vec::new();
        };
        match tab.view.run_effects(source, table) {
            Ok(effects) => {
                let out = self.effects(&id, effects).await;
                self.refresh().await;
                out
            }
            Err(e) => {
                tab.key_error = Some(e);
                Vec::new()
            }
        }
    }

    /// Gives focus to `target` of `form`: the tab, and the field if it is one.
    fn focus_form(
        &mut self,
        form: &str,
        target: Target,
    ) -> Option<(&mut Tab, Option<FormFieldSpec>)> {
        let tab = self.tabs.get_mut(self.active.as_ref()?)?;
        let tree = tab.tree.as_ref().ok()?;
        let at = focusables(tree)
            .iter()
            .position(|f| f.form == form && f.target == target)?;
        let field = match target {
            Target::Field(i) => Some(form_fields(tree, form)?.get(i)?.clone()),
            Target::Submit => None,
        };
        tab.ui.focus = Some(at);
        Some((tab, field))
    }

    async fn form_press(&mut self, code: KeyCode, name: &str) -> Vec<Out> {
        let ev = KeyEvent::new(code, KeyModifiers::NONE);
        self.form_key(ev, name).await.unwrap_or_default()
    }

    /// `cell`: where in the value it was clicked, which shows from its char `from` on.
    async fn click_form(
        &mut self,
        form: &str,
        target: Target,
        cell: Option<u16>,
        from: usize,
    ) -> Vec<Out> {
        let Some((tab, field)) = self.focus_form(form, target) else {
            return Vec::new();
        };
        match field {
            Some(f)
                if matches!(
                    f.kind,
                    FieldKind::Text | FieldKind::Area | FieldKind::Secret
                ) =>
            {
                if let Some(cell) = cell {
                    let v = field_value(&tab.view.form_values(form), &f);
                    let text = v.as_str().unwrap_or_default();
                    let secret = f.kind == FieldKind::Secret;
                    let shown = text.chars().skip(from);
                    let shown: String = shown.take_while(|c| *c != '\n').collect();
                    let at = char_at(&shown, usize::from(cell), secret);
                    tab.ui.set_cursor(form, &f.key, from + at);
                }
                Vec::new()
            }
            Some(f) if f.kind == FieldKind::Multi => Vec::new(),
            // Opens the select, ticks the box or submits.
            _ => self.form_press(KeyCode::Enter, "enter").await,
        }
    }

    /// Runs a view's effects.
    async fn effects(&mut self, tab: &TabId, effects: Vec<Effect>) -> Vec<Out> {
        let mut out = Vec::new();
        for e in effects {
            match e {
                Effect::Action { .. } => out.extend(self.send_action(tab, &e, None, None)),
                Effect::OpenTab(t) => out.extend(self.switch(&TabId::from(t)).await),
                Effect::Notify(t) => self.say(NoticeKind::Info, t),
                Effect::Copy(t) => {
                    out.push(Out::Copy(t));
                    self.say(NoticeKind::Info, "copied");
                }
                Effect::OpenUrl(u) => out.push(Out::OpenUrl(u)),
                Effect::FocusQuery => {
                    let prev = self
                        .tabs
                        .get(tab)
                        .map(|t| t.view.query().to_owned())
                        .unwrap_or_default();
                    self.mode = Mode::Query { prev };
                }
                Effect::OpenTabQuery { tab: t, query } => {
                    let t = TabId::from(t);
                    out.extend(self.switch(&t).await);
                    if self.active.as_ref() == Some(&t)
                        && let Some(open) = self.tabs.get_mut(&t)
                    {
                        open.view.set_query(query);
                        self.refresh().await;
                    }
                }
                Effect::Refresh => {
                    if self.connected {
                        out.push(Out::Send(ClientMsg::Refresh { tab: tab.clone() }));
                    }
                }
                Effect::Launch(l) => out.push(self.launch(l)),
                // Already applied by the view.
                Effect::Query(_) => {}
                // `Effect` is non-exhaustive: a new effect this shell does not know yet is
                // shown, never dropped silently.
                other => self.say(
                    NoticeKind::Error,
                    format!("this terminal cannot run the effect {other:?}"),
                ),
            }
        }
        out
    }

    fn send_action(
        &mut self,
        tab: &TabId,
        e: &Effect,
        form: Option<String>,
        said: Option<String>,
    ) -> Option<Out> {
        let id = self.request_id();
        let req = e.to_request(id, tab)?;
        let subject = self
            .tabs
            .get(tab)
            .map(|t| subject(&t.view.model().rows, &req.rows))
            .unwrap_or_default();
        self.pending.insert(
            id,
            Pending {
                tab: tab.clone(),
                action: req.action.clone(),
                form,
                said,
                subject,
            },
        );
        Some(Out::Send(ClientMsg::Action(req)))
    }

    async fn query_key(&mut self, ev: KeyEvent, prev: &str) {
        let Some(id) = self.active.clone() else {
            self.mode = Mode::Normal;
            return;
        };
        let Some(tab) = self.tabs.get_mut(&id) else {
            return;
        };
        let mut q = tab.view.query().to_owned();
        match ev.code {
            KeyCode::Esc => {
                q = prev.to_owned();
                self.mode = Mode::Normal;
            }
            KeyCode::Enter => self.mode = Mode::Normal,
            KeyCode::Backspace => {
                q.pop();
            }
            KeyCode::Char(c) if !ev.modifiers.contains(KeyModifiers::CONTROL) => q.push(c),
            _ => return,
        }
        tab.view.set_query(q);
        self.refresh().await;
    }

    /// Goes on from a key or click in the focus dialog.
    async fn focus_step(&mut self, dialog: FocusDialog, step: Option<FocusStep>) -> Vec<Out> {
        self.mode = Mode::Focus(dialog);
        match step {
            None => {}
            Some(FocusStep::Close) => self.mode = Mode::Normal,
            Some(FocusStep::Focus(focus)) => {
                self.mode = Mode::Normal;
                self.focus_on(focus).await;
            }
            Some(FocusStep::Change(change)) => return vec![Out::Group(change)],
        }
        Vec::new()
    }

    /// Sets the focused projects (empty: all) on every view.
    pub async fn set_focus(&mut self, focus: Vec<String>) {
        self.focus_on(Focus::on(focus)).await;
    }

    async fn focus_on(&mut self, focus: Focus) {
        self.focus = focus;
        let text = if self.focus.projects.is_empty() {
            "focus: all projects".to_owned()
        } else {
            format!("focus: {}", self.focus.name())
        };
        self.say(NoticeKind::Info, text);
        self.apply_focus().await;
    }

    async fn apply_focus(&mut self) {
        for t in self.tabs.values_mut() {
            t.view.set_focus(self.focus.projects.clone());
        }
        self.refresh().await;
    }

    // ---- actions in progress ----

    /// The forms of `tab` whose action runs, and what each says meanwhile.
    fn busy_forms(&self, tab: &TabId) -> BTreeMap<String, String> {
        let of_tab = self.pending.values().filter(|p| p.tab == *tab);
        of_tab
            .filter_map(|p| {
                let said = p.said.clone().unwrap_or_else(|| in_progress(&p.action));
                Some((p.form.clone()?, said))
            })
            .collect()
    }

    /// Whether the active tab shows a popup whose action runs: it takes nothing but `esc`.
    fn popup_busy(&self) -> bool {
        let Some((id, Ok(tree))) = self.active.as_ref().zip(self.active_tab().map(|t| &t.tree))
        else {
            return false;
        };
        let busy = self.busy_forms(id);
        tree.popup_forms().iter().any(|f| busy.contains_key(*f))
    }

    // ---- forms ----

    /// Keys for the focused form field. `None`: the form does not have focus or let the key
    /// through.
    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "one arm per field kind"
    )]
    async fn form_key(&mut self, ev: KeyEvent, name: &str) -> Option<Vec<Out>> {
        let id = self.active.clone()?;
        let popup_busy = self.popup_busy();
        let busy = self.busy_forms(&id);
        let tab = self.tabs.get_mut(&id)?;
        let Ok(tree) = &tab.tree else { return None };
        let tree = tree.clone();
        if popup_busy {
            // The view closes its popup; the action goes on.
            if name == "esc" {
                tab.ui.focus = None;
                return None;
            }
            return Some(Vec::new());
        }
        let in_busy = |f: &Focusable| busy.contains_key(&f.form);
        if !matches!(name, "tab" | "shift+tab" | "esc")
            && tab.ui.focused(&tree).as_ref().is_some_and(in_busy)
        {
            return Some(Vec::new());
        }
        if SEND_KEYS.contains(&name) {
            // The form with the keys, or the popup's when `esc` left its fields.
            let popup = || tree.popup_forms().last().map(|f| (*f).to_owned());
            let form = tab.ui.focused(&tree).map(|f| f.form).or_else(popup);
            if let Some(form) = form {
                if let Some(p) = tab.ui.popup.take()
                    && let Some(o) = form_fields(&tree, &p.form)
                        .and_then(|fs| fs.iter().find(|f| f.key == p.key))
                        .and_then(|f| f.options.get(p.cursor))
                {
                    set(tab, &p.form, &p.key, Json::String(o.clone()));
                }
                return Some(self.submit(&id, &tree, &form));
            }
        }
        if tab.ui.focus.is_none() {
            // Tab steps into the form when one is shown.
            if name == "tab" && !tree.forms().is_empty() {
                tab.ui.cycle(&tree, true);
                return Some(Vec::new());
            }
            return None;
        }
        let focused = tab.ui.focused(&tree)?;
        // An open select list.
        if let Some(p) = tab.ui.popup.clone() {
            let opts = form_fields(&tree, &p.form)
                .and_then(|fs| fs.iter().find(|f| f.key == p.key))
                .map(|f| f.options.clone())
                .unwrap_or_default();
            match name {
                "up" | "k" => {
                    tab.ui.popup = Some(Popup {
                        cursor: p.cursor.saturating_sub(1),
                        ..p
                    });
                }
                "down" | "j" => {
                    tab.ui.popup = Some(Popup {
                        cursor: (p.cursor + 1).min(opts.len().saturating_sub(1)),
                        ..p
                    });
                }
                "enter" => {
                    tab.ui.popup = None;
                    if let Some(o) = opts.get(p.cursor) {
                        set(tab, &p.form, &p.key, Json::String(o.clone()));
                    }
                }
                _ => tab.ui.popup = None,
            }
            self.refresh().await;
            return Some(Vec::new());
        }
        match name {
            "tab" | "shift+tab" => {
                tab.ui.cycle(&tree, name == "tab");
                return Some(Vec::new());
            }
            "esc" => {
                tab.ui.focus = None;
                return Some(Vec::new());
            }
            _ => {}
        }
        let form = focused.form.clone();
        let fields = form_fields(&tree, &form)?.to_vec();
        let values = tab.view.form_values(&form);
        let Target::Field(i) = focused.target else {
            // The submit button.
            if name == "enter" || name == "space" {
                return Some(self.submit(&id, &tree, &form));
            }
            return Some(Vec::new());
        };
        let f = &fields[i];
        let v = field_value(&values, f);
        let up_down = |tab: &mut Tab, fwd: bool| tab.ui.cycle(&tree, fwd);
        match f.kind {
            FieldKind::Text | FieldKind::Area | FieldKind::Secret => {
                let text = v.as_str().unwrap_or_default().to_owned();
                let len = text.chars().count();
                let area = f.kind == FieldKind::Area;
                let (at, line) = if area {
                    let at = tab.ui.area_cursor(&form, &f.key, &text);
                    (at, line_of(&text, at))
                } else {
                    (tab.ui.cursor(&form, &f.key, &text), 0..len)
                };
                match ev.code {
                    KeyCode::Char(c) if !ev.modifiers.contains(KeyModifiers::CONTROL) => {
                        set(tab, &form, &f.key, Json::String(insert_char(&text, at, c)));
                        tab.ui.set_cursor(&form, &f.key, at + 1);
                    }
                    KeyCode::Backspace if at > 0 => {
                        set(tab, &form, &f.key, Json::String(remove_char(&text, at - 1)));
                        tab.ui.set_cursor(&form, &f.key, at - 1);
                    }
                    KeyCode::Delete if at < len => {
                        set(tab, &form, &f.key, Json::String(remove_char(&text, at)));
                    }
                    KeyCode::Left => tab.ui.set_cursor(&form, &f.key, at.saturating_sub(1)),
                    KeyCode::Right => tab.ui.set_cursor(&form, &f.key, (at + 1).min(len)),
                    KeyCode::Home => tab.ui.set_cursor(&form, &f.key, line.start),
                    KeyCode::End => tab.ui.set_cursor(&form, &f.key, line.end),
                    KeyCode::Enter if area => {
                        set(
                            tab,
                            &form,
                            &f.key,
                            Json::String(insert_char(&text, at, '\n')),
                        );
                        tab.ui.set_cursor(&form, &f.key, at + 1);
                    }
                    KeyCode::Up | KeyCode::Down if area => {
                        let down = ev.code == KeyCode::Down;
                        match next_line(&text, at, down) {
                            Some(at) => tab.ui.set_cursor(&form, &f.key, at),
                            None => up_down(tab, down),
                        }
                    }
                    KeyCode::Enter | KeyCode::Down => up_down(tab, true),
                    KeyCode::Up => up_down(tab, false),
                    _ => {}
                }
            }
            FieldKind::Select => {
                let cur = v.as_str().unwrap_or_default();
                let n = f.options.len();
                let at = f.options.iter().position(|o| o == cur).unwrap_or(0);
                match name {
                    "space" | "right" | "l" if n > 0 => {
                        set(
                            tab,
                            &form,
                            &f.key,
                            Json::String(f.options[(at + 1) % n].clone()),
                        );
                    }
                    "left" | "h" if n > 0 => {
                        set(
                            tab,
                            &form,
                            &f.key,
                            Json::String(f.options[(at + n - 1) % n].clone()),
                        );
                    }
                    "enter" if n > 0 => {
                        tab.ui.popup = Some(Popup {
                            form: form.clone(),
                            key: f.key.clone(),
                            cursor: at,
                        });
                    }
                    "down" | "j" => up_down(tab, true),
                    "up" | "k" => up_down(tab, false),
                    _ => {}
                }
            }
            FieldKind::Check => match name {
                "space" | "enter" | "x" => {
                    let on = v.as_bool().unwrap_or(false);
                    set(tab, &form, &f.key, Json::Bool(!on));
                }
                "down" | "j" => up_down(tab, true),
                "up" | "k" => up_down(tab, false),
                _ => {}
            },
            FieldKind::Multi => {
                let oc = tab.ui.option(&form, &f.key);
                let n = f.options.len();
                let k = (form.clone(), f.key.clone());
                match name {
                    "down" | "j" if oc + 1 < n => {
                        tab.ui.options.insert(k, oc + 1);
                    }
                    "up" | "k" if oc > 0 => {
                        tab.ui.options.insert(k, oc - 1);
                    }
                    "down" | "j" => up_down(tab, true),
                    "up" | "k" => up_down(tab, false),
                    "space" | "x" | "enter" if n > 0 => {
                        let mut picked: Vec<Json> = v.as_array().cloned().unwrap_or_default();
                        let o = Json::String(f.options[oc].clone());
                        if let Some(p) = picked.iter().position(|x| x == &o) {
                            picked.remove(p);
                        } else {
                            picked.push(o);
                        }
                        set(tab, &form, &f.key, Json::Array(picked));
                    }
                    _ => {}
                }
            }
        }
        self.refresh().await;
        Some(Vec::new())
    }

    fn submit(&mut self, id: &TabId, tree: &TuiWidget, form: &str) -> Vec<Out> {
        let Some(TuiWidget::Form { fields, submit, .. }) = tree
            .forms()
            .into_iter()
            .find(|f| matches!(f, TuiWidget::Form { id, .. } if id == form))
            .cloned()
        else {
            return Vec::new();
        };
        let Some(tab) = self.tabs.get_mut(id) else {
            return Vec::new();
        };
        // Fields still showing their initial value are submitted with it.
        let values = tab.view.form_values(form);
        for f in &fields {
            if !values.contains_key(&f.key) && f.value.is_some() {
                set(tab, form, &f.key, field_value(&Map::new(), f));
            }
        }
        let values = tab.view.form_values(form);
        let said = submit.progress.as_ref().and_then(|p| p.said(&values));
        let args = submit.args.clone().unwrap_or(Json::Null);
        match tab.view.form_submit(form, &submit.action, args) {
            Ok(e) => {
                tab.ui.errors.remove(form);
                self.send_action(id, &e, Some(form.to_owned()), said)
                    .into_iter()
                    .collect()
            }
            Err(e) => {
                tab.ui.errors.insert(form.to_owned(), e.to_string());
                Vec::new()
            }
        }
    }

    // ---- drawing ----

    /// Draws the whole screen.
    #[allow(clippy::too_many_lines, reason = "one arm per dialog")]
    pub fn draw(&self, frame: &mut Frame<'_>) -> Drawn {
        let area = frame.area();
        let query = self.query_line();
        let pages = self.pages();
        let several = !pages.pages.is_empty();
        let [bar, switcher, _margin, body, qline, status] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(u16::from(several)),
            Constraint::Length(u16::from(several && area.height >= ROOMY)),
            Constraint::Fill(1),
            Constraint::Length(u16::from(query.is_some())),
            Constraint::Length(1),
        ])
        .areas(area);
        let mut drawn = Drawn::default();
        frame.render_widget(self.bar_line(bar, &mut drawn), bar);
        let band = self.page_line(&pages, switcher, &mut drawn);
        frame.render_widget(Paragraph::new(band).style(chosen_style()), switcher);
        drawn.body = body;
        self.draw_body(frame, body, &mut drawn);
        if let Some(q) = query {
            frame.render_widget(q, qline);
            drawn.hit(qline, Click::Query);
        }
        let standing = self.standing_line();
        let room = status
            .width
            .saturating_sub(u16::try_from(standing.width()).unwrap_or(u16::MAX));
        let [status, right] =
            Layout::horizontal([Constraint::Length(room), Constraint::Fill(1)]).areas(status);
        frame.render_widget(standing, right);
        let line = self.status_line();
        mouse::keys(&line, status, Click::Shell, &mut drawn.hits);
        frame.render_widget(line, status);
        if self.show_diagnostics {
            drawn.hit(
                body,
                Click::Shell(
                    self.ui
                        .global
                        .diagnostics
                        .first()
                        .cloned()
                        .unwrap_or_default(),
                ),
            );
            self.draw_diagnostics(frame, body);
        }
        match &self.mode {
            Mode::Confirm {
                tab,
                action,
                subject,
                preview,
                ..
            } => {
                let label = self.called(tab, action);
                // Only `y`, `N` or a key answers.
                drawn.hit(area, Click::Nothing);
                dialog(
                    frame,
                    &if subject.is_empty() {
                        format!(" {label}? ")
                    } else {
                        format!(" {label}? {subject} ")
                    },
                    preview_lines(preview),
                    answers(&label),
                    Style::new().yellow(),
                    &mut drawn,
                );
            }
            Mode::ViewConfirm { title, preview } => {
                drawn.hit(area, Click::Nothing);
                dialog(
                    frame,
                    &format!(" {title}? "),
                    preview_lines(preview),
                    answers(title),
                    Style::new().yellow(),
                    &mut drawn,
                );
            }
            Mode::LaunchConfirm(l) => {
                drawn.hit(area, Click::Nothing);
                let label = "Launch without asking";
                dialog(
                    frame,
                    &format!(" {label}? "),
                    [
                        vett_view::BYPASS_WARNING.to_owned(),
                        format!("in {}", vett_view::tilde(&l.path)),
                    ]
                    .iter()
                    .flat_map(|t| {
                        let width = usize::from(dialog_width(area).saturating_sub(4));
                        render::wrap2(t, width)
                    })
                    .map(Line::from)
                    .collect(),
                    answers(label),
                    Style::new().red(),
                    &mut drawn,
                );
            }
            Mode::Preview { action, preview } => {
                dialog(
                    frame,
                    &format!(" Dry run: {action} "),
                    preview_lines(preview),
                    Line::from("any key closes".dim()),
                    Style::new().cyan(),
                    &mut drawn,
                );
                drawn.hit(area, Click::Dialog("esc".into()));
            }
            Mode::Focus(focus) => draw_focus(frame, focus, &mut drawn),
            Mode::Help => {
                let lines = self.help_lines(dialog_width(frame.area()).saturating_sub(2));
                // The border, a blank line and the footer take four rows.
                let fits = lines.len() + 4 <= usize::from(frame.area().height);
                let footer = if fits {
                    "any key closes"
                } else {
                    "a taller terminal shows the rest · any key closes"
                };
                dialog(
                    frame,
                    " Keys ",
                    lines,
                    Line::from(footer.dim()),
                    Style::new().cyan(),
                    &mut drawn,
                );
                drawn.hit(area, Click::Dialog("esc".into()));
            }
            Mode::Normal | Mode::Query { .. } => {}
        }
        drawn
    }

    /// The help screen, `width` cells wide: the active package's keys, then those of its
    /// highlighted item, then the ones that work everywhere, each with its full `help` in at
    /// most two lines (cut with `…`).
    pub fn help_lines(&self, width: u16) -> Vec<Line<'static>> {
        const KEY_W: usize = 13;
        let room = usize::from(width).saturating_sub(KEY_W + 2).max(8);
        let mut lines = Vec::new();
        let row = |lines: &mut Vec<Line<'static>>, k: &str, h: &str| {
            for (i, part) in super::render::wrap2(h, room).into_iter().enumerate() {
                let key = if i == 0 { k } else { "" };
                lines.push(Line::from(vec![
                    Span::styled(format!("{key:>KEY_W$}"), key_style()),
                    Span::from(format!("  {part}")),
                ]));
            }
            if h.is_empty() {
                lines.push(Line::from(Span::styled(
                    format!("{k:>KEY_W$}"),
                    key_style(),
                )));
            }
        };
        let keys = self
            .active_tab()
            .map(|t| t.view.key_help())
            .unwrap_or_default();
        let global = self.global_keys();
        let title = self.active_tab().map(|t| t.view.info().title.clone());
        // What this tab adds comes first: a short terminal cuts the end off, and the keys
        // that work everywhere are the ones already known.
        let mut sections = help_sections(&keys, title);
        let shell = global
            .iter()
            .filter(|(k, _)| !self.taken(k))
            .map(|(k, h)| (k.clone(), (*h).to_owned()));
        // `/` is in the shell's list already.
        let built_in = keys
            .iter()
            .filter(|k| k.scope == Scope::Global && !global.iter().any(|(g, _)| *g == k.key))
            .map(|k| (k.key.clone(), k.help.clone()));
        sections.push((
            Some("Everywhere".to_owned()),
            shell.chain(built_in).collect(),
        ));
        for (name, of) in sections {
            if of.is_empty() {
                continue;
            }
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            if let Some(name) = name {
                lines.push(Line::from(name.bold()));
            }
            // Keys doing the same thing share a line.
            let mut shared: Vec<(String, String)> = Vec::new();
            for (k, h) in of {
                match shared.iter_mut().find(|(ks, s)| {
                    !h.is_empty() && *s == h && ks.chars().count() + k.chars().count() < KEY_W - 1
                }) {
                    Some((ks, _)) => *ks = format!("{ks}, {k}"),
                    None => shared.push((k, h)),
                }
            }
            for (k, h) in &shared {
                row(&mut lines, k, h);
            }
        }
        lines
    }

    /// The shell's keys with their help, as bound.
    fn global_keys(&self) -> Vec<(String, &'static str)> {
        let g = &self.ui.global;
        let first = |k: &[String]| self.reachable(k);
        let mut out = vec![
            (
                g.page_pair().unwrap_or_default(),
                "previous / next page, then tab",
            ),
            ("ctrl+1-9 (or alt+)".into(), "go to tab"),
            (
                "ctrl+<letter> (or alt+)".into(),
                "go to the tab with that shortcut",
            ),
            (
                first(&self.ui.keymap.focus_query),
                "edit the query (enter keeps, esc restores)",
            ),
            (first(&g.focus_projects), "focus projects"),
            (first(&g.diagnostics), "package diagnostics"),
            (first(&g.refresh), "reload the tab"),
            (first(&g.help), "this help"),
            (g.quit.join(", "), "quit"),
        ];
        out.retain(|(k, _)| !k.is_empty());
        out
    }

    /// The first of `keys` the active view leaves to the shell, else the first.
    fn reachable(&self, keys: &[String]) -> String {
        let free = keys.iter().find(|k| !self.taken(k));
        free.or_else(|| keys.first()).cloned().unwrap_or_default()
    }

    /// Whether the active view binds `key` itself, so the shell's key of that name is not
    /// reachable there.
    fn taken(&self, key: &str) -> bool {
        self.active_tab().is_some_and(|t| {
            t.view
                .key_help()
                .iter()
                .any(|k| k.from_view() && k.key == key)
        })
    }

    fn bar_line(&self, area: Rect, drawn: &mut Drawn) -> Line<'static> {
        let mut spans: Vec<Span> = Vec::new();
        let mut x = area.x;
        let mut hit = |s: &Span, click| {
            let w = u16::try_from(s.width()).unwrap_or(u16::MAX);
            drawn.hit(Rect::new(x, area.y, w, 1).intersection(area), click);
            // The tab and the space after it.
            x = x.saturating_add(w).saturating_add(1);
        };
        let mut after: usize = 0;
        if !self.focus.projects.is_empty() {
            after += Span::from(format!(" focus: {}", self.focus.name())).width();
        }
        if !self.connected {
            after += Span::from(" ● offline").width();
        }
        let bar = self.bar();
        let active = self.active_slot();
        let at = bar.iter().position(|t| Some(&t.id) == active.as_ref());
        let several: Vec<bool> = bar
            .iter()
            .map(|t| {
                let c = self.catalogue.as_ref();
                c.is_some_and(|c| c.pages(&t.id, &Surface::Tui).len() > 1)
            })
            .collect();
        // The status after the tabs keeps its room, up to half the line.
        let room = usize::from(area.width).saturating_sub(after.min(usize::from(area.width) / 2));
        for (t, label) in bar.iter().zip(tab_labels(&bar, &several, at, room)) {
            let s = Span::from(label);
            hit(&s, Click::Tab(t.id.clone()));
            spans.push(if Some(&t.id) == self.active_slot().as_ref() {
                s.style(chosen_style()).bold()
            } else {
                s
            });
            spans.push(Span::from(" "));
        }
        if !self.focus.projects.is_empty() {
            let s = Span::from(format!(" focus: {}", self.focus.name())).cyan();
            let key = self.ui.global.focus_projects.first().cloned();
            hit(&s, Click::Shell(key.unwrap_or_default()));
            spans.push(s);
        }
        if !self.connected {
            spans.push(Span::from(" ● offline").red());
        }
        Line::from(spans)
    }

    /// The pages of the active tab and the keys that turn them: a band in the colour of the
    /// tab above, the page shown cut out of it.
    fn page_line(&self, pages: &Pages, area: Rect, drawn: &mut Drawn) -> Line<'static> {
        let counts: Vec<Option<usize>> = pages
            .pages
            .iter()
            .map(|(id, _)| {
                let view = self.tabs.get(id).map(|t| &t.view);
                view.filter(|v| !v.loading()).map(|v| v.rows().len())
            })
            .collect();
        let look = page_labels(pages, &counts, area.width.into());
        let space = |n: usize| Span::from(" ".repeat(n));
        let mut spans = vec![space(look.pad)];
        let mut used = look.pad;
        for (i, label) in look.labels.into_iter().enumerate().skip(look.first) {
            let s = Span::from(label);
            let at = |cells: usize| u16::try_from(cells).unwrap_or(u16::MAX);
            let cells = Rect::new(area.x.saturating_add(at(used)), area.y, at(s.width()), 1);
            let id = pages.pages[i].0.clone();
            drawn.hit(cells.intersection(area), Click::Tab(id));
            used += s.width() + 1;
            spans.push(if i == pages.shown {
                s.not_reversed().bold()
            } else {
                s
            });
            spans.push(space(1));
        }
        let hint = Span::from(look.hint);
        let gap = usize::from(area.width).saturating_sub(used + hint.width() + look.pad);
        spans.extend([space(gap), hint]);
        Line::from(spans).style(chosen_style())
    }

    fn draw_body(&self, frame: &mut Frame<'_>, area: Rect, drawn: &mut Drawn) {
        let Some(tab) = self.active_tab() else {
            let text = if !self.connected {
                "connecting to the daemon…"
            } else if self.catalogue.is_none() || !self.bar().is_empty() {
                "loading…"
            } else {
                vett_view::NO_PACKAGES
            };
            let text = Paragraph::new(text.dim()).wrap(Wrap { trim: true });
            frame.render_widget(text.centered(), area);
            return;
        };
        match tab.shown() {
            Err(e) => frame.render_widget(
                Paragraph::new(e.to_text())
                    .style(Style::new().red())
                    .wrap(Wrap { trim: false })
                    .block(Block::bordered().title(" view error ").red()),
                area,
            ),
            Ok(tree) => {
                let model = tab.view.model();
                let keys = tab.view.key_help();
                let values: BTreeMap<String, Map<String, Json>> = tree
                    .forms()
                    .iter()
                    .filter_map(|f| match f {
                        TuiWidget::Form { id, .. } => Some((id.clone(), tab.view.form_values(id))),
                        _ => None,
                    })
                    .collect();
                let pictures = |id: &str, place: Place| match (&self.components, &self.active) {
                    (Some(all), Some(tab)) => all.show(&tab.0, id, place),
                    _ => Shown::default(),
                };
                let cx = Ctx {
                    model: &model,
                    keys: &keys,
                    values: &values,
                    ui: &tab.ui,
                    root: tree,
                    busy: &self
                        .active
                        .as_ref()
                        .map(|t| self.busy_forms(t))
                        .unwrap_or_default(),
                    now: self.now,
                    components: self.components.is_some().then_some(&pictures),
                    component: self
                        .component
                        .as_ref()
                        .filter(|(at, _)| self.active.as_ref() == Some(at))
                        .map(|(_, id)| id.as_str()),
                };
                render::render(tree, area, frame.buffer_mut(), &cx, drawn);
            }
        }
    }

    fn query_line(&self) -> Option<Line<'static>> {
        let tab = self.active_tab()?;
        let editing = matches!(self.mode, Mode::Query { .. });
        let q = tab.view.query();
        if !editing && q.is_empty() {
            return None;
        }
        let mut spans = vec![Span::styled("/", key_style()), Span::from(q.to_owned())];
        if editing {
            spans.push(Span::from(" ").reversed());
        }
        for p in tab.view.query_problems() {
            spans.push(Span::from(format!("  ⚠ {}", p.message)).yellow());
        }
        Some(Line::from(spans))
    }

    /// At the end of the status line: a newer vett or a pending restart, and a cup while the
    /// machine is kept awake.
    fn standing_line(&self) -> Line<'static> {
        let mut spans = Vec::new();
        if let Some((label, _)) = self.standing.version() {
            let mark = if self.standing.restarts { "⟳" } else { "↑" };
            let how = if self.standing.restarts {
                ""
            } else {
                " (`vett update`)"
            };
            spans.push(Span::from(format!("  {mark} {label}{how}")).magenta());
        }
        if self.standing.awake.is_some() {
            spans.push(Span::from("  ☕").yellow());
        }
        Line::from(spans)
    }

    fn status_line(&self) -> Line<'static> {
        let notice = self.notice.as_ref().map(|n| {
            let s = Span::from(n.text.clone());
            match n.kind {
                NoticeKind::Info => s,
                NoticeKind::Success => s.green(),
                NoticeKind::Error => s.red(),
            }
        });
        let sent = self.pending.values();
        let actions = sent.map(|p| (p.action.as_str(), p.said.as_deref()));
        let progress = self.running.text(actions).map(|t| Span::from(t).yellow());
        match (notice, progress) {
            (None, None) => {}
            (Some(n), Some(p)) => return Line::from(vec![p, Span::from("  "), n]),
            (Some(s), None) | (None, Some(s)) => return Line::from(s),
        }
        if let Some(p) = &self.prefix {
            return Line::from(format!("{p} …").dim());
        }
        let mut spans = vec![];
        let g = &self.ui.global;
        let first = |k: &[String]| self.reachable(k);
        for (k, h) in [
            (g.page_pair().unwrap_or_default(), "page"),
            ("ctrl+1-9".to_owned(), "tab"),
            (first(&g.focus_projects), "focus"),
            (first(&g.diagnostics), "diagnostics"),
            (first(&g.help), "help"),
            (first(&g.quit), "quit"),
        ] {
            if k.is_empty() || self.taken(&k) {
                continue;
            }
            spans.push(Span::styled(k, key_style()));
            spans.push(Span::from(format!(" {h}  ")).dim());
        }
        if !self.diagnostics.is_empty() {
            spans.push(Span::from(format!("{} diagnostic(s)", self.diagnostics.len())).yellow());
        }
        Line::from(spans)
    }

    fn draw_diagnostics(&self, frame: &mut Frame<'_>, body: Rect) {
        let area = super::render::centred(body, 80, 80);
        let mut lines: Vec<Line> = self
            .diagnostics
            .iter()
            .map(|d| {
                let sev = match d.severity {
                    Severity::Error => Span::from("error ").red(),
                    Severity::Warning => Span::from("warn  ").yellow(),
                    _ => Span::from("info  ").cyan(),
                };
                let at = [
                    d.package.clone(),
                    d.file.clone(),
                    d.line.map(|l| l.to_string()),
                ]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(":");
                Line::from(vec![
                    sev,
                    Span::from(format!("[{}] ", d.source)).dim(),
                    Span::from(if at.is_empty() {
                        String::new()
                    } else {
                        format!("{at}: ")
                    })
                    .bold(),
                    Span::from(d.message.clone()),
                ])
            })
            .collect();
        if lines.is_empty() {
            lines.push(Line::from("no diagnostics".dim()));
        }
        frame.render_widget(Clear, area);
        frame.render_widget(
            Paragraph::new(lines)
                .wrap(Wrap { trim: false })
                .block(Block::bordered().title(" Diagnostics (D closes) ")),
            area,
        );
    }
}

/// Rows one turn of the wheel scrolls a text.
const WHEEL_ROWS: u16 = 3;
/// Cells around each name in the page switcher.
const PAGE_PAD: usize = 3;
/// A terminal this high has a line to spare under the page switcher.
const ROOMY: u16 = 20;

/// A heading of the help screen and its `(key, help)` pairs.
type HelpSection = (Option<String>, Vec<(String, String)>);

/// The tab's own keys, its item's, then what each other package adds, under its name.
pub(super) fn help_sections(
    keys: &[vett_view::KeyHelp],
    title: Option<String>,
) -> Vec<HelpSection> {
    let text = |k: &vett_view::KeyHelp| (k.key.clone(), k.help.clone());
    let own = |scope: Scope| {
        let of = keys.iter().filter(|k| k.scope == scope && k.from.is_none());
        of.map(text).collect::<Vec<_>>()
    };
    let mut out = vec![
        (title, own(Scope::Package)),
        (Some("Highlighted item".to_owned()), own(Scope::Item)),
    ];
    for k in keys {
        let Some(by) = k.added_by() else { continue };
        match out[2..]
            .iter_mut()
            .find(|(name, _)| name.as_ref() == Some(&by))
        {
            Some((_, of)) => of.push(text(k)),
            None => out.push((Some(by), vec![text(k)])),
        }
    }
    out
}

/// How the page switcher shows its pages.
struct PageLabels {
    /// Every page's name with the space around it.
    labels: Vec<String>,
    /// The first of them on screen.
    first: usize,
    /// Cells before the first name and after the hint.
    pad: usize,
    /// The keys that turn the pages.
    hint: String,
}

/// The switcher's names in `room` cells: roomy with the rows of each page and a word on the
/// keys, then closer together, then without the rows, then with the other pages' names cut
/// ever shorter. The page shown keeps its name, and is on screen whatever the room.
fn page_labels(pages: &Pages, counts: &[Option<usize>], room: usize) -> PageLabels {
    let width = |s: &str| Span::from(s).width();
    let names = |pad: usize, rows: bool, keep: Option<usize>| -> Vec<String> {
        let each = pages.pages.iter().zip(counts).enumerate();
        each.map(|(i, ((_, name), count))| {
            let name = match keep {
                Some(n) if i != pages.shown && name.chars().count() > n => {
                    let head: String = name.chars().take(n.max(1)).collect();
                    format!("{}…", head.trim_end())
                }
                _ => name.clone(),
            };
            let rows = count.filter(|_| rows).map(|n| format!("({n})"));
            let label: Vec<String> = [Some(name), rows].into_iter().flatten().collect();
            format!("{0}{1}{0}", " ".repeat(pad), label.join(" "))
        })
        .collect()
    };
    let cells = |labels: &[String]| labels.iter().map(|l| width(l) + 1).sum::<usize>();
    let keys = pages.keys.clone().unwrap_or_default();
    let words = if keys.is_empty() {
        String::new()
    } else {
        format!("{keys}  switch page")
    };
    let longest = pages.pages.iter().map(|(_, n)| n.chars().count()).max();
    let mut looks = vec![(PAGE_PAD, true, None, &words), (1, true, None, &keys)];
    let cut = (0..longest.unwrap_or(0)).rev().map(Some);
    looks.extend(
        [None]
            .into_iter()
            .chain(cut)
            .map(|keep| (1, false, keep, &keys)),
    );
    for (pad, rows, keep, hint) in looks {
        let labels = names(pad, rows, keep);
        if pad + cells(&labels) + width(hint) + pad <= room {
            return PageLabels {
                labels,
                first: 0,
                pad,
                hint: hint.clone(),
            };
        }
    }
    // Not even so: from the first page that leaves room for the one shown.
    let labels = names(1, false, Some(0));
    let upto = |first: usize| 1 + cells(&labels[first..=pages.shown]);
    let first = (0..pages.shown).find(|f| upto(*f) <= room);
    PageLabels {
        first: first.unwrap_or(pages.shown),
        labels,
        pad: 1,
        hint: String::new(),
    }
}

/// The bar's labels in `room` cells, so that every tab stays on screen: in full, then
/// without the shortcuts, then with the inactive titles cut ever shorter, down to their
/// numbers. The `active` tab keeps its title. In full, `▾` marks a tab of `several` pages.
fn tab_labels(
    tabs: &[&TabInfo],
    several: &[bool],
    active: Option<usize>,
    room: usize,
) -> Vec<String> {
    let full = |shortcuts: bool| -> Vec<String> {
        tabs.iter()
            .enumerate()
            .map(|(i, t)| {
                let more = if several.get(i) == Some(&true) {
                    " ▾"
                } else {
                    ""
                };
                let name = format!("{} {}{more}", i + 1, t.bar_name());
                match &t.shortcut {
                    Some(s) if shortcuts && !s.contains(' ') => format!(" {name} (^{s}) "),
                    Some(s) if shortcuts => format!(" {name} ({s}) "),
                    _ => format!(" {name} "),
                }
            })
            .collect()
    };
    let fits = |labels: &[String]| {
        let cells: usize = labels
            .iter()
            .map(|l| Span::from(l.as_str()).width() + 1)
            .sum();
        cells.saturating_sub(1) <= room
    };
    for shortcuts in [true, false] {
        let labels = full(shortcuts);
        if fits(&labels) {
            return labels;
        }
    }
    let longest = tabs.iter().map(|t| t.bar_name().chars().count()).max();
    let cut = |keep: usize| -> Vec<String> {
        tabs.iter()
            .enumerate()
            .map(|(i, t)| {
                let n = i + 1;
                if Some(i) == active || t.bar_name().chars().count() <= keep {
                    format!(" {n} {} ", t.bar_name())
                } else if keep == 0 {
                    format!(" {n} ")
                } else {
                    let head: String = t.bar_name().chars().take(keep).collect();
                    format!(" {n} {}… ", head.trim_end())
                }
            })
            .collect()
    };
    (1..longest.unwrap_or(0))
        .rev()
        .map(cut)
        .find(|l| fits(l))
        .unwrap_or_else(|| cut(0))
}

/// Sets a form value; a refused value is shown under the form.
fn set(tab: &mut Tab, form: &str, key: &str, v: Json) {
    match tab.view.form_set(form, key, v) {
        Ok(()) => {
            tab.ui.errors.remove(form);
        }
        Err(e) => {
            tab.ui.errors.insert(form.to_owned(), e.to_string());
        }
    }
}

/// A confirmation preview (`{ result, effects = { { primitive, effect, preview } } }`) as
/// readable lines: one per effect, its preview indented.
pub fn preview_lines(preview: &Json) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let effects = preview.get("effects").and_then(Json::as_array);
    match effects {
        Some(effects) if !effects.is_empty() => {
            lines.push(Line::from("This will:".bold()));
            for e in effects {
                let prim = e.get("primitive").and_then(Json::as_str).unwrap_or("?");
                let kind = e.get("effect").and_then(Json::as_str).unwrap_or("");
                let mut head = vec![Span::from("• "), Span::from(prim.to_owned()).bold()];
                if !kind.is_empty() {
                    let s = Span::from(format!(" ({kind})"));
                    head.push(if kind.eq_ignore_ascii_case("destructive") {
                        s.red()
                    } else {
                        s.yellow()
                    });
                }
                lines.push(Line::from(head));
                if let Some(p) = e.get("preview").filter(|p| !p.is_null()) {
                    let mut p = p.clone();
                    // The line above says which call it is.
                    if p.get("would_call").and_then(Json::as_str) == Some(prim)
                        && let Some(m) = p.as_object_mut()
                    {
                        m.remove("would_call");
                    }
                    for l in describe(&p) {
                        lines.push(Line::from(format!("    {l}")).dim());
                    }
                }
            }
        }
        _ => {
            lines.push(Line::from("No recorded effects.".dim()));
        }
    }
    // A dry run's answer only repeats the effects above.
    let result = preview
        .get("result")
        .filter(|r| r.get("dry_run") != Some(&Json::Bool(true)))
        .map(describe)
        .unwrap_or_default();
    if !result.is_empty() {
        lines.push(Line::default());
        lines.push(Line::from("Result:".bold()));
        for l in result {
            lines.push(Line::from(format!("    {l}")));
        }
    }
    lines
}

/// A JSON value as `key: value` lines, nested ones indented; what says nothing (`null`,
/// empty text, lists and objects) is left out.
fn describe(v: &Json) -> Vec<String> {
    let empty = |v: &Json| match v {
        Json::Null => true,
        Json::String(s) => s.is_empty(),
        Json::Array(a) => a.is_empty(),
        Json::Object(m) => m.is_empty(),
        _ => false,
    };
    match v {
        v if empty(v) => Vec::new(),
        Json::Object(m) => m
            .iter()
            .filter(|(_, v)| !empty(v))
            .flat_map(|(k, v)| match v {
                Json::String(s) => vec![format!("{k}: {s}")],
                Json::Object(_) => std::iter::once(format!("{k}:"))
                    .chain(describe(v).into_iter().map(|l| format!("  {l}")))
                    .collect(),
                other => vec![format!("{k}: {other}")],
            })
            .collect(),
        Json::String(s) => vec![s.clone()],
        other => vec![other.to_string()],
    }
}

/// What the rows with `ids` are called: the one's name, or how many there are.
fn subject(rows: &[&Row], ids: &[RowId]) -> String {
    match ids {
        [] => String::new(),
        [id] => rows
            .iter()
            .find(|r| &r.id == id)
            .and_then(|r| {
                ["title", "name", "slug", "command", "path", "project"]
                    .iter()
                    .find_map(|k| match r.cells.get(*k) {
                        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
                        _ => None,
                    })
            })
            .unwrap_or_default(),
        many => format!("{} rows", many.len()),
    }
}

/// The answers to a question: do what is asked, or not.
fn answers(label: &str) -> Line<'static> {
    Line::from(vec![
        Span::styled("y", key_style()),
        Span::from(format!(" {label}   ")),
        Span::styled("N", key_style()),
        Span::from(" Go back"),
    ])
}

/// How wide a dialog over `a` is.
fn dialog_width(a: Rect) -> u16 {
    a.width.saturating_sub(4).clamp(20, 72).min(a.width)
}

/// The groups above the projects, and the line each item is on.
fn focus_items(dialog: &FocusDialog) -> (Vec<Line<'static>>, Vec<usize>) {
    let (mut lines, mut at) = (Vec::new(), Vec::new());
    let (mut groups, mut projects) = (false, false);
    for (i, item) in dialog.items().enumerate() {
        let line = match item {
            FocusItem::Group { group, shown } => {
                if !groups {
                    lines.push(Line::from("Groups".bold()));
                    groups = true;
                }
                let mark = if shown { "›" } else { " " };
                let of = if group.projects.is_empty() {
                    "no projects".to_owned()
                } else {
                    group.projects.join(", ")
                };
                Line::from(vec![
                    Span::from(format!("{mark} {:<14} ", group.name)),
                    Span::from(of).dim(),
                ])
            }
            FocusItem::Project { name, ticked } => {
                if groups && !projects {
                    lines.push(Line::from("Projects".bold()));
                }
                projects = true;
                Line::from(format!("{} {name}", if ticked { "[x]" } else { "[ ]" }))
            }
        };
        at.push(lines.len());
        lines.push(if i == dialog.cursor() {
            line.reversed()
        } else {
            line
        });
    }
    (lines, at)
}

/// The groups above the projects, or what the dialog asks.
fn draw_focus(frame: &mut Frame<'_>, dialog: &FocusDialog, drawn: &mut Drawn) {
    let area = frame.area();
    drawn.hit(area, Click::Dialog("esc".into()));
    let keys = |keys: &[(&'static str, &'static str)]| {
        let mut spans = Vec::new();
        for (key, what) in keys {
            spans.push(Span::styled(*key, key_style()));
            spans.push(Span::from(format!(" {what}  ")));
        }
        Line::from(spans)
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut at = Vec::new();
    let footer = match dialog.ask() {
        Some(FocusAsk::Save { name } | FocusAsk::Rename { name, .. }) => {
            let what = match dialog.ask() {
                Some(FocusAsk::Rename { from, .. }) => format!("New name of {from}: "),
                _ => "Save the ticked projects as: ".to_owned(),
            };
            lines.push(Line::from(vec![
                Span::from(what).dim(),
                Span::from(name.clone()),
                Span::from("▏"),
            ]));
            keys(&[("enter", "save"), ("esc", "cancel")])
        }
        Some(FocusAsk::Replace { name }) => {
            lines.push(Line::from(format!(
                "There is a group {name}. Replace its projects with the ticked ones?"
            )));
            keys(&[("y", "replace"), ("N", "cancel")])
        }
        Some(FocusAsk::Delete { name }) => {
            lines.push(Line::from(format!(
                "Delete the group {name}? Its projects stay."
            )));
            keys(&[("y", "delete"), ("N", "cancel")])
        }
        None => {
            (lines, at) = focus_items(dialog);
            if at.is_empty() {
                lines.push(Line::from("no registered projects".dim()));
            }
            match dialog.on_group() {
                Some(_) => keys(&[
                    ("enter", "focus"),
                    ("s", "save"),
                    ("r", "rename"),
                    ("d", "delete"),
                    ("esc", "cancel"),
                ]),
                None => keys(&[
                    ("space", "toggle"),
                    ("a", "all"),
                    ("s", "save as group"),
                    ("enter", "apply"),
                    ("esc", "cancel"),
                ]),
            }
        }
    };
    // The border, a blank line and the footer take four rows.
    let room = usize::from(area.height).saturating_sub(4).max(1);
    let on = at.get(dialog.cursor()).copied().unwrap_or(0);
    let first = (on + 1).saturating_sub(room);
    let mut lines: Vec<Line<'static>> = lines.into_iter().skip(first).take(room).collect();
    if let Some(note) = dialog.note() {
        lines.truncate(room.saturating_sub(1));
        lines.push(Line::from(note.to_owned().yellow()));
    }
    let shown = lines.len();
    let body = self::dialog(
        frame,
        " Focus projects ",
        lines,
        footer,
        Style::new().cyan(),
        drawn,
    );
    for (i, line) in at.into_iter().enumerate() {
        if let Some(line) = line.checked_sub(first).filter(|l| *l < shown) {
            drawn.hit(mouse::line(body, line), Click::Project(i));
        }
    }
}

fn dialog(
    frame: &mut Frame<'_>,
    title: &str,
    lines: Vec<Line<'static>>,
    footer: Line<'static>,
    style: Style,
    drawn: &mut Drawn,
) -> Rect {
    let a = frame.area();
    let w = dialog_width(a);
    // The text, a blank line, the footer and the border.
    let h = u16::try_from(lines.len() + 4)
        .unwrap_or(u16::MAX)
        .min(a.height);
    let r = Rect::new(a.x + (a.width - w) / 2, a.y + (a.height - h) / 2, w, h);
    frame.render_widget(Clear, r);
    let block = Block::bordered()
        .title(title.to_owned())
        .border_style(style);
    let [body, _, foot] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(1),
    ])
    .areas(block.inner(r));
    frame.render_widget(block, r);
    drawn.hit(r, Click::Nothing);
    mouse::keys(&footer, foot, Click::Dialog, &mut drawn.hits);
    frame.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), body);
    frame.render_widget(footer, foot);
    body
}

/// The char of `text` drawn at cell `x` (its end when past it); `secret` text shows one dot
/// per char.
fn char_at(text: &str, x: usize, secret: bool) -> usize {
    let mut used = 0;
    for (i, c) in text.chars().enumerate() {
        used += if secret {
            1
        } else {
            Span::from(c.to_string()).width()
        };
        if x < used {
            return i;
        }
    }
    text.chars().count()
}
