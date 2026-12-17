//! What [`update`](crate::app::update) asks the runtime to do. Effects are plain data, so
//! tests can assert on them; [`runtime`](crate::runtime) executes them.

use std::collections::BTreeMap;

use vett_api::{GuideChoiceDto, GuideSelectionDto, ItemKindDto, ReviewDraftDto, ReviewPrRef};

use crate::msg::Resource;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Fetch a resource; answered with `Msg::Loaded` or `Msg::FetchFailed`.
    Fetch(Resource),
    /// Read a build log from `offset`; answered with `Msg::BuildLog` or `Msg::BuildLogFailed`.
    FetchBuildLog { id: String, offset: u64 },
    /// Answered with `Msg::Done(Done::BuildCancelled)` or `Msg::Failed`.
    CancelBuild { id: String },
    /// Queue build `id` again; answered with `Msg::Done(Done::BuildQueued)` or `Msg::Failed`.
    RerunBuild { id: String },
    /// One bulk `start_reviews` call at `effort`, with per-project guide selections (keyed
    /// by project id; projects not in it use their remembered choice); answered with
    /// `Msg::Done(Done::ReviewsStarted)` or `Msg::ReviewsStartFailed`.
    StartReviews {
        prs: Vec<ReviewPrRef>,
        /// `None`: the profile's, else the agent's default (the daemon resolves it).
        effort: Option<String>,
        /// `None`: the agent's default.
        model: Option<String>,
        /// `None`: normal.
        priority: Option<String>,
        guides: BTreeMap<String, GuideSelectionDto>,
        /// Past `cost.daily_cap_usd` (the user confirmed after a refusal).
        force_over_cap: bool,
        /// The profile, persona and context chosen in the start dialog (its `model` and
        /// `effort` are left unset: the fields above carry them).
        selection: vett_api::SelectionRequestDto,
        /// How many agents each review may split a diff too large for one among (`None`:
        /// one).
        agents: Option<u32>,
    },
    /// The review guides of each project (by id); answered with one `Msg::ReviewGuides`.
    FetchReviewGuides { projects: Vec<String> },
    /// Remember a project's guide choice; answered with `Msg::Done(Done::GuideRemembered)`
    /// or `Msg::Failed`.
    RememberGuide {
        project: String,
        choice: GuideChoiceDto,
    },
    /// Answered with `Msg::Done(Done::ReviewCancelled)` or `Msg::Failed`.
    CancelReview { id: String },
    /// Delete these ended review runs, one after another; answered with
    /// `Msg::Done(Done::ReviewsDeleted)`.
    DeleteReviews { ids: Vec<String> },
    /// Read a review's agent log from `offset`; answered with `Msg::ReviewLog` or
    /// `Msg::ReviewLogFailed`.
    FetchReviewLog { id: String, offset: u64 },
    /// PUT the draft; answered with `Msg::Done(Done::DraftSaved)` or `Msg::DraftSaveFailed`.
    SaveDraft { id: String, draft: ReviewDraftDto },
    /// Post the review to GitHub. `expected` is the draft the user confirmed: the daemon
    /// refuses if the stored draft differs. Answered with `Msg::Done(Done::ReviewPosted)` or
    /// `Msg::ReviewPostFailed`.
    PostReview {
        id: String,
        allow_stale: bool,
        expected: ReviewDraftDto,
    },
    /// Post several reviews one after another, each expecting the draft the confirm dialog
    /// showed. Each answers with a `Msg::BulkPostProgress` as it ends; then one
    /// `Msg::BulkPostFinished`. A failure does not stop the others.
    PostReviews {
        items: Vec<BulkPostItem>,
        allow_stale: bool,
    },
    /// The issues of milestone `number` of `repo`; answered with
    /// `Msg::MilestoneItems`.
    FetchMilestoneItems { repo: String, number: u64 },
    /// The issues of view `view` of board `board` of `repo` (`refresh`: past the daemon's
    /// cached board); answered with `Msg::ViewItems`.
    FetchViewItems {
        repo: String,
        board: u64,
        view: u64,
        refresh: bool,
    },
    /// Every milestone of `item`'s repo, for the milestone picker; answered with
    /// `Msg::MilestoneChoices`.
    LoadMilestoneChoices { item: ItemRef },
    /// Every label of `item`'s repo, for the label picker; answered with
    /// `Msg::LabelChoices`.
    LoadLabelChoices { item: ItemRef },
    /// Move the item into `milestone` (`None`: out of its milestone) on GitHub; answered
    /// with `Msg::Done(Done::ItemUpdated)` or `Msg::Failed`.
    SetMilestone {
        item: ItemRef,
        milestone: Option<String>,
    },
    /// Make the issue a sub-issue of `parent` (`None`: of none) on GitHub; answered with
    /// `Msg::Done(Done::ItemUpdated)` or `Msg::Failed`.
    SetParent { item: ItemRef, parent: Option<u64> },
    /// Mark the issue as blocked by issue `by` of its repository (`blocked`), or no longer;
    /// answered with `Msg::Done(Done::ItemUpdated)` or `Msg::Failed`.
    SetBlockedBy {
        item: ItemRef,
        by: u64,
        blocked: bool,
    },
    /// Write `text` to `path` (relative to the TUI's directory); answered with
    /// `Msg::Done(Done::Written)` or `Msg::Failed`.
    WriteFile { path: String, text: String },
    /// Copy `text` to the system clipboard (off the UI thread); answered with
    /// `Msg::ClipboardCopied` where `what` names the copied thing.
    ClipboardCopy { text: String, what: String },
    /// Open `path` with the default app (`reveal`: show it in the file manager); failures
    /// answer with `Msg::Failed`.
    OpenPath { path: String, reveal: bool },
    /// Read the system clipboard (off the UI thread); answered with `Msg::ClipboardPasted`.
    ClipboardPaste,
    /// Add and remove labels of the item on GitHub, in one call; answered with
    /// `Msg::Done(Done::ItemUpdated)` or `Msg::Failed`.
    EditLabels {
        item: ItemRef,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// The next patch, minor and major versions of `repo`'s milestones, for `n` in
    /// Milestones; answered with `Msg::NextVersions`.
    LoadNextVersions { repo: String },
    /// What rolling `from` into `to` would move (a dry run); answered with
    /// `Msg::RollPlan`. `close`: the plan is for closing `from`.
    PlanRoll {
        repo: String,
        from: String,
        to: String,
        close: bool,
    },
    /// Create milestone `title` in `repo`; answered with
    /// `Msg::Done(Done::MilestoneChanged)` or `Msg::Failed`.
    CreateMilestone {
        repo: String,
        title: String,
        description: String,
        /// RFC 3339.
        due_on: Option<String>,
    },
    /// Change a milestone's title, due date or description; answered with
    /// `Msg::Done(Done::MilestoneChanged)` or `Msg::Failed`.
    EditMilestone(Box<vett_api::EditMilestoneReq>),
    /// Move the open items numbered `only` (those the confirm dialog listed) from `from`
    /// to `to`; answered with `Msg::Done(Done::MilestoneChanged)` or `Msg::Failed`.
    RollMilestone {
        repo: String,
        from: String,
        to: String,
        only: Vec<u64>,
    },
    /// Close `milestone`, first rolling the listed items into `roll.0` when given;
    /// `force` leaves open items where they are. Answered with
    /// `Msg::Done(Done::MilestoneChanged)` or `Msg::Failed`.
    CloseMilestone {
        repo: String,
        milestone: String,
        roll: Option<(String, Vec<u64>)>,
        force: bool,
    },
    /// List the worktree's files for `@` completion; answered with `Msg::Files`.
    ListFiles { worktree: String },
    /// Open claude in a new terminal window and record the launch; answered with
    /// `Msg::Done(Done::Launched)` or `Msg::Failed`.
    Launch(LaunchSpec),
    /// Create a task (`project` `None`: the one containing vett's working directory);
    /// answered with `Msg::Done(Done::TaskCreated)` or `Msg::Failed`.
    CreateTask {
        name: String,
        project: Option<String>,
        base: Option<String>,
        /// `urgent`, `high`, `normal` or `low`.
        priority: String,
        /// Open the launch form for it once created.
        launch: bool,
        /// The launch form's prompt, prefilled (e.g. from an issue).
        prompt: Option<String>,
        /// The issue (of the project's repository) the task is for.
        issue: Option<u64>,
        /// The pull request (of the project's repository) to fetch as base when `base` is unset.
        pr: Option<u64>,
    },
    /// Set task `id`'s priority; answered with `Msg::Done(Done::TaskUpdated)` or
    /// `Msg::Failed`.
    SetTaskPriority { id: String, priority: String },
    /// Abandon task `id`; answered with `Msg::Done(Done::TaskAbandoned)` or `Msg::Failed`.
    AbandonTask {
        id: String,
        slug: String,
        remove_worktree: bool,
        force: bool,
    },
    /// Delete task `id`; answered with `Msg::Done(Done::TaskDeleted)` or
    /// `Msg::TaskDeleteFailed`.
    DeleteTask {
        id: String,
        slug: String,
        remove_worktree: bool,
        force: bool,
        delete_branch: bool,
    },
    /// Ask the agent for a new task's base branch in `project` (none: the project vett was
    /// started in), for `issue` (`owner/name`, number) if given; answered with
    /// `Msg::BaseSuggested`.
    SuggestBase {
        project: Option<String>,
        issue: Option<(String, u64)>,
    },
    /// The settings of `project` (id; global when `None`); answered with `Msg::Settings`.
    FetchSettings { project: Option<String> },
    /// Set `key` in a scope; answered with `Msg::SettingSaved`.
    SetSetting {
        project: Option<String>,
        key: String,
        value: serde_json::Value,
    },
    /// Remove `key` from a scope (it inherits again); answered with `Msg::SettingSaved`.
    UnsetSetting {
        project: Option<String>,
        key: String,
    },
    /// The registered projects (for the settings scope picker); answered with `Msg::Projects`.
    FetchProjects,
    /// Open in the browser (`apps.browser`, else `xdg-open`/`open`, detached); failures come
    /// back as `Msg::Failed`.
    OpenUrl(String),
    /// Leave the alternate screen and raw mode, run `program args...` on the real terminal,
    /// then restore the TUI. Answered with `Msg::Resumed { tag, .. }`.
    Suspend {
        program: String,
        args: Vec<String>,
        tag: String,
    },
    /// Write `initial` to a temporary file named `*{suffix}`, open it in `$VISUAL`/`$EDITOR`
    /// (default `vi`) with the TUI suspended, and read it back. Answered with
    /// `Msg::Edited { target, .. }`.
    Edit {
        initial: String,
        suffix: String,
        target: EditTarget,
    },
    /// Resolve the profile, persona and context of a task's session (`launch-plan`);
    /// answered with `Msg::LaunchPlan`.
    LaunchPlan {
        task_id: String,
        project: String,
        /// The `@` references of the prompt so far.
        mentions: Vec<String>,
        /// The form's request number: only the answer to the latest one is applied.
        seq: u64,
        /// The Who row's profile or persona, and the Context row's explicit context.
        selection: vett_api::SelectionRequestDto,
    },
    /// The profiles and personas of `project` (id), for a start dialog's Who row; answered
    /// with `Msg::Selection`.
    FetchSelection { project: String },
    /// What `selection` resolves to for work of `kind` in `project` (the preview line of a
    /// start dialog); answered with `Msg::SelectionResolved` carrying `seq`.
    ResolveSelection {
        seq: u64,
        project: String,
        kind: String,
        selection: vett_api::SelectionRequestDto,
    },
    /// Open a terminal with the user's shell in worktree `path` of `project`; answered with
    /// `Msg::Done(Done::ShellOpened)` or `Msg::Failed`.
    OpenShell { path: String, project: String },
    /// Open `apps.vscode` (default `code`) at `path` of `project`; answered with
    /// `Msg::Done(Done::VscodeOpened)` or `Msg::Failed`.
    OpenVscode { path: String, project: String },
    /// Open claude without a prompt in a terminal in worktree `path` (one that belongs to no
    /// task); answered with `Msg::Done(Done::Launched)` or `Msg::Failed`.
    LaunchPlain { path: String, project: String },
    /// Prune the idle worktrees (never forced: dirty ones are kept); with `dry_run` only list
    /// them. Answered with `Msg::WorktreesPruned`.
    /// `only`: remove at most these (the confirmed dry run's list).
    PruneWorktrees {
        dry_run: bool,
        force: bool,
        suggested: bool,
        delete_branch: bool,
        only: Option<Vec<String>>,
    },
    /// A pull request or issue call of author form `session`; answered with `Msg::Author`.
    Author {
        session: u64,
        call: crate::views::author::AuthorCall,
    },
}

