//! Package views over the daemon's `/v1/packages` API: the [`ViewSource`] frontends use.
//!
//! Nothing here blocks a frontend for long. A call waits a short grace for the daemon (a
//! local, healthy package answers well within it, so the screen changes at once and keys
//! keep their order); past that the frontend goes on with what it has (the last drawing,
//! or `loading…`) and the answer arrives later as a [`ViewEvent`]. The desktop app does not
//! wait for drawings at all: it repaints many times a second, so showing the last one for a
//! moment looks better than a switch or a cursor that hesitates.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use futures::StreamExt;
use serde_json::{Map, Value as Json, json};
use tokio::sync::{mpsc, oneshot};
use vett_api::{
    BindingDto, FocusGroupDto, PackageActReq, PackageActionResultReq, PackageCommandReq,
    PackageDto, PackageEffectDto, PackageNotice, PackageOutcomeDto, PackageState, PackagesDto,
    ProjectDto, PutFocusGroupReq, Size, StatusDto, ViewContext, routes,
};
use vett_client::Client;
use vett_engine::{ErrKind, PrimError};
use vett_protocol::{Surface, TabId};

use crate::components::{Ask, Components};
use crate::focus::GroupChange;
use crate::host::{View, ViewFuture, ViewInput, ViewSource};
use crate::view::{KeyText, Scope};

/// How long drawing in the terminal waits for the daemon before showing what it has.
pub const RENDER_GRACE: Duration = Duration::from_millis(60);
/// What a page says until its first drawing is there.
pub const LOADING: &str = "loading…";
/// How long a key or result waits before the frontend goes on without it.
pub const COMMAND_GRACE: Duration = Duration::from_millis(250);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Something a frontend has to act on.
#[derive(Debug)]
pub enum ViewEvent {
    /// A drawing arrived after the frontend went on without it.
    Redraw(TabId),
    /// A late answer: apply these effects to `tab`'s view. `key` is the key that asked.
    Effects {
        tab: TabId,
        key: Option<String>,
        out: Json,
    },
    /// The package wants to do something destructive: ask the person.
    Confirm(Confirmation),
    /// A late answer that failed.
    Failed { tab: TabId, message: String },
    /// The package says this tab's rows and drawing changed.
    Invalidate(TabId),
    /// Show `tab` and, when given, run its `command` there.
    Open {
        tab: TabId,
        command: Option<String>,
        args: Json,
    },
    /// Packages started, stopped or changed.
    Changed,
    /// A component has something new to draw.
    Drawn,
    /// What to say of the daemon, as it is now.
    Standing(crate::Standing),
    /// The registered projects and the focus groups, as they are now.
    Projects {
        projects: Vec<String>,
        groups: Vec<FocusGroupDto>,
    },
    /// A focus group could not be changed, and why.
    GroupFailed(String),
    /// A command that did not answer at once is running, or (`on: false`) ended.
    Running { title: String, on: bool },
}

/// What a package would do if the person agrees.
pub struct Confirmation {
    pub tab: TabId,
    /// The package's command, or what else asked.
    pub title: String,
    pub effects: Vec<PackageEffectDto>,
    /// The parameters it was run with, resolved; `null` without any.
    pub params: Json,
    confirm: Box<dyn FnOnce() + Send>,
}

impl std::fmt::Debug for Confirmation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Confirmation")
            .field("tab", &self.tab)
            .field("title", &self.title)
            .field("effects", &self.effects)
            .finish_non_exhaustive()
    }
}

impl Confirmation {
    /// The parameters and effects in the shape of an action's preview.
    pub fn preview(&self) -> Json {
        let mut out = json!({ "effects": self.effects });
        if self.params.as_object().is_some_and(|p| !p.is_empty()) {
            out["params"] = self.params.clone();
        }
        out
    }

    /// Sends the same request again, confirmed. The answer arrives as a [`ViewEvent`].
    pub fn confirm(self) {
        (self.confirm)();
    }
}

