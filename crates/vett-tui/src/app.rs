//! The pure application state and its transition function [`update`].
//!
//! Nothing here does I/O: input, time and daemon results arrive as [`Msg`]s, and everything
//! the app wants done is returned as [`Effect`]s for the [runtime](crate::runtime).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;
use vett_api::{
    BuildDto, EventDto, ListDto, MilestoneDto, PullRequestDto, ReviewDraftDto, ReviewDto,
    ReviewPrRef, ReviewRequestDto, StatusDto, TaskDto, WarningDto,
};

use crate::effect::{Effect, ItemRef};
use crate::msg::{Connection, Done, Loaded, Msg, Resource};
use crate::refresh::Refresh;
use crate::views::{
    self, author, builds, item_edit, launch, milestones, new_task, prs, review_start, reviews,
    settings, tasks, worktrees,
};
use crate::widgets::{
    ChecklistPicker, ConfirmDialog, FilterKey, Hit, HitMap, Hover, LogPane, Nav, Notice, PaneId,
    Picker, Scroll,
};

/// Events kept for the dashboard (newest first).
pub const EVENT_HISTORY: usize = 50;
const INFO_TTL: Duration = Duration::from_secs(6);
const ERROR_TTL: Duration = Duration::from_secs(20);
/// Two clicks on the same row within this time are a double click.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewId {
    Dashboard,
    Reviews,
    Prs,
    Builds,
    Tasks,
    Milestones,
    Worktrees,
    Settings,
}

impl ViewId {
    /// In tab order; tab `n` (key `n`) is `ALL[n - 1]`.
    pub const ALL: [ViewId; 8] = [
        Self::Dashboard,
        Self::Reviews,
        Self::Prs,
        Self::Builds,
        Self::Tasks,
        Self::Milestones,
        Self::Worktrees,
        Self::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Dashboard => "Dashboard",
            Self::Reviews => "Reviews",
            Self::Prs => "PRs",
            Self::Builds => "Builds",
            Self::Tasks => "Tasks",
            Self::Milestones => "Milestones",
            Self::Worktrees => "Worktrees",
            Self::Settings => "Settings",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
    }

    /// The view of number key `c` (`'1'..='8'`).
    pub fn from_digit(c: char) -> Option<Self> {
        let n = c.to_digit(10)? as usize;
        Self::ALL.get(n.checked_sub(1)?).copied()
    }

    #[must_use]
    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    #[must_use]
    pub fn prev(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }
}

/// Everything fetched from the daemon; `None` until first loaded.
#[derive(Debug, Clone, Default)]
pub struct Data {
    pub status: Option<StatusDto>,
    /// Queued and running builds plus recent finished ones, newest first.
    pub builds: Option<Vec<BuildDto>>,
    /// Recent review runs (any state), newest first.
    pub reviews: Option<Vec<ReviewDto>>,
    pub tasks: Option<Vec<TaskDto>>,
    pub my_prs: Option<ListDto<PullRequestDto>>,
    pub review_requests: Option<ListDto<ReviewRequestDto>>,
    pub milestones: Option<ListDto<MilestoneDto>>,
    /// GitHub Projects boards and their table views.
    pub project_views: Option<ListDto<vett_api::BoardViewsDto>>,
    /// Agent cost today and over the last 7 days.
    pub costs: Option<vett_api::CostSummaryDto>,
    /// Every worktree and its agents.
    pub worktrees: Option<vett_api::WorktreeMapDto>,
}

impl Data {
    fn store(&mut self, loaded: Loaded) {
        match loaded {
            Loaded::Status(v) => self.status = Some(v),
            Loaded::Builds(v) => self.builds = Some(v),
            Loaded::Reviews(v) => self.reviews = Some(v),
            Loaded::Tasks(v) => self.tasks = Some(v),
            Loaded::Costs(v) => self.costs = Some(v),
            Loaded::MyPrs(v) => self.my_prs = Some(v),
            Loaded::ReviewRequests(v) => self.review_requests = Some(v),
            Loaded::Milestones(v) => self.milestones = Some(v),
            Loaded::ProjectViews(v) => self.project_views = Some(v),
            Loaded::Worktrees(v) => self.worktrees = Some(v),
        }
    }
}