/// An interactive session to open for a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub task_id: String,
    pub slug: String,
    pub project: String,
    pub worktree: String,
    /// When `Some`, opens VS Code at this project root while the prompt directs the agent to `worktree`.
    pub workspace: Option<String>,
    pub launcher: String,
    pub prompt: String,
    /// Attached files, relative to the worktree.
    pub files: Vec<String>,
    pub mode: vett_launch::Mode,
    pub effort: Option<String>,
    /// `None`: agent's default.
    pub model: Option<String>,
    /// The persona's text, from the task's profile.
    pub persona: Option<String>,
}

/// An issue or pull request whose milestone or labels may be changed, with what it has now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRef {
    /// `owner/name`.
    pub repo: String,
    pub kind: ItemKindDto,
    pub number: u64,
    pub milestone: Option<String>,
    pub labels: Vec<String>,
    /// Issues: the sub-issue parent, as last fetched.
    pub parent: Option<u64>,
    /// Issues: the open blockers, as last fetched.
    pub blocked_by: Vec<u64>,
}

impl ItemRef {
    /// `owner/name#N`.
    pub fn label(&self) -> String {
        format!("{}#{}", self.repo, self.number)
    }
}

/// One review of a bulk post: the drafted run and the stored draft that was shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BulkPostItem {
    pub id: String,
    pub short_id: String,
    /// `owner/repo#N`.
    pub pr: String,
    pub title: String,
    pub expected: ReviewDraftDto,
}

/// What an [`Effect::Edit`] edits, so its result is applied to exactly that place, and only
/// while the same editor session is still open (messages that arrived during the edit are
/// handled before the result).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditTarget {
    /// Comment `index` of the draft of `review_id`, in draft editor session `session`.
    ReviewComment {
        review_id: String,
        session: u64,
        index: usize,
    },
    /// The summary of the draft of `review_id`, in draft editor session `session`.
    ReviewSummary { review_id: String, session: u64 },
    /// The body in author form `session` (a pull request or issue being written).
    AuthorBody { session: u64 },
    /// The JSON of a workflow in Settings › Workflows: a saved profile, or `None` for the
    /// current workspace.
    Workflow(Option<String>),
}