/// One frontend's connection to the packages. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Remote(Arc<Inner>);

#[derive(Debug)]
struct Inner {
    client: Client,
    surface: Surface,
    /// See [`RENDER_GRACE`].
    render_grace: Duration,
    events: mpsc::UnboundedSender<ViewEvent>,
    size: Mutex<Size>,
    /// Bumped to make every drawing, or one tab's, stale.
    epochs: Mutex<(u64, HashMap<String, u64>)>,
    /// What the views were last built from.
    shape: Mutex<String>,
    components: Components,
}

fn sdk_surface(s: &Surface) -> vett_api::Surface {
    match s {
        Surface::Gui => vett_api::Surface::Gui,
        Surface::Mobile => vett_api::Surface::Mobile,
        _ => vett_api::Surface::Tui,
    }
}

/// What the views depend on: tabs and commands with their keys.
fn shape(packages: &PackagesDto) -> String {
    let parts: Vec<Json> = packages
        .packages
        .iter()
        .map(|p| json!([p.name, p.tabs, p.commands, p.bindings]))
        .collect();
    Json::Array(parts).to_string()
}

impl Remote {
    pub fn new(client: Client, surface: Surface) -> (Self, mpsc::UnboundedReceiver<ViewEvent>) {
        let (events, rx) = mpsc::unbounded_channel();
        let size = match surface {
            Surface::Gui => Size {
                width: 1280.0,
                height: 800.0,
            },
            Surface::Mobile => Size {
                width: 390.0,
                height: 800.0,
            },
            _ => Size {
                width: 80.0,
                height: 24.0,
            },
        };
        let asked = client.clone();
        let ask: Ask = Arc::new(move |req| {
            let client = asked.clone();
            Box::pin(async move { client.package_frame(&req).await.map_err(|e| e.body()) })
        });
        let components = Components::new(sdk_surface(&surface), events.clone(), ask);
        let inner = Inner {
            client,
            render_grace: match surface {
                Surface::Gui | Surface::Mobile => Duration::ZERO,
                _ => RENDER_GRACE,
            },
            surface,
            events,
            size: Mutex::new(size),
            epochs: Mutex::default(),
            shape: Mutex::default(),
            components,
        };
        (Self(Arc::new(inner)), rx)
    }

    /// What the packages draw themselves.
    pub fn components(&self) -> &Components {
        &self.0.components
    }

    /// The area views draw in. Returns whether it changed (then draw again).
    pub fn set_size(&self, width: f32, height: f32) -> bool {
        let mut size = lock(&self.0.size);
        let new = Size { width, height };
        let changed = *size != new;
        *size = new;
        changed
    }

    /// Makes drawings stale: the next render asks the package again.
    pub fn invalidate(&self, tab: Option<&TabId>) {
        let mut epochs = lock(&self.0.epochs);
        match tab {
            Some(t) => *epochs.1.entry(t.0.clone()).or_default() += 1,
            None => epochs.0 += 1,
        }
    }

    /// The installed packages' views. Without a daemon that answers, none (default tables).
    pub async fn source(&self) -> Arc<dyn ViewSource> {
        let packages = self
            .0
            .client
            .packages()
            .await
            .unwrap_or_else(|e| PackagesDto {
                generation: 0,
                packages: Vec::new(),
                diagnostics: vec![e.to_string()],
            });
        *lock(&self.0.shape) = shape(&packages);
        Arc::new(RemoteViews::new(&self.0, packages))
    }

    /// Whether the packages' tabs or keys differ from what [`Remote::source`] last saw.
    pub async fn changed(&self) -> bool {
        match self.0.client.packages().await {
            Ok(p) => shape(&p) != *lock(&self.0.shape),
            Err(_) => false,
        }
    }

