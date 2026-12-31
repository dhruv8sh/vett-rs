//! Traits the core calls. Adapters implement them; `vett-testkit` provides fakes.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use async_trait::async_trait;
use serde_json::Value;
use uuid::Uuid;

use crate::Timestamp;
use crate::agent::AgentProcess;
use crate::authoring::{Comparison, Draft, DraftRequest, RepoFile};
use crate::base::{BaseContext, BaseSuggestion};
use crate::build::{BuildJob, BuildState, LoadSnapshot, StartedBuild};
use crate::ci::{Job, RawLog, WorkflowRun};
use crate::cost::{CostEntry, Metered};
use crate::error::{PortError, PortErrorKind};
use crate::event::{Event, NewEvent};
use crate::forge::{
    BoardInfo, BoardRef, CachedPr, Created, ForgeItem, Issue, IssueComment, IssueLinks,
    IssueRelations, ItemKind, Label, LabelEdit, LinkedPr, ListQuery, MergeMethod, Milestone,
    MilestoneEdit, NewIssue, NewLabel, NewMilestone, NewPr, PrMergeInfo, ProjectItem, PullRequest,
};
use crate::ids::{BuildJobId, ProjectId, ReviewId, TaskId, WorkflowId, WorkflowRunId};
use crate::project::{Project, RepoSlug};
use crate::project_view::{ProjectSnapshot, ProjectView};
use crate::review::{
    FetchedPr, GuideCandidate, PostReview, ReviewGuide, ReviewRequest, ReviewRun, ReviewSpec,
    ReviewState, StartedReview,
};
use crate::selection::{Origin, PersonaRef, Profile, ProfileName};
use crate::settings::{AgentProfile, Scope};
use crate::task::Task;
use crate::vcs::{LocalBranch, RepoInfo, WorktreeEntry, WorktreeGitStatus};
use crate::workflow::{
    self,
    step::{Check, Line, StartedCheck, StartedStep, Step, StepCommand, StepEnd},
};

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

pub trait IdGen: Send + Sync {
    fn new_uuid(&self) -> Uuid;
}

/// Receives every event after it has been persisted.
pub trait Publisher: Send + Sync {
    fn publish(&self, event: &Event);
}

#[async_trait]
pub trait Store: Send + Sync {
    /// Fails with `PortErrorKind::Conflict` when the id, name or root is already used.
    async fn insert_project(&self, project: &Project) -> Result<(), PortError>;
    async fn list_projects(&self) -> Result<Vec<Project>, PortError>;
    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError>;
    /// Returns whether a project was deleted. Conflict while tasks still belong to it.
    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError>;
    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError>;
    /// Events with `seq > after_seq`, oldest first, at most `limit`.
    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError>;
    /// The settings stored in `scope` (key to JSON value). An unknown project has none.
    async fn settings(&self, scope: Scope) -> Result<BTreeMap<String, Value>, PortError>;
    /// Stores `value` for `key` in `scope`, replacing any earlier one. `NotFound` when the
    /// scope's project does not exist. Deleting the project deletes its settings too.
    async fn set_setting(&self, scope: Scope, key: &str, value: &Value) -> Result<(), PortError>;
    /// Removes `key` from `scope`; returns whether it was stored.
    async fn delete_setting(&self, scope: Scope, key: &str) -> Result<bool, PortError>;
}

/// A profile file found by [`SelectionFiles::profiles`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileEntry {
    pub name: ProfileName,
    pub origin: Origin,
    pub path: PathBuf,
    /// A same-named profile from a higher-precedence place wins.
    pub shadowed: bool,
    /// Why the file cannot be used (unreadable, escapes its root, does not parse).
    pub error: Option<String>,
}

/// A persona file found by [`SelectionFiles::personas`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PersonaEntry {
    pub name: String,
    pub origin: Origin,
    pub path: PathBuf,
    pub size: u64,
    pub shadowed: bool,
}

/// Profiles, personas, context and review guides: trusted configuration read only from a
/// project's own clone (its registered root, never a pull request checkout, task worktree or
/// vett data directory) and the user's own directories.
#[async_trait]
pub trait SelectionFiles: Send + Sync {
    /// Guides found under `root`: `.claude/agents/*review*.md` (file name matched
    /// case-insensitively) and `.vett/prompts/review.md`, sorted by path. Only regular files
    /// inside `root` count.
    async fn candidates(&self, root: &Path) -> Result<Vec<GuideCandidate>, PortError>;
    /// Reads the file at `path`, relative to `root` or absolute. `Invalid` when it resolves
    /// (symlinks followed) outside `root`, is not a regular file, is larger than
    /// `MAX_SELECTION_FILE_BYTES` or is not UTF-8; `NotFound` when it does not exist. The
    /// returned path is relative to `root`.
    async fn read(&self, root: &Path, path: &str) -> Result<ReviewGuide, PortError>;
    /// Profiles from `<project>/.vett/profiles` then the user's directory; a project profile
    /// shadows a user one of the same name.
    async fn profiles(&self, project: Option<&Path>) -> Result<Vec<ProfileEntry>, PortError>;
    /// Personas in lookup order: project `.vett/personas`, legacy `.vett/prompts/review.md`
    /// (as `review`), project `.claude/agents`, user personas, user agents.
    async fn personas(&self, project: Option<&Path>) -> Result<Vec<PersonaEntry>, PortError>;
    async fn read_profile(
        &self,
        project: Option<&Path>,
        name: &ProfileName,
    ) -> Result<Profile, PortError>;
    /// The persona text (frontmatter of agent files removed). A path containing `/` is a
    /// path in the project clone (or, for `Origin::User`, in the user's personas directory);
    /// it goes through the same escape and size checks as every other file.
    async fn read_persona(
        &self,
        project: Option<&Path>,
        persona: &PersonaRef,
    ) -> Result<String, PortError>;
}

