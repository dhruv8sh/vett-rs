//! Everything that can happen to the [`App`](crate::app::App): input, time, daemon events and
//! the results of [`Effect`](crate::effect::Effect)s.

use std::time::Instant;

use crossterm::event::{KeyEvent, MouseEvent};

use crate::effect::EditTarget;
use crate::effect::ItemRef;
use vett_api::{
    BuildDto, BuildLogDto, ErrorBody, EventDto, ForgeItemDto, ItemUpdateDto, LabelDto, ListDto,
    MilestoneDto, ProjectDto, PullRequestDto, ReviewDraftDto, ReviewDto, ReviewGuidesDto,
    ReviewLogDto, ReviewRequestDto, SettingDto, SettingsDto, StatusDto, SuggestBaseDto, TaskDto,
};

/// A piece of daemon data the TUI fetches as a whole and keeps in
/// [`Data`](crate::app::Data).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Resource {
    Status,
    Projects,
    Builds,
    Reviews,
    Tasks,
    /// Open PRs authored by the current user, across projects (asks GitHub).
    MyPrs,
    /// Open PRs awaiting the current user's review, across projects (asks GitHub).
    ReviewRequests,
    /// Milestones (open and closed) of every project (asks GitHub).
    Milestones,
    /// Agent cost today and over the last 7 days (the dashboard).
    Costs,
    /// Every worktree and the Claude Code sessions in it (scans processes: only fetched while
    /// the Worktrees tab is open).
    Worktrees,
    /// The disk each worktree uses (walks every directory: only fetched while the Worktrees
    /// tab is open, and seldom).
    WorktreeSizes,
    /// The dependency graph across issues (asks GitHub; the Graph tab).
    IssueGraph,
    /// The worktree map with its slow git state (local changes, unpushed and merged state,
    /// removal suggestions). `Worktrees` asks quickly without it and shows rows at once;
    /// this fills the status in when it arrives, less often.
    WorktreeStates,
}

impl Resource {
    pub const ALL: [Resource; 13] = [
        Self::Status,
        Self::Projects,
        Self::Builds,
        Self::Reviews,
        Self::Tasks,
        Self::MyPrs,
        Self::ReviewRequests,
        Self::Milestones,
        Self::Costs,
        Self::Worktrees,
        Self::WorktreeSizes,
        Self::IssueGraph,
        Self::WorktreeStates,
    ];

    /// Backed by GitHub (`gh`): slow and rate limited, so only fetched while a view shows it.
    pub fn is_forge(self) -> bool {
        matches!(
            self,
            Self::MyPrs | Self::ReviewRequests | Self::Milestones | Self::IssueGraph
        )
    }

    /// Only fetched while a view shows it (it asks GitHub, or scans processes).
    pub fn only_when_shown(self) -> bool {
        self.is_forge()
            || matches!(
                self,
                Self::Worktrees | Self::WorktreeSizes | Self::WorktreeStates
            )
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::Projects => "projects",
            Self::Builds => "builds",
            Self::Reviews => "reviews",
            Self::Tasks => "tasks",
            Self::MyPrs => "my PRs",
            Self::ReviewRequests => "review requests",
            Self::Milestones => "milestones",
            Self::Costs => "costs",
            Self::Worktrees => "worktrees",
            Self::WorktreeSizes => "worktree sizes",
            Self::IssueGraph => "issue graph",
            Self::WorktreeStates => "worktree status",
        }
    }

    /// The resources a daemon event of `kind` may have changed.
    pub fn affected_by(kind: &str) -> &'static [Resource] {
        // A draft edit changes nothing GitHub-side: do not make it ask `gh` again.
        if kind == "review.edited" {
            return &[Self::Reviews];
        }
        // A removable-worktree notice changes no state: the map already shows it.
        if kind == "worktree.removable" {
            return &[];
        }
        let family = kind.split('.').next().unwrap_or(kind);
        match family {
            "build" => &[Self::Builds, Self::Status],
            // ReviewRequests asks GitHub: `Refresh` coalesces its event refetches over a
            // longer gap, and the Reviews view shows run states from `Reviews` meanwhile.
            "review" => &[
                Self::Reviews,
                Self::Status,
                Self::ReviewRequests,
                Self::Costs,
            ],
            "cost" => &[Self::Costs],
            "task" | "worktree" => &[
                Self::Tasks,
                Self::Worktrees,
                Self::WorktreeSizes,
                Self::WorktreeStates,
            ],
            // `pr.created` records the number on the task; `issue.created` adds to milestones.
            "pr" => &[Self::Tasks, Self::MyPrs],
            "issue" => &[Self::Milestones, Self::IssueGraph],
            // Keeping the machine awake: the status line and the dashboard.
            "power" => &[Self::Status],
            // A milestone or label change: PR rows and milestone counts show it.
            "forge" => &[
                Self::MyPrs,
                Self::ReviewRequests,
                Self::Milestones,
                Self::IssueGraph,
            ],
            "project" | "daemon" => &Self::ALL,
            _ => &[],
        }
    }
}