    /// Reads the projects and focus groups, as an event. Says nothing when the daemon does
    /// not answer: what is known stays.
    async fn read_projects(&self) {
        let client = &self.0.client;
        let projects = client.get::<Vec<ProjectDto>>(routes::PROJECTS);
        let (projects, groups) = tokio::join!(projects, client.focus_groups());
        if let (Ok(projects), Ok(groups)) = (projects, groups) {
            let _ = self.0.events.send(ViewEvent::Projects {
                projects: projects.into_iter().map(|p| p.name).collect(),
                groups,
            });
        }
    }

    /// Reads what to say of the daemon, as an event. Says nothing when it does not answer, as
    /// it does not a phone.
    async fn read_standing(&self) {
        if let Ok(status) = self.0.client.get::<StatusDto>(routes::STATUS).await {
            let _ = self.0.events.send(ViewEvent::Standing((&status).into()));
        }
    }

    /// Asks the daemon to change a focus group, without waiting: the groups as they are then
    /// arrive as an event, or why it failed.
    pub fn change_group(&self, change: GroupChange) {
        let me = self.clone();
        tokio::spawn(async move {
            let client = &me.0.client;
            let done = match change {
                GroupChange::Save { name, projects } => {
                    let req = PutFocusGroupReq {
                        projects: Some(projects),
                        rename_to: None,
                    };
                    client.put_focus_group(&name, &req).await
                }
                GroupChange::Rename { name, to } => {
                    let req = PutFocusGroupReq {
                        projects: None,
                        rename_to: Some(to),
                    };
                    client.put_focus_group(&name, &req).await
                }
                GroupChange::Delete { name } => client.delete_focus_group(&name).await,
            };
            match done {
                Ok(_) => me.read_projects().await,
                Err(e) => {
                    let _ = me.0.events.send(ViewEvent::GroupFailed(e.body().message));
                }
            }
        });
    }

    /// Passes the daemon's notices on as events until the daemon stops or the frontend is
    /// gone. Run it once per daemon connection.
    pub async fn follow(self) {
        let Ok(mut notices) = self.0.client.package_events().await else {
            return;
        };
        // Whatever changed while nobody listened.
        if self.0.events.send(ViewEvent::Changed).is_err() {
            return;
        }
        tokio::join!(self.read_projects(), self.read_standing());
        while let Some(Ok(notice)) = notices.next().await {
            let event = match notice {
                PackageNotice::Invalidate { tab } => ViewEvent::Invalidate(TabId::from(tab)),
                PackageNotice::Open {
                    tab, command, args, ..
                } => ViewEvent::Open {
                    tab: TabId::from(tab),
                    command,
                    args,
                },
                PackageNotice::Changed { .. } => {
                    self.0.components.reset();
                    ViewEvent::Changed
                }
                PackageNotice::Projects => {
                    self.read_projects().await;
                    continue;
                }
                PackageNotice::Status => {
                    self.read_standing().await;
                    continue;
                }
                PackageNotice::Other => continue,
            };
            if self.0.events.send(event).is_err() {
                return;
            }
        }
    }
}

#[derive(Debug)]
struct RemoteViews {
    views: BTreeMap<String, Arc<RemoteView>>,
    diagnostics: Vec<String>,
}

impl RemoteViews {
    fn new(inner: &Arc<Inner>, packages: PackagesDto) -> Self {
        let mut views = BTreeMap::new();
        for p in &packages.packages {
            if matches!(p.state, PackageState::Disabled) {
                continue;
            }
            for tab in p.tabs.keys() {
                views.insert(tab.clone(), Arc::new(RemoteView::new(inner, p, tab)));
            }
        }
        Self {
            views,
            diagnostics: packages.diagnostics,
        }
    }
}

impl ViewSource for RemoteViews {
    fn view(&self, tab: &TabId, _surface: &Surface) -> Option<Arc<dyn View>> {
        self.views.get(&tab.0).map(|v| v.clone() as Arc<dyn View>)
    }

    fn diagnostics(&self) -> Vec<vett_protocol::Diagnostic> {
        self.diagnostics
            .iter()
            .map(|message| vett_protocol::Diagnostic {
                source: "packages".into(),
                package: None,
                file: None,
                line: None,
                message: message.clone(),
                severity: vett_protocol::Severity::Error,
            })
            .collect()
    }
}