/// Something the user confirmed in a dialog or chose in a picker. [`perform`] turns it into
/// effects (or another modal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    CancelBuild {
        id: String,
    },
    /// Queue the build again (same command, directory, task, priority and target).
    RerunBuild {
        id: String,
    },
    /// Start reviews of `prs` (one bulk call) at `effort`; `model`, `priority` and `agents`
    /// (`None`: the defaults) are kept by a retry.
    StartReviews {
        prs: Vec<ReviewPrRef>,
        effort: Option<String>,
        model: Option<String>,
        priority: Option<String>,
        /// The profile, persona and context (`model` and `effort` unset).
        selection: vett_api::SelectionRequestDto,
        /// How many agents each review may split a diff too large for one among.
        agents: Option<u32>,
    },
    CancelReview {
        id: String,
    },
    /// Send the start the daily cost cap refused again, past the cap.
    ForceStartReviews,
    /// Use this guide (`None`: no guide) for `project` in the start being planned, then ask
    /// whether to remember it.
    ChooseGuide {
        project: String,
        path: Option<String>,
    },
    /// Remember `choice` for `project`, then go on with the start being planned.
    RememberGuide {
        project: String,
        choice: vett_api::GuideChoiceDto,
    },
    /// Go on with the start being planned (the next guide picker, or the start).
    ContinueStart,
    /// Post `expected`, the draft the confirm dialog showed.
    PostReview {
        id: String,
        allow_stale: bool,
        expected: ReviewDraftDto,
    },
    /// Post several reviews, each expecting the stored draft the confirm dialog showed.
    PostReviews {
        items: Vec<crate::effect::BulkPostItem>,
        allow_stale: bool,
    },
    /// Close the draft editor, dropping unsaved changes.
    DiscardDraft,
    /// Close the draft editor and discard the review's draft (nothing is posted); with
    /// `delete`, the run is removed from the list too, else it stays as cancelled.
    DiscardReviewDraft {
        id: String,
        delete: bool,
    },
    /// Remove these ended review runs from the list.
    DeleteReviews {
        ids: Vec<String>,
    },
    /// Ask before moving `item` into `milestone` (`None`: out of its milestone).
    ConfirmMilestone {
        item: ItemRef,
        milestone: Option<String>,
    },
    /// Move `item` into `milestone` on GitHub (confirmed).
    SetMilestone {
        item: ItemRef,
        milestone: Option<String>,
    },
    /// Add and remove labels of `item` on GitHub (confirmed).
    EditLabels {
        item: ItemRef,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// Open the launch form of `task` with `prompt` prefilled.
    LaunchTask {
        task: Box<TaskDto>,
        prompt: String,
    },
    /// Open the new task form as given (prefilled).
    OpenNewTask(Box<new_task::NewTaskForm>),
    /// Show the settings of this scope.
    SettingsScope(settings::ScopeRef),
    /// Set a setting (a choice picked).
    SetSetting {
        project: Option<String>,
        key: String,
        value: serde_json::Value,
    },
    /// Open these pull requests in the browser.
    OpenUrls(Vec<String>),
    /// Open claude (no prompt) in the worktree `path` of `project`.
    LaunchPlain {
        path: String,
        project: String,
    },
    /// Remove the idle worktrees the dry run listed.
    /// The worktrees the user confirmed removing.
    PruneWorktrees(Vec<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)] // one modal at a time