/// A fetched resource.
#[derive(Debug, Clone, PartialEq)]
pub enum Loaded {
    Status(StatusDto),
    Projects(Vec<ProjectDto>),
    Builds(Vec<BuildDto>),
    Reviews(Vec<ReviewDto>),
    Tasks(Vec<TaskDto>),
    MyPrs(ListDto<PullRequestDto>),
    ReviewRequests(ListDto<ReviewRequestDto>),
    Milestones(ListDto<MilestoneDto>),
    /// The GitHub Projects boards and their table views (fetched with the milestones).
    ProjectViews(ListDto<vett_api::BoardViewsDto>),
    Costs(vett_api::CostSummaryDto),
    Worktrees(vett_api::WorktreeMapDto),
    WorktreeStates(vett_api::WorktreeMapDto),
    WorktreeSizes(ListDto<vett_api::DiskUsageDto>),
    IssueGraph(vett_api::IssueGraphDto),
}

impl Loaded {
    pub fn resource(&self) -> Resource {
        match self {
            Self::Status(_) => Resource::Status,
            Self::Projects(_) => Resource::Projects,
            Self::Builds(_) => Resource::Builds,
            Self::Reviews(_) => Resource::Reviews,
            Self::Tasks(_) => Resource::Tasks,
            Self::MyPrs(_) => Resource::MyPrs,
            Self::ReviewRequests(_) => Resource::ReviewRequests,
            Self::Milestones(_) | Self::ProjectViews(_) => Resource::Milestones,
            Self::Costs(_) => Resource::Costs,
            Self::Worktrees(_) => Resource::Worktrees,
            Self::WorktreeStates(_) => Resource::WorktreeStates,
            Self::WorktreeSizes(_) => Resource::WorktreeSizes,
            Self::IssueGraph(_) => Resource::IssueGraph,
        }
    }
}

/// State of the daemon event stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Connection {
    Connecting,
    Connected,
    /// The stream dropped (or never opened); the runtime retries with backoff.
    Disconnected {
        reason: String,
    },
}

/// `message (hint)` of a daemon error, for the status line.
pub fn describe(error: &ErrorBody) -> String {
    match &error.hint {
        Some(hint) => format!("{} ({hint})", error.message),
        None => error.message.clone(),
    }
}