/// A drawing and what it was drawn for.
type Drawing = (String, Result<Json, PrimError>);

#[derive(Debug, Default)]
struct Render {
    last: Option<Drawing>,
    in_flight: bool,
}

#[derive(Debug)]
struct RemoteView {
    inner: Arc<Inner>,
    name: String,
    tab: String,
    keys: BTreeMap<String, KeyText>,
    /// The keys in effect on this tab, and what they run.
    bindings: Vec<BindingDto>,
    /// Action to how many rows it takes (`none`, `one`, `many`, `any`).
    arity: HashMap<String, String>,
    render: Arc<Mutex<Render>>,
    /// Commands still being answered.
    /// `true`: the frontend was told that it runs.
    busy: Arc<Mutex<HashMap<String, bool>>>,
}

impl RemoteView {
    fn new(inner: &Arc<Inner>, package: &PackageDto, tab: &str) -> Self {
        let bindings = package.bindings.get(tab).cloned().unwrap_or_default();
        let mut keys = BTreeMap::new();
        for b in &bindings {
            // What a key says is its most particular binding's.
            let best = best_binding(&bindings, &b.key, |_| true);
            if let Some(best) = best {
                keys.insert(b.key.clone(), key_text(best));
            }
        }
        let arity = package
            .tabs
            .get(tab)
            .and_then(|spec| spec["actions"].as_object())
            .map(|actions| {
                actions
                    .iter()
                    .map(|(name, a)| (name.clone(), a["rows"].as_str().unwrap_or("one").into()))
                    .collect()
            })
            .unwrap_or_default();
        Self {
            inner: inner.clone(),
            name: format!("{}/{tab}", package.name),
            tab: tab.to_owned(),
            keys,
            bindings,
            arity,
            render: Arc::default(),
            busy: Arc::default(),
        }
    }

    fn context(&self, input: &ViewInput<'_>) -> ViewContext {
        let mut state = match input.state {
            Json::Object(m) => m.clone(),
            _ => Map::new(),
        };
        state.insert("forms".into(), input.forms.clone());
        let state = Json::Object(state);
        let mut model = input.model.to_json();
        model["state"] = state.clone();
        model["forms"] = input.forms.clone();
        ViewContext {
            tab: self.tab.clone(),
            surface: sdk_surface(&self.inner.surface),
            size: *lock(&self.inner.size),
            model,
            state,
        }
    }

    fn epoch(&self) -> (u64, u64) {
        let epochs = lock(&self.inner.epochs);
        (epochs.0, epochs.1.get(&self.tab).copied().unwrap_or(0))
    }

    /// Sends `request` and waits [`COMMAND_GRACE`] for the effects.
    async fn effects(
        self: Arc<Self>,
        request: Request,
        key: Option<String>,
    ) -> Result<Json, PrimError> {
        let marker = request.title();
        if !self.begin(&marker, false) {
            return Ok(json!({ "notify": still_working(&marker) }));
        }
        let named = request.is_command();
        let (tx, mut rx) = oneshot::channel();
        let me = self.clone();
        let title = marker.clone();
        tokio::spawn(async move {
            let answer = me.clone().answer(request).await;
            me.end(&marker);
            if let Err(late) = tx.send(answer) {
                me.deliver(key, late);
            }
        });
        let answer = match tokio::time::timeout(COMMAND_GRACE, &mut rx).await {
            Ok(Ok(a)) => Some(a),
            Ok(Err(_)) => Some(Err(PrimError::internal("the request was dropped"))),
            Err(_) => {
                rx.close();
                rx.try_recv().ok()
            }
        };
        if answer.is_none() && named {
            self.announce(&title);
        }
        answer.unwrap_or(Ok(Json::Null))
    }