pub enum Modal {
    /// Any key closes it; the wheel scrolls it.
    Help(Scroll),
    /// `y` performs `on_yes`; `n` performs `on_no`, if any (esc and q only close); the
    /// dialog's second key, if any, performs `on_alt`.
    Confirm {
        dialog: ConfirmDialog,
        on_yes: Action,
        on_no: Option<Action>,
        on_alt: Option<Box<Action>>,
    },
    /// `enter` performs `actions[chosen]` (one action per option).
    Picker {
        picker: Picker,
        actions: Vec<Action>,
    },
    /// Must be acknowledged with `enter`/`esc`.
    Notice(Notice),
    /// Check the labels `item` should have; `enter` asks to apply the difference.
    LabelPicker {
        item: ItemRef,
        picker: ChecklistPicker,
    },
    /// The launch form of a task (`l` in Tasks).
    Launch(Box<launch::LaunchForm>),
    /// The review start dialog (`s` in Reviews).
    ReviewStart(Box<crate::views::review_start::ReviewStartForm>),
    /// The new task form (`n` in Tasks).
    NewTask(new_task::NewTaskForm),
    /// A pull request or issue being written (`p` in Tasks, `I`, `i` in a review draft).
    Author(Box<author::AuthorForm>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusMessage {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

#[derive(Debug)]
pub struct App {
    pub view: ViewId,
    pub data: Data,
    pub prs: prs::PrsState,
    pub builds: builds::BuildsState,
    pub tasks: tasks::TasksState,
    pub worktrees: worktrees::WorktreesState,
    pub reviews: reviews::ReviewsState,
    pub milestones: milestones::MilestonesState,
    pub settings: settings::SettingsState,
    pub modal: Option<Modal>,
    pub status: Option<StatusMessage>,
    pub connection: Connection,
    /// Daemon events seen, newest first (at most [`EVENT_HISTORY`]).
    pub events: VecDeque<EventDto>,
    pub refresh: Refresh,
    /// Monotonic time of the last tick (for scheduling).
    pub now: Instant,
    /// Wall-clock time of the last tick (for ages).
    pub wall: jiff::Timestamp,
    pub quit: bool,
    /// What the last frame drew where (written by [`ui::draw`](crate::ui::draw)).
    pub hits: HitMap,
    /// Where the mouse pointer last was (`None`: unknown, or it left the terminal). The row
    /// drawn there is hovered.
    pub pointer: Option<Position>,
    /// The last row clicked and when, to tell a double click.
    pub last_click: Option<(PaneId, usize, Instant)>,
    /// The status line said the board Status is unavailable; not repeated until a list
    /// loads with it again.
    pub board_warned: bool,
    /// The last author form's session (answers for older forms are dropped).
    pub author_seq: u64,
}

impl App {
    pub fn new(now: Instant, wall: jiff::Timestamp) -> Self {
        Self {
            view: ViewId::Dashboard,
            data: Data::default(),
            prs: prs::PrsState::default(),
            builds: builds::BuildsState::default(),
            tasks: tasks::TasksState::default(),
            worktrees: worktrees::WorktreesState::default(),
            reviews: reviews::ReviewsState::default(),
            milestones: milestones::MilestonesState::default(),
            settings: settings::SettingsState::default(),
            modal: None,
            status: None,
            connection: Connection::Connecting,
            events: VecDeque::new(),
            refresh: Refresh::default(),
            now,
            wall,
            quit: false,
            hits: HitMap::default(),
            pointer: None,
            last_click: None,
            board_warned: false,
            author_seq: 0,
        }
    }

    /// The first fetches (and the global settings, which the whole TUI reads).
    pub fn init(&mut self) -> Vec<Effect> {
        let mut effects = settings::ensure(self, None);
        effects.extend(poll(self));
        effects
    }

    pub fn info(&mut self, text: impl Into<String>) {
        self.status = Some(StatusMessage {
            text: text.into(),
            error: false,
            at: self.now,
        });
    }

    /// A list arrived with these warnings: a board Status failure is said once in the status
    /// line (the rows show their GitHub state instead). `fetched` (some row has a board
    /// Status) shows the fetch works again, so a later failure is said again.
    pub fn note_board_warnings(&mut self, warnings: &[WarningDto], fetched: bool) {
        let Some(w) = warnings.iter().find(|w| w.board) else {
            if fetched {
                self.board_warned = false;
            }
            return;
        };
        if !self.board_warned {
            self.board_warned = true;
            let hint = w
                .hint
                .as_deref()
                .map_or(String::new(), |h| format!(" ({h})"));
            self.info(format!(
                "⚠ {}: {}; showing the GitHub state{hint}",
                w.repo, w.message
            ));
        }
    }

    pub fn error(&mut self, text: impl Into<String>) {
        self.status = Some(StatusMessage {
            text: text.into(),
            error: true,
            at: self.now,
        });
    }

    /// Opens a confirm dialog that performs `on_yes` on `y`.
    pub fn confirm(&mut self, dialog: ConfirmDialog, on_yes: Action) {
        self.modal = Some(Modal::Confirm {
            dialog,
            on_yes,
            on_no: None,
            on_alt: None,
        });
    }

    /// Like [`Self::confirm`], and the dialog's second key performs `on_alt`.
    pub fn confirm_alt(&mut self, dialog: ConfirmDialog, on_yes: Action, on_alt: Action) {
        self.modal = Some(Modal::Confirm {
            dialog,
            on_yes,
            on_no: None,
            on_alt: Some(Box::new(on_alt)),
        });
    }

    /// Like [`Self::confirm`], and `n` performs `on_no`.
    pub fn confirm_or(&mut self, dialog: ConfirmDialog, on_yes: Action, on_no: Action) {
        self.modal = Some(Modal::Confirm {
            dialog,
            on_yes,
            on_no: Some(on_no),
            on_alt: None,
        });
    }

    /// Opens a picker; choosing option `i` performs `actions[i]`.
    pub fn pick(&mut self, picker: Picker, actions: Vec<Action>) {
        debug_assert_eq!(picker.options.len(), actions.len());
        self.modal = Some(Modal::Picker { picker, actions });
    }

    /// The row or modal option under the pointer in the last frame.
    pub fn hovered(&self) -> Option<Hover> {
        let p = self.pointer?;
        self.hits.hover(p.x, p.y)
    }

    /// Fetch `resources` now (those not already in flight).
    pub fn request(&mut self, resources: &[Resource]) -> Vec<Effect> {
        resources
            .iter()
            .filter(|r| self.refresh.request(**r, self.now))
            .map(|r| Effect::Fetch(*r))
            .collect()
    }
}

/// Applies `msg` to `app` and returns what the runtime should do next.
pub fn update(app: &mut App, msg: Msg) -> Vec<Effect> {
    let mut effects = handle(app, msg);
    views::remember(app);
    if !app.quit {
        effects.extend(poll(app));
    }
    effects
}

/// [`update`], and whether the screen may have changed. The terminal reports every pointer
/// move; one that stays on the same row (or off the rows) and starts nothing changes nothing
/// drawn, so the runtime skips the redraw.
pub fn step(app: &mut App, msg: Msg) -> (Vec<Effect>, bool) {
    let moved = matches!(
        &msg,
        Msg::Mouse { event, .. }
            if matches!(event.kind, MouseEventKind::Moved | MouseEventKind::Drag(_))
    );
    let before = app.hovered();
    let effects = update(app, msg);
    let redraw = !moved || !effects.is_empty() || app.hovered() != before;
    (effects, redraw)
}

/// The event stream connected or dropped.
fn on_connection(app: &mut App, connection: Connection) {
    let was_down = matches!(app.connection, Connection::Disconnected { .. });
    if connection == Connection::Connected && was_down {
        // Events were missed while disconnected.
        for r in Resource::ALL {
            app.refresh.mark_dirty(r);
        }
        app.info("daemon reconnected");
    }
    app.connection = connection;
}

fn handle(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::Key(key) => on_key(app, key),
        Msg::Mouse { event, at } => on_mouse(app, event, at),
        Msg::FocusLost => {
            app.pointer = None;
            Vec::new()
        }
        Msg::Tick { now, wall } => {
            app.now = now;
            app.wall = wall;
            expire_status(app);
            Vec::new()
        }
        Msg::Event(event) => on_event(app, event),
        Msg::Connection(connection) => {
            on_connection(app, connection);
            Vec::new()
        }
        Msg::Loaded(loaded) => {
            let resource = loaded.resource();
            app.refresh.done(resource);
            note_board(app, &loaded);
            app.data.store(loaded);
            views::on_loaded(app, resource);
            Vec::new()
        }
        Msg::FetchFailed { resource, error } => {
            app.refresh.done(resource);
            app.error(format!("cannot load {}: {error}", resource.label()));
            Vec::new()
        }
        Msg::BuildLog { id, chunk } => {
            builds::on_log(app, &id, &chunk);
            Vec::new()
        }
        Msg::BuildLogFailed { id, error } => {
            builds::on_log_failed(app, &id, error);
            Vec::new()
        }
        Msg::Done(done) => on_done(app, done),
        msg @ (Msg::MilestoneItems { .. }
        | Msg::ViewItems { .. }
        | Msg::MilestoneChoices { .. }
        | Msg::LabelChoices { .. }) => handle_forge(app, msg),
        msg @ (Msg::ReviewLog { .. } | Msg::ReviewLogFailed { .. }) => {
            reviews::on_log_msg(app, msg);
            Vec::new()
        }
        Msg::DraftSaveFailed { id, error } => {
            reviews::on_save_failed(app, &id, &error);
            Vec::new()
        }
        Msg::ReviewGuides { results } => reviews::on_guides(app, results),
        Msg::BaseSuggested { project, result } => {
            new_task::on_suggested(app, project.as_deref(), result)
        }
        Msg::ReviewsStartFailed { error } => {
            reviews::on_start_failed(app, &error);
            Vec::new()
        }
        Msg::ReviewPostFailed {
            id,
            allow_stale,
            expected,
            error,
        } => reviews::on_post_failed(app, &id, allow_stale, expected, &error),
        msg @ (Msg::BulkPostProgress { .. } | Msg::BulkPostFinished { .. }) => {
            reviews::on_bulk_msg(app, msg)
        }
        msg @ (Msg::Files { .. }
        | Msg::LaunchPlan { .. }
        | Msg::Selection { .. }
        | Msg::SelectionResolved { .. }
        | Msg::Settings { .. }
        | Msg::SettingSaved { .. }
        | Msg::Projects(_)) => handle_settings(app, msg),
        Msg::Failed { what, error } => {
            app.error(format!("{what}: {}", crate::msg::describe(&error)));
            Vec::new()
        }
        Msg::Resumed { tag, result } => match result {
            Ok(()) => views::on_resumed(app, &tag),
            Err(e) => {
                app.error(e);
                Vec::new()
            }
        },
        Msg::WorktreesPruned { dry_run, result } => worktrees::on_pruned(app, dry_run, result),
        Msg::Author { session, reply } => author::on_reply(app, session, reply),
        Msg::Edited { target, result } => match result {
            Ok(text) => views::on_edited(app, &target, &text),
            Err(e) => {
                app.error(e);
                Vec::new()
            }
        },
    }
}

/// File listings and the settings effects' answers.
fn handle_settings(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::LaunchPlan {
            task_id,
            seq,
            result,
        } => {
            launch::on_plan(app, &task_id, seq, result);
            Vec::new()
        }
        Msg::Selection { project, result } => {
            launch::on_catalog(app, &project, &result);
            review_start::on_catalog(app, &project, result);
            Vec::new()
        }
        Msg::SelectionResolved { seq, result } => {
            review_start::on_resolved(app, seq, result);
            Vec::new()
        }
        Msg::Files { worktree, entries } => {
            settings::on_files(app, &worktree, entries.clone());
            review_start::on_files(app, &worktree, entries.clone());
            launch::on_files(app, &worktree, entries);
            Vec::new()
        }
        Msg::Settings { project, result } => settings::on_settings(app, project.as_deref(), result),
        Msg::SettingSaved {
            project,
            reset,
            result,
        } => settings::on_saved(app, project.as_deref(), reset, result),
        Msg::Projects(result) => settings::on_projects(app, result),
        _ => Vec::new(),
    }
}

/// Results of mutating effects.
fn on_done(app: &mut App, done: Done) -> Vec<Effect> {
    match done {
        Done::BuildCancelled(build) => {
            app.info(format!(
                "cancelling build {} ({})",
                build.short_id, build.command
            ));
            app.request(&[Resource::Builds, Resource::Status])
        }
        Done::BuildQueued(build) => {
            app.info(format!(
                "queued build {} ({}) on {}",
                build.short_id, build.command, build.target
            ));
            app.request(&[Resource::Builds, Resource::Status])
        }
        Done::ItemUpdated(update) => item_edit::on_updated(app, &update),
        Done::Launched {
            slug,
            terminal,
            warning,
        } => {
            match warning {
                Some(w) => app.error(format!(
                    "opened claude for {slug} in {terminal}, but the daemon did not record it: {w}"
                )),
                None => app.info(format!(
                    "opened claude for {slug} in a new {terminal} window"
                )),
            }
            Vec::new()
        }
        Done::TaskCreated {
            task,
            launch,
            prompt,
        } => new_task::on_created(app, &task, launch, prompt),
        Done::ShellOpened { path, terminal } => {
            app.info(format!("opened a {terminal} window in {path}"));
            Vec::new()
        }
        Done::TaskUpdated(task) => {
            app.info(format!("{} is now {}", task.slug, task.priority));
            app.request(&[Resource::Tasks])
        }
        other => reviews::on_done(app, other),
    }
}

fn on_event(app: &mut App, event: EventDto) -> Vec<Effect> {
    for r in Resource::affected_by(&event.kind) {
        app.refresh.mark_dirty(*r);
    }
    if event.kind.starts_with("forge.") {
        milestones::mark_items_stale(app);
    }
    // A pull request too large for one agent asks at once, whatever the view, whether to
    // review it with more.
    let too_large = event.kind == "review.failed" && event.payload.get("too_large").is_some();
    app.events.push_front(event);
    app.events.truncate(EVENT_HISTORY);
    if too_large {
        app.request(&[Resource::Reviews])
    } else {
        Vec::new()
    }
}

/// Answers to the milestone and label effects.
fn handle_forge(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::MilestoneItems {
            repo,
            number,
            result,
        } => {
            milestones::on_items(app, &repo, number, result);
            Vec::new()
        }
        Msg::ViewItems {
            repo,
            board,
            view,
            result,
        } => {
            crate::views::project_views::on_items(app, &repo, board, view, result);
            Vec::new()
        }
        Msg::MilestoneChoices { item, result } => {
            item_edit::on_milestone_choices(app, &item, result)
        }
        Msg::LabelChoices { item, result } => item_edit::on_label_choices(app, item, result),
        _ => Vec::new(),
    }
}

