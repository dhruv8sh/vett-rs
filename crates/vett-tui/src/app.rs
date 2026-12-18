//! The pure application state and its transition function [`update`].
//!
//! Nothing here does I/O: input, time and daemon results arrive as [`Msg`]s, and everything
//! the app wants done is returned as [`Effect`]s for the [runtime](crate::runtime).

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;
use vett_api::flow::{TabConfigFile, TabSpec};
use vett_api::trace::{TraceKind, TraceSource};
use vett_api::{
    BuildDto, EventDto, ListDto, MilestoneDto, ProjectDto, PullRequestDto, ReviewDraftDto,
    ReviewDto, ReviewPrRef, ReviewRequestDto, StatusDto, StreamFrameDto, TaskDto, WarningDto,
};
use vett_client::TraceTap;

use crate::effect::{Effect, ItemRef};
use crate::msg::{Connection, Done, Loaded, Msg, Resource};
use crate::refresh::Refresh;
use crate::tabs::chord::{
    clear_tab_digit_hint, flush_expired_tab_digit, handle_pending_tab_digit, press_tab_digit,
};
use crate::tabs::tab_query_picker_key;
use crate::views::{
    self, author, builds, dashboard, graph, item_edit, launch, milestones, new_task, prs,
    review_start, reviews, settings, tasks, worktrees,
};
use crate::widgets::{
    ChecklistItem, ChecklistPicker, ConfirmDialog, FilterKey, Hit, HitMap, Hover, LogPane, Nav,
    Notice, PaneId, Picker, Scroll,
};

/// Events kept for the dashboard (newest first).
pub const EVENT_HISTORY: usize = 50;
const INFO_TTL: Duration = Duration::from_secs(6);
const ERROR_TTL: Duration = Duration::from_secs(20);
/// Two clicks on the same row within this time are a double click.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);
/// How long to wait for a second digit (e.g. `1` -> `0` for tab 10) when >9 tabs exist.
pub const TAB_CHORD_DELAY: Duration = Duration::from_millis(450);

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
    Graph,
}

impl ViewId {
    /// In tab order; tab `n` (key `n`) is `ALL[n - 1]`.
    pub const ALL: [ViewId; 9] = [
        Self::Dashboard,
        Self::Reviews,
        Self::Prs,
        Self::Builds,
        Self::Tasks,
        Self::Milestones,
        Self::Worktrees,
        Self::Settings,
        Self::Graph,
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
            Self::Graph => "Graph",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|v| *v == self).unwrap_or(0)
    }

    /// The view of number key `c` (`'1'..='9'`).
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
    pub projects: Option<Vec<ProjectDto>>,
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
    /// The disk each worktree uses.
    pub worktree_sizes: Option<ListDto<vett_api::DiskUsageDto>>,
    /// The filtered issue dependency graph (the Graph tab).
    pub issue_graph: Option<vett_api::IssueGraphDto>,
    /// Worktrees (by path) whose slow git state has not arrived yet.
    pub worktree_pending: std::collections::HashSet<String>,
}

impl Data {
    /// Takes the rows of a quick worktree map, keeping the slow git state each row already
    /// had; rows without one are pending until the full map arrives.
    fn merge_quick_worktrees(&mut self, mut quick: vett_api::WorktreeMapDto) {
        if !quick.quick {
            // A full map (an older daemon ignores `quick`): nothing to fill in.
            self.worktree_pending.clear();
            self.worktrees = Some(quick);
            return;
        }
        let previous = self.worktrees.take();
        let mut pending = std::collections::HashSet::new();
        for row in &mut quick.items {
            let known = previous
                .as_ref()
                .and_then(|p| p.items.iter().find(|r| r.path == row.path))
                .filter(|_| !self.worktree_pending.contains(&row.path));
            match known {
                Some(old) => {
                    row.dirty = old.dirty;
                    row.unpushed = old.unpushed;
                    row.suggestion.clone_from(&old.suggestion);
                    row.suggestion_reason.clone_from(&old.suggestion_reason);
                    if row.pr_number.is_none() {
                        row.pr_number = old.pr_number;
                    }
                }
                None => {
                    pending.insert(row.path.clone());
                }
            }
        }
        quick.quick = false;
        self.worktree_pending = pending;
        self.worktrees = Some(quick);
    }