    /// Marks `title` as running; `false`: it already is. `told`: says so at once.
    fn begin(&self, title: &str, told: bool) -> bool {
        let mut busy = lock(&self.busy);
        if busy.contains_key(title) {
            return false;
        }
        busy.insert(title.to_owned(), told);
        if told {
            self.running(title, true);
        }
        true
    }

    /// Says that `title` runs, unless it ended meanwhile.
    fn announce(&self, title: &str) {
        // Sent under the lock, so that the end cannot overtake it.
        if let Some(told) = lock(&self.busy).get_mut(title)
            && !std::mem::replace(told, true)
        {
            self.running(title, true);
        }
    }

    fn end(&self, title: &str) {
        if lock(&self.busy).remove(title) == Some(true) {
            self.running(title, false);
        }
    }

    fn running(&self, title: &str, on: bool) {
        let title = title.to_owned();
        let _ = self.inner.events.send(ViewEvent::Running { title, on });
    }

    /// Passes a late answer on to the frontend.
    fn deliver(&self, key: Option<String>, answer: Result<Json, PrimError>) {
        let tab = TabId::from(self.tab.clone());
        let event = match answer {
            Ok(Json::Null) => return,
            Ok(out) => ViewEvent::Effects { tab, key, out },
            Err(e) => ViewEvent::Failed {
                tab,
                message: e.message.to_string(),
            },
        };
        let _ = self.inner.events.send(event);
    }

    /// The effects `request` produced. A `needs_confirmation` outcome asks the person
    /// (as an event) and produces none.
    /// Boxed: confirming asks again from inside the answer.
    fn answer(
        self: Arc<Self>,
        request: Request,
    ) -> Pin<Box<dyn Future<Output = Result<Json, PrimError>> + Send>> {
        Box::pin(self.ask(request))
    }

    async fn ask(self: Arc<Self>, request: Request) -> Result<Json, PrimError> {
        let client = &self.inner.client;
        let outcome = match &request {
            Request::Act(r) => client.package_act(r).await,
            Request::Command(r) => client.package_command(r).await,
            Request::Result(r) => client.package_action_result(r).await,
        };
        match outcome.map_err(|e| client_error(&e))? {
            PackageOutcomeDto::Done { result, .. } => {
                // Another tab's action: go there and run it.
                if let Some(open) = result.get("$open") {
                    let _ = self.inner.events.send(ViewEvent::Open {
                        tab: TabId::from(open["tab"].as_str().unwrap_or_default().to_owned()),
                        command: open["command"].as_str().map(str::to_owned),
                        args: open["args"].clone(),
                    });
                    return Ok(Json::Null);
                }
                Ok(fill_rows(&self.arity, request.view(), result))
            }
            PackageOutcomeDto::NeedsConfirmation { effects, params } => {
                // What a command was given shows too.
                let params = match &request {
                    Request::Command(r) if params.is_null() => r.args.clone(),
                    _ => params,
                };
                let me = self.clone();
                let title = request.title();
                let running = title.clone();
                let confirm = Box::new(move || {
                    let request = request.confirmed();
                    if !me.begin(&running, true) {
                        me.deliver(None, Ok(json!({ "notify": still_working(&running) })));
                        return;
                    }
                    tokio::spawn(async move {
                        let answer = me.clone().answer(request).await;
                        me.end(&running);
                        me.deliver(None, answer);
                    });
                });
                let _ = self.inner.events.send(ViewEvent::Confirm(Confirmation {
                    tab: TabId::from(self.tab.clone()),
                    title,
                    effects,
                    params,
                    confirm,
                }));
                Ok(Json::Null)
            }
        }
    }
}

enum Request {
    Act(PackageActReq),
    Command(PackageCommandReq),
    Result(PackageActionResultReq),
}

fn still_working(title: &str) -> String {
    format!("{title}: still working")
}

impl Request {
    /// Whether its title names something the person ran.
    fn is_command(&self) -> bool {
        matches!(self, Request::Act(_) | Request::Command(_))
    }

