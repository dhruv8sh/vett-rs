//! Opening pull requests for tasks and creating issues. Each is two steps, so the user can
//! edit and confirm in between: a *plan* (checks, gathers context, lets an agent draft the
//! title and body; changes nothing anywhere) and a *create* (pushes and creates on the
//! forge, records it, emits the event).

use std::sync::Arc;

use serde_json::json;

use crate::authoring::{
    self, Draft, DraftRequest, ISSUE_TEMPLATE_DIR, IssueBrief, MAX_COMMITS, MAX_DIFF_BYTES,
    MAX_TEMPLATE_BYTES, PR_TEMPLATE_DIR, PrContext, clean_body, clean_title,
};
use crate::base::IssueContext;
use crate::error::{CoreError, CoreResult, PortError, PortErrorKind};
use crate::event::{EventKind, NewEvent};
use crate::forge::{
    BoardInfo, CachedPr, Created, ForgeItem, ItemKind, ItemState, LabelEdit, MilestoneState,
    NewIssue, NewPr,
};
use crate::ids::{ProjectId, TaskId};
use crate::ports::{Clock, DraftWriter, Forge, SelectionFiles, Store, TaskStore, Vcs};
use crate::project::{Project, RepoSlug};
use crate::review::ReviewGuide;
use crate::services::boards::BoardPrefs;
use crate::services::events::EventLog;
use crate::services::settings::SettingsService;
use crate::settings::AgentProfile;
use crate::task::{Task, TaskStatus};

/// Where the pull request template may be, in every spelling git could have it (git paths
/// are case-sensitive); `authoring::pick_pr_template` picks among those found.
const PR_TEMPLATE_FILES: [&str; 6] = [
    ".github/pull_request_template.md",
    ".github/PULL_REQUEST_TEMPLATE.md",
    "pull_request_template.md",
    "PULL_REQUEST_TEMPLATE.md",
    "docs/pull_request_template.md",
    "docs/PULL_REQUEST_TEMPLATE.md",
];

/// The agent that drafts, or why there is none. Only asked for when a draft is needed.
pub type WriterResult = Result<Arc<dyn DraftWriter>, PortError>;

/// What a pull request plan may be given instead of generated.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PrOptions {
    /// The base to open the pull request against; default: the task's base.
    pub base: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
}

/// A pull request ready to be confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrPlan {
    pub task: Task,
    pub project: Project,
    pub base: String,
    pub ahead: u32,
    /// The issue the task is for, if its name says so and it exists.
    pub issue: Option<ForgeItem>,
    pub draft: Draft,
    /// Whether an agent wrote (part of) the draft.
    pub generated: bool,
    /// The template the agent was given (its path).
    pub template: Option<String>,
}

/// A confirmed pull request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreatePr {
    pub base: Option<String>,
    pub title: String,
    pub body: String,
    pub draft: bool,
    /// Set after creating it (e.g. the linked issue's milestone); a failure is a warning.
    pub milestone: Option<String>,
    pub labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrCreated {
    pub task: Task,
    pub project: Project,
    pub base: String,
    pub created: Created,
    /// The remote the branch was pushed to.
    pub remote: String,
    /// What did not work after the pull request was opened.
    pub warnings: Vec<String>,
}

/// What an issue plan starts from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IssueOptions {
    /// A rough description for the agent to turn into a title and body.
    pub description: Option<String>,
    /// Where the description comes from (e.g. a review comment).
    pub source: Option<String>,
    pub milestone: Option<String>,
    pub title: Option<String>,
    pub body: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssuePlan {
    pub project: Project,
    pub draft: Draft,
    pub generated: bool,
    /// The issue templates the agent was given (their paths).
    pub templates: Vec<String>,
}

/// A confirmed issue.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CreateIssue {
    pub title: String,
    pub body: String,
    pub milestone: Option<String>,
    pub labels: Vec<String>,
    /// The Status to set on the project's configured board.
    pub status: Option<String>,
    /// The issue (of the same repository) to make it a sub-issue of.
    pub parent: Option<u64>,
    /// The issues (of the same repository) it is blocked by.
    pub blocked_by: Vec<u64>,
}