#[async_trait]
pub trait Forge: Send + Sync {
    async fn list_prs(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<PullRequest>, PortError>;
    async fn list_issues(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<Issue>, PortError>;
    /// Login of the authenticated user.
    async fn current_user(&self) -> Result<String, PortError>;
    /// Open pull requests in `repo` that request the current user's review (draft PRs
    /// included; `is_draft` tells them apart).
    async fn review_requests(&self, repo: &RepoSlug) -> Result<Vec<ReviewRequest>, PortError>;
    /// Open pull requests in `repo` requesting the current user's review, at most `limit`.
    async fn review_requests_limited(
        &self,
        repo: &RepoSlug,
        limit: u32,
    ) -> Result<Vec<ReviewRequest>, PortError> {
        let mut items = self.review_requests(repo).await?;
        items.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(items)
    }
    /// Metadata of one pull request, whether or not the current user was asked to review it.
    /// `NotFound` when it does not exist.
    async fn pull_info(&self, repo: &RepoSlug, number: u64) -> Result<ReviewRequest, PortError>;
    /// The current head commit SHA of pull request `number`. `NotFound` when it does not exist.
    async fn pr_head(&self, repo: &RepoSlug, number: u64) -> Result<String, PortError>;
    /// Submits a review of pull request `number`; returns the review's web URL.
    async fn post_review(
        &self,
        repo: &RepoSlug,
        number: u64,
        review: &PostReview,
    ) -> Result<String, PortError>;
    /// The web URL of a review of pull request `number` already submitted by the current
    /// user with the commit, verdict and body of `review` (and, without a body, its inline
    /// comments), if there is one. Checked before posting
    /// so a post whose outcome was lost (the daemon died after GitHub accepted it) is not
    /// submitted a second time.
    async fn find_review(
        &self,
        repo: &RepoSlug,
        number: u64,
        review: &PostReview,
    ) -> Result<Option<String>, PortError>;
    /// Issue `number` of `repo`, with its body (no linked PRs, no board status). `NotFound`
    /// when it does not exist, `Invalid` when it is a pull request.
    async fn issue(&self, repo: &RepoSlug, number: u64) -> Result<ForgeItem, PortError>;
    /// The comments of issue `number` of `repo`, oldest first.
    async fn issue_comments(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<Vec<IssueComment>, PortError>;
    /// Every milestone of `repo`, open and closed.
    async fn list_milestones(&self, repo: &RepoSlug) -> Result<Vec<Milestone>, PortError>;
    /// The issues (not pull requests; any state) in milestone `number` of `repo`.
    async fn milestone_items(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<Vec<ForgeItem>, PortError>;
    /// The pull requests (any state; merged ones `Merged`) assigned to milestone `number`
    /// of `repo` directly.
    async fn milestone_pull_requests(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<Vec<ForgeItem>, PortError>;
    /// Creates a *draft* release of `repo` (not published: nobody is notified and the tag
    /// is not made until someone publishes it).
    async fn create_draft_release(
        &self,
        repo: &RepoSlug,
        release: &crate::forge::NewRelease,
    ) -> Result<crate::forge::Release, PortError>;
    /// The pull requests linked to (closing) each issue of milestone `number` of `repo`,
    /// fetched in one go: issue number to its PRs. Issues without any may be absent.
    async fn milestone_linked_prs(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<HashMap<u64, Vec<LinkedPr>>, PortError>;
    /// Comments `body` on issue or pull request `number` of `repo`; the comment's URL.
    async fn add_comment(
        &self,
        repo: &RepoSlug,
        number: u64,
        body: &str,
    ) -> Result<String, PortError>;
    /// Adds `logins` to the assignees of issue `number` of `repo` (keeping the others).
    async fn add_assignees(
        &self,
        repo: &RepoSlug,
        number: u64,
        logins: &[String],
    ) -> Result<(), PortError>;
    /// Every open issue of `repo` (all issues with `closed`) with its parent, blockers and
    /// closing pull requests, plus a stub ([`GraphIssue::stub`]) of each parent and blocker
    /// it names, which may be closed or in another repository.
    ///
    /// [`GraphIssue::stub`]: crate::issue_graph::GraphIssue::stub
    async fn issue_graph(
        &self,
        repo: &RepoSlug,
        closed: bool,
    ) -> Result<Vec<crate::issue_graph::GraphIssue>, PortError>;
    /// The projects (boards) that issues and pull requests `numbers` of `repo` are on, each
    /// with the item's Status, fetched in batches (never one request per item): number to
    /// its project items, in the forge's order. Numbers on no project may be absent.
    async fn project_items(
        &self,
        repo: &RepoSlug,
        numbers: &[u64],
    ) -> Result<HashMap<u64, Vec<ProjectItem>>, PortError>;
    /// The sub-issue parent and open blockers of issues `numbers` of `repo`, fetched in
    /// batches (never one request per issue). Issues with neither may be absent.
    async fn issue_relations(
        &self,
        repo: &RepoSlug,
        numbers: &[u64],
    ) -> Result<HashMap<u64, IssueRelations>, PortError>;
    /// Creates a milestone. `Conflict` when `repo` already has one with that title.
    async fn create_milestone(
        &self,
        repo: &RepoSlug,
        milestone: &NewMilestone,
    ) -> Result<Milestone, PortError>;
    /// Changes milestone `number` of `repo` (title, description, due date, open/closed).
    async fn update_milestone(
        &self,
        repo: &RepoSlug,
        number: u64,
        edit: &MilestoneEdit,
    ) -> Result<Milestone, PortError>;
    /// Deletes milestone `number` of `repo` (its items are left in no milestone).
    async fn delete_milestone(&self, repo: &RepoSlug, number: u64) -> Result<(), PortError>;
    /// How many review threads of pull requests `numbers` of `repo` are neither resolved
    /// nor outdated, fetched in batches (never one request per pull request). Numbers that
    /// are not pull requests may be absent.
    async fn unresolved_threads(
        &self,
        repo: &RepoSlug,
        numbers: &[u64],
    ) -> Result<HashMap<u64, u32>, PortError>;
    /// The reviews of pull request `number` and the threads nobody resolved, with their texts.
    async fn pr_feedback(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<crate::forge::PrFeedback, PortError> {
        Err(PortError::new(
            PortErrorKind::NotFound,
            format!("the reviews of {repo}#{number} cannot be read"),
        ))
    }
    /// Every label of `repo`.
    async fn list_labels(&self, repo: &RepoSlug) -> Result<Vec<Label>, PortError>;
    /// Puts item `number` in the existing milestone titled `milestone`, or takes it out of
    /// its milestone (`None`).
    async fn set_milestone(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        milestone: Option<&str>,
    ) -> Result<(), PortError>;
    /// Pull request `number`'s state, mergeability, checks and the merge methods `repo`
    /// allows.
    async fn pr_merge_info(&self, repo: &RepoSlug, number: u64) -> Result<PrMergeInfo, PortError>;
    /// Merges pull request `number` with `method`, only while its head is still `head_sha`.
    async fn merge_pr(
        &self,
        repo: &RepoSlug,
        number: u64,
        method: MergeMethod,
        head_sha: &str,
    ) -> Result<(), PortError>;
    /// Changes the branch pull request `number` merges into.
    async fn set_pr_base(&self, repo: &RepoSlug, number: u64, base: &str) -> Result<(), PortError>;
    /// Issue `number`'s blockers, sub-issues and dependents. `NotFound` when there is no
    /// such issue.
    async fn issue_links(&self, repo: &RepoSlug, number: u64) -> Result<IssueLinks, PortError>;
    /// Marks pull request `number` as a draft (`true`) or ready for review (`false`).
    async fn set_pr_draft(
        &self,
        repo: &RepoSlug,
        number: u64,
        draft: bool,
    ) -> Result<(), PortError>;
    /// Adds and removes existing labels of item `number`, and answers its labels after the
    /// change. Never creates a label.
    async fn edit_labels(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        edit: &LabelEdit,
    ) -> Result<Vec<String>, PortError>;
    /// Creates label `label` in `repo` and returns it as GitHub stored it.
    async fn create_label(&self, repo: &RepoSlug, label: &NewLabel) -> Result<Label, PortError>;
    /// Makes issue `child` a sub-issue of issue `parent` (replacing any parent it had), or
    /// of no issue (`None`; nothing to do when it has none).
    async fn set_parent(
        &self,
        repo: &RepoSlug,
        child: u64,
        parent: Option<u64>,
    ) -> Result<(), PortError>;
    /// Marks issue `number` as blocked by issue `by` (`blocked`), or no longer blocked by it.
    async fn set_blocked_by(
        &self,
        repo: &RepoSlug,
        number: u64,
        by: u64,
        blocked: bool,
    ) -> Result<(), PortError>;
    /// The open pull request whose head is branch `head` of `repo`, if any.
    async fn pr_for_head(&self, repo: &RepoSlug, head: &str) -> Result<Option<Created>, PortError>;
    /// Opens a pull request. `Conflict` when one already exists for the head (its URL is
    /// the hint, when the forge says it).
    async fn create_pr(&self, repo: &RepoSlug, pr: &NewPr) -> Result<Created, PortError>;
    /// Creates an issue (with an existing milestone and labels only).
    async fn create_issue(&self, repo: &RepoSlug, issue: &NewIssue) -> Result<Created, PortError>;
    /// The board `board` of `repo`'s owner (or of the repository) and its Status options.
    /// `NotFound` when there is no such board.
    async fn board(&self, repo: &RepoSlug, board: &BoardRef) -> Result<BoardInfo, PortError>;
    /// Adds the issue or pull request at `url` to `board` and, with `status`, sets its
    /// Status field to that option (which must exist).
    async fn add_to_board(
        &self,
        repo: &RepoSlug,
        board: &BoardRef,
        url: &str,
        status: Option<&str>,
    ) -> Result<(), PortError>;
    /// The projects linked to `repo` (`repository.projectsV2`), as (number, title).
    async fn linked_boards(&self, repo: &RepoSlug) -> Result<Vec<(u64, String)>, PortError>;
    /// The views of project `board` (resolved like [`Forge::board`]).
    async fn project_views(
        &self,
        repo: &RepoSlug,
        board: &BoardRef,
    ) -> Result<Vec<ProjectView>, PortError>;
    /// The items of project `board` matching `filter` (GitHub's view filter syntax; every
    /// item when `None`) with their field values, and the project's fields.
    async fn project_snapshot(
        &self,
        repo: &RepoSlug,
        board: &BoardRef,
        filter: Option<&str>,
    ) -> Result<ProjectSnapshot, PortError>;
    /// The newest workflow runs of `repo`, at most `limit`, newest first.
    async fn workflow_runs(
        &self,
        repo: &RepoSlug,
        limit: u32,
    ) -> Result<Vec<WorkflowRun>, PortError>;
    /// The jobs of the latest attempt of workflow run `run`, with their steps.
    async fn run_jobs(&self, repo: &RepoSlug, run: u64) -> Result<Vec<Job>, PortError>;
    /// The end of finished job `job`'s log, as the forge has it: untrusted text (see
    /// [`crate::ci::log_end`]). `NotFound` while the job runs and once the log has expired.
    async fn job_log(&self, repo: &RepoSlug, job: u64) -> Result<RawLog, PortError>;
    /// Runs the failed jobs of finished run `run` again, with the jobs that depend on them.
    /// `Invalid` when the forge says it cannot.
    async fn rerun_failed_jobs(&self, repo: &RepoSlug, run: u64) -> Result<(), PortError>;
    /// Both GitHub API budgets. `fresh` asks GitHub now; otherwise a recent reading may be
    /// returned. Reading them costs no budget.
    async fn rate_limits(&self, fresh: bool) -> Result<crate::ratelimit::RateLimits, PortError> {
        let _ = fresh;
        Err(PortError::new(
            PortErrorKind::Unavailable,
            "this forge does not report rate limits",
        ))
    }
    /// The budget settings to route reads by (see [`crate::ratelimit::is_low`]).
    fn set_budget_policy(&self, policy: crate::ratelimit::BudgetPolicy) {
        let _ = policy;
    }
}

#[async_trait]
pub trait Vcs: Send + Sync {
    /// Fails with `PortErrorKind::NotFound` when `path` is not inside a git repository. The
    /// root it reports is canonical (symlinks resolved).
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError>;
    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError>;
    /// Whether the worktree at `path` has uncommitted changes (tracked or untracked).
    async fn is_dirty(&self, path: &Path) -> Result<bool, PortError>;
    /// Commits reachable from the worktree at `path`'s `HEAD` that no remote-tracking branch
    /// has (as last fetched). A branch never pushed counts all its commits.
    async fn unpushed_commits(&self, path: &Path) -> Result<u64, PortError>;
    /// Like [`Vcs::unpushed_commits`], but also leaving out the commits `rev` has: what the
    /// worktree at `path` added past `rev`. Fails when `rev` does not exist.
    async fn commits_past(&self, path: &Path, rev: &str) -> Result<u64, PortError>;
    /// Commits reachable from `rev` that no branch, tag, remote-tracking branch or
    /// `refs/vett/` ref of the repository at `root` reaches: what removing a detached
    /// checkout of `rev` would orphan.
    async fn unreferenced_commits(&self, root: &Path, rev: &str) -> Result<u64, PortError>;
    /// Whether the local branch `branch` exists in the repository at `root`.
    async fn branch_exists(&self, root: &Path, branch: &str) -> Result<bool, PortError>;
    /// The branches of the remote `origin` as last fetched (`refs/remotes/origin/*`, without
    /// the `origin/` prefix and without `HEAD`), most recently committed to first, at most
    /// `limit`. Empty when there is no such remote.
    async fn remote_branches(&self, root: &Path, limit: usize) -> Result<Vec<String>, PortError>;
    /// Creates `branch` from `base` and checks it out in a new worktree at `path`, creating
    /// missing parent directories. A `base` that is no local ref but a branch of `origin`
    /// (`refs/remotes/origin/<base>`) starts from that remote branch; a `base` given as a
    /// remote-tracking ref (`refs/remotes/...`) also becomes the branch's upstream. `Conflict` when the branch or a non-empty `path` already
    /// exists, `NotFound` when `base` does not exist. On failure nothing is left behind.
    async fn create_worktree(
        &self,
        root: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<(), PortError>;
    /// Removes the worktree at `path`. `Conflict` when it has local changes and `force` is
    /// false. Succeeds when `path` is not a worktree (any more).
    async fn remove_worktree(&self, root: &Path, path: &Path, force: bool)
    -> Result<(), PortError>;
    /// Every local branch with its commits no remote has and its commits beyond `default`
    /// (the remote-tracking `origin/<default>` when it exists, else the local `default`).
    async fn local_branches(
        &self,
        root: &Path,
        default: &str,
    ) -> Result<Vec<LocalBranch>, PortError>;
    /// Force-deletes the local branch. Succeeds when it does not exist.
    async fn delete_branch(&self, root: &Path, branch: &str) -> Result<(), PortError>;
    /// Whether local branch `branch` is fully merged into `HEAD` (or does not exist).
    async fn is_branch_merged(&self, root: &Path, branch: &str) -> Result<bool, PortError>;
    /// Whether local branch `branch` has commits that no other branch has, local or remote.
    /// Its own remote copy does not count. `false` when it does not exist.
    async fn has_own_commits(&self, root: &Path, branch: &str) -> Result<bool, PortError>;
    /// Deletes the local branch with `-d` unless `force` (`-D`). Returns `Conflict` when
    /// `!force` and the branch has unmerged commits. Succeeds when it does not exist.
    async fn delete_branch_checked(
        &self,
        root: &Path,
        branch: &str,
        force: bool,
    ) -> Result<(), PortError>;
    /// Fetches pull request `number` of `repo` from the remote whose URL names `repo` (the
    /// remote `origin` when none does) into `refs/vett/review/<id>/head` and its
    /// base branch into `refs/vett/review/<id>/base` (refs private to review `id`, so
    /// concurrent reviews never share a moving ref); returns both commit SHAs. `Invalid` when
    /// `base_ref` starts with `-`. Callers serialize git operations per repository.
    async fn fetch_pr(
        &self,
        root: &Path,
        repo: &RepoSlug,
        id: ReviewId,
        number: u64,
        base_ref: &str,
    ) -> Result<FetchedPr, PortError>;
    /// Fetches pull request `number` of `repo` into `refs/vett/pr/<number>/head` and
    /// returns the resolved head commit SHA (works for both same-repo and fork PRs).
    async fn fetch_pr_head(
        &self,
        root: &Path,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<String, PortError>;
    /// Fetches branch `branch` from the remote whose URL names `repo` (the remote `origin`
    /// when none does) into its remote-tracking ref; returns that ref
    /// (`refs/remotes/<remote>/<branch>`) and the commit it points at. `NotFound` when the
    /// remote has no such branch, `Invalid` when `branch` starts with `-`.
    async fn fetch_branch(
        &self,
        root: &Path,
        repo: &RepoSlug,
        branch: &str,
    ) -> Result<(String, String), PortError>;
    /// Deletes every ref under `prefix` (which must start with `refs/vett/`). Succeeds when
    /// there are none.
    async fn delete_refs(&self, root: &Path, prefix: &str) -> Result<(), PortError>;
    /// Removes the directory at `path` if it exists and is empty; otherwise does nothing.
    async fn remove_empty_dir(&self, path: &Path) -> Result<(), PortError>;
    /// Checks `rev` out, detached, in a new worktree at `path`, creating missing parent
    /// directories. Remove it with `remove_worktree(root, path, true)`.
    async fn add_detached_worktree(
        &self,
        root: &Path,
        path: &Path,
        rev: &str,
    ) -> Result<(), PortError>;
    /// Compares local branch `branch` with `base`: the remote-tracking branch of the remote
    /// whose URL names `repo` (`origin` when none does) when it exists, else the local
    /// branch `base`. The diff is cut to `max_diff` bytes. `NotFound` when either is
    /// missing.
    async fn compare(
        &self,
        root: &Path,
        repo: &RepoSlug,
        base: &str,
        branch: &str,
        max_diff: usize,
    ) -> Result<Comparison, PortError>;
    /// Whether local branch `branch` was committed to after `since` (in a later second) and its tip is
    /// contained in `base` (resolved like `compare`'s base): work that landed without a
    /// pull request vett saw. A branch whose tip is older than `since` (nothing committed
    /// since the task began) is never merged. `false` when either branch is missing.
    async fn merged_since(
        &self,
        root: &Path,
        repo: &RepoSlug,
        base: &str,
        branch: &str,
        since: Timestamp,
    ) -> Result<bool, PortError>;
    /// Pushes local branch `branch` to the branch of the same name on the remote whose URL
    /// names `repo` (`origin` when none does), setting it as upstream. Never forces:
    /// `Conflict` when the remote rejects it. Returns the remote's name.
    async fn push_branch(
        &self,
        root: &Path,
        repo: &RepoSlug,
        branch: &str,
    ) -> Result<String, PortError>;
    /// Files at the tip of `branch` (resolved like `compare`'s base): each of `paths` that
    /// exists and the files directly in each of `dirs`, read from git's object store (never
    /// a checkout). Files that are not UTF-8 or larger than `max_bytes` are skipped; so is
    /// everything when `branch` does not resolve.
    async fn files_at(
        &self,
        root: &Path,
        repo: &RepoSlug,
        branch: &str,
        paths: &[&str],
        dirs: &[&str],
        max_bytes: usize,
    ) -> Result<Vec<RepoFile>, PortError>;
    /// Offline git status of the worktree at `path` (unpushed commits and whether its work is
    /// merged into `default_branch`). Never touches the network.
    async fn worktree_git_status(
        &self,
        root: &Path,
        path: &Path,
        default_branch: &str,
        since: Option<Timestamp>,
    ) -> Result<WorktreeGitStatus, PortError>;
    /// What is in the worktree at `path` now, uncommitted and untracked files (but not ignored
    /// ones) included: a revision for [`changes`](Self::changes). Changes neither the
    /// worktree nor its index.
    async fn snapshot(&self, path: &Path) -> Result<String, PortError> {
        Err(PortError::internal(format!(
            "cannot take a snapshot of {}",
            path.display()
        )))
    }
    /// What changed from one snapshot of the worktree at `path` to another, the diff cut to
    /// `max_diff` bytes.
    async fn changes(
        &self,
        path: &Path,
        _from: &str,
        _to: &str,
        _max_diff: usize,
    ) -> Result<workflow::prompt::Changes, PortError> {
        Err(PortError::internal(format!(
            "cannot compare snapshots of {}",
            path.display()
        )))
    }
}

/// Disk usage and build-output cleanup of worktrees. The walks block; an adapter runs them
/// off the async runtime. [`crate::services::disk::InlineDisk`] runs them in place.
#[async_trait]
pub trait Disk: Send + Sync {
    /// Bytes under `path` (never following symlinks).
    async fn dir_size(&self, path: &Path) -> u64;
    /// The worktree's size and its build output's.
    async fn sizes(&self, root: &Path) -> crate::services::disk::Sizes;
    /// The worktree's cargo build directory, when it has one.
    async fn build_dir(&self, root: &Path) -> Option<PathBuf>;
    /// Deletes the directory `path` and everything in it.
    async fn remove_dir_all(&self, path: &Path) -> Result<(), PortError>;
}

#[async_trait]
pub trait TaskStore: Send + Sync {
    /// `Conflict` when the id, or the slug within the project, is already used.
    async fn insert_task(&self, task: &Task) -> Result<(), PortError>;
    /// Replaces the mutable fields of the task with `task.id` (kind, owner, owned paths,
    /// status, `pr_number`, `priority`, `updated_at`). Returns whether it existed.
    async fn update_task(&self, task: &Task) -> Result<bool, PortError>;
    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, PortError>;
    /// Oldest first (by `created_at`, then slug); all projects when `project` is `None`.
    async fn list_tasks(&self, project: Option<ProjectId>) -> Result<Vec<Task>, PortError>;
    /// Replaces locally cached pull request states for `project` (used offline by worktree
    /// suggestions).
    async fn upsert_cached_prs(
        &self,
        project: ProjectId,
        prs: &[CachedPr],
    ) -> Result<(), PortError> {
        let _ = (project, prs);
        Ok(())
    }
    /// Lists locally cached pull requests (for `project` alone when given).
    async fn list_cached_prs(
        &self,
        project: Option<ProjectId>,
    ) -> Result<Vec<CachedPr>, PortError> {
        let _ = project;
        Ok(Vec::new())
    }
    /// Deletes the task with `id`, returning whether a row existed.
    async fn delete_task(&self, id: TaskId) -> Result<bool, PortError>;
}

/// The Claude Code sessions running on this machine.
#[async_trait]
pub trait Processes: Send + Sync {
    /// Live sessions that have a known working directory. A session started by another
    /// session is not reported separately.
    async fn agents(&self) -> Result<Vec<AgentProcess>, PortError>;
}

/// CPU count, load average and available memory of the machine.
pub trait SystemLoad: Send + Sync {
    fn snapshot(&self) -> LoadSnapshot;
}

#[async_trait]
pub trait BuildRunner: Send + Sync {
    /// Runs `command` with `sh -c` in `cwd`, appending stdout and stderr to `log`.
    /// `cancel` ends the whole process tree; `done` then resolves to `Cancelled`.
    async fn start(&self, command: &str, cwd: &Path, log: &Path)
    -> Result<StartedBuild, PortError>;

    /// Stops what a previous daemon started for the build whose output went to `log` and
    /// left running when it died. Returns how many process groups it stopped. Runners that
    /// leave nothing running need not implement it.
    async fn reap(&self, log: &Path) -> Result<usize, PortError> {
        let _ = log;
        Ok(0)
    }
}

/// What a remote runner needs to stage and run one build. Never holds credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteStage {
    pub job: BuildJobId,
    /// Names the job's directory on the remote, e.g. the project's name.
    pub project: String,
    /// The local tree copied to the remote: the task's worktree or the project's root.
    pub source_root: PathBuf,
    /// Where to run, relative to `source_root` (empty for the root itself).
    pub rel_cwd: PathBuf,
    /// Run with `sh -c`.
    pub command: String,
    /// Combined stdout and stderr are appended here.
    pub log: PathBuf,
}

pub struct StartedRemoteBuild {
    pub build: StartedBuild,
    /// The staged source tree on the remote, kept so artifacts can be fetched later.
    pub source: String,
}

/// Runs builds on one configured remote host.
///
/// `start` returns only once the command's remote process exists. Every `Err` from it means
/// no remote process was started (staging or connecting failed), which is what makes a
/// fallback to a local build safe.
#[async_trait]
pub trait RemoteBuildRunner: Send + Sync {
    async fn start(&self, stage: &RemoteStage) -> Result<StartedRemoteBuild, PortError>;

    /// Copies `paths` (relative, already checked by `build::validate_artifact_path`) from the
    /// staged `source` into the existing local `destination`, keeping their layout. Refuses
    /// paths that resolve outside `source` through a symlink.
    async fn fetch_artifacts(
        &self,
        source: &str,
        destination: &Path,
        paths: &[PathBuf],
    ) -> Result<(), PortError>;

    /// Stops what a previous daemon started on this host for the build whose output went
    /// to `log` and left running when it died: the remote process group, as `cancel` would.
    /// Returns how many groups it stopped. The local `ssh` is the local runner's to reap.
    async fn reap(&self, log: &Path) -> Result<usize, PortError> {
        let _ = log;
        Ok(0)
    }
}

#[async_trait]
pub trait BuildStore: Send + Sync {
    async fn insert_build(&self, job: &BuildJob) -> Result<(), PortError>;
    /// Updates only the changeable fields of the row with `job.id`: `priority`, `state`,
    /// `started_at`, `finished_at`, `exit_code` and `reason`. The rest (command, cwd, requester,
    /// `queued_at`, log, ...) is immutable and ignored. Returns whether the row existed.
    async fn update_build(&self, job: &BuildJob) -> Result<bool, PortError>;
    async fn get_build(&self, id: BuildJobId) -> Result<Option<BuildJob>, PortError>;
    /// Newest `queued_at` first, at most `limit`; every state when `states` is empty.
    async fn list_builds(
        &self,
        states: &[BuildState],
        limit: u32,
    ) -> Result<Vec<BuildJob>, PortError>;
}

#[async_trait]
pub trait ReviewAgent: Send + Sync {
    /// Starts reviewing `spec.base_rev...spec.head_rev` in `spec.cwd`, appending its output
    /// stream to `spec.log`. `cancel` stops it; `done` then resolves to `Cancelled`.
    async fn start(&self, spec: &ReviewSpec) -> Result<StartedReview, PortError>;

    /// Stops what a previous daemon started for the review whose output went to `log` and
    /// left running when it died. Returns how many processes it stopped. Agents that leave
    /// nothing running need not implement it.
    async fn reap(&self, log: &std::path::Path) -> Result<usize, PortError> {
        let _ = log;
        Ok(0)
    }
}

#[async_trait]
pub trait ReviewStore: Send + Sync {
    /// `Conflict` when the id is already used.
    async fn insert_review(&self, run: &ReviewRun) -> Result<(), PortError>;
    /// Updates only the changeable fields of the row with `run.id`: `state`, `draft`,
    /// `reason`, `started_at`, `finished_at`, `posted_at`, `head_sha`, `cost_micros`,
    /// `too_large` and `interruptions`. The rest is immutable and ignored. Returns whether the row existed.
    async fn update_review(&self, run: &ReviewRun) -> Result<bool, PortError>;
    async fn get_review(&self, id: ReviewId) -> Result<Option<ReviewRun>, PortError>;
    /// Removes the row with `id`. Returns whether it existed.
    async fn delete_review(&self, id: ReviewId) -> Result<bool, PortError>;
    /// Newest `queued_at` first (then id), at most `limit`; every state when `states` is
    /// empty.
    async fn list_reviews(
        &self,
        states: &[ReviewState],
        limit: u32,
    ) -> Result<Vec<ReviewRun>, PortError>;
    /// Paginated review listing, newest `queued_at` first (then id).
    async fn list_reviews_page(
        &self,
        states: &[ReviewState],
        project: Option<ProjectId>,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<ReviewRun>, PortError> {
        let mut all = self
            .list_reviews(states, limit.saturating_add(offset).max(500))
            .await?;
        if let Some(pid) = project {
            all.retain(|r| r.project == pid);
        }
        Ok(all
            .into_iter()
            .skip(usize::try_from(offset).unwrap_or(usize::MAX))
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .collect())
    }
}

/// Asks an agent which branch a new task should start from.
#[async_trait]
pub trait BaseAdvisor: Send + Sync {
    /// The agent's pick, unchecked: callers validate it with `base::validate`; with what
    /// the call cost when the agent reports it. `Missing` when the agent is not installed.
    async fn suggest_base(
        &self,
        ctx: &BaseContext,
        profile: &AgentProfile,
    ) -> Result<Metered<BaseSuggestion>, PortError>;
}

/// Writes the title and body of a pull request or an issue with an agent.
#[async_trait]
pub trait DraftWriter: Send + Sync {
    /// The agent's draft, unchecked: callers clean it with `authoring::clean_draft`; with
    /// what the call cost when the agent reports it.
    /// `guidance` are the user's context files (trusted configuration), `request` the
    /// untrusted data. `Missing` when the agent is not installed.
    async fn write_draft(
        &self,
        request: &DraftRequest,
        guidance: &[ReviewGuide],
        profile: &AgentProfile,
    ) -> Result<Metered<Draft>, PortError>;
}

/// Keeps the machine from sleeping (and idling into sleep) while a guard is held.
pub trait SleepInhibitor: Send + Sync {
    /// Takes one inhibitor; `reason` says why (shown by the system). It lasts until the
    /// guard is released or dropped.
    fn acquire(&self, reason: &str) -> Result<Box<dyn InhibitGuard>, PortError>;
}

/// A held sleep inhibitor. Dropping it releases it too.
pub trait InhibitGuard: Send {
    /// Lets go of the inhibitor.
    fn release(self: Box<Self>) {}
}

/// Shows desktop notifications.
pub trait Notifier: Send + Sync {
    /// Shows `notification` without waiting for it (a click on its action opens
    /// `action_url`). Never blocks the caller.
    fn notify(&self, notification: &crate::notify::Notification) -> Result<(), PortError>;
}

/// Where vett's release tags come from (`vX.Y.Z`), read without a checkout.
#[async_trait]
pub trait ReleaseSource: Send + Sync {
    /// Every tag name of the release repository, e.g. `v0.4.1`.
    async fn release_tags(&self) -> Result<Vec<String>, PortError>;
}

/// Small named values the daemon keeps across restarts (e.g. the review requests it has
/// already notified about).
#[async_trait]
pub trait StateStore: Send + Sync {
    async fn get_state(&self, key: &str) -> Result<Option<Value>, PortError>;
    /// Stores `value` under `key`, replacing any earlier one; `None` removes it.
    async fn put_state(&self, key: &str, value: Option<&Value>) -> Result<(), PortError>;
}

/// An agent's CLI, called once for a step of a workflow. See [`workflow::step`].
pub trait StepAgent: Send + Sync {
    /// How to run it for `step`; `dir` holds the schema's file and is the call's own.
    fn command(&self, step: &Step, dir: &Path) -> Result<StepCommand, PortError>;
    /// What a line of its output is good for.
    fn line(&self, line: &str) -> Line;
    /// How it ended: whether it exited with 0, the lines kept, and its error output.
    fn read(&self, ok: bool, kept: &str, stderr: &str) -> StepEnd;
    /// The models known to work, for people and planners to choose from.
    fn models(&self) -> Vec<String>;
}

/// Runs agents' steps as sessions of the daemon.
#[async_trait]
pub trait StepRunner: Send + Sync {
    async fn start(&self, step: Step) -> Result<StartedStep, PortError>;
    /// Ends the session; its `done` then resolves.
    fn stop(&self, session: &str);
    /// The last line the session shows.
    fn latest(&self, session: &str) -> Option<String>;
    fn options(&self) -> Vec<workflow::AgentOption>;
}

/// Runs the commands of check steps through the build queue.
#[async_trait]
pub trait CheckRunner: Send + Sync {
    async fn start(&self, check: Check) -> Result<StartedCheck, PortError>;
    /// Ends the check with this id; its `done` then resolves.
    async fn stop(&self, id: &str);
    /// The last line its command printed, or that it still waits for its turn.
    async fn latest(&self, id: &str) -> Option<String>;
}

/// Saved workflows and the runs of tasks through them.
#[async_trait]
pub trait WorkflowStore: Send + Sync {
    /// Adds the workflow, or replaces the one with its id. `Conflict` when another one has
    /// its name.
    async fn save_workflow(&self, workflow: &workflow::Workflow) -> Result<(), PortError>;
    async fn get_workflow(&self, id: WorkflowId) -> Result<Option<workflow::Workflow>, PortError>;
    /// By name.
    async fn list_workflows(&self) -> Result<Vec<workflow::Workflow>, PortError>;
    /// Whether there was one. Its runs stay: they have their own copy.
    async fn delete_workflow(&self, id: WorkflowId) -> Result<bool, PortError>;
    /// Adds the run, or replaces the one with its id.
    async fn save_run(&self, run: &workflow::WorkflowRun) -> Result<(), PortError>;
    async fn get_run(&self, id: WorkflowRunId) -> Result<Option<workflow::WorkflowRun>, PortError>;
    /// Newest first, of `project` and `task` only when given.
    async fn list_runs(
        &self,
        project: Option<ProjectId>,
        task: Option<TaskId>,
    ) -> Result<Vec<workflow::WorkflowRun>, PortError>;
}

/// What agent calls cost, one entry per call.
#[async_trait]
pub trait CostStore: Send + Sync {
    async fn insert_cost(&self, entry: &CostEntry) -> Result<(), PortError>;
    /// Entries with `ts >= since` (of `project` only, when given), oldest first.
    async fn list_costs(
        &self,
        since: Timestamp,
        project: Option<ProjectId>,
    ) -> Result<Vec<CostEntry>, PortError>;
}