    fn view(&self) -> &ViewContext {
        match self {
            Request::Act(r) => &r.view,
            Request::Command(r) => &r.view,
            Request::Result(r) => &r.view,
        }
    }

    fn title(&self) -> String {
        match self {
            Request::Act(r) => r.action.clone(),
            Request::Command(r) => r.command.clone(),
            Request::Result(r) => format!(
                "result of {}",
                r.result["action"].as_str().unwrap_or("an action")
            ),
        }
    }

    fn confirmed(mut self) -> Self {
        match &mut self {
            Request::Act(r) => r.confirmed = true,
            Request::Command(r) => r.confirmed = true,
            Request::Result(r) => r.confirmed = true,
        }
        self
    }
}

/// Of the bindings of `key` that `applies` allows, the most particular: the open detail
/// pane's, then the row's, then the tab's, then a global one.
fn best_binding<'a>(
    bindings: &'a [BindingDto],
    key: &str,
    applies: impl Fn(&BindingDto) -> bool,
) -> Option<&'a BindingDto> {
    bindings
        .iter()
        .filter(|b| b.key == key && applies(b))
        .min_by_key(|b| match b.context.as_str() {
            "detail" => 0,
            "global" => 3,
            _ if b.row => 1,
            _ => 2,
        })
}

fn key_text(b: &BindingDto) -> KeyText {
    KeyText {
        help: Some(b.help.clone()),
        short: Some(b.short.clone()),
        scope: if b.item { Scope::Item } else { Scope::Package },
        from: b.from.clone(),
        on_click: b.on_click && b.from.is_none(),
    }
}

/// Rows for an action effect naming none, from the model as it was when asked, so a late
/// answer cannot act on whatever is highlighted by then.
fn fill_rows(arity: &HashMap<String, String>, view: &ViewContext, mut out: Json) -> Json {
    let Some(action) = out.get("action").and_then(Json::as_str) else {
        return out;
    };
    if out.get("rows").is_some_and(|r| !r.is_null()) {
        return out;
    }
    let arity = arity.get(action).map_or("one", String::as_str);
    let rows = if arity == "none" {
        Vec::new()
    } else {
        action_rows(&view.model)
    };
    out["rows"] = json!(rows);
    out
}