/// Scheduled fetches and view polling (e.g. a log tail); runs after every message.
fn poll(app: &mut App) -> Vec<Effect> {
    reviews::prompt_too_large(app);
    let mut effects: Vec<Effect> = app
        .refresh
        .due(app.now, views::shown(app.view))
        .into_iter()
        .map(Effect::Fetch)
        .collect();
    effects.extend(views::poll(app));
    effects
}

/// A board Status failure in a loaded PR list is said in the status line.
fn note_board(app: &mut App, loaded: &Loaded) {
    match loaded {
        Loaded::MyPrs(l) => {
            let fetched = l.items.iter().any(|p| p.board_status.is_some());
            app.note_board_warnings(&l.warnings, fetched);
        }
        Loaded::ReviewRequests(l) => {
            let fetched = l.items.iter().any(|r| r.board_status.is_some());
            app.note_board_warnings(&l.warnings, fetched);
        }
        _ => {}
    }
}

fn expire_status(app: &mut App) {
    if let Some(s) = &app.status {
        let ttl = if s.error { ERROR_TTL } else { INFO_TTL };
        if app.now.saturating_duration_since(s.at) >= ttl {
            app.status = None;
        }
    }
}

fn on_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.quit = true;
        return Vec::new();
    }
    if app.modal.is_some() {
        return modal_key(app, key);
    }
    // An open filter input takes every key (q, j and digits type) but ctrl-c.
    if let Some(filter) = views::filter_mut(app).filter(|f| f.is_editing()) {
        if filter.key(key) == FilterKey::Changed {
            views::refollow(app);
        }
        return Vec::new();
    }
    if key.code == KeyCode::Char('/')
        && let Some(filter) = views::filter_mut(app)
    {
        filter.open();
        return Vec::new();
    }
    if let Some(effects) = views::on_key(app, key) {
        return effects;
    }
    if let Some(nav) = nav_of(key) {
        views::nav(app, nav);
        return Vec::new();
    }
    match key.code {
        KeyCode::Char('q') => app.quit = true,
        KeyCode::Char('?') => app.modal = Some(Modal::Help(Scroll::default())),
        KeyCode::Char('r') => {
            let mut wanted = views::shown(app.view).to_vec();
            wanted.push(Resource::Status);
            let effects = app.request(&wanted);
            app.info("refreshing…");
            return effects;
        }
        KeyCode::Char(c @ '1'..='9') => {
            if let Some(view) = ViewId::from_digit(c) {
                app.view = view;
            }
        }
        KeyCode::Tab => app.view = app.view.next(),
        KeyCode::BackTab => app.view = app.view.prev(),
        _ => {}
    }
    Vec::new()
}