    fn store(&mut self, loaded: Loaded) {
        match loaded {
            Loaded::Status(v) => self.status = Some(v),
            Loaded::Projects(v) => self.projects = Some(v),
            Loaded::Builds(v) => self.builds = Some(v),
            Loaded::Reviews(v) => self.reviews = Some(v),
            Loaded::Tasks(v) => self.tasks = Some(v),
            Loaded::Costs(v) => self.costs = Some(v),
            Loaded::MyPrs(v) => self.my_prs = Some(v),
            Loaded::ReviewRequests(v) => self.review_requests = Some(v),
            Loaded::Milestones(v) => self.milestones = Some(v),
            Loaded::ProjectViews(v) => self.project_views = Some(v),
            Loaded::Worktrees(v) => self.merge_quick_worktrees(v),
            Loaded::WorktreeStates(v) => {
                self.worktree_pending.clear();
                self.worktrees = Some(v);
            }
            Loaded::WorktreeSizes(v) => self.worktree_sizes = Some(v),
            Loaded::IssueGraph(v) => self.issue_graph = Some(v),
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
    /// Make issue `item` a sub-issue of `parent` (`None`: of none) on GitHub (confirmed).
    SetParent {
        item: ItemRef,
        parent: Option<u64>,
    },
    /// Add and remove blockers of issue `item` on GitHub (confirmed).
    EditBlockers {
        item: ItemRef,
        add: Vec<u64>,
        remove: Vec<u64>,
    },
    /// Open the parent prompt (`P`) of `item`.
    PickParent(ItemRef),
    /// Open the blockers prompt (`B`) of `item`.
    PickBlockers(ItemRef),
    /// A Graph tab action (its blockers).
    Graph(graph::GraphAction),
    /// Add and remove labels of `item` on GitHub (confirmed).
    EditLabels {
        item: ItemRef,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// Ask before creating milestone `title` in `repo`.
    ConfirmCreateMilestone {
        repo: String,
        title: String,
    },
    /// Open the milestone title / due date / description dialog.
    MilestoneForm(milestones::MilestoneForm),
    /// Plan rolling `from` into `to` (dry run), then ask; `close`: close `from` after.
    PlanRoll {
        repo: String,
        from: String,
        to: String,
        close: bool,
    },
    /// Ask before closing `milestone`, leaving its open items where they are.
    ConfirmCloseMilestone {
        repo: String,
        milestone: String,
        open: u64,
    },
    /// Send this milestone change (confirmed).
    Milestone(Box<Effect>),
    /// Open the launch form of `task` with `prompt` prefilled.
    LaunchTask {
        task: Box<TaskDto>,
        prompt: String,
    },
    /// Open the new task form as given (prefilled).
    OpenNewTask(Box<new_task::NewTaskForm>),
    /// Start a review for a specific PR (`project_id`, `repo`, `number`).
    StartPrReview(Option<String>, String, u64),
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
    /// Open a terminal shell in the worktree `path` of `project`.
    OpenShell {
        path: String,
        project: String,
    },
    /// Open VS Code at `path` of `project`.
    OpenVscode {
        path: String,
        project: String,
    },
    /// Ask to delete a task and remove its worktree (`x` in Tasks).
    ConfirmDeleteTask(Box<TaskDto>),
    /// Delete a task (confirmed).
    DeleteTask {
        id: String,
        slug: String,
        remove_worktree: bool,
        force: bool,
        delete_branch: bool,
    },
    /// Abandon a task and optionally remove its worktree (confirmed).
    AbandonTask {
        id: String,
        slug: String,
        remove_worktree: bool,
        force: bool,
    },
    /// Launch a worktree row (asking if an agent already runs).
    LaunchWorktree(Box<vett_api::WorktreeRowDto>),
    /// Ask to remove one specific worktree (`x` in Worktrees).
    ConfirmRemoveWorktree(Box<vett_api::WorktreeRowDto>),
    /// Remove one specific worktree (confirmed).
    RemoveWorktree {
        path: String,
        force: bool,
        suggested: bool,
        delete_branch: bool,
    },
    /// Remove the idle worktrees the dry run listed.
    /// The worktrees the user confirmed removing.
    PruneWorktrees(Vec<String>),
    /// Remove the suggested worktrees the dry run listed.
    PruneSuggested {
        paths: Vec<String>,
        delete_branch: bool,
    },
    /// Ask to cancel review run `id` (from inspect popup).
    ConfirmCancelReview(String),
    /// Ask to delete ended review run `id` (from inspect popup).
    ConfirmDeleteReview(String),
    /// Ask to retry failed/cancelled review run `id` (from inspect popup).
    ConfirmRetryReview(String),
    /// Toggle the review run log pane (from inspect popup).
    ToggleReviewLog,
    /// Ask to cancel active build `id` (from inspect popup).
    ConfirmCancelBuild(String),
    /// Ask to run build `id` again (from inspect popup).
    ConfirmRerunBuild(String),
    /// Focus or unfocus project `id` (from Dashboard inspect popup).
    ToggleProjectFocus(String),
    /// Launch or create a task for an issue (from Milestone / View inspect popup).
    LaunchIssue {
        repo: String,
        issue: Box<vett_api::ForgeItemDto>,
    },
    /// Open the milestone picker for `item` (from Milestone / View inspect popup).
    PickMilestone(ItemRef),
    /// Open the label picker for `item` (from Milestone / View inspect popup).
    PickLabels(ItemRef),
    /// Open the edit modal for custom tab `id`.
    EditCustomTab(String),
    /// Ask to remove saved custom tab `id` from `tabs.json`.
    ConfirmDeleteCustomTab(String),
    /// Remove custom tab `id` from `tabs.json`.
    DeleteCustomTab(String),
    /// Switch active tab to `id` (from the `0` tab switcher).
    SwitchTab(String),
    /// Execute a workflow menu action (`W`).
    Workflow(crate::workflows::WorkflowAction),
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
        extras: Vec<(char, Action)>,
    },
    /// `enter` performs `actions[chosen]` (one action per option).
    Picker {
        picker: Picker,
        actions: Vec<Action>,
    },
    /// Must be acknowledged with `enter`/`esc`.
    Notice(Notice),
    /// A milestone's title, due date and description being typed (`n`, `e` in Milestones).
    Input {
        dialog: crate::widgets::InputDialog,
        form: milestones::MilestoneForm,
    },
    /// An issue's parent or blockers being typed (`P`, `B`); `enter` asks to apply them.
    LinkInput {
        dialog: crate::widgets::InputDialog,
        item: ItemRef,
        link: item_edit::Link,
    },
    /// Check the labels `item` should have; `enter` asks to apply the difference.
    LabelPicker {
        item: ItemRef,
        picker: ChecklistPicker,
    },
    /// Toggle 0 or more projects to focus on for this TUI session (empty = all).
    FocusProjects(ChecklistPicker),
    /// The launch form of a task (`l` in Tasks).
    Launch(Box<launch::LaunchForm>),
    /// The review start dialog (`s` in Reviews).
    ReviewStart(Box<crate::views::review_start::ReviewStartForm>),
    /// The new task form (`n` in Tasks).
    NewTask(new_task::NewTaskForm),
    /// A Graph tab question: its GitHub filter, a blocker, or an export file.
    GraphInput {
        dialog: crate::widgets::InputDialog,
        purpose: views::graph::GraphInput,
    },
    /// A pull request or issue being written (`p` in Tasks, `I`, `i` in a review draft).
    Author(Box<author::AuthorForm>),
    /// Capture a diagnostic bug bundle (`!` globally).
    CaptureInput(crate::widgets::InputDialog),
    /// A saved bug bundle: copy / open / browse actions (`!` success, Settings › Bug reports).
    CaptureSaved(crate::captures::SavedDialog),
    /// Interactive condition picker for a custom tab (`T` globally, or `Ctrl+P` inside the form).
    TabQueryPicker {
        base_view: ViewId,
        picker: ChecklistPicker,
        match_any: bool,
        return_to_form: Option<Box<crate::tabs::SaveTabForm>>,
    },
    /// Save or edit a custom tab (`T` / `E` globally).
    SaveTabForm(Box<crate::tabs::SaveTabForm>),
    /// Pick repositories for a custom tab's `Repos` scope (`p` inside [`Modal::SaveTabForm`]).
    TabRepoPicker {
        form: Box<crate::tabs::SaveTabForm>,
        picker: ChecklistPicker,
    },
    /// Workflow paste, import, export, or save-as dialog (`W`).
    WorkflowInput {
        kind: crate::workflows::WorkflowInputKind,
        dialog: crate::widgets::InputDialog,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusMessage {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

/// Tracks per-repository streaming progress for one resource (`MyPrs` or `ReviewRequests`).
#[derive(Debug)]
pub struct StreamMerge<T> {
    pub active_seq: Option<u64>,
    pub seen_repos: HashSet<String>,
    /// True on background/periodic refreshes when rows are already shown, so intermediate
    /// waves stage off-screen instead of shrinking loaded rows (`34 -> 20`).
    pub background: bool,
    pub staged: HashMap<String, (Vec<T>, Vec<WarningDto>)>,
}

impl<T> Default for StreamMerge<T> {
    fn default() -> Self {
        Self {
            active_seq: None,
            seen_repos: HashSet::new(),
            background: false,
            staged: HashMap::new(),
        }
    }
}

/// Where `ui.default_projects` stands this session.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum DefaultFocus {
    /// The global settings have not loaded yet.
    #[default]
    Unread,
    /// Read, waiting for the projects.
    Pending(Vec<String>),
    /// Applied (or empty): not again this session.
    Applied,
}

/// Request parameters derived from the app's current focus and pagination state.
#[derive(Debug, Clone, Default)]
pub struct FetchOptions {
    /// Focused project IDs (`empty` = all projects).
    pub projects: Vec<String>,
    pub prs_limit: u32,
    pub requests_limit: u32,
    pub reviews_limit: u32,
    pub prs_seq: u64,
    pub requests_seq: u64,
    /// The Graph tab's query (its filter, and whether to skip the daemon's cache).
    pub graph: vett_api::IssueGraphParams,
}

impl FetchOptions {
    /// Comma-separated project IDs for query params, when focused on a subset.
    pub fn projects_csv(&self) -> Option<String> {
        (!self.projects.is_empty()).then(|| self.projects.join(","))
    }
}

#[derive(Debug)]
pub struct App {
    pub view: ViewId,
    pub data: Data,
    pub dashboard: dashboard::DashboardState,
    pub prs: prs::PrsState,
    pub builds: builds::BuildsState,
    pub tasks: tasks::TasksState,
    pub worktrees: worktrees::WorktreesState,
    pub reviews: reviews::ReviewsState,
    pub milestones: milestones::MilestonesState,
    pub graph: views::graph::GraphState,
    pub settings: settings::SettingsState,
    pub modal: Option<Modal>,
    pub status: Option<StatusMessage>,
    /// Where the newest bug report of this session was saved (shown in the status line).
    pub last_capture: Option<PathBuf>,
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
    /// Project IDs focused for this TUI session; empty means all registered projects.
    pub focused_projects: Vec<String>,
    /// `ui.default_projects`, applied once when both it and the projects have loaded.
    pub default_focus: DefaultFocus,
    /// Latest stream sequence numbers for `MyPrs` and `ReviewRequests`.
    pub prs_seq: u64,
    pub requests_seq: u64,
    pub prs_stream: StreamMerge<PullRequestDto>,
    pub requests_stream: StreamMerge<ReviewRequestDto>,
    /// User-configured custom tabs and built-in tab customization (`tabs.json`).
    pub tab_config: TabConfigFile,
    /// Active custom tab id (`None` = built-in view `self.view`).
    pub active_tab: Option<String>,
    /// Saved filter state of tabs not currently shown (see `tabs::state::SavedViewState`).
    pub tab_view_state: HashMap<String, crate::tabs::SavedViewState>,
    /// The GUI's per-list query text boxes (live state of the shown tab).
    pub host_queries: HashMap<&'static str, String>,
    /// The selected rule chip of the active custom tab with `rules` (`None`: all matching).
    /// Per tab: saved and restored with the rest of the tab's view state.
    pub active_rule: Option<usize>,
    /// Ephemeral custom tab opened via `--open` / deep link without modifying `tabs.json`.
    pub transient_tab: Option<TabSpec>,
    /// Where `tabs.json` is persisted.
    pub tabs_path: Option<PathBuf>,
    /// Directory storing named workflow profiles (`<config>/workflows`).
    pub workflows_dir: Option<PathBuf>,
    /// Currently active named workflow profile, if any.
    pub active_workflow: Option<String>,
    /// Cached saved-workflow list + Settings › Workflows preview state (owned by `workflows`).
    pub workflows: crate::workflows::WorkflowsState,
    /// Where bug capture bundles are written.
    pub captures_dir: Option<PathBuf>,
    /// Pending numeric tab prefix while waiting for a second digit (e.g. `1` -> `10`/`11`).
    pub tab_digit: Option<(String, Instant)>,
    /// Shared event tap (`Client` HTTP/SSE + TUI/GUI inputs/messages/effects).
    pub trace: Option<TraceTap>,
    /// Recent error strings observed during this session (for script assertions/captures).
    pub script_errors: VecDeque<String>,
    /// Total errors ever reported (the deque above is capped); scripts diff it per step.
    pub script_error_count: u64,
}

impl App {
    pub fn new(now: Instant, wall: jiff::Timestamp) -> Self {
        Self {
            view: ViewId::Dashboard,
            data: Data::default(),
            dashboard: dashboard::DashboardState::default(),
            prs: prs::PrsState::default(),
            builds: builds::BuildsState::default(),
            tasks: tasks::TasksState::default(),
            worktrees: worktrees::WorktreesState::default(),
            reviews: reviews::ReviewsState::default(),
            milestones: milestones::MilestonesState::default(),
            graph: views::graph::GraphState::default(),
            settings: settings::SettingsState::default(),
            modal: None,
            status: None,
            last_capture: None,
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
            focused_projects: Vec::new(),
            default_focus: DefaultFocus::default(),
            prs_seq: 0,
            requests_seq: 0,
            prs_stream: StreamMerge::default(),
            requests_stream: StreamMerge::default(),
            tab_config: TabConfigFile::default(),
            active_tab: None,
            tab_view_state: HashMap::new(),
            host_queries: HashMap::new(),
            active_rule: None,
            transient_tab: None,
            tabs_path: None,
            workflows_dir: None,
            active_workflow: None,
            workflows: crate::workflows::WorkflowsState::default(),
            captures_dir: None,
            tab_digit: None,
            trace: None,
            script_errors: VecDeque::new(),
            script_error_count: 0,
        }
    }

    /// Snapshot of focus and page limits for outbound fetches.
    pub fn fetch_options(&self) -> FetchOptions {
        FetchOptions {
            projects: self.focused_projects.clone(),
            prs_limit: self.prs.page_limit,
            requests_limit: self.prs.page_limit.max(self.reviews.requests_limit),
            reviews_limit: self.reviews.runs_limit,
            prs_seq: self.prs_seq,
            requests_seq: self.requests_seq,
            graph: views::graph::params(&self.graph.query, None).unwrap_or_default(),
        }
    }

    /// Advances stream sequence counters when dispatching a fetch effect and returns
    /// [`Self::fetch_options`].
    pub fn prepare_fetch_for(&mut self, effect: &Effect) -> FetchOptions {
        match effect {
            Effect::Fetch(Resource::MyPrs) => {
                self.prs_seq += 1;
                let has_visible = self.data.my_prs.as_ref().is_some_and(|l| {
                    l.items
                        .iter()
                        .any(|p| self.matches_repo(ViewId::Prs, &p.repo))
                });
                self.prs.mine.streaming = !has_visible;
            }
            Effect::Fetch(Resource::ReviewRequests) => {
                self.requests_seq += 1;
                let has_visible = self.data.review_requests.as_ref().is_some_and(|l| {
                    l.items.iter().any(|r| {
                        self.matches_project_or_repo(ViewId::Reviews, &r.project_id, &r.repo)
                    })
                });
                self.prs.requested.streaming = !has_visible;
            }
            Effect::Fetch(Resource::IssueGraph) => {
                let mut opts = self.fetch_options();
                opts.graph.refresh = std::mem::take(&mut self.graph.force);
                return opts;
            }
            _ => {}
        }
        self.fetch_options()
    }

    /// Updates session-focused project IDs (normalizing "all selected" to empty), keeps
    /// Dashboard checkmarks & cursors in sync, and schedules refetches for affected views.
    pub fn set_focused_projects(&mut self, mut ids: Vec<String>) -> Vec<Effect> {
        if let Some(projects) = &self.data.projects
            && !projects.is_empty()
            && projects.iter().all(|p| ids.iter().any(|id| id == &p.id))
        {
            ids.clear();
        }
        let changed = self.focused_projects != ids;
        self.focused_projects = ids;
        self.dashboard
            .sel
            .set_checked(self.focused_projects.iter().cloned());
        views::refollow(self);
        if self.focused_projects.is_empty() {
            self.info("focused on all projects");
        } else {
            self.info(format!("focused on {}", self.focused_labels().join(", ")));
        }
        if !changed {
            return Vec::new();
        }
        for r in [
            Resource::MyPrs,
            Resource::ReviewRequests,
            Resource::Milestones,
            Resource::Costs,
        ] {
            self.refresh.invalidate(r);
        }
        let shown: Vec<Resource> = views::shown(self.view)
            .iter()
            .copied()
            .filter(|r| r.is_forge())
            .collect();
        let mut fx = self.request(&shown);
        fx.extend(self.request(&[Resource::Costs]));
        fx
    }

    /// Focuses the session on `ui.default_projects` once it and the projects have loaded,
    /// unless a focus was chosen meanwhile. Names that match no project are said.
    pub fn apply_default_focus(&mut self) -> Vec<Effect> {
        let (DefaultFocus::Pending(_), Some(projects)) = (&self.default_focus, &self.data.projects)
        else {
            return Vec::new();
        };
        let DefaultFocus::Pending(names) =
            std::mem::replace(&mut self.default_focus, DefaultFocus::Applied)
        else {
            return Vec::new();
        };
        let mut ids: Vec<String> = Vec::new();
        let mut unknown: Vec<String> = Vec::new();
        for name in names {
            let found = projects.iter().find(|p| {
                [&p.name, &p.id, &p.root].contains(&&name)
                    || (!p.repo.is_empty() && p.repo.eq_ignore_ascii_case(&name))
            });
            match found {
                Some(p) if !ids.contains(&p.id) => ids.push(p.id.clone()),
                Some(_) => {}
                None => unknown.push(name),
            }
        }
        let fx = if self.focused_projects.is_empty() && !ids.is_empty() {
            self.set_focused_projects(ids)
        } else {
            Vec::new()
        };
        if !unknown.is_empty() {
            self.error(format!(
                "ui.default_projects: no project {}",
                unknown.join(", ")
            ));
        }
        fx
    }

    /// The project filter list of `view`: the active custom tab's `projects` when that tab is
    /// based on `view` and sets any, otherwise the session's `focused_projects`. A tab's scope
    /// never leaks to other views (hidden ones compute their rows and cursors too).
    #[must_use]
    pub fn effective_projects(&self, view: ViewId) -> &[String] {
        if let Some(spec) = self.active_tab_spec()
            && crate::tabs::to_view(spec.base_view) == view
            && !spec.projects.is_empty()
        {
            return &spec.projects;
        }
        &self.focused_projects
    }

    fn matches_project_entry(p: &ProjectDto, filter: &str) -> bool {
        p.id == filter
            || p.name.eq_ignore_ascii_case(filter)
            || (!p.repo.is_empty()
                && (p.repo.eq_ignore_ascii_case(filter)
                    || p.repo
                        .rsplit('/')
                        .next()
                        .is_some_and(|short| short.eq_ignore_ascii_case(filter))))
    }

    /// Whether the session (or active custom tab) is narrowed to a subset of projects.
    pub fn is_focused(&self) -> bool {
        !self.effective_projects(self.view).is_empty()
    }

    /// The [`ProjectDto`]s currently focused, in project list order.
    pub fn focused_project_list(&self) -> Vec<&ProjectDto> {
        self.projects_in(self.effective_projects(self.view))
    }

    /// The [`ProjectDto`]s selected by `active`, in project list order.
    fn projects_in(&self, active: &[String]) -> Vec<&ProjectDto> {
        let Some(projects) = &self.data.projects else {
            return Vec::new();
        };
        projects
            .iter()
            .filter(|p| active.iter().any(|f| Self::matches_project_entry(p, f)))
            .collect()
    }

    /// Display labels for the focused projects header bar (`owner/repo`, or project name
    /// when local-only).
    pub fn focused_labels(&self) -> Vec<String> {
        let resolved = self.focused_project_list();
        if resolved.is_empty() {
            return self.effective_projects(self.view).to_vec();
        }
        resolved
            .into_iter()
            .map(|p| {
                if p.repo.is_empty() {
                    p.name.clone()
                } else {
                    p.repo.clone()
                }
            })
            .collect()
    }

    /// Resolves any mix of project IDs, names, or `owner/repo` strings into `(portable_key, label)` pairs
    /// so custom tabs store and display human-readable names rather than raw UUIDs.
    #[must_use]
    pub fn resolve_project_entries(&self, raw: &[String]) -> Vec<(String, String)> {
        let projects = self.data.projects.as_deref().unwrap_or(&[]);
        raw.iter()
            .map(|entry| {
                if let Some(p) = projects
                    .iter()
                    .find(|p| Self::matches_project_entry(p, entry))
                {
                    let label = if p.repo.is_empty() {
                        p.name.clone()
                    } else {
                        p.repo.clone()
                    };
                    (label.clone(), label)
                } else {
                    (entry.clone(), entry.clone())
                }
            })
            .collect()
    }

    /// Maps raw project IDs/selectors to portable `owner/repo` or project-name strings.
    #[must_use]
    pub fn portable_project_names(&self, ids: &[String]) -> Vec<String> {
        self.resolve_project_entries(ids)
            .into_iter()
            .map(|(k, _)| k)
            .collect()
    }

    /// Whether `project_id` is in the focused set (or no focus is set).
    pub fn matches_project_id(&self, view: ViewId, project_id: &str) -> bool {
        self.matches_project_id_in(self.effective_projects(view), project_id)
    }

    pub(crate) fn matches_project_id_in(&self, active: &[String], project_id: &str) -> bool {
        if active.is_empty() {
            return true;
        }
        if active.iter().any(|id| id == project_id) {
            return true;
        }
        self.projects_in(active).iter().any(|p| p.id == project_id)
    }

    /// Whether a project named `name` is in the focused set (or no focus is set).
    pub fn matches_project_name(&self, view: ViewId, name: Option<&str>) -> bool {
        self.matches_project_name_in(self.effective_projects(view), name)
    }

    pub(crate) fn matches_project_name_in(&self, active: &[String], name: Option<&str>) -> bool {
        if active.is_empty() {
            return true;
        }
        name.is_some_and(|n| {
            active.iter().any(|f| f.eq_ignore_ascii_case(n))
                || self.projects_in(active).iter().any(|p| p.name == n)
        })
    }

    /// Whether GitHub repository `repo` belongs to a focused project (or no focus is set).
    pub fn matches_repo(&self, view: ViewId, repo: &str) -> bool {
        self.matches_repo_in(self.effective_projects(view), repo)
    }

    pub(crate) fn matches_repo_in(&self, active: &[String], repo: &str) -> bool {
        if active.is_empty() {
            return true;
        }
        let short = repo.rsplit('/').next().unwrap_or(repo);
        active
            .iter()
            .any(|f| f.eq_ignore_ascii_case(repo) || f.eq_ignore_ascii_case(short))
            || self
                .projects_in(active)
                .iter()
                .any(|p| !p.repo.is_empty() && p.repo == repo)
    }

    /// Matches by known project ID if `project_id` belongs to a registered project in
    /// [`Data::projects`], falling back to `repo` otherwise.
    pub fn matches_project_or_repo(&self, view: ViewId, project_id: &str, repo: &str) -> bool {
        if self.effective_projects(view).is_empty() {
            return true;
        }
        if !project_id.is_empty()
            && self
                .data
                .projects
                .as_ref()
                .is_some_and(|ps| ps.iter().any(|p| p.id == project_id))
        {
            return self.matches_project_id(view, project_id);
        }
        self.matches_repo(view, repo)
    }

    /// Whether an event belongs to a focused project (or no focus is set).
    pub fn matches_event(&self, view: ViewId, e: &EventDto) -> bool {
        if self.effective_projects(view).is_empty() {
            return true;
        }
        if let Some(pid) = e.project.as_deref() {
            return self.matches_project_id(view, pid);
        }
        e.payload
            .get("repo")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|r| self.matches_repo(view, r))
    }

    /// Sets the current filter text (or custom tab query when on a transient tab).
    pub fn apply_query_text(&mut self, q: &str) {
        if let Some(filter) = views::filter_mut(self) {
            filter.set_text(q);
            views::refollow(self);
        }
    }

    #[must_use]
    pub fn current_query_text(&self) -> String {
        if let Some(spec) = self.active_tab_spec()
            && !spec.query.is_empty()
        {
            return spec.query.clone();
        }
        match self.view {
            ViewId::Prs => self.prs.filter.text().to_string(),
            ViewId::Builds => self.builds.filter.text().to_string(),
            ViewId::Tasks => self.tasks.filter.text().to_string(),
            ViewId::Worktrees => self.worktrees.filter.text().to_string(),
            ViewId::Reviews => match self.reviews.focus {
                reviews::Pane::Requests => self.reviews.requests_filter.text().to_string(),
                reviews::Pane::Runs => self.reviews.runs_filter.text().to_string(),
            },
            ViewId::Milestones => self.milestones.filter.text().to_string(),
            ViewId::Settings => self.settings.filter.text().to_string(),
            ViewId::Graph => self.graph.filter.text().to_string(),
            ViewId::Dashboard => String::new(),
        }
    }

    pub fn open_capture_modal(&mut self) {
        let dialog = crate::widgets::InputDialog::new(
            "Capture bug bundle",
            vec![
                crate::widgets::TextField::new("Note (optional)")
                    .with_hint("What went wrong? (Enter saves bundle + trace)"),
            ],
        );
        self.modal = Some(Modal::CaptureInput(dialog));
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
        let msg = text.into();
        if let Some(tap) = &self.trace {
            tap.record(
                TraceSource::Tui,
                TraceKind::Error {
                    area: self.active_tab_label(),
                    message: msg.clone(),
                },
            );
        }
        self.script_error_count += 1;
        self.script_errors.push_back(msg.clone());
        while self.script_errors.len() > 50 {
            self.script_errors.pop_front();
        }
        self.status = Some(StatusMessage {
            text: msg,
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
            extras: Vec::new(),
        });
    }

    /// Like [`Self::confirm`], with extra keyed actions (`ConfirmDialog::with_extra`).
    pub fn confirm_with(
        &mut self,
        dialog: ConfirmDialog,
        on_yes: Action,
        extras: Vec<(char, Action)>,
    ) {
        self.modal = Some(Modal::Confirm {
            dialog,
            on_yes,
            on_no: None,
            on_alt: None,
            extras,
        });
    }

    /// Like [`Self::confirm`], and the dialog's second key performs `on_alt`.
    pub fn confirm_alt(&mut self, dialog: ConfirmDialog, on_yes: Action, on_alt: Action) {
        self.modal = Some(Modal::Confirm {
            dialog,
            on_yes,
            on_no: None,
            on_alt: Some(Box::new(on_alt)),
            extras: Vec::new(),
        });
    }

    /// Like [`Self::confirm`], and `n` performs `on_no`.
    pub fn confirm_or(&mut self, dialog: ConfirmDialog, on_yes: Action, on_no: Action) {
        self.modal = Some(Modal::Confirm {
            dialog,
            on_yes,
            on_no: Some(on_no),
            on_alt: None,
            extras: Vec::new(),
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
    if app.modal.is_some() {
        // A modal that opened mid-chord must not be followed by a stray tab jump.
        app.tab_digit = None;
    }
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
    let before_tab = app.active_tab_label();
    let tap = app.trace.clone();
    let ctx = tap.as_ref().map(|_| crate::capture_input::before(app));
    let traced_msg = tap.as_ref().map(|_| msg.clone());
    let effects = update(app, msg);
    if let (Some(tap), Some(m), Some(ctx)) = (&tap, &traced_msg, &ctx) {
        crate::capture::record_step(tap, app, ctx, &before_tab, m, &effects);
    }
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

fn on_tick(app: &mut App, now: Instant, wall: jiff::Timestamp) {
    app.now = now;
    app.wall = wall;
    expire_status(app);
    if app.modal.is_some() {
        app.tab_digit = None;
    } else {
        flush_expired_tab_digit(app);
    }
}

#[allow(clippy::too_many_lines)] // one arm per message
fn handle(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::Key(key) => on_key(app, key),
        Msg::Mouse { event, at } => on_mouse(app, event, at),
        Msg::Paste(text) => on_paste(app, &text),
        Msg::FocusLost => {
            app.pointer = None;
            Vec::new()
        }
        Msg::Tick { now, wall } => {
            on_tick(app, now, wall);
            Vec::new()
        }
        msg @ (Msg::ClipboardCopied { .. } | Msg::ClipboardPasted(_)) => {
            crate::workflows::on_clipboard(app, msg)
        }
        Msg::Event(event) => on_event(app, event),
        Msg::Connection(connection) => {
            on_connection(app, connection);
            Vec::new()
        }
        Msg::Loaded(loaded) => on_loaded(app, loaded),
        Msg::PrsStream { seq, result } => on_prs_stream(app, seq, result),
        Msg::RequestsStream { seq, result } => on_requests_stream(app, seq, result),
        Msg::FetchFailed { resource, error } => on_fetch_failed(app, resource, &error),
        msg @ (Msg::BuildLog { .. } | Msg::BuildLogFailed { .. }) => handle_build_log(app, msg),
        Msg::Done(done) => on_done(app, done),
        msg @ (Msg::MilestoneItems { .. }
        | Msg::ViewItems { .. }
        | Msg::MilestoneChoices { .. }
        | Msg::LabelChoices { .. }) => handle_forge(app, msg),
        Msg::NextVersions { repo, result } => milestones::on_next_versions(app, &repo, result),
        Msg::RollPlan {
            repo,
            from,
            to,
            close,
            result,
        } => milestones::on_roll_plan(app, repo, from, to, close, result),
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
        Msg::TaskDeleteFailed {
            id,
            slug,
            delete_branch,
            error,
        } => tasks::on_delete_failed(app, id, slug, delete_branch, &error),
        Msg::Resumed { tag, result } => match result {
            Ok(()) => views::on_resumed(app, &tag),
            Err(e) => {
                app.error(e);
                Vec::new()
            }
        },
        Msg::WorktreesPruned {
            dry_run,
            suggested,
            result,
        } => worktrees::on_pruned(app, dry_run, suggested, result),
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

fn on_fetch_failed(app: &mut App, resource: Resource, error: &str) -> Vec<Effect> {
    app.refresh.done(resource);
    if resource == Resource::MyPrs {
        app.prs.mine.streaming = false;
    } else if resource == Resource::ReviewRequests {
        app.prs.requested.streaming = false;
    }
    app.error(format!("cannot load {}: {error}", resource.label()));
    Vec::new()
}

fn on_loaded(app: &mut App, loaded: Loaded) -> Vec<Effect> {
    let resource = loaded.resource();
    app.refresh.done(resource);
    match &loaded {
        Loaded::Projects(projects) => {
            app.focused_projects
                .retain(|id| projects.iter().any(|p| &p.id == id));
            if !projects.is_empty()
                && projects
                    .iter()
                    .all(|p| app.focused_projects.iter().any(|id| id == &p.id))
            {
                app.focused_projects.clear();
            }
            app.dashboard
                .sel
                .set_checked(app.focused_projects.iter().cloned());
            app.settings.projects = Some(projects.clone());
        }
        Loaded::Reviews(runs) => {
            app.reviews.runs_has_more =
                runs.len() >= usize::try_from(app.reviews.runs_limit).unwrap_or(usize::MAX);
        }
        Loaded::MyPrs(list) => {
            app.prs.mine.streaming = false;
            app.prs.mine.has_more =
                list.items.len() >= usize::try_from(app.prs.page_limit).unwrap_or(usize::MAX);
        }
        Loaded::ReviewRequests(list) => {
            app.prs.requested.streaming = false;
            let limit = app.prs.page_limit.max(app.reviews.requests_limit);
            app.prs.requested.has_more =
                list.items.len() >= usize::try_from(limit).unwrap_or(usize::MAX);
        }
        _ => {}
    }
    note_board(app, &loaded);
    app.data.store(loaded);
    views::on_loaded(app, resource);
    if resource == Resource::Projects {
        return app.apply_default_focus();
    }
    Vec::new()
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
        Done::Written(path) => {
            app.info(format!("wrote {path}"));
            Vec::new()
        }
        Done::MilestoneChanged(text) => milestones::on_changed(app, text),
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
            untrusted,
        } => new_task::on_created(app, &task, launch, prompt, untrusted),
        Done::ShellOpened { path, terminal } => {
            app.info(format!("opened a {terminal} window in {path}"));
            Vec::new()
        }
        Done::VscodeOpened { path } => {
            app.info(format!("opened VS Code in {path}"));
            Vec::new()
        }
        Done::TaskUpdated(task) => {
            app.info(format!("{} is now {}", task.slug, task.priority));
            app.request(&[Resource::Tasks])
        }
        Done::TaskAbandoned {
            slug,
            worktree_removed,
        } => {
            if worktree_removed {
                app.info(format!("abandoned {slug} and removed its worktree"));
            } else {
                app.info(format!("abandoned {slug}"));
            }
            app.request(&[
                Resource::Tasks,
                Resource::Worktrees,
                Resource::WorktreeSizes,
            ])
        }
        Done::TaskDeleted {
            slug,
            worktree_removed,
            branch_deleted,
            branch_error,
        } => {
            if let Some(err) = branch_error {
                let wt = if worktree_removed {
                    " (worktree removed)"
                } else {
                    ""
                };
                app.error(format!("deleted {slug}{wt}; branch kept: {err}"));
            } else {
                let extra = match (worktree_removed, branch_deleted) {
                    (true, true) => " (worktree and branch removed)",
                    (true, false) => " (worktree removed)",
                    (false, true) => " (branch deleted)",
                    (false, false) => "",
                };
                app.info(format!("deleted {slug}{extra}"));
            }
            app.request(&[
                Resource::Tasks,
                Resource::Worktrees,
                Resource::WorktreeSizes,
            ])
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

struct StreamTarget<'a, T> {
    resource: Resource,
    now: Instant,
    expected_seq: u64,
    limit: u32,
    list: &'a mut Option<ListDto<T>>,
    merge: &'a mut StreamMerge<T>,
    streaming: &'a mut bool,
    has_more: &'a mut bool,
}

enum StreamOutcome {
    Updated(Vec<WarningDto>, bool),
    Done(Option<(Vec<WarningDto>, bool)>),
    Failed(String),
    Stale,
}

fn has_repo_error(warnings: &[WarningDto]) -> bool {
    warnings.iter().any(|w| !w.board)
}

fn apply_stream_frame<T>(
    target: &mut StreamTarget<'_, T>,
    refresh: &mut Refresh,
    seq: u64,
    result: Result<StreamFrameDto<T>, String>,
    repo_of: impl Fn(&T) -> &str,
    has_board: impl Fn(&T) -> bool,
    mut cmp: impl FnMut(&T, &T) -> std::cmp::Ordering,
) -> StreamOutcome {
    if seq != target.expected_seq {
        return StreamOutcome::Stale;
    }
    match result {
        Ok(StreamFrameDto::Batch {
            repo,
            items,
            warnings,
        }) => {
            if target.merge.active_seq != Some(seq) {
                target.merge.active_seq = Some(seq);
                target.merge.seen_repos.clear();
                target.merge.staged.clear();
                target.merge.background = target.list.as_ref().is_some_and(|l| !l.items.is_empty());
            }
            target.merge.seen_repos.insert(repo.clone());
            if target.merge.background {
                target.merge.staged.insert(repo, (items, warnings));
                return StreamOutcome::Stale;
            }
            let list = target.list.get_or_insert_with(|| ListDto {
                items: Vec::new(),
                warnings: Vec::new(),
            });
            if !(items.is_empty() && has_repo_error(&warnings)) {
                list.items.retain(|item| repo_of(item) != repo);
                list.items.extend(items);
                list.items.sort_by(&mut cmp);
            }
            list.warnings.retain(|w| w.repo != repo);
            list.warnings.extend(warnings);
            let fetched = list.items.iter().any(has_board);
            StreamOutcome::Updated(list.warnings.clone(), fetched)
        }
        Ok(StreamFrameDto::Done { has_more }) => {
            *target.streaming = false;
            refresh.done_at(target.resource, target.now);
            let staged = std::mem::take(&mut target.merge.staged);
            let background = target.merge.background;
            target.merge.background = false;
            let list = target.list.get_or_insert_with(|| ListDto {
                items: Vec::new(),
                warnings: Vec::new(),
            });
            if background {
                for (repo, (items, warnings)) in staged {
                    if !(items.is_empty() && has_repo_error(&warnings)) {
                        list.items.retain(|item| repo_of(item) != repo);
                        list.items.extend(items);
                    }
                    list.warnings.retain(|w| w.repo != repo);
                    list.warnings.extend(warnings);
                }
            }
            if target.merge.active_seq == Some(seq) {
                list.items
                    .retain(|item| target.merge.seen_repos.contains(repo_of(item)));
                list.warnings
                    .retain(|w| target.merge.seen_repos.contains(&w.repo) || w.repo.is_empty());
            } else {
                list.items.clear();
                list.warnings.clear();
            }
            list.items.sort_by(cmp);
            let limit = usize::try_from(target.limit).unwrap_or(usize::MAX);
            let overflow = list.items.len() > limit;
            if overflow {
                list.items.truncate(limit);
            }
            *target.has_more = has_more || overflow;
            let note = if background {
                let fetched = list.items.iter().any(has_board);
                Some((list.warnings.clone(), fetched))
            } else {
                None
            };
            StreamOutcome::Done(note)
        }
        Err(error) => {
            *target.streaming = false;
            target.merge.staged.clear();
            target.merge.background = false;
            refresh.done(target.resource);
            StreamOutcome::Failed(error)
        }
    }
}

fn on_prs_stream(
    app: &mut App,
    seq: u64,
    result: Result<StreamFrameDto<PullRequestDto>, String>,
) -> Vec<Effect> {
    let mut target = StreamTarget {
        resource: Resource::MyPrs,
        now: app.now,
        expected_seq: app.prs_seq,
        limit: app.prs.page_limit,
        list: &mut app.data.my_prs,
        merge: &mut app.prs_stream,
        streaming: &mut app.prs.mine.streaming,
        has_more: &mut app.prs.mine.has_more,
    };
    let outcome = apply_stream_frame(
        &mut target,
        &mut app.refresh,
        seq,
        result,
        |p| &p.repo,
        |p| p.board_status.is_some(),
        |a, b| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.repo.cmp(&b.repo))
                .then_with(|| a.number.cmp(&b.number))
        },
    );
    match outcome {
        StreamOutcome::Updated(warnings, fetched) => {
            app.note_board_warnings(&warnings, fetched);
            views::on_loaded(app, Resource::MyPrs);
        }
        StreamOutcome::Done(note) => {
            if let Some((warnings, fetched)) = note {
                app.note_board_warnings(&warnings, fetched);
            }
            views::on_loaded(app, Resource::MyPrs);
        }
        StreamOutcome::Failed(error) => {
            app.error(format!("cannot load {}: {error}", Resource::MyPrs.label()));
        }
        StreamOutcome::Stale => {}
    }
    Vec::new()
}

fn on_requests_stream(
    app: &mut App,
    seq: u64,
    result: Result<StreamFrameDto<ReviewRequestDto>, String>,
) -> Vec<Effect> {
    let mut target = StreamTarget {
        resource: Resource::ReviewRequests,
        now: app.now,
        expected_seq: app.requests_seq,
        limit: app.prs.page_limit.max(app.reviews.requests_limit),
        list: &mut app.data.review_requests,
        merge: &mut app.requests_stream,
        streaming: &mut app.prs.requested.streaming,
        has_more: &mut app.prs.requested.has_more,
    };
    let outcome = apply_stream_frame(
        &mut target,
        &mut app.refresh,
        seq,
        result,
        |r| &r.repo,
        |r| r.board_status.is_some(),
        |a, b| {
            a.updated_at
                .cmp(&b.updated_at)
                .then_with(|| a.repo.cmp(&b.repo))
                .then_with(|| a.number.cmp(&b.number))
        },
    );
    match outcome {
        StreamOutcome::Updated(warnings, fetched) => {
            app.note_board_warnings(&warnings, fetched);
            views::on_loaded(app, Resource::ReviewRequests);
        }
        StreamOutcome::Done(note) => {
            if let Some((warnings, fetched)) = note {
                app.note_board_warnings(&warnings, fetched);
            }
            views::on_loaded(app, Resource::ReviewRequests);
        }
        StreamOutcome::Failed(error) => {
            app.error(format!(
                "cannot load {}: {error}",
                Resource::ReviewRequests.label()
            ));
        }
        StreamOutcome::Stale => {}
    }
    Vec::new()
}

fn expire_status(app: &mut App) {
    if let Some(s) = &app.status {
        let ttl = if s.error { ERROR_TTL } else { INFO_TTL };
        if app.now.saturating_duration_since(s.at) >= ttl {
            app.status = None;
        }
    }
}

/// Pasted text goes to the open text editor, else is typed key by key (as a terminal without
/// bracketed paste would deliver it).
fn on_paste(app: &mut App, text: &str) -> Vec<Effect> {
    if app.modal.is_none() && crate::workflows::editor_paste(app, text) {
        return Vec::new();
    }
    let mut effects = Vec::new();
    for c in text.chars() {
        let code = match c {
            '\n' | '\r' => KeyCode::Enter,
            c if c.is_control() => continue,
            c => KeyCode::Char(c),
        };
        effects.extend(on_key(app, KeyEvent::new(code, KeyModifiers::NONE)));
        if app.quit {
            break;
        }
    }
    effects
}

fn on_key(app: &mut App, key: KeyEvent) -> Vec<Effect> {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.quit = true;
        return Vec::new();
    }
    if app.modal.is_some() {
        app.tab_digit = None;
        return modal_key(app, key);
    }
    // The workflow JSON editor takes every key (q, digits, tab, ! and ? type) but ctrl-c.
    if let Some(handled) = crate::workflows::editor_key(app, key) {
        return handled;
    }
    if let Some(handled) = handle_pending_tab_digit(app, key) {
        return handled;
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
        KeyCode::Char('F') if app.reviews.editor.is_none() && app.settings.editor.is_none() => {
            return open_focus_picker(app);
        }
        KeyCode::Char('r') => {
            let mut wanted = views::shown(app.view).to_vec();
            wanted.push(Resource::Status);
            let effects = app.request(&wanted);
            app.info("refreshing…");
            return effects;
        }
        KeyCode::Char('!') => app.open_capture_modal(),
        KeyCode::Char('Z') => return crate::captures::open_browser(app),
        KeyCode::Char('T') => app.open_save_tab_modal(),
        KeyCode::Char('E') => app.open_edit_tab_modal(),
        KeyCode::Char('X') => app.confirm_delete_tab(),
        KeyCode::Char('W') => crate::workflows::open_menu(app),
        KeyCode::Char(c @ '1'..='9') if key.modifiers.contains(KeyModifiers::ALT) => {
            if let Some(n) = c.to_digit(10).and_then(|d| usize::try_from(d - 1).ok()) {
                let target_id = app
                    .tabs()
                    .into_iter()
                    .filter(crate::tabs::ResolvedTab::is_custom)
                    .nth(n)
                    .map(|t| t.id);
                if let Some(id) = target_id {
                    app.select_tab_id(&id);
                }
            }
        }
        KeyCode::Char('0') => app.open_tab_switcher(),
        KeyCode::Char(c @ '1'..='9') => press_tab_digit(app, c),
        KeyCode::Tab => app.next_tab(),
        KeyCode::BackTab => app.prev_tab(),
        KeyCode::Char(c) if key.modifiers == KeyModifiers::NONE => {
            let tabs = app.tabs();
            if let Some(idx) = tabs
                .iter()
                .position(|t| t.is_custom() && t.shortcut == Some(c))
            {
                app.select_tab_index(idx);
            }
        }
        _ => {}
    }
    Vec::new()
}

fn open_focus_picker(app: &mut App) -> Vec<Effect> {
    let Some(projects) = app.data.projects.as_ref() else {
        app.info("loading projects…");
        return app.request(&[Resource::Projects]);
    };
    if projects.is_empty() {
        app.info("no projects registered");
        return Vec::new();
    }
    let items: Vec<ChecklistItem> = projects
        .iter()
        .map(|p| {
            let (text, detail) = if p.repo.is_empty() {
                (p.name.clone(), format!("local · {}", p.root))
            } else {
                (p.repo.clone(), format!("{} · {}", p.name, p.root))
            };
            ChecklistItem {
                key: p.id.clone(),
                swatch: None,
                text,
                detail,
            }
        })
        .collect();
    let checked: Vec<&str> = app.focused_projects.iter().map(String::as_str).collect();
    app.modal = Some(Modal::FocusProjects(ChecklistPicker::new(
        "Focus repos (c clears; none = all)",
        items,
        checked,
    )));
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
            extras,
        } => confirm_modal_key(app, dialog, on_yes, on_no, on_alt, extras, key),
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
        Modal::FocusProjects(picker) => focus_projects_key(app, picker, key),
        Modal::Launch(form) => launch::key(app, form, key),
        Modal::ReviewStart(form) => review_start::key(app, form, key),
        Modal::NewTask(form) => new_task::key(app, form, key),
        Modal::GraphInput { dialog, purpose } => views::graph::input_key(app, dialog, purpose, key),
        Modal::Author(form) => author::key(app, form, key),
        Modal::Input { dialog, form } => milestones::input_key(app, dialog, form, key),
        Modal::LinkInput { dialog, item, link } => {
            item_edit::link_input_key(app, dialog, item, link, key)
        }
        Modal::CaptureInput(dialog) => capture_input_key(app, dialog, key),
        Modal::CaptureSaved(dialog) => crate::captures::saved_key(app, dialog, key),
        Modal::TabQueryPicker {
            base_view,
            picker,
            match_any,
            return_to_form,
        } => tab_query_picker_key(app, base_view, picker, match_any, return_to_form, key),
        Modal::SaveTabForm(form) => crate::tabs::save_tab_form_key(app, *form, key),
        Modal::TabRepoPicker { form, picker } => {
            crate::tabs::tab_repo_picker_key(app, *form, picker, key)
        }
        Modal::WorkflowInput { kind, dialog } => {
            crate::workflows::input_key(app, kind, dialog, key)
        }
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

/// Keys inside the session repository focus checklist modal.
fn capture_input_key(
    app: &mut App,
    mut dialog: crate::widgets::InputDialog,
    key: KeyEvent,
) -> Vec<Effect> {
    use crate::widgets::InputKey;
    match dialog.key(key) {
        InputKey::Cancel => Vec::new(),
        InputKey::Handled => {
            app.modal = Some(Modal::CaptureInput(dialog));
            Vec::new()
        }
        InputKey::Submit => {
            let note = (!dialog.value(0).is_empty()).then(|| dialog.value(0).to_string());
            let dir = crate::capture::captures_dir_or_default(app);
            match crate::capture::write_bundle(app, "tui", note, &dir, None, None, None) {
                Ok(path) => crate::captures::on_saved(app, &path),
                Err(e) => {
                    app.error(format!("capture failed: {e}"));
                    Vec::new()
                }
            }
        }
    }
}

fn confirm_modal_key(
    app: &mut App,
    mut dialog: ConfirmDialog,
    on_yes: Action,
    on_no: Option<Action>,
    on_alt: Option<Box<Action>>,
    mut extras: Vec<(char, Action)>,
    key: KeyEvent,
) -> Vec<Effect> {
    match key.code {
        KeyCode::Char(c) if dialog.confirms(c) => perform(app, on_yes),
        KeyCode::Char(c) if dialog.alt_confirms(c) && on_alt.is_some() => {
            on_alt.map(|a| perform(app, *a)).unwrap_or_default()
        }
        KeyCode::Char(c) if let Some(pos) = extras.iter().position(|(k, _)| *k == c) => {
            let (_, action) = extras.swap_remove(pos);
            perform(app, action)
        }
        KeyCode::Char('n' | 'N') => on_no.map(|a| perform(app, a)).unwrap_or_default(),
        KeyCode::Char('q') | KeyCode::Esc => {
            if on_no == Some(Action::ContinueStart) {
                app.reviews.plan = None;
            }
            Vec::new()
        }
        _ => {
            match key.code {
                KeyCode::Char('h') | KeyCode::Left if dialog.nowrap => dialog.scroll.pan(false),
                KeyCode::Char('l') | KeyCode::Right if dialog.nowrap => dialog.scroll.pan(true),
                _ => {
                    if let Some(nav) = nav_of(key) {
                        dialog.scroll.nav(nav);
                    }
                }
            }
            app.modal = Some(Modal::Confirm {
                dialog,
                on_yes,
                on_no,
                on_alt,
                extras,
            });
            Vec::new()
        }
    }
}

pub fn tab_picker_title(view: ViewId, match_any: bool) -> String {
    let mode = if match_any { "ANY (OR)" } else { "ALL (AND)" };
    format!(
        "{} tab filters · Match: {mode} (o: toggle OR/AND · enter: apply)",
        view.title()
    )
}

fn focus_projects_key(app: &mut App, mut picker: ChecklistPicker, key: KeyEvent) -> Vec<Effect> {
    match key.code {
        KeyCode::Esc | KeyCode::Char('q') => Vec::new(),
        KeyCode::Char(' ') => {
            picker.toggle();
            app.modal = Some(Modal::FocusProjects(picker));
            Vec::new()
        }
        KeyCode::Char('c') => {
            picker.selection.clear_checked();
            app.modal = Some(Modal::FocusProjects(picker));
            Vec::new()
        }
        KeyCode::Enter => app.set_focused_projects(picker.checked()),
        _ => {
            if let Some(nav) = nav_of(key) {
                picker.nav(nav);
            }
            app.modal = Some(Modal::FocusProjects(picker));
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
        Hit::Button(code) => match app.modal.take() {
            Some(Modal::SaveTabForm(form)) => crate::tabs::save_tab_button_click(app, *form, code),
            other => {
                app.modal = other;
                press(app, code)
            }
        },
        Hit::Option(i) if matches!(app.modal, Some(Modal::NewTask(_))) => {
            new_task::click_option(app, i)
        }
        Hit::Option(i) => {
            match app.modal.as_mut() {
                Some(Modal::Picker { picker, .. }) => picker.set_cursor(i),
                Some(
                    Modal::LabelPicker { picker, .. }
                    | Modal::FocusProjects(picker)
                    | Modal::TabQueryPicker { picker, .. }
                    | Modal::TabRepoPicker { picker, .. },
                ) => {
                    picker.click(i);
                }
                Some(Modal::SaveTabForm(form)) => crate::tabs::click_save_tab_option(form, i),
                Some(Modal::Launch(form)) => launch::click_option(form, i),
                Some(Modal::ReviewStart(form)) => review_start::click_option(form, i),
                _ => {}
            }
            Vec::new()
        }
        Hit::Modal | Hit::Log(_) => Vec::new(),
        Hit::Tab(i) => {
            app.tab_digit = None;
            clear_tab_digit_hint(app);
            app.select_tab_index(i);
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
    if app.modal.is_none() && crate::workflows::editor_wheel(app, up) {
        return;
    }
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
            Some(Modal::CaptureSaved(d)) => d.dialog.scroll.nav(nav),
            Some(Modal::Picker { picker, .. }) => picker.nav(nav),
            Some(
                Modal::LabelPicker { picker, .. }
                | Modal::FocusProjects(picker)
                | Modal::TabQueryPicker { picker, .. }
                | Modal::TabRepoPicker { picker, .. },
            ) => {
                picker.nav(nav);
            }
            Some(Modal::Launch(form)) => launch::wheel(form, !up),
            Some(Modal::ReviewStart(form)) => review_start::wheel(form, !up),
            Some(
                Modal::NewTask(_)
                | Modal::Author(_)
                | Modal::Input { .. }
                | Modal::LinkInput { .. }
                | Modal::GraphInput { .. }
                | Modal::CaptureInput(_)
                | Modal::WorkflowInput { .. }
                | Modal::SaveTabForm(_),
            )
            | None => {}
        },
        Some(Hit::Tab(_)) | None => {}
    }
}

fn start_reviews_action(
    app: &mut App,
    prs: Vec<ReviewPrRef>,
    effort: Option<String>,
    model: Option<String>,
    priority: Option<String>,
    selection: vett_api::SelectionRequestDto,
    agents: Option<u32>,
) -> Vec<Effect> {
    let effects = reviews::plan_start(app, prs, effort, model, priority, selection);
    if let Some(plan) = app.reviews.plan.as_mut() {
        plan.agents = agents;
    }
    effects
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
        } => start_reviews_action(app, prs, effort, model, priority, selection, agents),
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
        Action::DiscardReviewDraft { id, delete } => discard_review_draft(app, id, delete),
        Action::DeleteReviews { ids } => delete_reviews_action(app, ids),
        action @ (Action::ConfirmMilestone { .. }
        | Action::SetMilestone { .. }
        | Action::EditLabels { .. }
        | Action::SetParent { .. }
        | Action::EditBlockers { .. }
        | Action::PickParent(_)
        | Action::PickBlockers(_)) => item_edit::perform(app, action),
        Action::Graph(action) => graph::perform(app, action),
        action @ (Action::ConfirmCreateMilestone { .. }
        | Action::MilestoneForm(_)
        | Action::PlanRoll { .. }
        | Action::ConfirmCloseMilestone { .. }
        | Action::Milestone(_)) => milestones::perform(app, action),
        Action::LaunchTask { task, prompt } => launch::open_with_prompt(app, &task, prompt),
        Action::OpenNewTask(form) => new_task::show(app, *form),
        Action::StartPrReview(project_id, repo, number) => {
            prs::open_review_start(app, project_id.as_deref(), &repo, number)
        }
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
        action @ (Action::OpenUrls(_)
        | Action::LaunchPlain { .. }
        | Action::OpenShell { .. }
        | Action::OpenVscode { .. }) => perform_external(app, action),
        action @ (Action::ConfirmDeleteTask(_)
        | Action::DeleteTask { .. }
        | Action::AbandonTask { .. }
        | Action::LaunchWorktree(_)
        | Action::ConfirmRemoveWorktree(_)
        | Action::RemoveWorktree { .. }
        | Action::PruneWorktrees(_)
        | Action::PruneSuggested { .. }) => perform_task_worktree_action(app, action),
        action @ (Action::ConfirmCancelReview(_)
        | Action::ConfirmDeleteReview(_)
        | Action::ConfirmRetryReview(_)
        | Action::ToggleReviewLog
        | Action::ConfirmCancelBuild(_)
        | Action::ConfirmRerunBuild(_)
        | Action::ToggleProjectFocus(_)
        | Action::LaunchIssue { .. }
        | Action::PickMilestone(_)
        | Action::PickLabels(_)
        | Action::EditCustomTab(_)
        | Action::ConfirmDeleteCustomTab(_)
        | Action::SwitchTab(_)
        | Action::DeleteCustomTab(_)) => perform_inspect_action(app, action),
        Action::Workflow(action) => crate::workflows::perform(app, action),
    }
}

fn perform_external(app: &mut App, action: Action) -> Vec<Effect> {
    match action {
        Action::OpenUrls(urls) => urls.into_iter().map(Effect::OpenUrl).collect(),
        Action::LaunchPlain { path, project } => {
            app.info("opening session…");
            vec![Effect::LaunchPlain { path, project }]
        }
        Action::OpenShell { path, project } => vec![Effect::OpenShell { path, project }],
        Action::OpenVscode { path, project } => vec![Effect::OpenVscode { path, project }],
        _ => Vec::new(),
    }
}

fn handle_build_log(app: &mut App, msg: Msg) -> Vec<Effect> {
    match msg {
        Msg::BuildLog { id, chunk } => builds::on_log(app, &id, &chunk),
        Msg::BuildLogFailed { id, error } => builds::on_log_failed(app, &id, error),
        _ => {}
    }
    Vec::new()
}

fn perform_task_worktree_action(app: &mut App, action: Action) -> Vec<Effect> {
    match action {
        Action::ConfirmDeleteTask(task) => tasks::confirm_delete(app, &task),
        Action::DeleteTask {
            id,
            slug,
            remove_worktree,
            force,
            delete_branch,
        } => tasks::execute_delete(app, id, slug, remove_worktree, force, delete_branch),
        Action::AbandonTask {
            id,
            slug,
            remove_worktree,
            force,
        } => tasks::execute_abandon(app, id, slug, remove_worktree, force),
        Action::LaunchWorktree(row) => worktrees::launch_from_popup(app, &row),
        Action::ConfirmRemoveWorktree(row) => worktrees::confirm_remove(app, &row),
        Action::RemoveWorktree {
            path,
            force,
            suggested,
            delete_branch,
        } => worktrees::execute_remove(app, path, force, suggested, delete_branch),
        Action::PruneWorktrees(paths) => worktrees::execute_prune_idle(app, paths),
        Action::PruneSuggested {
            paths,
            delete_branch,
        } => worktrees::execute_prune_suggested(app, paths, delete_branch),
        _ => Vec::new(),
    }
}

fn perform_inspect_action(app: &mut App, action: Action) -> Vec<Effect> {
    match action {
        Action::ConfirmCancelReview(id) => reviews::confirm_cancel_by_id(app, &id),
        Action::ConfirmDeleteReview(id) => reviews::confirm_delete_by_id(app, &id),
        Action::ConfirmRetryReview(id) => reviews::confirm_retry_by_id(app, &id),
        Action::ToggleReviewLog => reviews::toggle_log(app),
        Action::ConfirmCancelBuild(id) => builds::confirm_cancel_by_id(app, &id),
        Action::ConfirmRerunBuild(id) => builds::confirm_rerun_by_id(app, &id),
        Action::ToggleProjectFocus(id) => return dashboard::toggle_project_focus(app, &id),
        Action::LaunchIssue { repo, issue } => return milestones::launch_issue(app, &repo, &issue),
        Action::PickMilestone(item) => return item_edit::pick_milestone(app, Some(item)),
        Action::PickLabels(item) => return item_edit::pick_labels(app, Some(item)),
        Action::EditCustomTab(id) => app.open_edit_tab_by_id(&id),
        Action::ConfirmDeleteCustomTab(id) => app.confirm_delete_tab_by_id(&id),
        Action::SwitchTab(id) => {
            app.select_tab_id(&id);
        }
        Action::DeleteCustomTab(id) => delete_custom_tab(app, &id),
        _ => {}
    }
    Vec::new()
}

/// Removes custom tab `id`, persisting through [`crate::tabs::persist_tab_config`]; a failed save
/// restores the previous config and reports the error.
fn delete_custom_tab(app: &mut App, id: &str) {
    let snapshot = app.tab_config.clone();
    if !app.tab_config.remove(id) {
        app.info(format!("no custom tab '{id}'"));
        return;
    }
    if let Err(e) = crate::tabs::persist_tab_config(app) {
        app.tab_config = snapshot;
        app.error(e);
        return;
    }
    app.normalize_active_tab();
    app.info(format!("removed custom tab '{id}'"));
}

fn discard_review_draft(app: &mut App, id: String, delete: bool) -> Vec<Effect> {
    app.reviews.editor = None;
    if delete {
        app.info("deleting the review…");
        vec![Effect::DeleteReviews { ids: vec![id] }]
    } else {
        app.info("discarding the draft…");
        vec![Effect::CancelReview { id }]
    }
}

fn delete_reviews_action(app: &mut App, ids: Vec<String>) -> Vec<Effect> {
    app.info(if ids.len() == 1 {
        "deleting the review…".to_string()
    } else {
        format!("deleting {} reviews…", ids.len())
    });
    vec![Effect::DeleteReviews { ids }]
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
        assert_eq!(app.view, ViewId::Graph);
        update(&mut app, code(KeyCode::Tab));
        assert_eq!(app.view, ViewId::Dashboard);
        update(&mut app, code(KeyCode::BackTab));
        assert_eq!(app.view, ViewId::Graph);
        update(&mut app, key('8'));
        assert_eq!(app.view, ViewId::Settings);
        update(&mut app, key('0'));
        assert_eq!(
            app.view,
            ViewId::Settings,
            "0 opens tab switcher without leaving tab"
        );
        assert!(matches!(app.modal, Some(Modal::Picker { .. })));
        update(&mut app, code(KeyCode::Esc));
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
        assert!(
            !fx.contains(&Effect::Fetch(Resource::ReviewRequests)),
            "review requests live on the Reviews tab"
        );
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

    #[test]
    fn focusing_all_projects_clears_focus_indicator() {
        let mut app = app();
        update(
            &mut app,
            Msg::Loaded(Loaded::Projects(vec![
                ProjectDto {
                    id: "p1".into(),
                    name: "a".into(),
                    root: "/tmp/a".into(),
                    repo: "o/a".into(),
                    default_branch: "main".into(),
                    registered_at: "2026-01-01T00:00:00Z".into(),
                },
                ProjectDto {
                    id: "p2".into(),
                    name: "b".into(),
                    root: "/tmp/b".into(),
                    repo: "o/b".into(),
                    default_branch: "main".into(),
                    registered_at: "2026-01-01T00:00:00Z".into(),
                },
            ])),
        );
        app.set_focused_projects(vec!["p1".into()]);
        assert!(app.is_focused());
        // Selecting every project collapses back to unfiltered ("all").
        app.set_focused_projects(vec!["p1".into(), "p2".into()]);
        assert!(!app.is_focused());
        assert_eq!(app.focused_projects, Vec::<String>::new());
        assert_eq!(app.dashboard.sel.checked_count(), 0);
    }

    fn two_projects() -> Msg {
        let project = |id: &str, name: &str| ProjectDto {
            id: id.into(),
            name: name.into(),
            root: format!("/tmp/{name}"),
            repo: format!("o/{name}"),
            default_branch: "main".into(),
            registered_at: "2026-01-01T00:00:00Z".into(),
        };
        Msg::Loaded(Loaded::Projects(vec![
            project("p1", "a"),
            project("p2", "b"),
        ]))
    }

    fn global_with_default_projects(names: serde_json::Value) -> Msg {
        let mut dto = crate::testutil::settings_dto(None);
        dto.settings.push(crate::testutil::setting_dto(
            "ui.default_projects",
            "ui",
            "names",
            names,
        ));
        Msg::Settings {
            project: None,
            result: Ok(dto),
        }
    }

    #[test]
    fn the_session_starts_focused_on_the_default_projects() {
        let focus_after = |first: Msg, second: Msg| {
            let mut app = app();
            update(&mut app, first);
            update(&mut app, second);
            app
        };
        // Settings first, then the projects.
        let mut first = app();
        update(
            &mut first,
            global_with_default_projects(serde_json::json!(["o/b"])),
        );
        assert!(!first.is_focused());
        update(&mut first, two_projects());
        assert_eq!(first.focused_projects, ["p2"]);
        // Every fetch from now on asks for it.
        assert_eq!(first.fetch_options().projects_csv().as_deref(), Some("p2"));
        // Applied once: clearing the focus sticks when the settings load again.
        first.set_focused_projects(Vec::new());
        update(
            &mut first,
            global_with_default_projects(serde_json::json!(["o/b"])),
        );
        update(&mut first, two_projects());
        assert!(!first.is_focused());

        // Projects first; by name, id or root. Both projects are every project: no focus.
        let both = focus_after(
            two_projects(),
            global_with_default_projects(serde_json::json!(["a", "/tmp/b"])),
        );
        assert!(!both.is_focused());
        let by_id = focus_after(
            two_projects(),
            global_with_default_projects(serde_json::json!(["p1"])),
        );
        assert_eq!(by_id.focused_projects, ["p1"]);

        // An unknown one is said, and the others still apply.
        let unknown = focus_after(
            two_projects(),
            global_with_default_projects(serde_json::json!(["nope", "b"])),
        );
        assert_eq!(unknown.focused_projects, ["p2"]);
        let status = unknown.status.as_ref().unwrap();
        assert!(status.error && status.text.contains("nope"), "{status:?}");

        // Empty: all projects.
        let empty = focus_after(
            two_projects(),
            global_with_default_projects(serde_json::json!([])),
        );
        assert!(!empty.is_focused());
    }

    #[test]
    fn background_refresh_keeps_full_count_across_waves_and_errors() {
        let mut app = app();
        update(&mut app, key('3'));
        let template = crate::testutil::my_prs().items.into_iter().next().unwrap();
        let make_prs = |count: u64| {
            (1..=count)
                .map(|n| {
                    let mut p = template.clone();
                    p.repo = "o/big".into();
                    p.number = n;
                    p.url = format!("https://github.com/o/big/pull/{n}");
                    p
                })
                .collect::<Vec<_>>()
        };

        // Initial stream completes with 34 PRs.
        let opts1 = app.prepare_fetch_for(&Effect::Fetch(Resource::MyPrs));
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts1.prs_seq,
                result: Ok(StreamFrameDto::Batch {
                    repo: "o/big".into(),
                    items: make_prs(34),
                    warnings: vec![],
                }),
            },
        );
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts1.prs_seq,
                result: Ok(StreamFrameDto::Done { has_more: false }),
            },
        );
        assert_eq!(app.data.my_prs.as_ref().unwrap().items.len(), 34);

        // Background refresh arrives: Wave 1 (20 items) must NOT shrink the visible 34 items
        // or show "streaming…" again.
        let opts2 = app.prepare_fetch_for(&Effect::Fetch(Resource::MyPrs));
        assert!(!app.prs.mine.streaming);
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts2.prs_seq,
                result: Ok(StreamFrameDto::Batch {
                    repo: "o/big".into(),
                    items: make_prs(20),
                    warnings: vec![],
                }),
            },
        );
        assert_eq!(app.data.my_prs.as_ref().unwrap().items.len(), 34);

        // If a stream error arrives mid-refresh, all 34 PRs remain intact.
        update(
            &mut app,
            Msg::PrsStream {
                seq: opts2.prs_seq,
                result: Err("transient error".into()),
            },
        );
        assert_eq!(app.data.my_prs.as_ref().unwrap().items.len(), 34);
        assert!(!app.prs.mine.streaming);
    }
}