/// The selection in display order, else the highlighted row.
fn action_rows(model: &Json) -> Vec<String> {
    let selected: Vec<&str> = model["selected"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Json::as_str)
        .collect();
    if selected.is_empty() {
        return model["focused"]["id"]
            .as_str()
            .map(str::to_owned)
            .into_iter()
            .collect();
    }
    let mut out: Vec<String> = model["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| r["id"].as_str())
        .filter(|id| selected.contains(id))
        .map(str::to_owned)
        .collect();
    for id in selected {
        if !out.iter().any(|o| o == id) {
            out.push(id.to_owned());
        }
    }
    out
}

fn client_error(e: &vett_client::ClientError) -> PrimError {
    let body = e.body();
    let kind = match body.code {
        vett_api::ErrorCode::NotFound => ErrKind::NotFound,
        vett_api::ErrorCode::DaemonUnavailable | vett_api::ErrorCode::Unavailable => {
            ErrKind::Unavailable
        }
        _ => ErrKind::External,
    };
    PrimError::new(kind, body.message)
}

impl View for RemoteView {
    fn name(&self) -> &str {
        &self.name
    }

    fn keys(&self) -> &BTreeMap<String, KeyText> {
        &self.keys
    }

    fn render<'a>(&'a self, input: ViewInput<'a>) -> ViewFuture<'a> {
        let view = self.context(&input);
        let key = format!(
            "{:?}{}",
            self.epoch(),
            serde_json::to_string(&view).unwrap_or_default()
        );
        let grace = self.inner.render_grace;
        let arity = self.arity.clone();
        let fill = Arc::new(move |view: &ViewContext, out| fill_rows(&arity, view, out));
        self.inner.components.page(&self.tab, &key, &view, fill);
        Box::pin(async move {
            let (stale, rx) = {
                let mut render = lock(&self.render);
                match &render.last {
                    Some((k, tree)) if *k == key => return tree.clone(),
                    _ => {}
                }
                let stale = render.last.as_ref().map(|(_, tree)| tree.clone());
                let rx = (!render.in_flight).then(|| {
                    render.in_flight = true;
                    let (tx, rx) = oneshot::channel();
                    let client = self.inner.client.clone();
                    let events = self.inner.events.clone();
                    let cache = self.render.clone();
                    let tab = TabId::from(self.tab.clone());
                    tokio::spawn(async move {
                        let tree = match client.package_render(&view).await {
                            Ok(tree) => Ok(tree),
                            // No view of its own: the default table.
                            Err(e) if e.body().code == vett_api::ErrorCode::NotFound => {
                                Ok(json!({ "type": "table" }))
                            }
                            Err(e) => Err(client_error(&e)),
                        };
                        {
                            let mut cache = lock(&cache);
                            cache.last = Some((key, tree.clone()));
                            cache.in_flight = false;
                        }
                        if tx.send(tree).is_err() {
                            let _ = events.send(ViewEvent::Redraw(tab));
                        }
                    });
                    rx
                });
                (stale, rx)
            };
            let fresh = match rx {
                Some(mut rx) => {
                    if let Ok(tree) = tokio::time::timeout(grace, &mut rx).await {
                        tree.ok()
                    } else {
                        rx.close();
                        rx.try_recv().ok()
                    }
                }
                None => None,
            };
            fresh
                .or(stale)
                .unwrap_or_else(|| Ok(json!({ "type": "empty", "text": LOADING })))
        })
    }

    fn key<'a>(&'a self, key: &'a str, input: ViewInput<'a>) -> ViewFuture<'a> {
        let detail = input.state["detail"] == json!(true);
        let focused = input.model.to_json()["focused"].is_object();
        let chosen = best_binding(&self.bindings, key, |b| match b.context.as_str() {
            "detail" => detail,
            _ => !b.row || focused,
        })
        // A row's key with no row: the package says what is missing.
        .or_else(|| best_binding(&self.bindings, key, |b| b.context != "detail"));
        let Some(b) = chosen else {
            return Box::pin(std::future::ready(Ok(json!({ "pass": true }))));
        };
        let request = Request::Act(PackageActReq {
            action: b.action.clone(),
            context: b.context.clone(),
            params: b.params.clone(),
            view: self.context(&input),
            confirmed: false,
        });
        Box::pin(self.cloned().effects(request, Some(key.to_owned())))
    }

    fn command<'a>(&'a self, name: &'a str, args: Json, input: ViewInput<'a>) -> ViewFuture<'a> {
        self.send_command(name.to_owned(), args, &input, None)
    }

    fn on_result<'a>(&'a self, input: ViewInput<'a>, result: &'a Json) -> ViewFuture<'a> {
        let request = Request::Result(PackageActionResultReq {
            view: self.context(&input),
            result: result.clone(),
            confirmed: false,
        });
        Box::pin(self.cloned().effects(request, None))
    }
}

impl RemoteView {
    /// A handle for a spawned request, sharing the drawing cache and busy commands.
    fn cloned(&self) -> Arc<Self> {
        Arc::new(Self {
            inner: self.inner.clone(),
            name: self.name.clone(),
            tab: self.tab.clone(),
            keys: BTreeMap::new(),
            bindings: Vec::new(),
            arity: self.arity.clone(),
            render: self.render.clone(),
            busy: self.busy.clone(),
        })
    }

    fn send_command<'a>(
        &self,
        command: String,
        args: Json,
        input: &ViewInput<'_>,
        key: Option<String>,
    ) -> ViewFuture<'a> {
        let request = Request::Command(PackageCommandReq {
            command,
            args,
            view: self.context(input),
            confirmed: false,
        });
        Box::pin(self.cloned().effects(request, key))
    }
}