/// The movement a key means in a list, if any.
pub fn nav_of(key: KeyEvent) -> Option<Nav> {
    Some(match key.code {
        KeyCode::Char('j') | KeyCode::Down => Nav::Down,
        KeyCode::Char('k') | KeyCode::Up => Nav::Up,
        KeyCode::Char('g') | KeyCode::Home => Nav::Top,
        KeyCode::Char('G') | KeyCode::End => Nav::Bottom,
        KeyCode::PageUp => Nav::PageUp,
        KeyCode::PageDown => Nav::PageDown,
        _ => return None,
    })
}

fn modal_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    let Some(modal) = app.modal.take() else {
        return Vec::new();
    };
    match modal {
        Modal::Help(_) => Vec::new(),
        Modal::Confirm {
            dialog,
            on_yes,
            on_no,
            on_alt,
        } => match key.code {
            KeyCode::Char(c) if dialog.confirms(c) => perform(app, on_yes),
            KeyCode::Char(c) if dialog.alt_confirms(c) && on_alt.is_some() => {
                on_alt.map(|a| perform(app, *a)).unwrap_or_default()
            }
            KeyCode::Char('n' | 'N') => on_no.map(|a| perform(app, a)).unwrap_or_default(),
            KeyCode::Char('q') | KeyCode::Esc => {
                // Cancelling a guide question cancels the review start it belongs to.
                if on_no == Some(Action::ContinueStart) {
                    app.reviews.plan = None;
                }
                Vec::new()
            }
            _ => {
                let mut dialog = dialog;
                if let Some(nav) = nav_of(key) {
                    dialog.scroll.nav(nav);
                }
                app.modal = Some(Modal::Confirm {
                    dialog,
                    on_yes,
                    on_no,
                    on_alt,
                });
                Vec::new()
            }
        },
        Modal::Picker {
            mut picker,
            mut actions,
        } => match key.code {
            KeyCode::Enter => match picker.chosen() {
                Some(i) if i < actions.len() => perform(app, actions.swap_remove(i)),
                _ => Vec::new(),
            },
            KeyCode::Esc | KeyCode::Char('q') => {
                if actions
                    .iter()
                    .any(|a| matches!(a, Action::ChooseGuide { .. }))
                {
                    app.reviews.plan = None;
                }
                Vec::new()
            }
            _ => {
                if let Some(nav) = nav_of(key) {
                    picker.nav(nav);
                }
                app.modal = Some(Modal::Picker { picker, actions });
                Vec::new()
            }
        },
        Modal::LabelPicker { item, picker } => item_edit::label_picker_key(app, item, picker, key),
        Modal::Launch(form) => launch::key(app, form, key),
        Modal::ReviewStart(form) => review_start::key(app, form, key),
        Modal::NewTask(form) => new_task::key(app, form, key),
        Modal::Author(form) => author::key(app, form, key),
        Modal::Notice(mut notice) => {
            if !matches!(key.code, KeyCode::Enter | KeyCode::Esc) {
                if let Some(nav) = nav_of(key) {
                    notice.scroll.nav(nav);
                }
                app.modal = Some(Modal::Notice(notice));
            }
            Vec::new()
        }
    }
}