/// The outcome of a mutating [`Effect`](crate::effect::Effect).
#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    BuildCancelled(Box<BuildDto>),
    /// A build queued again (`Effect::RerunBuild`).
    BuildQueued(Box<BuildDto>),
    /// The runs `start_reviews` returned (new and deduplicated), and when it was asked.
    ReviewsStarted {
        runs: Vec<ReviewDto>,
        requested_at: jiff::Timestamp,
    },
    ReviewCancelled(Box<ReviewDto>),
    /// The runs deleted, and the ids that could not be with why.
    ReviewsDeleted {
        deleted: Vec<ReviewDto>,
        failed: Vec<(String, ErrorBody)>,
    },
    DraftSaved(Box<ReviewDto>),
    ReviewPosted(Box<ReviewDto>),
    /// A project's remembered review guide choice was saved.
    GuideRemembered(Box<ReviewGuidesDto>),
    /// A milestone was created, closed or rolled; the text says what happened.
    MilestoneChanged(String),
    /// An item's milestone or labels were changed on GitHub.
    ItemUpdated(Box<ItemUpdateDto>),
    /// A file was written (an export); the path.
    Written(String),
    /// A claude window was opened for task `slug` in `terminal`; `warning` if the daemon
    /// did not record it.
    Launched {
        slug: String,
        terminal: String,
        warning: Option<String>,
    },
    /// A task was created; `launch`: open the launch form for it.
    TaskCreated {
        task: Box<TaskDto>,
        launch: bool,
        /// The launch form's prompt, prefilled.
        prompt: Option<String>,
        /// The worktree starts at a pull request's fetched head: code nobody here has
        /// reviewed, so the launch form starts in `default` mode.
        untrusted: bool,
    },
    /// A task's priority was changed.
    TaskUpdated(Box<TaskDto>),
    /// A task was abandoned.
    TaskAbandoned {
        slug: String,
        worktree_removed: bool,
    },
    /// A task was deleted.
    TaskDeleted {
        slug: String,
        worktree_removed: bool,
        branch_deleted: bool,
        branch_error: Option<String>,
    },
    /// A terminal with a shell was opened in the worktree `path`.
    ShellOpened {
        path: String,
        terminal: String,
    },
    /// VS Code was opened at `path`.
    VscodeOpened {
        path: String,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Msg {
    Key(KeyEvent),
    /// A mouse event, and when it arrived (to tell a double click).
    Mouse {
        event: MouseEvent,
        at: Instant,
    },
    /// Bracketed paste: the pasted text, in one piece.
    Paste(String),
    /// The terminal lost focus: the pointer is taken to have left it.
    FocusLost,
    /// Sent a few times a second; drives periodic refreshes and log polling.
    Tick {
        now: Instant,
        wall: jiff::Timestamp,
    },
    /// A daemon event from the SSE stream.
    Event(EventDto),
    Connection(Connection),
    Loaded(Loaded),
    /// One incremental batch or end marker from `/v1/forge/prs/stream`.
    PrsStream {
        seq: u64,
        result: Result<vett_api::StreamFrameDto<PullRequestDto>, String>,
    },
    /// One incremental batch or end marker from `/v1/reviews/requests/stream`.
    RequestsStream {
        seq: u64,
        result: Result<vett_api::StreamFrameDto<ReviewRequestDto>, String>,
    },
    FetchFailed {
        resource: Resource,
        error: String,
    },
    BuildLog {
        id: String,
        chunk: BuildLogDto,
    },
    BuildLogFailed {
        id: String,
        error: String,
    },
    ReviewLog {
        id: String,
        chunk: ReviewLogDto,
    },
    ReviewLogFailed {
        id: String,
        error: String,
    },
    DraftSaveFailed {
        id: String,
        error: ErrorBody,
    },
    ReviewsStartFailed {
        error: ErrorBody,
    },
    /// The answer to `Effect::FetchReviewGuides`: per project id, in the order asked.
    ReviewGuides {
        results: Vec<(String, Result<ReviewGuidesDto, ErrorBody>)>,
    },
    /// Posting failed; carries the attempt so a stale-head refusal can be retried with
    /// `allow_stale`.
    ReviewPostFailed {
        id: String,
        allow_stale: bool,
        expected: ReviewDraftDto,
        error: ErrorBody,
    },
    /// Review `index` of the running bulk post (`id`) ended.
    BulkPostProgress {
        index: usize,
        id: String,
        result: Result<Box<ReviewDto>, ErrorBody>,
    },
    /// The bulk post ended; `error` when it stopped early (a bug), so the rest was not posted.
    BulkPostFinished {
        error: Option<ErrorBody>,
    },
    Done(Done),
    /// The answer to `Effect::FetchMilestoneItems`.
    MilestoneItems {
        repo: String,
        number: u64,
        result: Result<ListDto<ForgeItemDto>, String>,
    },
    /// The answer to `Effect::FetchViewItems`.
    ViewItems {
        repo: String,
        board: u64,
        view: u64,
        result: Result<vett_api::ViewItemsDto, String>,
    },
    /// The answer to `Effect::LoadMilestoneChoices`: every milestone of the item's repo.
    MilestoneChoices {
        item: ItemRef,
        result: Result<Vec<MilestoneDto>, ErrorBody>,
    },
    /// The answer to `Effect::LoadNextVersions`: `(bump, version)`, patch first.
    NextVersions {
        repo: String,
        result: Result<Vec<(&'static str, String)>, ErrorBody>,
    },
    /// The answer to `Effect::PlanRoll`.
    RollPlan {
        repo: String,
        from: String,
        to: String,
        close: bool,
        result: Result<Box<vett_api::MilestoneRollDto>, ErrorBody>,
    },
    /// The answer to `Effect::LoadLabelChoices`: every label of the item's repo.
    LabelChoices {
        item: ItemRef,
        result: Result<Vec<LabelDto>, ErrorBody>,
    },
    /// The answer to `Effect::ClipboardCopy`: what was copied, or why it failed.
    ClipboardCopied {
        what: String,
        result: Result<(), String>,
    },
    /// The answer to `Effect::ClipboardPaste`: the clipboard text, or why it could not be read.
    ClipboardPasted(Result<String, String>),
    /// The files of `worktree` (answering `Effect::ListFiles`).
    Files {
        worktree: String,
        entries: Vec<String>,
    },
    /// The answer to `Effect::LaunchPlan` for the task `task_id`.
    LaunchPlan {
        task_id: String,
        /// The `seq` of the request answered.
        seq: u64,
        result: Result<vett_api::TaskLaunchPlanDto, ErrorBody>,
    },
    /// The answer to `Effect::FetchSelection` for `project`.
    Selection {
        project: String,
        result: Result<vett_api::SelectionCatalogDto, ErrorBody>,
    },
    /// The answer to `Effect::ResolveSelection` number `seq`.
    SelectionResolved {
        seq: u64,
        result: Result<vett_api::ResolvedSelectionDto, ErrorBody>,
    },
    /// The answer to `Effect::SuggestBase` for `project`.
    BaseSuggested {
        project: Option<String>,
        result: Result<SuggestBaseDto, ErrorBody>,
    },
    /// The answer to `Effect::FetchSettings`.
    Settings {
        project: Option<String>,
        result: Result<SettingsDto, ErrorBody>,
    },
    /// The answer to `Effect::SetSetting` (`reset` false) or `Effect::UnsetSetting`.
    SettingSaved {
        project: Option<String>,
        reset: bool,
        result: Result<SettingDto, ErrorBody>,
    },
    /// The answer to `Effect::FetchProjects`.
    Projects(Result<Vec<ProjectDto>, ErrorBody>),
    /// A mutating effect, or opening a URL, failed. `what` says what was attempted.
    Failed {
        what: String,
        error: ErrorBody,
    },
    /// Deleting task `id` failed (e.g. `Conflict` when the worktree has local changes).
    TaskDeleteFailed {
        id: String,
        slug: String,
        delete_branch: bool,
        error: ErrorBody,
    },
    /// An [`Effect::Suspend`](crate::effect::Effect::Suspend) command finished.
    Resumed {
        tag: String,
        result: Result<(), String>,
    },
    /// An [`Effect::Edit`](crate::effect::Effect::Edit) finished: the edited text, or why
    /// there is none (editor failed, file unreadable).
    Edited {
        target: EditTarget,
        result: Result<String, String>,
    },
    /// The answer to `Effect::PruneWorktrees`.
    WorktreesPruned {
        dry_run: bool,
        suggested: bool,
        result: Result<vett_api::PruneReportDto, ErrorBody>,
    },
    /// The answer to an `Effect::Author` of form `session`.
    Author {
        session: u64,
        reply: crate::views::author::AuthorReply,
    },
}