/// How linking a new issue to another one (as its parent or a blocker) went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkOutcome {
    pub number: u64,
    /// Why it was not linked (the issue exists regardless).
    pub error: Option<String>,
}

/// How adding a new issue to the configured board went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BoardOutcome {
    pub board: String,
    pub status: Option<String>,
    /// Why it was not added (the issue exists regardless).
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IssueCreated {
    pub project: Project,
    pub created: Created,
    pub title: String,
    pub board: Option<BoardOutcome>,
    pub parent: Option<LinkOutcome>,
    pub blocked_by: Vec<LinkOutcome>,
}

pub struct AuthoringService {
    store: Arc<dyn Store>,
    tasks: Arc<dyn TaskStore>,
    forge: Arc<dyn Forge>,
    vcs: Arc<dyn Vcs>,
    files: Arc<dyn SelectionFiles>,
    settings: Arc<SettingsService>,
    clock: Arc<dyn Clock>,
    events: Arc<EventLog>,
    boards: BoardPrefs,
    /// One creation at a time: a double submit finds the first one's pull request.
    lock: futures::lock::Mutex<()>,
}

fn invalid(message: impl Into<String>, hint: Option<String>) -> CoreError {
    CoreError::Invalid {
        message: message.into(),
        hint,
    }
}

impl AuthoringService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<dyn Store>,
        tasks: Arc<dyn TaskStore>,
        forge: Arc<dyn Forge>,
        vcs: Arc<dyn Vcs>,
        files: Arc<dyn SelectionFiles>,
        settings: Arc<SettingsService>,
        clock: Arc<dyn Clock>,
        events: Arc<EventLog>,
    ) -> Self {
        Self {
            store,
            tasks,
            forge,
            vcs,
            files,
            settings,
            clock,
            events,
            boards: BoardPrefs::new(),
            lock: futures::lock::Mutex::new(()),
        }
    }

    /// The board each repository's new issues go on (`[projects."owner/name"] board`).
    #[must_use]
    pub fn with_board_prefs(mut self, boards: BoardPrefs) -> Self {
        self.boards = boards;
        self
    }

    async fn project(&self, id: ProjectId) -> CoreResult<Project> {
        self.store
            .get_project(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("project {id}"),
            })
    }

    async fn task(&self, id: TaskId) -> CoreResult<(Task, Project)> {
        let task = self
            .tasks
            .get_task(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("task {id}"),
            })?;
        if task.status == TaskStatus::Abandoned {
            return Err(invalid(format!("task `{}` is abandoned", task.slug), None));
        }
        let project = self.project(task.project).await?;
        Ok((task, project))
    }

    /// The task's branch compared with `base`; `Invalid` without commits ahead.
    async fn ahead(
        &self,
        task: &Task,
        project: &Project,
        base: &str,
    ) -> CoreResult<authoring::Comparison> {
        let repo = project.require_repo()?;
        let cmp = self
            .vcs
            .compare(&project.root, repo, base, &task.branch, MAX_DIFF_BYTES)
            .await?;
        if cmp.ahead == 0 {
            return Err(invalid(
                format!(
                    "branch {} has no commits ahead of {base}: there is nothing to open a pull \
                     request for",
                    task.branch
                ),
                Some(format!("commit your work in {}", task.worktree.display())),
            ));
        }
        Ok(cmp)
    }

    /// The context files of `action`, read from the project's clone.
    async fn guidance(&self, project: &Project, action: &str) -> CoreResult<Vec<ReviewGuide>> {
        let (paths, _) = self.settings.context_files(project.id, action).await?;
        let mut out = Vec::with_capacity(paths.len());
        for path in paths {
            let guide = self
                .files
                .read(&project.root, &path)
                .await
                .map_err(|mut e| {
                    e.message = format!("context.{action}: {}", e.message);
                    e.hint = Some(format!(
                        "fix the file, or change the list with `vett config set context.{action}`"
                    ));
                    CoreError::from(e)
                })?;
            out.push(guide);
        }
        Ok(out)
    }

    /// Checks the task's branch, finds its issue and lets the agent draft what is not given.
    /// Changes nothing.
    pub async fn plan_pr(
        &self,
        writer: impl FnOnce() -> WriterResult,
        id: TaskId,
        options: PrOptions,
        profile: &AgentProfile,
    ) -> CoreResult<PrPlan> {
        let (task, project) = self.task(id).await?;
        let repo = project.require_repo()?.clone();
        let base = options.base.clone().unwrap_or_else(|| task.base.clone());
        let cmp = self.ahead(&task, &project, &base).await?;
        let number = task
            .issue
            .or_else(|| authoring::linked_issue(&task.name))
            .or_else(|| authoring::linked_issue(&task.slug));
        let issue = match number {
            Some(n) => self
                .forge
                .issue(&repo, n)
                .await
                .ok()
                .filter(|i| i.kind == ItemKind::Issue),
            None => None,
        };
        let given_title = options.title.as_deref().map(clean_title).transpose()?;
        let given_body = options
            .body
            .as_deref()
            .map(|b| authoring::close_issue(clean_body(b), issue.as_ref().map(|i| i.number)));
        if let (Some(title), Some(body)) = (&given_title, &given_body) {
            return Ok(PrPlan {
                task,
                project,
                base,
                ahead: cmp.ahead,
                issue,
                draft: Draft {
                    title: title.clone(),
                    body: body.clone(),
                },
                generated: false,
                template: None,
            });
        }
        let writer = writer()?;
        let files = self
            .vcs
            .files_at(
                &project.root,
                &repo,
                &base,
                &PR_TEMPLATE_FILES,
                &[PR_TEMPLATE_DIR],
                MAX_TEMPLATE_BYTES,
            )
            .await?;
        let template = authoring::pick_pr_template(&files);
        let guidance = self.guidance(&project, "pr_create").await?;
        let mut commits = cmp.commits.clone();
        commits.truncate(MAX_COMMITS);
        let request = DraftRequest::PullRequest(PrContext {
            repo,
            base: base.clone(),
            head: task.branch.clone(),
            stat: cmp.stat.clone(),
            diff: cmp.diff.clone(),
            diff_truncated: cmp.diff_truncated,
            commits,
            issue: issue.as_ref().map(|i| IssueContext {
                repo: i.repo.clone(),
                number: i.number,
                title: i.title.clone(),
                body: i.body.clone(),
                url: i.url.clone(),
            }),
            template: template.clone(),
        });
        let raw = writer
            .write_draft(&request, &guidance, profile)
            .await?
            .value;
        let mut draft = authoring::clean_draft(&raw, issue.as_ref().map(|i| i.number))?;
        if let Some(title) = given_title {
            draft.title = title;
        }
        if let Some(body) = given_body {
            draft.body = body;
        }
        Ok(PrPlan {
            task,
            project,
            base,
            ahead: cmp.ahead,
            issue,
            draft,
            generated: true,
            template: template.map(|t| t.path),
        })
    }

    /// Pushes the task's branch (never forced) and opens the pull request, then sets its
    /// milestone and labels (best effort), records its number on the task, moves the task to
    /// `in_review` (`task.updated`) when it can, and emits `pr.created`. `Conflict` when one is already open for the branch: its URL is the
    /// hint.
    pub async fn create_pr(&self, id: TaskId, pr: CreatePr) -> CoreResult<PrCreated> {
        let _guard = self.lock.lock().await;
        let (mut task, project) = self.task(id).await?;
        let repo_slug = project.require_repo()?.clone();
        let base = pr.base.clone().unwrap_or_else(|| task.base.clone());
        let title = clean_title(&pr.title)?;
        let body = clean_body(&pr.body);
        self.ahead(&task, &project, &base).await?;
        if let Some(existing) = self.forge.pr_for_head(&repo_slug, &task.branch).await? {
            return Err(already_open(&task.branch, &existing.url));
        }
        let remote = self.push(&task, &project).await?;
        let created = self
            .forge
            .create_pr(
                &repo_slug,
                &NewPr {
                    base: base.clone(),
                    head: task.branch.clone(),
                    title: title.clone(),
                    body,
                    draft: pr.draft,
                },
            )
            .await
            .map_err(|e| match (e.kind, e.hint.clone()) {
                (PortErrorKind::Conflict, Some(url)) => already_open(&task.branch, &url),
                _ => e.into(),
            })?;
        let mut warnings = self.copy_meta(&project, created.number, &pr).await;
        let from = task.status;
        task.pr_number = Some(created.number);
        task.updated_at = self.clock.now();
        if from.can_move_to(TaskStatus::InReview) {
            task.status = TaskStatus::InReview;
        }
        match self.tasks.update_task(&task).await {
            Ok(_) if task.status != from => {
                self.events
                    .emit(NewEvent {
                        kind: EventKind::TaskUpdated,
                        project: Some(project.id),
                        payload: json!({
                            "task": task.id,
                            "from": from,
                            "to": task.status,
                            "pr": created.number,
                        }),
                    })
                    .await?;
            }
            Ok(_) => {}
            Err(e) => {
                task.status = from;
                warnings.push(format!(
                    "could not record the pull request on the task: {e}"
                ));
            }
        }
        let _ = self
            .tasks
            .upsert_cached_prs(
                project.id,
                &[CachedPr {
                    project: project.id,
                    number: created.number,
                    head_ref: task.branch.clone(),
                    state: ItemState::Open,
                    updated_at: self.clock.now(),
                }],
            )
            .await;
        self.events
            .emit(NewEvent {
                kind: EventKind::PrCreated,
                project: Some(project.id),
                payload: json!({
                    "task": task.id,
                    "slug": task.slug,
                    "repo": repo_slug.to_string(),
                    "number": created.number,
                    "url": created.url,
                    "base": base,
                    "head": task.branch,
                    "draft": pr.draft,
                    "title": title,
                }),
            })
            .await?;
        Ok(PrCreated {
            task,
            project,
            base,
            created,
            remote,
            warnings,
        })
    }

    /// Pushes the task's branch, never forced; a rejected push is a `Conflict`.
    async fn push(&self, task: &Task, project: &Project) -> CoreResult<String> {
        let repo = project.require_repo()?;
        self.vcs
            .push_branch(&project.root, repo, &task.branch)
            .await
            .map_err(|e| {
                if e.kind == PortErrorKind::Conflict {
                    CoreError::Conflict {
                        message: format!("the push of {} was rejected: {}", task.branch, e.message),
                        hint: Some(format!(
                            "vett never force-pushes: bring {} up to date with its remote branch \
                             in {}, then try again",
                            task.branch,
                            task.worktree.display()
                        )),
                    }
                } else {
                    e.into()
                }
            })
    }

    /// Sets the new pull request's milestone and labels; failures are warnings.
    async fn copy_meta(&self, project: &Project, number: u64, pr: &CreatePr) -> Vec<String> {
        let Some(repo) = project.repo.as_ref() else {
            return Vec::new();
        };
        let mut warnings = Vec::new();
        if let Some(milestone) = &pr.milestone
            && let Err(e) = self
                .forge
                .set_milestone(repo, ItemKind::Pr, number, Some(milestone))
                .await
        {
            warnings.push(format!("could not set the milestone {milestone}: {e}"));
        }
        if !pr.labels.is_empty() {
            let edit = LabelEdit {
                add: pr.labels.clone(),
                remove: Vec::new(),
            };
            if let Err(e) = self
                .forge
                .edit_labels(repo, ItemKind::Pr, number, &edit)
                .await
            {
                warnings.push(format!("could not add the labels: {e}"));
            }
        }
        warnings
    }

    /// Lets the agent draft an issue from a rough description (with the repository's issue
    /// templates); a given title and body are used as they are. Changes nothing.
    pub async fn plan_issue(
        &self,
        writer: impl FnOnce() -> WriterResult,
        project: ProjectId,
        options: IssueOptions,
        profile: &AgentProfile,
    ) -> CoreResult<IssuePlan> {
        let project = self.project(project).await?;
        let repo = project.require_repo()?.clone();
        let given_title = options.title.as_deref().map(clean_title).transpose()?;
        let given_body = options.body.as_deref().map(clean_body);
        let description = options
            .description
            .as_deref()
            .map(authoring::clean_text)
            .filter(|d| !d.trim().is_empty());
        let Some(description) =
            description.filter(|_| given_title.is_none() || given_body.is_none())
        else {
            let Some(title) = given_title else {
                return Err(invalid(
                    "the issue needs a title, or a description to write one from",
                    Some("pass --title, or -p \"<rough description>\"".to_string()),
                ));
            };
            return Ok(IssuePlan {
                project,
                draft: Draft {
                    title,
                    body: given_body.unwrap_or_default(),
                },
                generated: false,
                templates: Vec::new(),
            });
        };
        let writer = writer()?;
        let files = self
            .vcs
            .files_at(
                &project.root,
                &repo,
                &project.default_branch,
                &[],
                &[ISSUE_TEMPLATE_DIR],
                MAX_TEMPLATE_BYTES,
            )
            .await?;
        let templates = authoring::issue_templates(&files);
        let guidance = self.guidance(&project, "issue_create").await?;
        let request = DraftRequest::Issue(IssueBrief {
            repo,
            description,
            source: options.source.clone(),
            milestone: options.milestone.clone(),
            templates: templates.clone(),
        });
        let raw = writer
            .write_draft(&request, &guidance, profile)
            .await?
            .value;
        let mut draft = authoring::clean_draft(&raw, None)?;
        if let Some(title) = given_title {
            draft.title = title;
        }
        if let Some(body) = given_body {
            draft.body = body;
        }
        Ok(IssuePlan {
            project,
            draft,
            generated: true,
            templates: templates.into_iter().map(|t| t.path).collect(),
        })
    }

    /// The board new issues of `project` go on, with its Status options; `None` when no
    /// board is configured for its repository.
    pub async fn board(&self, project: ProjectId) -> CoreResult<Option<BoardInfo>> {
        let project = self.project(project).await?;
        let Some(repo) = project.repo.as_ref() else {
            return Ok(None);
        };
        let Some(board) = self.boards.get(repo) else {
            return Ok(None);
        };
        Ok(Some(self.forge.board(repo, board).await?))
    }

    /// Creates the issue (its milestone and labels must exist in the repository; so must
    /// the Status on the configured board), emits `issue.created`, then adds it to the
    /// configured board and links it to its parent and blockers (a failure there is
    /// reported, not an error).
    pub async fn create_issue(
        &self,
        project: ProjectId,
        issue: CreateIssue,
    ) -> CoreResult<IssueCreated> {
        let _guard = self.lock.lock().await;
        let project = self.project(project).await?;
        let repo = project.require_repo()?;
        let title = clean_title(&issue.title)?;
        let body = clean_body(&issue.body);
        let labels = self.check_meta(repo, &issue).await?;
        let board = self.boards.get(repo).cloned();
        let status = issue.status.clone().filter(|s| !s.trim().is_empty());
        let board_title = match &status {
            Some(status) => Some(self.check_status(repo, board.as_ref(), status).await?),
            None => None,
        };
        let created = self
            .forge
            .create_issue(
                repo,
                &NewIssue {
                    title: title.clone(),
                    body,
                    milestone: issue.milestone.clone(),
                    labels: labels.clone(),
                },
            )
            .await?;
        self.events
            .emit(NewEvent {
                kind: EventKind::IssueCreated,
                project: Some(project.id),
                payload: json!({
                    "repo": repo.to_string(),
                    "number": created.number,
                    "url": created.url,
                    "title": title,
                    "milestone": issue.milestone,
                    "labels": labels,
                }),
            })
            .await?;
        let board = match board {
            Some(board) => {
                let result = self
                    .forge
                    .add_to_board(repo, &board, &created.url, status.as_deref())
                    .await;
                Some(BoardOutcome {
                    board: board_title.unwrap_or_else(|| match &board {
                        crate::forge::BoardRef::Number(n) => format!("#{n}"),
                        crate::forge::BoardRef::Title(t) => t.clone(),
                    }),
                    status: status.clone().filter(|_| result.is_ok()),
                    error: result.err().map(|e| e.to_string()),
                })
            }
            None => None,
        };
        let parent = match issue.parent {
            Some(number) => Some(LinkOutcome {
                number,
                error: self
                    .forge
                    .set_parent(repo, created.number, Some(number))
                    .await
                    .err()
                    .map(|e| e.to_string()),
            }),
            None => None,
        };
        let mut blockers: Vec<u64> = Vec::new();
        for n in issue.blocked_by {
            if !blockers.contains(&n) {
                blockers.push(n);
            }
        }
        let mut blocked_by = Vec::new();
        for number in blockers {
            let result = self
                .forge
                .set_blocked_by(repo, created.number, number, true)
                .await;
            blocked_by.push(LinkOutcome {
                number,
                error: result.err().map(|e| e.to_string()),
            });
        }
        Ok(IssueCreated {
            project,
            created,
            title,
            board,
            parent,
            blocked_by,
        })
    }
}