fn press(app: &mut App, code: KeyCode) -> Vec<Effect> {
    on_key(app, KeyEvent::new(code, KeyModifiers::NONE))
}

/// A click maps to the row, tab or button drawn in the last frame ([`App::hits`]). It only
/// selects, focuses or presses the key a button shows; anything that changes GitHub or the
/// daemon still asks first, exactly as with the keyboard. Every event also tells where the
/// pointer is, for the hover; a move does nothing else.
fn on_mouse(app: &mut App, event: MouseEvent, at: Instant) -> Vec<Effect> {
    app.pointer = Some(Position::new(event.column, event.row));
    let hit = app.hits.at(event.column, event.row);
    let modal_hit = matches!(hit, Some(Hit::Button(_) | Hit::Option(_) | Hit::Modal));
    // While a modal is up only the modal counts (a click outside it does nothing); a
    // modal hit from a frame without the modal is stale.
    let hit = if app.modal.is_some() == modal_hit {
        hit
    } else {
        None
    };
    match event.kind {
        MouseEventKind::Down(MouseButton::Left) => click(app, hit, at),
        MouseEventKind::ScrollUp => {
            wheel(app, hit, Nav::Up);
            Vec::new()
        }
        MouseEventKind::ScrollDown => {
            wheel(app, hit, Nav::Down);
            Vec::new()
        }
        _ => Vec::new(),
    }
}

fn click(app: &mut App, hit: Option<Hit>, at: Instant) -> Vec<Effect> {
    let Some(hit) = hit else {
        return Vec::new();
    };
    // A click leaves an open filter input (keeping the filter), like enter.
    if let Some(filter) = views::filter_mut(app) {
        filter.close();
    }
    let double = |app: &App, pane, index| {
        app.last_click.is_some_and(|(p, i, t)| {
            p == pane && i == index && at.saturating_duration_since(t) <= DOUBLE_CLICK
        })
    };
    match hit {
        Hit::Button(code) => press(app, code),
        Hit::Option(i) if matches!(app.modal, Some(Modal::NewTask(_))) => {
            new_task::click_option(app, i)
        }
        Hit::Option(i) => {
            match app.modal.as_mut() {
                Some(Modal::Picker { picker, .. }) => picker.set_cursor(i),
                Some(Modal::LabelPicker { picker, .. }) => picker.click(i),
                Some(Modal::Launch(form)) => launch::click_option(form, i),
                Some(Modal::ReviewStart(form)) => review_start::click_option(form, i),
                _ => {}
            }
            Vec::new()
        }
        Hit::Modal | Hit::Log(_) => Vec::new(),
        Hit::Tab(i) => {
            if let Some(view) = ViewId::ALL.get(i) {
                app.view = *view;
            }
            Vec::new()
        }
        Hit::Pane(pane) => {
            views::focus(app, pane);
            Vec::new()
        }
        Hit::Row {
            pane,
            index,
            checkbox,
        } => {
            views::select(app, pane, index);
            if checkbox {
                app.last_click = None;
                return press(app, KeyCode::Char(' '));
            }
            if double(app, pane, index) {
                app.last_click = None;
                return press(app, KeyCode::Enter);
            }
            app.last_click = Some((pane, index, at));
            Vec::new()
        }
    }
}

/// The wheel scrolls what is under the pointer: a list's cursor, a log, or the open modal.
fn wheel(app: &mut App, hit: Option<Hit>, nav: Nav) {
    let up = nav == Nav::Up;
    match hit {
        Some(Hit::Row { pane, .. } | Hit::Pane(pane)) => views::pane_nav(app, pane, nav),
        Some(Hit::Log(LogPane::Build)) => {
            if let Some(log) = app.builds.log.as_mut() {
                log.wheel(up);
            }
        }
        Some(Hit::Log(LogPane::Review)) => {
            if let Some(log) = app.reviews.log.as_mut() {
                log.wheel(up);
            }
        }
        Some(Hit::Button(_) | Hit::Option(_) | Hit::Modal) => match app.modal.as_mut() {
            Some(Modal::Help(scroll)) => scroll.nav(nav),
            Some(Modal::Confirm { dialog, .. }) => dialog.scroll.nav(nav),
            Some(Modal::Notice(notice)) => notice.scroll.nav(nav),
            Some(Modal::Picker { picker, .. }) => picker.nav(nav),
            Some(Modal::LabelPicker { picker, .. }) => picker.nav(nav),
            Some(Modal::Launch(form)) => launch::wheel(form, !up),
            Some(Modal::ReviewStart(form)) => review_start::wheel(form, !up),
            Some(Modal::NewTask(_) | Modal::Author(_)) | None => {}
        },
        Some(Hit::Tab(_)) | None => {}
    }
}