impl AuthoringService {
    /// The issue's labels, deduplicated, once its milestone and labels are known to exist.
    async fn check_meta(&self, repo: &RepoSlug, issue: &CreateIssue) -> CoreResult<Vec<String>> {
        if let Some(wanted) = &issue.milestone {
            let milestones = self.forge.list_milestones(repo).await?;
            if !milestones
                .iter()
                .any(|m| &m.title == wanted && m.state == MilestoneState::Open)
            {
                return Err(invalid(
                    format!("{repo} has no open milestone `{wanted}`"),
                    Some("pick one of its milestones (`vett list milestones`)".to_string()),
                ));
            }
        }
        let mut labels: Vec<String> = Vec::new();
        for l in &issue.labels {
            if !labels.contains(l) {
                labels.push(l.clone());
            }
        }
        if labels.is_empty() {
            return Ok(labels);
        }
        let existing = self.forge.list_labels(repo).await?;
        if let Some(missing) = labels
            .iter()
            .find(|l| !existing.iter().any(|e| &e.name == *l))
        {
            return Err(invalid(
                format!("{repo} has no label `{missing}`"),
                Some(
                    "pick among its labels (`vett list labels`); vett never creates one"
                        .to_string(),
                ),
            ));
        }
        if let Some(comma) = labels.iter().find(|l| l.contains(',')) {
            return Err(invalid(
                format!("cannot add label `{comma}`: gh splits label names on commas"),
                Some("add it on github.com instead".to_string()),
            ));
        }
        Ok(labels)
    }

    /// The board's title, once `status` is known to be one of its Statuses.
    async fn check_status(
        &self,
        repo: &RepoSlug,
        board: Option<&crate::forge::BoardRef>,
        status: &str,
    ) -> CoreResult<String> {
        let Some(board) = board else {
            return Err(invalid(
                format!("no board is configured for {repo}, so there is no Status to set"),
                Some(format!(
                    "set `board` under [projects.\"{repo}\"] in the vett config"
                )),
            ));
        };
        let info = self.forge.board(repo, board).await?;
        if !info.statuses.iter().any(|s| s == status) {
            return Err(invalid(
                format!("board {} has no Status `{status}`", info.title),
                Some(format!("pick one of: {}", info.statuses.join(", "))),
            ));
        }
        Ok(info.title)
    }
}

fn already_open(branch: &str, url: &str) -> CoreError {
    CoreError::Conflict {
        message: format!("a pull request for {branch} is already open: {url}"),
        hint: Some(url.to_string()),
    }
}