/// Carries out a confirmed or picked [`Action`].
pub fn perform(app: &mut App, action: Action) -> Vec<Effect> {
    match action {
        Action::CancelBuild { id } => {
            app.info("cancelling build…");
            vec![Effect::CancelBuild { id }]
        }
        Action::RerunBuild { id } => {
            app.info("queueing the build again…");
            vec![Effect::RerunBuild { id }]
        }
        Action::StartReviews {
            prs,
            effort,
            model,
            priority,
            selection,
            agents,
        } => {
            let effects = reviews::plan_start(app, prs, effort, model, priority, selection);
            if let Some(plan) = app.reviews.plan.as_mut() {
                plan.agents = agents;
            }
            effects
        }
        Action::ChooseGuide { project, path } => reviews::choose_guide(app, project, path),
        Action::RememberGuide { project, choice } => {
            let mut effects = vec![Effect::RememberGuide { project, choice }];
            effects.extend(reviews::continue_start(app));
            effects
        }
        Action::ContinueStart => reviews::continue_start(app),
        Action::ForceStartReviews => reviews::force_start(app),
        Action::CancelReview { id } => {
            app.info("cancelling review…");
            vec![Effect::CancelReview { id }]
        }
        Action::PostReview {
            id,
            allow_stale,
            expected,
        } => reviews::post(app, id, allow_stale, expected),
        Action::PostReviews { items, allow_stale } => reviews::post_many(app, items, allow_stale),
        Action::DiscardDraft => {
            app.reviews.editor = None;
            app.info("discarded the unsaved changes");
            Vec::new()
        }
        Action::DiscardReviewDraft { id, delete } => {
            app.reviews.editor = None;
            if delete {
                app.info("deleting the review…");
                vec![Effect::DeleteReviews { ids: vec![id] }]
            } else {
                app.info("discarding the draft…");
                vec![Effect::CancelReview { id }]
            }
        }
        Action::DeleteReviews { ids } => {
            app.info(if ids.len() == 1 {
                "deleting the review…".to_string()
            } else {
                format!("deleting {} reviews…", ids.len())
            });
            vec![Effect::DeleteReviews { ids }]
        }
        Action::ConfirmMilestone { item, milestone } => {
            item_edit::confirm_milestone(app, item, milestone)
        }
        Action::SetMilestone { item, milestone } => {
            app.info(format!("setting the milestone of {}…", item.label()));
            vec![Effect::SetMilestone { item, milestone }]
        }
        Action::EditLabels { item, add, remove } => {
            app.info(format!("changing the labels of {}…", item.label()));
            vec![Effect::EditLabels { item, add, remove }]
        }
        Action::LaunchTask { task, prompt } => launch::open_with_prompt(app, &task, prompt),
        Action::OpenNewTask(form) => new_task::show(app, *form),
        Action::SettingsScope(scope) => settings::choose_scope(app, scope),
        Action::SetSetting {
            project,
            key,
            value,
        } => vec![Effect::SetSetting {
            project,
            key,
            value,
        }],
        Action::OpenUrls(urls) => urls.into_iter().map(Effect::OpenUrl).collect(),
        Action::LaunchPlain { path, project } => {
            app.info("opening claude…");
            vec![Effect::LaunchPlain { path, project }]
        }
        Action::PruneWorktrees(paths) => {
            app.info("removing the idle worktrees…");
            vec![Effect::PruneWorktrees {
                dry_run: false,
                only: Some(paths),
            }]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::*;

    #[test]
    fn number_keys_and_tab_switch_views() {
        let mut app = app();
        update(&mut app, key('4'));
        assert_eq!(app.view, ViewId::Builds);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(app.view, ViewId::Tasks);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(app.view, ViewId::Milestones);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(app.view, ViewId::Worktrees);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(app.view, ViewId::Settings);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(app.view, ViewId::Dashboard);
        update(&mut app, code(KeyCode::BackTab));
        assert_eq!(app.view, ViewId::Settings);
        update(&mut app, key('9'));
        assert_eq!(app.view, ViewId::Settings);
        update(&mut app, key('7'));
        assert_eq!(app.view, ViewId::Worktrees);
        update(&mut app, key('8'));
        assert_eq!(app.view, ViewId::Settings);
        update(&mut app, key('6'));
        assert_eq!(app.view, ViewId::Milestones);
        update(&mut app, key('2'));
        assert_eq!(app.view, ViewId::Reviews);
    }

    #[test]
    fn q_and_ctrl_c_quit() {
        let mut app = app();
        update(&mut app, key('q'));
        assert!(app.quit);
        let mut app = app_with_modal();
        update(&mut app, ctrl('c'));
        assert!(app.quit);
    }

    fn app_with_modal() -> App {
        let mut app = app();
        update(&mut app, key('?'));
        assert!(matches!(app.modal, Some(Modal::Help(_))));
        app
    }

    #[test]
    fn help_closes_on_any_key_and_swallows_it() {
        let mut app = app_with_modal();
        update(&mut app, key('q'));
        assert!(!app.quit);
        assert_eq!(app.modal, None);
    }

    #[test]
    fn init_fetches_local_data_but_not_github() {
        let mut app = app_fresh();
        let fx = app.init();
        for r in [
            Resource::Status,
            Resource::Builds,
            Resource::Reviews,
            Resource::Tasks,
        ] {
            assert!(fx.contains(&Effect::Fetch(r)), "{r:?}");
        }
        assert!(!fx.contains(&Effect::Fetch(Resource::MyPrs)));
    }

    #[test]
    fn switching_to_prs_fetches_github_data_once() {
        let mut app = app();
        let fx = update(&mut app, key('3'));
        assert!(fx.contains(&Effect::Fetch(Resource::MyPrs)));
        assert!(fx.contains(&Effect::Fetch(Resource::ReviewRequests)));
        assert_eq!(update(&mut app, key('3')), vec![]);
    }

    #[test]
    fn r_refetches_the_views_resources() {
        let mut app = app();
        update(&mut app, key('4'));
        let fx = update(&mut app, key('r'));
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)), "{fx:?}");
        assert!(fx.contains(&Effect::Fetch(Resource::Status)));
        // Still in flight: a second `r` waits for the answer, then refetches.
        assert!(!update(&mut app, key('r')).contains(&Effect::Fetch(Resource::Builds)));
        let fx = update(&mut app, Msg::Loaded(Loaded::Builds(vec![])));
        assert!(fx.is_empty(), "gap not over yet: {fx:?}");
        let fx = tick(&mut app, Duration::from_secs(2));
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)));
    }

    #[test]
    fn events_mark_affected_resources_for_refetch() {
        let mut app = app();
        assert_eq!(tick(&mut app, Duration::from_secs(2)), vec![]);
        let fx = update(&mut app, Msg::Event(event(7, "build.started")));
        assert_eq!(app.events.front().map(|e| e.seq), Some(7));
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)), "{fx:?}");
        assert!(fx.contains(&Effect::Fetch(Resource::Status)));
        // A burst right after is coalesced until the gap has passed.
        assert_eq!(
            update(&mut app, Msg::Event(event(8, "build.succeeded"))),
            vec![]
        );
        update(&mut app, Msg::Loaded(Loaded::Builds(vec![])));
        assert_eq!(tick(&mut app, Duration::from_millis(100)), vec![]);
        let fx = tick(&mut app, Duration::from_secs(1));
        assert!(fx.contains(&Effect::Fetch(Resource::Builds)), "{fx:?}");
        assert!(!fx.contains(&Effect::Fetch(Resource::Tasks)));
    }

    #[test]
    fn reconnect_refetches_everything() {
        let mut app = app();
        update(
            &mut app,
            Msg::Connection(Connection::Disconnected {
                reason: "gone".into(),
            }),
        );
        update(&mut app, Msg::Connection(Connection::Connected));
        let fx = tick(&mut app, Duration::from_secs(2));
        assert!(fx.contains(&Effect::Fetch(Resource::Tasks)));
        assert_eq!(app.connection, Connection::Connected);
    }

    #[test]
    fn fetch_errors_show_in_the_status_line_and_expire() {
        let mut app = app();
        update(
            &mut app,
            Msg::FetchFailed {
                resource: Resource::Tasks,
                error: "boom".into(),
            },
        );
        let status = app.status.clone().unwrap();
        assert!(status.error);
        assert!(status.text.contains("boom"));
        tick(&mut app, ERROR_TTL);
        assert_eq!(app.status, None);
    }

    #[test]
    fn picker_performs_the_chosen_action() {
        let mut app = app();
        app.pick(
            Picker::new("pick", vec!["a".into(), "b".into()]),
            vec![
                Action::CancelBuild { id: "a".into() },
                Action::CancelBuild { id: "b".into() },
            ],
        );
        update(&mut app, key('j'));
        let fx = update(&mut app, code(KeyCode::Enter));
        assert!(fx.contains(&Effect::CancelBuild { id: "b".into() }));
        assert_eq!(app.modal, None);
    }

    #[test]
    fn edited_and_resumed_errors_are_reported() {
        let mut app = app();
        update(
            &mut app,
            Msg::Edited {
                target: crate::effect::EditTarget::ReviewSummary {
                    review_id: "x".into(),
                    session: 0,
                },
                result: Err("editor exited with 1".into()),
            },
        );
        assert!(app.status.as_ref().unwrap().text.contains("editor"));
    }
}
