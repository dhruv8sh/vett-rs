use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use jiff::SignedDuration;
use serde_json::Value;
use uuid::Uuid;
use vett_core::Timestamp;
use vett_core::agent::AgentProcess;
use vett_core::authoring::{Comparison, Draft, DraftRequest, RepoFile};
use vett_core::base::{BaseContext, BaseSuggestion};
use vett_core::build::{BuildJob, BuildOutcome, BuildState, LoadSnapshot, StartedBuild};
use vett_core::ci::{Job, RawLog, WorkflowRun};
use vett_core::error::{PortError, PortErrorKind};
use vett_core::event::{Event, NewEvent};
use vett_core::forge::{
    BoardInfo, BoardRef, CachedPr, Created, ForgeItem, Issue, IssueComment, IssueLinks,
    IssueRelations, ItemKind, Label, LabelEdit, LinkedPr, ListQuery, MergeMethod, Milestone,
    MilestoneEdit, MilestoneState, NewIssue, NewLabel, NewMilestone, NewPr, PrMergeInfo,
    ProjectItem, PullRequest,
};
use vett_core::ids::{BuildJobId, ProjectId, ReviewId, TaskId};
use vett_core::ports::{
    BaseAdvisor, BuildRunner, BuildStore, Clock, DraftWriter, Forge, IdGen, InhibitGuard,
    PersonaEntry, Processes, ProfileEntry, Publisher, ReviewAgent, ReviewStore, SelectionFiles,
    SleepInhibitor, Store, SystemLoad, TaskStore, Vcs,
};
use vett_core::project::{Project, RepoSlug};
use vett_core::project_view::{ProjectSnapshot, ProjectView};
use vett_core::review::{
    FetchedPr, GuideCandidate, PostReview, ReviewGuide, ReviewOutcome, ReviewRequest, ReviewRun,
    ReviewSpec, ReviewState, StartedReview,
};
use vett_core::selection::{PersonaRef, Profile, ProfileName};
use vett_core::settings::{AgentProfile, Scope};
use vett_core::task::Task;
use vett_core::vcs::{LocalBranch, RepoInfo, WorktreeEntry, WorktreeGitStatus};

use crate::builders::{slug, ts};

pub struct FixedClock(Mutex<Timestamp>);

impl FixedClock {
    pub fn at(s: &str) -> Self {
        Self(Mutex::new(ts(s)))
    }
    pub fn advance_secs(&self, secs: i64) {
        let mut now = self.0.lock().unwrap();
        *now = now.checked_add(SignedDuration::from_secs(secs)).unwrap();
    }
}

impl Default for FixedClock {
    fn default() -> Self {
        Self::at("2026-11-26T12:00:00Z")
    }
}

impl Clock for FixedClock {
    fn now(&self) -> Timestamp {
        *self.0.lock().unwrap()
    }
}

/// Deterministic ids: 1, 2, 3, ...
#[derive(Default)]
pub struct SeqIds(AtomicU64);

impl IdGen for SeqIds {
    fn new_uuid(&self) -> Uuid {
        Uuid::from_u128(u128::from(self.0.fetch_add(1, Ordering::SeqCst) + 1))
    }
}

#[derive(Default)]
pub struct RecordingPublisher(Mutex<Vec<Event>>);

impl RecordingPublisher {
    pub fn events(&self) -> Vec<Event> {
        self.0.lock().unwrap().clone()
    }
}

impl Publisher for RecordingPublisher {
    fn publish(&self, event: &Event) {
        self.0.lock().unwrap().push(event.clone());
    }
}

#[derive(Default)]
pub struct MemStore {
    projects: Mutex<Vec<Project>>,
    events: Mutex<Vec<Event>>,
    tasks: Mutex<Vec<Task>>,
    cached_prs: Mutex<Vec<CachedPr>>,
    builds: Mutex<Vec<BuildJob>>,
    reviews: Mutex<Vec<ReviewRun>>,
    settings: Mutex<HashMap<Scope, BTreeMap<String, Value>>>,
    state: Mutex<BTreeMap<String, Value>>,
    costs: Mutex<Vec<vett_core::cost::CostEntry>>,
    workflows: Mutex<Vec<vett_core::workflow::Workflow>>,
    workflow_runs: Mutex<Vec<vett_core::workflow::WorkflowRun>>,
}

#[async_trait]
impl vett_core::ports::WorkflowStore for MemStore {
    async fn save_workflow(&self, w: &vett_core::workflow::Workflow) -> Result<(), PortError> {
        let mut all = self.workflows.lock().unwrap();
        if all.iter().any(|o| o.name == w.name && o.id != w.id) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("there already is a workflow called `{}`", w.name),
            ));
        }
        all.retain(|o| o.id != w.id);
        all.push(w.clone());
        Ok(())
    }

    async fn get_workflow(
        &self,
        id: vett_core::ids::WorkflowId,
    ) -> Result<Option<vett_core::workflow::Workflow>, PortError> {
        let all = self.workflows.lock().unwrap();
        Ok(all.iter().find(|w| w.id == id).cloned())
    }

    async fn list_workflows(&self) -> Result<Vec<vett_core::workflow::Workflow>, PortError> {
        let mut all = self.workflows.lock().unwrap().clone();
        all.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(all)
    }

    async fn delete_workflow(&self, id: vett_core::ids::WorkflowId) -> Result<bool, PortError> {
        let mut all = self.workflows.lock().unwrap();
        let before = all.len();
        all.retain(|w| w.id != id);
        Ok(all.len() < before)
    }

    async fn save_run(&self, run: &vett_core::workflow::WorkflowRun) -> Result<(), PortError> {
        let mut all = self.workflow_runs.lock().unwrap();
        all.retain(|o| o.id != run.id);
        all.push(run.clone());
        Ok(())
    }

    async fn get_run(
        &self,
        id: vett_core::ids::WorkflowRunId,
    ) -> Result<Option<vett_core::workflow::WorkflowRun>, PortError> {
        let all = self.workflow_runs.lock().unwrap();
        Ok(all.iter().find(|r| r.id == id).cloned())
    }

    async fn list_runs(
        &self,
        project: Option<ProjectId>,
        task: Option<TaskId>,
    ) -> Result<Vec<vett_core::workflow::WorkflowRun>, PortError> {
        let mut all = self.workflow_runs.lock().unwrap().clone();
        all.retain(|r| project.is_none_or(|p| p == r.project) && task.is_none_or(|t| t == r.task));
        all.sort_by_key(|r| std::cmp::Reverse((r.created_at, r.id)));
        Ok(all)
    }
}

#[async_trait]
impl vett_core::ports::CostStore for MemStore {
    async fn insert_cost(&self, entry: &vett_core::cost::CostEntry) -> Result<(), PortError> {
        self.costs.lock().unwrap().push(entry.clone());
        Ok(())
    }

    async fn list_costs(
        &self,
        since: Timestamp,
        project: Option<ProjectId>,
    ) -> Result<Vec<vett_core::cost::CostEntry>, PortError> {
        let mut out: Vec<_> = self
            .costs
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.ts >= since && project.is_none_or(|p| e.project == Some(p)))
            .cloned()
            .collect();
        out.sort_by_key(|e| e.ts);
        Ok(out)
    }
}

#[async_trait]
impl vett_core::ports::StateStore for MemStore {
    async fn get_state(&self, key: &str) -> Result<Option<Value>, PortError> {
        Ok(self.state.lock().unwrap().get(key).cloned())
    }

    async fn put_state(&self, key: &str, value: Option<&Value>) -> Result<(), PortError> {
        let mut state = self.state.lock().unwrap();
        match value {
            Some(v) => {
                state.insert(key.to_string(), v.clone());
            }
            None => {
                state.remove(key);
            }
        }
        Ok(())
    }
}

#[async_trait]
impl TaskStore for MemStore {
    async fn insert_task(&self, task: &Task) -> Result<(), PortError> {
        let mut tasks = self.tasks.lock().unwrap();
        if tasks
            .iter()
            .any(|t| t.id == task.id || (t.project == task.project && t.slug == task.slug))
        {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("task `{}` already exists", task.slug),
            ));
        }
        tasks.push(task.clone());
        Ok(())
    }

    async fn update_task(&self, task: &Task) -> Result<bool, PortError> {
        let mut tasks = self.tasks.lock().unwrap();
        let Some(stored) = tasks.iter_mut().find(|t| t.id == task.id) else {
            return Ok(false);
        };
        stored.kind = task.kind;
        stored.owner.clone_from(&task.owner);
        stored.owned_paths.clone_from(&task.owned_paths);
        stored.status = task.status;
        stored.pr_number = task.pr_number;
        stored.priority = task.priority;
        stored.updated_at = task.updated_at;
        Ok(true)
    }

    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, PortError> {
        Ok(self
            .tasks
            .lock()
            .unwrap()
            .iter()
            .find(|t| t.id == id)
            .cloned())
    }

    async fn list_tasks(&self, project: Option<ProjectId>) -> Result<Vec<Task>, PortError> {
        let mut tasks: Vec<_> = self
            .tasks
            .lock()
            .unwrap()
            .iter()
            .filter(|t| project.is_none_or(|p| t.project == p))
            .cloned()
            .collect();
        tasks.sort_by(|a, b| (a.created_at, &a.slug).cmp(&(b.created_at, &b.slug)));
        Ok(tasks)
    }

    async fn upsert_cached_prs(
        &self,
        project: ProjectId,
        prs: &[CachedPr],
    ) -> Result<(), PortError> {
        let mut cache = self.cached_prs.lock().unwrap();
        for pr in prs {
            if let Some(existing) = cache
                .iter_mut()
                .find(|c| c.project == project && c.number == pr.number)
            {
                *existing = pr.clone();
            } else {
                let mut entry = pr.clone();
                entry.project = project;
                cache.push(entry);
            }
        }
        Ok(())
    }

    async fn list_cached_prs(
        &self,
        project: Option<ProjectId>,
    ) -> Result<Vec<CachedPr>, PortError> {
        let mut out: Vec<_> = self
            .cached_prs
            .lock()
            .unwrap()
            .iter()
            .filter(|c| project.is_none_or(|p| c.project == p))
            .cloned()
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse((a.updated_at, a.number)));
        Ok(out)
    }

    async fn delete_task(&self, id: TaskId) -> Result<bool, PortError> {
        let mut tasks = self.tasks.lock().unwrap();
        let before = tasks.len();
        tasks.retain(|t| t.id != id);
        Ok(tasks.len() < before)
    }
}

#[async_trait]
impl Store for MemStore {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError> {
        let mut projects = self.projects.lock().unwrap();
        if projects
            .iter()
            .any(|p| p.id == project.id || p.name == project.name || p.root == project.root)
        {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                "project already exists",
            ));
        }
        projects.push(project.clone());
        Ok(())
    }

    async fn list_projects(&self) -> Result<Vec<Project>, PortError> {
        Ok(self.projects.lock().unwrap().clone())
    }

    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError> {
        Ok(self
            .projects
            .lock()
            .unwrap()
            .iter()
            .find(|p| p.id == id)
            .cloned())
    }

    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        if self.tasks.lock().unwrap().iter().any(|t| t.project == id) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                "the project still has tasks",
            ));
        }
        let mut projects = self.projects.lock().unwrap();
        let before = projects.len();
        projects.retain(|p| p.id != id);
        self.settings.lock().unwrap().remove(&Scope::Project(id));
        Ok(projects.len() != before)
    }

    async fn settings(&self, scope: Scope) -> Result<BTreeMap<String, Value>, PortError> {
        Ok(self
            .settings
            .lock()
            .unwrap()
            .get(&scope)
            .cloned()
            .unwrap_or_default())
    }

    async fn set_setting(&self, scope: Scope, key: &str, value: &Value) -> Result<(), PortError> {
        if let Scope::Project(project) = scope
            && !self
                .projects
                .lock()
                .unwrap()
                .iter()
                .any(|p| p.id == project)
        {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("project {project} not found"),
            ));
        }
        self.settings
            .lock()
            .unwrap()
            .entry(scope)
            .or_default()
            .insert(key.to_string(), value.clone());
        Ok(())
    }

    async fn delete_setting(&self, scope: Scope, key: &str) -> Result<bool, PortError> {
        Ok(self
            .settings
            .lock()
            .unwrap()
            .get_mut(&scope)
            .is_some_and(|m| m.remove(key).is_some()))
    }

    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError> {
        let mut events = self.events.lock().unwrap();
        let stored = Event {
            seq: u64::try_from(events.len()).expect("event count fits u64") + 1,
            at,
            kind: event.kind,
            project: event.project,
            payload: event.payload.clone(),
        };
        events.push(stored.clone());
        Ok(stored)
    }

    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError> {
        let events = self.events.lock().unwrap();
        Ok(events
            .iter()
            .filter(|e| e.seq > after_seq)
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }
}

#[derive(Default)]
struct ForgeData {
    /// What `pr_merge_info` answers, by pull request.
    merge_infos: HashMap<(RepoSlug, u64), PrMergeInfo>,
    /// Each `merge_pr` call that merged, in order.
    merges: Vec<(RepoSlug, u64, MergeMethod)>,
    /// What `issue_links` answers, by issue.
    issue_links: HashMap<(RepoSlug, u64), IssueLinks>,
    /// Each `set_pr_base` call, in order.
    retargets: Vec<(RepoSlug, u64, String)>,
    /// How many `pr_merge_info` answers after a retarget say mergeability is unknown.
    unknown_after_retarget: u32,
    /// The head a pull request has from its next `set_pr_base` on.
    push_on_retarget: HashMap<(RepoSlug, u64), String>,
    /// Per pull request: unknown answers left, and the mergeability to restore after.
    recomputing: HashMap<(RepoSlug, u64), (u32, vett_core::forge::MergeState)>,
    rate_limits: Option<vett_core::ratelimit::RateLimits>,
    runs: Vec<WorkflowRun>,
    jobs: HashMap<(RepoSlug, u64), Vec<Job>>,
    job_logs: HashMap<(RepoSlug, u64), RawLog>,
    reruns: Vec<(RepoSlug, u64)>,
    /// The Actions reads made, in order: `runs`, `jobs` or `log`, and what of.
    ci_calls: Vec<(&'static str, RepoSlug, u64)>,
    linked_boards: HashMap<RepoSlug, Vec<(u64, String)>>,
    views: HashMap<(RepoSlug, u64), Vec<ProjectView>>,
    snapshots: HashMap<(RepoSlug, u64), ProjectSnapshot>,
    snapshot_filters: Vec<Option<String>>,
    fail_views: HashMap<RepoSlug, PortError>,
    fail_board_views: HashMap<(RepoSlug, u64), PortError>,
    prs: Vec<PullRequest>,
    issues: Vec<Issue>,
    graph: Vec<vett_core::issue_graph::GraphIssue>,
    graph_calls: u32,
    /// Comments posted: repo, number, body.
    comments: Vec<(RepoSlug, u64, String)>,
    /// Assignees added: repo, number, logins.
    assigned: Vec<(RepoSlug, u64, Vec<String>)>,
    failures: HashMap<RepoSlug, PortError>,
    user: Option<String>,
    review_requests: Vec<ReviewRequest>,
    pulls: Vec<ReviewRequest>,
    heads: HashMap<(RepoSlug, u64), String>,
    posted: Vec<(RepoSlug, u64, PostReview)>,
    fail_next_post: Option<PortError>,
    milestones: Vec<Milestone>,
    releases: Vec<(RepoSlug, vett_core::forge::NewRelease)>,
    labels: Vec<Label>,
    items: Vec<ForgeItem>,
    issue_comments: HashMap<(RepoSlug, u64), Vec<IssueComment>>,
    linked: HashMap<(RepoSlug, u64), Vec<LinkedPr>>,
    fail_linked: bool,
    project_items: HashMap<(RepoSlug, u64), Vec<ProjectItem>>,
    fail_project_items: Option<PortError>,
    issue_relations: HashMap<(RepoSlug, u64), IssueRelations>,
    /// The `numbers` of each `project_items` call, in order.
    project_item_calls: Vec<(RepoSlug, Vec<u64>)>,
    unresolved_threads: HashMap<(RepoSlug, u64), u32>,
    feedback: HashMap<(RepoSlug, u64), vett_core::forge::PrFeedback>,
    fail_unresolved_threads: Option<PortError>,
    /// The `numbers` of each `unresolved_threads` call, in order.
    thread_calls: Vec<(RepoSlug, Vec<u64>)>,
    edits: Vec<ForgeEdit>,
    /// Open pull requests by head branch.
    open_heads: HashMap<(RepoSlug, String), Created>,
    created_prs: Vec<(RepoSlug, NewPr)>,
    created_issues: Vec<(RepoSlug, NewIssue)>,
    fail_next_create: Option<PortError>,
    next_number: u64,
    boards: Vec<(RepoSlug, BoardInfo)>,
    created_labels: Vec<NewLabel>,
    fail_links: Option<PortError>,
    board_adds: Vec<(RepoSlug, String, Option<String>)>,
    fail_board_add: Option<PortError>,
}

/// A mutation the fake forge applied, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForgeEdit {
    Milestone {
        repo: RepoSlug,
        kind: ItemKind,
        number: u64,
        milestone: Option<String>,
    },
    Labels {
        repo: RepoSlug,
        kind: ItemKind,
        number: u64,
        edit: LabelEdit,
    },
    Draft {
        repo: RepoSlug,
        number: u64,
        draft: bool,
    },
    Parent {
        repo: RepoSlug,
        child: u64,
        parent: Option<u64>,
    },
    BlockedBy {
        repo: RepoSlug,
        number: u64,
        by: u64,
        blocked: bool,
    },
}

#[derive(Default)]
pub struct FakeForge(Mutex<ForgeData>);

impl FakeForge {
    /// What `pr_feedback` answers.
    pub fn set_feedback(&self, repo: &str, number: u64, all: vett_core::forge::PrFeedback) {
        let mut data = self.0.lock().unwrap();
        data.feedback.insert((slug(repo), number), all);
    }

    pub fn with_user(login: &str) -> Self {
        let forge = Self::default();
        forge.0.lock().unwrap().user = Some(login.to_string());
        forge
    }
    /// What `rate_limits` reports (unset: an `Unavailable` error).
    pub fn set_rate_limits(&self, limits: vett_core::ratelimit::RateLimits) {
        self.0.lock().unwrap().rate_limits = Some(limits);
    }
    /// What `pr_merge_info` answers for `repo`#`info.number`.
    pub fn set_merge_info(&self, repo: &str, info: PrMergeInfo) {
        self.0
            .lock()
            .unwrap()
            .merge_infos
            .insert((slug(repo), info.number), info);
    }
    /// What `issue_links` answers for `repo`#`links.issue.number`.
    pub fn set_issue_links(&self, repo: &str, links: IssueLinks) {
        self.0
            .lock()
            .unwrap()
            .issue_links
            .insert((slug(repo), links.issue.number), links);
    }
    /// After each `set_pr_base`, the next `answers` `pr_merge_info` answers for that pull
    /// request say mergeability is unknown, as GitHub's do while it recomputes.
    pub fn unknown_after_retarget(&self, answers: u32) {
        self.0.lock().unwrap().unknown_after_retarget = answers;
    }
    /// Someone pushes `head_sha` to `repo`#`number` while `set_pr_base` retargets it.
    pub fn push_on_retarget(&self, repo: &str, number: u64, head_sha: &str) {
        self.0
            .lock()
            .unwrap()
            .push_on_retarget
            .insert((slug(repo), number), head_sha.to_string());
    }
    /// The `set_pr_base` calls so far: pull request and new base, in order.
    pub fn retargets(&self) -> Vec<(RepoSlug, u64, String)> {
        self.0.lock().unwrap().retargets.clone()
    }
    /// The pull requests `merge_pr` merged, in order.
    pub fn merges(&self) -> Vec<(RepoSlug, u64, MergeMethod)> {
        self.0.lock().unwrap().merges.clone()
    }
    /// A workflow run, listed in the order added.
    pub fn add_run(&self, run: WorkflowRun) {
        self.0.lock().unwrap().runs.push(run);
    }
    /// The jobs of `repo`'s run `run`.
    pub fn set_jobs(&self, repo: &str, run: u64, jobs: Vec<Job>) {
        self.0.lock().unwrap().jobs.insert((slug(repo), run), jobs);
    }
    /// The log of `repo`'s job `job` (without one: `NotFound`).
    pub fn set_job_log(&self, repo: &str, job: u64, text: &str) {
        let log = RawLog {
            text: text.to_string(),
            cut: false,
        };
        self.0
            .lock()
            .unwrap()
            .job_logs
            .insert((slug(repo), job), log);
    }
    /// The runs `rerun_failed_jobs` ran again, in order.
    pub fn reruns(&self) -> Vec<(RepoSlug, u64)> {
        self.0.lock().unwrap().reruns.clone()
    }
    /// The Actions reads so far: `runs` (with the limit), `jobs` (the run) or `log` (the job).
    pub fn ci_calls(&self) -> Vec<(&'static str, RepoSlug, u64)> {
        self.0.lock().unwrap().ci_calls.clone()
    }
    /// Lets calls for `repo` succeed again after `fail_repo`.
    pub fn restore_repo(&self, repo: &str) {
        self.0.lock().unwrap().failures.remove(&slug(repo));
    }
    pub fn add_pr(&self, pr: PullRequest) {
        self.0.lock().unwrap().prs.push(pr);
    }
    pub fn add_issue(&self, issue: Issue) {
        self.0.lock().unwrap().issues.push(issue);
    }
    /// An issue (or a stub) `issue_graph` reports for its repository: closed full issues
    /// only when asked for closed ones.
    pub fn add_graph_issue(&self, issue: vett_core::issue_graph::GraphIssue) {
        self.0.lock().unwrap().graph.push(issue);
    }
    /// Comments posted so far.
    pub fn comments(&self) -> Vec<(RepoSlug, u64, String)> {
        self.0.lock().unwrap().comments.clone()
    }
    /// Assignees added so far.
    pub fn assigned(&self) -> Vec<(RepoSlug, u64, Vec<String>)> {
        self.0.lock().unwrap().assigned.clone()
    }
    /// How many times `issue_graph` was called.
    pub fn graph_calls(&self) -> u32 {
        self.0.lock().unwrap().graph_calls
    }
    pub fn fail_repo(&self, repo: &str, error: PortError) {
        self.0.lock().unwrap().failures.insert(slug(repo), error);
    }
    /// A PR requesting the current user's review, replacing any earlier one with the same
    /// repo and number. `pr_head` then reports `request.head_sha`.
    pub fn add_review_request(&self, request: ReviewRequest) {
        let mut data = self.0.lock().unwrap();
        data.heads.insert(
            (request.repo.clone(), request.number),
            request.head_sha.clone(),
        );
        data.review_requests
            .retain(|r| !(r.repo == request.repo && r.number == request.number));
        data.review_requests.push(request);
    }
    /// A PR the current user was not asked to review: only `pull_info` and `pr_head` know it.
    pub fn add_pull(&self, request: ReviewRequest) {
        let mut data = self.0.lock().unwrap();
        data.heads.insert(
            (request.repo.clone(), request.number),
            request.head_sha.clone(),
        );
        data.pulls
            .retain(|r| !(r.repo == request.repo && r.number == request.number));
        data.pulls.push(request);
    }
    /// Moves the head `pr_head` reports (not the review request's `head_sha`).
    pub fn set_pr_head(&self, repo: &str, number: u64, sha: &str) {
        self.0
            .lock()
            .unwrap()
            .heads
            .insert((slug(repo), number), sha.to_string());
    }
    /// Reviews posted so far, in order.
    pub fn posted(&self) -> Vec<(RepoSlug, u64, PostReview)> {
        self.0.lock().unwrap().posted.clone()
    }
    pub fn add_milestone(&self, milestone: Milestone) {
        self.0.lock().unwrap().milestones.push(milestone);
    }
    /// Milestones as they are now (after creates, updates and deletes).
    /// Issues and pull requests in milestone `number` (the port splits them).
    fn milestone_all(&self, repo: &RepoSlug, number: u64) -> Result<Vec<ForgeItem>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let Some(title) = data
            .milestones
            .iter()
            .find(|m| &m.repo == repo && m.number == number)
            .map(|m| m.title.clone())
        else {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("milestone {number} of {repo} not found"),
            ));
        };
        Ok(data
            .items
            .iter()
            .filter(|i| &i.repo == repo && i.milestone.as_deref() == Some(title.as_str()))
            .cloned()
            .collect())
    }
    /// The draft releases created, in order.
    pub fn releases(&self) -> Vec<(RepoSlug, vett_core::forge::NewRelease)> {
        self.0.lock().unwrap().releases.clone()
    }
    pub fn milestones(&self) -> Vec<Milestone> {
        self.0.lock().unwrap().milestones.clone()
    }
    pub fn add_label(&self, label: Label) {
        self.0.lock().unwrap().labels.push(label);
    }
    /// An issue or PR that `milestone_items` lists when it is in a milestone, and that
    /// `set_milestone`/`edit_labels` change.
    /// A comment on issue `number` of `repo`, after the ones added before.
    pub fn add_issue_comment(&self, repo: &str, number: u64, comment: IssueComment) {
        self.0
            .lock()
            .unwrap()
            .issue_comments
            .entry((slug(repo), number))
            .or_default()
            .push(comment);
    }
    pub fn add_item(&self, item: ForgeItem) {
        self.0.lock().unwrap().items.push(item);
    }
    /// A pull request that `milestone_linked_prs` lists as closing issue `issue` of `repo`.
    pub fn link_pr(&self, repo: &str, issue: u64, pr: LinkedPr) {
        self.0
            .lock()
            .unwrap()
            .linked
            .entry((slug(repo), issue))
            .or_default()
            .push(pr);
    }
    /// Every later `milestone_linked_prs` fails.
    pub fn fail_linked_prs(&self) {
        self.0.lock().unwrap().fail_linked = true;
    }
    /// Puts item `number` of `repo` on a project board, with `status` (name, colour).
    pub fn add_project_item(
        &self,
        repo: &str,
        number: u64,
        project: (u64, &str),
        status: Option<(&str, &str)>,
    ) {
        self.0
            .lock()
            .unwrap()
            .project_items
            .entry((slug(repo), number))
            .or_default()
            .push(ProjectItem {
                project_number: project.0,
                project_title: project.1.to_string(),
                status: status.map(|(n, c)| (n.to_string(), c.to_string())),
            });
    }
    /// Every later `project_items` fails with `error`.
    pub fn fail_project_items(&self, error: PortError) {
        self.0.lock().unwrap().fail_project_items = Some(error);
    }
    /// Issue `number` of `repo` has sub-issue `parent` and open `blocked_by` issues.
    pub fn set_issue_relations(
        &self,
        repo: &str,
        number: u64,
        parent: Option<u64>,
        blocked_by: &[u64],
    ) {
        self.0.lock().unwrap().issue_relations.insert(
            (slug(repo), number),
            IssueRelations {
                parent,
                blocked_by: blocked_by.to_vec(),
            },
        );
    }
    /// The repo and numbers of each `project_items` call so far.
    pub fn project_item_calls(&self) -> Vec<(RepoSlug, Vec<u64>)> {
        self.0.lock().unwrap().project_item_calls.clone()
    }
    /// Pull request `number` of `repo` has `count` unresolved review threads (others: 0).
    pub fn set_unresolved_threads(&self, repo: &str, number: u64, count: u32) {
        self.0
            .lock()
            .unwrap()
            .unresolved_threads
            .insert((slug(repo), number), count);
    }
    /// Every later `unresolved_threads` fails with `error`.
    pub fn fail_unresolved_threads(&self, error: PortError) {
        self.0.lock().unwrap().fail_unresolved_threads = Some(error);
    }
    /// The repo and numbers of each `unresolved_threads` call so far.
    pub fn thread_calls(&self) -> Vec<(RepoSlug, Vec<u64>)> {
        self.0.lock().unwrap().thread_calls.clone()
    }
    pub fn items(&self) -> Vec<ForgeItem> {
        self.0.lock().unwrap().items.clone()
    }
    /// Every label, added or created.
    pub fn labels(&self) -> Vec<Label> {
        self.0.lock().unwrap().labels.clone()
    }
    /// Every later `set_parent` and `set_blocked_by` fails with `error`.
    pub fn fail_links(&self, error: PortError) {
        self.0.lock().unwrap().fail_links = Some(error);
    }
    /// Labels created with `create_label` so far, as asked for.
    pub fn created_labels(&self) -> Vec<NewLabel> {
        self.0.lock().unwrap().created_labels.clone()
    }
    /// Milestone and label changes applied so far, in order.
    pub fn edits(&self) -> Vec<ForgeEdit> {
        self.0.lock().unwrap().edits.clone()
    }
    /// The next `post_review` fails with `error` and posts nothing.
    pub fn fail_next_post(&self, error: PortError) {
        self.0.lock().unwrap().fail_next_post = Some(error);
    }
    /// An open pull request with head `head` that `pr_for_head` reports.
    pub fn open_pr_for(&self, repo: &str, head: &str, number: u64) {
        let repo = slug(repo);
        let url = format!("https://github.com/{repo}/pull/{number}");
        self.0
            .lock()
            .unwrap()
            .open_heads
            .insert((repo, head.to_string()), Created { number, url });
    }
    /// Pull requests created so far, in order.
    pub fn created_prs(&self) -> Vec<(RepoSlug, NewPr)> {
        self.0.lock().unwrap().created_prs.clone()
    }
    /// Issues created so far, in order.
    pub fn created_issues(&self) -> Vec<(RepoSlug, NewIssue)> {
        self.0.lock().unwrap().created_issues.clone()
    }
    /// The next `create_pr` or `create_issue` fails with `error`.
    pub fn fail_next_create(&self, error: PortError) {
        self.0.lock().unwrap().fail_next_create = Some(error);
    }
    /// A board of `repo` that `board` finds by number or title.
    pub fn add_board(&self, repo: &str, number: u64, title: &str, statuses: &[&str]) {
        let repo = slug(repo);
        let owner = repo.owner.clone();
        self.0.lock().unwrap().boards.push((
            repo,
            BoardInfo {
                number,
                title: title.to_string(),
                owner,
                statuses: statuses.iter().map(|s| (*s).to_string()).collect(),
            },
        ));
    }
    /// Items added to boards so far: repo, URL, Status set.
    pub fn board_adds(&self) -> Vec<(RepoSlug, String, Option<String>)> {
        self.0.lock().unwrap().board_adds.clone()
    }
    /// Every later `add_to_board` fails with `error`.
    pub fn fail_board_add(&self, error: PortError) {
        self.0.lock().unwrap().fail_board_add = Some(error);
    }
    /// A project linked to `repo`, found by `linked_boards` and by title.
    pub fn link_board(&self, repo: &str, number: u64, title: &str) {
        self.0
            .lock()
            .unwrap()
            .linked_boards
            .entry(slug(repo))
            .or_default()
            .push((number, title.to_string()));
    }
    /// Adds views to project `board` of `repo`.
    pub fn add_views(&self, repo: &str, board: u64, views: Vec<ProjectView>) {
        self.0
            .lock()
            .unwrap()
            .views
            .entry((slug(repo), board))
            .or_default()
            .extend(views);
    }
    /// The snapshot of project `snapshot.number` of `repo`.
    pub fn set_snapshot(&self, repo: &str, snapshot: ProjectSnapshot) {
        self.0
            .lock()
            .unwrap()
            .snapshots
            .insert((slug(repo), snapshot.number), snapshot);
    }
    /// How many times `project_snapshot` was called.
    pub fn snapshot_calls(&self) -> usize {
        self.0.lock().unwrap().snapshot_filters.len()
    }
    /// The filter of each `project_snapshot` call, in order.
    pub fn snapshot_filters(&self) -> Vec<Option<String>> {
        self.0.lock().unwrap().snapshot_filters.clone()
    }
    /// `project_views` and `project_snapshot` of `repo` fail with `e`.
    pub fn fail_views(&self, repo: &str, e: PortError) {
        self.0.lock().unwrap().fail_views.insert(slug(repo), e);
    }
    /// `project_views` of project `board` of `repo` fails with `e`.
    pub fn fail_board_views(&self, repo: &str, board: u64, e: PortError) {
        self.0
            .lock()
            .unwrap()
            .fail_board_views
            .insert((slug(repo), board), e);
    }
}

fn resolve_project(data: &ForgeData, repo: &RepoSlug, board: &BoardRef) -> Result<u64, PortError> {
    match board {
        BoardRef::Number(n) => Ok(*n),
        BoardRef::Title(t) => find_board(data, repo, board)
            .map(|b| b.number)
            .ok()
            .or_else(|| {
                data.linked_boards
                    .get(repo)?
                    .iter()
                    .find(|(_, title)| title.eq_ignore_ascii_case(t))
                    .map(|(n, _)| *n)
            })
            .ok_or_else(|| PortError::new(PortErrorKind::NotFound, "no such board")),
    }
}

fn find_board(data: &ForgeData, repo: &RepoSlug, board: &BoardRef) -> Result<BoardInfo, PortError> {
    data.boards
        .iter()
        .filter(|(r, _)| r == repo)
        .map(|(_, b)| b)
        .find(|b| match board {
            BoardRef::Number(n) => b.number == *n,
            BoardRef::Title(t) => b.title.eq_ignore_ascii_case(t),
        })
        .cloned()
        .ok_or_else(|| PortError::new(PortErrorKind::NotFound, "no such board"))
}

#[async_trait]
impl Forge for FakeForge {
    async fn list_prs(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<PullRequest>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .prs
            .iter()
            .filter(|p| &p.repo == repo && query.state.matches(p.state))
            .filter(|p| !query.mine || data.user.as_deref() == Some(p.author.as_str()))
            .take(usize::try_from(query.limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    async fn list_issues(
        &self,
        repo: &RepoSlug,
        query: &ListQuery,
    ) -> Result<Vec<Issue>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .issues
            .iter()
            .filter(|i| &i.repo == repo && query.state.matches(i.state))
            .filter(|i| !query.mine || data.user.as_ref().is_some_and(|u| i.assignees.contains(u)))
            .take(usize::try_from(query.limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    async fn workflow_runs(
        &self,
        repo: &RepoSlug,
        limit: u32,
    ) -> Result<Vec<WorkflowRun>, PortError> {
        let mut data = self.0.lock().unwrap();
        data.ci_calls.push(("runs", repo.clone(), limit.into()));
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .runs
            .iter()
            .filter(|r| &r.repo == repo)
            .take(usize::try_from(limit).unwrap_or(usize::MAX))
            .cloned()
            .collect())
    }

    async fn run_jobs(&self, repo: &RepoSlug, run: u64) -> Result<Vec<Job>, PortError> {
        let mut data = self.0.lock().unwrap();
        data.ci_calls.push(("jobs", repo.clone(), run));
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.jobs.get(&(repo.clone(), run)).cloned().ok_or_else(|| {
            PortError::new(
                PortErrorKind::NotFound,
                format!("run {run} of {repo} not found"),
            )
        })
    }

    async fn job_log(&self, repo: &RepoSlug, job: u64) -> Result<RawLog, PortError> {
        let mut data = self.0.lock().unwrap();
        data.ci_calls.push(("log", repo.clone(), job));
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.job_logs
            .get(&(repo.clone(), job))
            .cloned()
            .ok_or_else(|| PortError::new(PortErrorKind::NotFound, format!("no log of job {job}")))
    }

    async fn rerun_failed_jobs(&self, repo: &RepoSlug, run: u64) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.reruns.push((repo.clone(), run));
        Ok(())
    }

    async fn rate_limits(
        &self,
        _fresh: bool,
    ) -> Result<vett_core::ratelimit::RateLimits, PortError> {
        self.0
            .lock()
            .unwrap()
            .rate_limits
            .ok_or_else(|| PortError::new(PortErrorKind::Unavailable, "no rate limits set"))
    }

    async fn current_user(&self) -> Result<String, PortError> {
        self.0.lock().unwrap().user.clone().ok_or_else(|| {
            PortError::new(PortErrorKind::Auth, "GitHub CLI is not authenticated")
                .with_hint("run `gh auth login`")
        })
    }

    async fn review_requests(&self, repo: &RepoSlug) -> Result<Vec<ReviewRequest>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .review_requests
            .iter()
            .filter(|r| &r.repo == repo)
            .cloned()
            .collect())
    }

    async fn pull_info(&self, repo: &RepoSlug, number: u64) -> Result<ReviewRequest, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.pulls
            .iter()
            .chain(&data.review_requests)
            .find(|r| &r.repo == repo && r.number == number)
            .cloned()
            .ok_or_else(|| {
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("pull request {repo}#{number} not found"),
                )
            })
    }

    async fn pr_head(&self, repo: &RepoSlug, number: u64) -> Result<String, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.heads
            .get(&(repo.clone(), number))
            .cloned()
            .ok_or_else(|| {
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("pull request {repo}#{number} not found"),
                )
            })
    }

    async fn post_review(
        &self,
        repo: &RepoSlug,
        number: u64,
        review: &PostReview,
    ) -> Result<String, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.fail_next_post.take() {
            return Err(err);
        }
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.posted.push((repo.clone(), number, review.clone()));
        Ok(format!(
            "https://github.com/{repo}/pull/{number}#pullrequestreview-{}",
            data.posted.len()
        ))
    }

    async fn find_review(
        &self,
        repo: &RepoSlug,
        number: u64,
        review: &PostReview,
    ) -> Result<Option<String>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .posted
            .iter()
            .position(|(r, n, p)| {
                r == repo
                    && *n == number
                    && p.commit_id == review.commit_id
                    && p.event == review.event
                    && p.body == review.body
                    && (!p.body.trim().is_empty() || p.comments == review.comments)
            })
            .map(|i| {
                format!(
                    "https://github.com/{repo}/pull/{number}#pullrequestreview-{}",
                    i + 1
                )
            }))
    }

    async fn list_milestones(&self, repo: &RepoSlug) -> Result<Vec<Milestone>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .milestones
            .iter()
            .filter(|m| &m.repo == repo)
            .cloned()
            .collect())
    }

    async fn milestone_items(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<Vec<ForgeItem>, PortError> {
        let mut items = self.milestone_all(repo, number)?;
        items.retain(|i| i.kind == ItemKind::Issue);
        Ok(items)
    }

    async fn milestone_pull_requests(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<Vec<ForgeItem>, PortError> {
        let mut items = self.milestone_all(repo, number)?;
        items.retain(|i| i.kind == ItemKind::Pr);
        Ok(items)
    }

    async fn create_draft_release(
        &self,
        repo: &RepoSlug,
        release: &vett_core::forge::NewRelease,
    ) -> Result<vett_core::forge::Release, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.releases.push((repo.clone(), release.clone()));
        Ok(vett_core::forge::Release {
            tag: release.tag.clone(),
            url: format!(
                "https://github.com/{repo}/releases/tag/untagged-{}",
                data.releases.len()
            ),
            draft: true,
        })
    }

    async fn issue_comments(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<Vec<IssueComment>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .issue_comments
            .get(&(repo.clone(), number))
            .cloned()
            .unwrap_or_default())
    }

    async fn issue(&self, repo: &RepoSlug, number: u64) -> Result<ForgeItem, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        match data
            .items
            .iter()
            .find(|i| &i.repo == repo && i.number == number)
        {
            Some(i) if i.kind == ItemKind::Issue => Ok(i.clone()),
            Some(_) => Err(PortError::new(
                PortErrorKind::Invalid,
                format!("{repo}#{number} is a pull request, not an issue"),
            )),
            None => Err(PortError::new(
                PortErrorKind::NotFound,
                format!("issue {repo}#{number} not found"),
            )),
        }
    }

    async fn milestone_linked_prs(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<HashMap<u64, Vec<LinkedPr>>, PortError> {
        let issues: Vec<u64> = self
            .milestone_items(repo, number)
            .await?
            .into_iter()
            .filter(|i| i.kind == ItemKind::Issue)
            .map(|i| i.number)
            .collect();
        let data = self.0.lock().unwrap();
        if data.fail_linked {
            return Err(PortError::new(PortErrorKind::Unavailable, "graphql down"));
        }
        Ok(issues
            .into_iter()
            .filter_map(|n| data.linked.get(&(repo.clone(), n)).map(|p| (n, p.clone())))
            .collect())
    }

    async fn issue_relations(
        &self,
        repo: &RepoSlug,
        numbers: &[u64],
    ) -> Result<HashMap<u64, IssueRelations>, PortError> {
        let data = self.0.lock().unwrap();
        Ok(numbers
            .iter()
            .filter_map(|n| {
                data.issue_relations
                    .get(&(repo.clone(), *n))
                    .map(|l| (*n, l.clone()))
            })
            .collect())
    }

    async fn project_items(
        &self,
        repo: &RepoSlug,
        numbers: &[u64],
    ) -> Result<HashMap<u64, Vec<ProjectItem>>, PortError> {
        let mut data = self.0.lock().unwrap();
        data.project_item_calls
            .push((repo.clone(), numbers.to_vec()));
        if let Some(err) = &data.fail_project_items {
            return Err(err.clone());
        }
        Ok(numbers
            .iter()
            .filter_map(|n| {
                data.project_items
                    .get(&(repo.clone(), *n))
                    .map(|i| (*n, i.clone()))
            })
            .collect())
    }

    async fn pr_feedback(
        &self,
        repo: &RepoSlug,
        number: u64,
    ) -> Result<vett_core::forge::PrFeedback, PortError> {
        let data = self.0.lock().unwrap();
        let found = data.feedback.get(&(repo.clone(), number));
        Ok(found.cloned().unwrap_or_default())
    }

    async fn unresolved_threads(
        &self,
        repo: &RepoSlug,
        numbers: &[u64],
    ) -> Result<HashMap<u64, u32>, PortError> {
        let mut data = self.0.lock().unwrap();
        data.thread_calls.push((repo.clone(), numbers.to_vec()));
        if let Some(err) = &data.fail_unresolved_threads {
            return Err(err.clone());
        }
        Ok(numbers
            .iter()
            .map(|n| {
                let count = data
                    .unresolved_threads
                    .get(&(repo.clone(), *n))
                    .copied()
                    .unwrap_or(0);
                (*n, count)
            })
            .collect())
    }

    async fn list_labels(&self, repo: &RepoSlug) -> Result<Vec<Label>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .labels
            .iter()
            .filter(|l| &l.repo == repo)
            .cloned()
            .collect())
    }

    async fn create_milestone(
        &self,
        repo: &RepoSlug,
        new: &NewMilestone,
    ) -> Result<Milestone, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let mine = data.milestones.iter().filter(|m| &m.repo == repo);
        if mine.clone().any(|m| m.title == new.title) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("{repo} already has milestone {}", new.title),
            ));
        }
        let number = mine.map(|m| m.number).max().unwrap_or(0) + 1;
        let milestone = Milestone {
            repo: repo.clone(),
            number,
            title: new.title.clone(),
            description: new.description.clone(),
            state: MilestoneState::Open,
            due_on: new.due_on,
            open_issues: 0,
            closed_issues: 0,
            url: format!("https://github.com/{repo}/milestone/{number}"),
        };
        data.milestones.push(milestone.clone());
        Ok(milestone)
    }

    async fn update_milestone(
        &self,
        repo: &RepoSlug,
        number: u64,
        edit: &MilestoneEdit,
    ) -> Result<Milestone, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let Some(m) = data
            .milestones
            .iter_mut()
            .find(|m| &m.repo == repo && m.number == number)
        else {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("milestone {number} of {repo} not found"),
            ));
        };
        let old = m.title.clone();
        if let Some(title) = &edit.title {
            m.title.clone_from(title);
        }
        if let Some(description) = &edit.description {
            m.description.clone_from(description);
        }
        if let Some(due_on) = edit.due_on {
            m.due_on = due_on;
        }
        if let Some(state) = edit.state {
            m.state = state;
        }
        let updated = m.clone();
        // Items follow a renamed milestone, as on GitHub.
        for item in data
            .items
            .iter_mut()
            .filter(|i| &i.repo == repo && i.milestone.as_deref() == Some(old.as_str()))
        {
            item.milestone = Some(updated.title.clone());
        }
        Ok(updated)
    }

    async fn delete_milestone(&self, repo: &RepoSlug, number: u64) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let Some(at) = data
            .milestones
            .iter()
            .position(|m| &m.repo == repo && m.number == number)
        else {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("milestone {number} of {repo} not found"),
            ));
        };
        let title = data.milestones.remove(at).title;
        for item in data
            .items
            .iter_mut()
            .filter(|i| &i.repo == repo && i.milestone.as_deref() == Some(title.as_str()))
        {
            item.milestone = None;
        }
        Ok(())
    }

    async fn set_milestone(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        milestone: Option<&str>,
    ) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        for item in data
            .items
            .iter_mut()
            .filter(|i| &i.repo == repo && i.kind == kind && i.number == number)
        {
            item.milestone = milestone.map(str::to_string);
        }
        data.edits.push(ForgeEdit::Milestone {
            repo: repo.clone(),
            kind,
            number,
            milestone: milestone.map(str::to_string),
        });
        Ok(())
    }

    async fn pr_merge_info(&self, repo: &RepoSlug, number: u64) -> Result<PrMergeInfo, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let key = (repo.clone(), number);
        let unknown = match data.recomputing.get_mut(&key) {
            Some((left, _)) if *left > 0 => {
                *left -= 1;
                true
            }
            Some(_) => {
                data.recomputing.remove(&key);
                false
            }
            None => false,
        };
        data.merge_infos
            .get(&key)
            .cloned()
            .map(|mut info| {
                if unknown {
                    info.mergeable = vett_core::forge::MergeState::Unknown;
                }
                info
            })
            .ok_or_else(|| {
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("no pull request {repo}#{number}"),
                )
            })
    }

    async fn merge_pr(
        &self,
        repo: &RepoSlug,
        number: u64,
        method: MergeMethod,
        head_sha: &str,
    ) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let Some(info) = data.merge_infos.get_mut(&(repo.clone(), number)) else {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("no pull request {repo}#{number}"),
            ));
        };
        if info.head_sha != head_sha {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                "the head moved since it was checked",
            ));
        }
        info.state = vett_core::forge::ItemState::Merged;
        let head = info.head_ref.clone();
        data.open_heads.remove(&(repo.clone(), head));
        data.merges.push((repo.clone(), number, method));
        Ok(())
    }

    async fn set_pr_base(&self, repo: &RepoSlug, number: u64, base: &str) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let pushed = data.push_on_retarget.remove(&(repo.clone(), number));
        let Some(info) = data.merge_infos.get_mut(&(repo.clone(), number)) else {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("no pull request {repo}#{number}"),
            ));
        };
        if let Some(sha) = pushed {
            info.head_sha = sha;
        }
        info.base_ref = base.to_string();
        let was = info.mergeable;
        let answers = data.unknown_after_retarget;
        if answers > 0 {
            data.recomputing
                .insert((repo.clone(), number), (answers, was));
        }
        data.retargets
            .push((repo.clone(), number, base.to_string()));
        Ok(())
    }

    async fn issue_links(&self, repo: &RepoSlug, number: u64) -> Result<IssueLinks, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.issue_links
            .get(&(repo.clone(), number))
            .cloned()
            .ok_or_else(|| PortError::new(PortErrorKind::NotFound, format!("no issue #{number}")))
    }

    async fn set_pr_draft(
        &self,
        repo: &RepoSlug,
        number: u64,
        draft: bool,
    ) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let Some(pr) = data
            .prs
            .iter_mut()
            .find(|p| &p.repo == repo && p.number == number)
        else {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("no pull request {repo}#{number}"),
            ));
        };
        pr.is_draft = draft;
        data.edits.push(ForgeEdit::Draft {
            repo: repo.clone(),
            number,
            draft,
        });
        Ok(())
    }

    async fn edit_labels(
        &self,
        repo: &RepoSlug,
        kind: ItemKind,
        number: u64,
        edit: &LabelEdit,
    ) -> Result<Vec<String>, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let mut labels = Vec::new();
        for item in data
            .items
            .iter_mut()
            .filter(|i| &i.repo == repo && i.kind == kind && i.number == number)
        {
            item.labels.retain(|l| !edit.remove.contains(l));
            for add in &edit.add {
                if !item.labels.contains(add) {
                    item.labels.push(add.clone());
                }
            }
            labels.clone_from(&item.labels);
        }
        data.edits.push(ForgeEdit::Labels {
            repo: repo.clone(),
            kind,
            number,
            edit: edit.clone(),
        });
        Ok(labels)
    }

    async fn create_label(&self, repo: &RepoSlug, label: &NewLabel) -> Result<Label, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        let created = Label {
            repo: repo.clone(),
            name: label.name.clone(),
            color: label.color.clone().unwrap_or_else(|| "ededed".to_string()),
            description: label.description.clone(),
        };
        data.created_labels.push(label.clone());
        data.labels.push(created.clone());
        Ok(created)
    }

    async fn add_comment(
        &self,
        repo: &RepoSlug,
        number: u64,
        body: &str,
    ) -> Result<String, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.comments.push((repo.clone(), number, body.to_string()));
        Ok(format!(
            "https://github.com/{repo}/issues/{number}#issuecomment-{}",
            data.comments.len()
        ))
    }

    async fn add_assignees(
        &self,
        repo: &RepoSlug,
        number: u64,
        logins: &[String],
    ) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        data.assigned.push((repo.clone(), number, logins.to_vec()));
        Ok(())
    }

    async fn issue_graph(
        &self,
        repo: &RepoSlug,
        closed: bool,
    ) -> Result<Vec<vett_core::issue_graph::GraphIssue>, PortError> {
        let mut data = self.0.lock().unwrap();
        data.graph_calls += 1;
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .graph
            .iter()
            .filter(|i| i.key.repo == *repo && (closed || i.stub || i.is_open()))
            .cloned()
            .collect())
    }

    async fn set_parent(
        &self,
        repo: &RepoSlug,
        child: u64,
        parent: Option<u64>,
    ) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo).or(data.fail_links.as_ref()) {
            return Err(err.clone());
        }
        data.edits.push(ForgeEdit::Parent {
            repo: repo.clone(),
            child,
            parent,
        });
        Ok(())
    }

    async fn set_blocked_by(
        &self,
        repo: &RepoSlug,
        number: u64,
        by: u64,
        blocked: bool,
    ) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo).or(data.fail_links.as_ref()) {
            return Err(err.clone());
        }
        data.edits.push(ForgeEdit::BlockedBy {
            repo: repo.clone(),
            number,
            by,
            blocked,
        });
        Ok(())
    }

    async fn pr_for_head(&self, repo: &RepoSlug, head: &str) -> Result<Option<Created>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        Ok(data
            .open_heads
            .get(&(repo.clone(), head.to_string()))
            .cloned())
    }

    async fn create_pr(&self, repo: &RepoSlug, pr: &NewPr) -> Result<Created, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        if let Some(err) = data.fail_next_create.take() {
            return Err(err);
        }
        if let Some(open) = data.open_heads.get(&(repo.clone(), pr.head.clone())) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("a pull request for branch \"{}\" already exists", pr.head),
            )
            .with_hint(open.url.clone()));
        }
        data.next_number += 1;
        let number = 100 + data.next_number;
        let created = Created {
            number,
            url: format!("https://github.com/{repo}/pull/{number}"),
        };
        data.open_heads
            .insert((repo.clone(), pr.head.clone()), created.clone());
        data.created_prs.push((repo.clone(), pr.clone()));
        Ok(created)
    }

    async fn create_issue(&self, repo: &RepoSlug, issue: &NewIssue) -> Result<Created, PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.failures.get(repo) {
            return Err(err.clone());
        }
        if let Some(err) = data.fail_next_create.take() {
            return Err(err);
        }
        data.next_number += 1;
        let number = 100 + data.next_number;
        data.created_issues.push((repo.clone(), issue.clone()));
        Ok(Created {
            number,
            url: format!("https://github.com/{repo}/issues/{number}"),
        })
    }

    async fn board(&self, repo: &RepoSlug, board: &BoardRef) -> Result<BoardInfo, PortError> {
        let data = self.0.lock().unwrap();
        find_board(&data, repo, board)
    }

    async fn add_to_board(
        &self,
        repo: &RepoSlug,
        board: &BoardRef,
        url: &str,
        status: Option<&str>,
    ) -> Result<(), PortError> {
        let mut data = self.0.lock().unwrap();
        if let Some(err) = data.fail_board_add.clone() {
            return Err(err);
        }
        let info = find_board(&data, repo, board)?;
        if let Some(s) = status
            && !info.statuses.iter().any(|x| x == s)
        {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("no status {s}"),
            ));
        }
        data.board_adds
            .push((repo.clone(), url.to_string(), status.map(str::to_string)));
        Ok(())
    }

    async fn linked_boards(&self, repo: &RepoSlug) -> Result<Vec<(u64, String)>, PortError> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .linked_boards
            .get(repo)
            .cloned()
            .unwrap_or_default())
    }

    async fn project_views(
        &self,
        repo: &RepoSlug,
        board: &BoardRef,
    ) -> Result<Vec<ProjectView>, PortError> {
        let data = self.0.lock().unwrap();
        if let Some(err) = data.fail_views.get(repo) {
            return Err(err.clone());
        }
        let number = resolve_project(&data, repo, board)?;
        if let Some(err) = data.fail_board_views.get(&(repo.clone(), number)) {
            return Err(err.clone());
        }
        Ok(data
            .views
            .get(&(repo.clone(), number))
            .cloned()
            .unwrap_or_default())
    }

    async fn project_snapshot(
        &self,
        repo: &RepoSlug,
        board: &BoardRef,
        filter: Option<&str>,
    ) -> Result<ProjectSnapshot, PortError> {
        let mut data = self.0.lock().unwrap();
        data.snapshot_filters.push(filter.map(str::to_string));
        if let Some(err) = data.fail_views.get(repo) {
            return Err(err.clone());
        }
        let number = resolve_project(&data, repo, board)?;
        data.snapshots
            .get(&(repo.clone(), number))
            .cloned()
            .ok_or_else(|| PortError::new(PortErrorKind::NotFound, "no such board"))
    }
}

#[derive(Default)]
pub struct FakeVcs {
    pub snapshot: Mutex<Option<String>>,
    repos: Mutex<Vec<(PathBuf, RepoInfo)>>,
    worktrees: Mutex<HashMap<PathBuf, Result<Vec<WorktreeEntry>, PortError>>>,
    branches: Mutex<HashMap<PathBuf, Vec<String>>>,
    remote_branches: Mutex<HashMap<PathBuf, Vec<String>>>,
    dirty: Mutex<Vec<PathBuf>>,
    unpushed: Mutex<HashMap<PathBuf, u64>>,
    past: Mutex<HashMap<(PathBuf, String), u64>>,
    branch_stats: Mutex<HashMap<(PathBuf, String), (u64, u64)>>,
    branch_heads: Mutex<HashMap<(PathBuf, String), String>>,
    unreferenced: Mutex<HashMap<String, u64>>,
    fail_next_remove: Mutex<Option<PortError>>,
    fail_next_create: Mutex<Option<PortError>>,
    worktree_bases: Mutex<Vec<String>>,
    pr_heads: Mutex<HashMap<(PathBuf, u64), String>>,
    remote_heads: Mutex<HashMap<(PathBuf, String), String>>,
    fetches: Mutex<Vec<(PathBuf, u64, String)>>,
    deleted_refs: Mutex<Vec<(PathBuf, String)>>,
    removed_dirs: Mutex<Vec<PathBuf>>,
    remove_calls: Mutex<Vec<(PathBuf, bool)>>,
    unmerged_branches: Mutex<HashSet<(PathBuf, String)>>,
    fail_next_branch_delete: Mutex<Option<PortError>>,
    git_in_flight: Mutex<(usize, usize)>,
    fail_next_fetch: Mutex<Option<PortError>>,
    fail_next_detached: Mutex<Option<PortError>>,
    comparisons: Mutex<HashMap<(PathBuf, String), Comparison>>,
    pushes: Mutex<Vec<(PathBuf, String)>>,
    fail_next_push: Mutex<Option<PortError>>,
    files: Mutex<HashMap<(PathBuf, String), Vec<RepoFile>>>,
    merged: Mutex<Vec<(PathBuf, String)>>,
    no_remotes: Mutex<Vec<PathBuf>>,
    worktree_git_status: Mutex<HashMap<PathBuf, WorktreeGitStatus>>,
}

impl FakeVcs {
    pub fn remove_calls(&self) -> Vec<(PathBuf, bool)> {
        self.remove_calls.lock().unwrap().clone()
    }

    pub fn set_branch_unmerged(&self, root: &str, branch: &str) {
        self.unmerged_branches
            .lock()
            .unwrap()
            .insert((PathBuf::from(root), branch.to_string()));
    }

    pub fn fail_next_branch_delete(&self, error: PortError) {
        *self.fail_next_branch_delete.lock().unwrap() = Some(error);
    }

    /// Makes `merged_since` report `branch` of `root` as merged (whatever the base and time).
    pub fn set_merged(&self, root: &str, branch: &str) {
        self.merged
            .lock()
            .unwrap()
            .push((PathBuf::from(root), branch.to_string()));
    }

    /// Marks `root` as having no remotes (`has_remotes = false` in `worktree_git_status`).
    pub fn set_no_remotes(&self, root: &str) {
        self.no_remotes.lock().unwrap().push(PathBuf::from(root));
    }

    /// Sets an explicit offline [`WorktreeGitStatus`] for the worktree at `path`.
    pub fn set_worktree_git_status(&self, path: &str, status: WorktreeGitStatus) {
        self.worktree_git_status
            .lock()
            .unwrap()
            .insert(PathBuf::from(path), status);
    }

    /// What `compare` reports for `branch` of `root` (whatever the base). Without one, an
    /// existing branch is 0 commits ahead and a missing one is `NotFound`.
    pub fn set_comparison(&self, root: &str, branch: &str, cmp: Comparison) {
        self.comparisons
            .lock()
            .unwrap()
            .insert((PathBuf::from(root), branch.to_string()), cmp);
    }
    /// Branches pushed so far: root, branch.
    pub fn pushes(&self) -> Vec<(PathBuf, String)> {
        self.pushes.lock().unwrap().clone()
    }
    /// The next `push_branch` fails with `error`.
    pub fn fail_next_push(&self, error: PortError) {
        *self.fail_next_push.lock().unwrap() = Some(error);
    }
    /// A file `files_at` finds at `branch` of `root`.
    pub fn add_file(&self, root: &str, branch: &str, path: &str, content: &str) {
        self.files
            .lock()
            .unwrap()
            .entry((PathBuf::from(root), branch.to_string()))
            .or_default()
            .push(RepoFile {
                path: path.to_string(),
                content: content.to_string(),
            });
    }
    /// Any path under `dir` discovers `info`. The repository starts with its default branch.
    pub fn add_repo(&self, dir: &str, info: RepoInfo) {
        self.add_branch(dir, &info.default_branch);
        self.repos.lock().unwrap().push((PathBuf::from(dir), info));
    }
    pub fn set_worktrees(&self, root: &str, entries: Vec<WorktreeEntry>) {
        self.worktrees
            .lock()
            .unwrap()
            .insert(PathBuf::from(root), Ok(entries));
    }
    pub fn fail_worktrees(&self, root: &str, error: PortError) {
        self.worktrees
            .lock()
            .unwrap()
            .insert(PathBuf::from(root), Err(error));
    }
    pub fn add_branch(&self, root: &str, branch: &str) {
        let mut branches = self.branches.lock().unwrap();
        let list = branches.entry(PathBuf::from(root)).or_default();
        if !list.iter().any(|b| b == branch) {
            list.push(branch.to_string());
        }
    }
    /// What `remote_branches` reports for `root`, newest first.
    pub fn set_remote_branches(&self, root: &str, branches: &[&str]) {
        self.remote_branches.lock().unwrap().insert(
            PathBuf::from(root),
            branches.iter().map(|b| (*b).to_string()).collect(),
        );
    }
    pub fn branches(&self, root: &str) -> Vec<String> {
        self.branches
            .lock()
            .unwrap()
            .get(Path::new(root))
            .cloned()
            .unwrap_or_default()
    }
    /// The `base` each `create_worktree` started from, in order.
    pub fn worktree_bases(&self) -> Vec<String> {
        self.worktree_bases.lock().unwrap().clone()
    }
    pub fn worktree_paths(&self, root: &str) -> Vec<PathBuf> {
        match self.worktrees.lock().unwrap().get(Path::new(root)) {
            Some(Ok(entries)) => entries.iter().map(|e| e.path.clone()).collect(),
            _ => Vec::new(),
        }
    }
    /// The next `create_worktree` fails with `error` and changes nothing.
    pub fn fail_next_create(&self, error: PortError) {
        *self.fail_next_create.lock().unwrap() = Some(error);
    }
    /// The next `remove_worktree` fails with `error`.
    pub fn fail_next_remove(&self, error: PortError) {
        *self.fail_next_remove.lock().unwrap() = Some(error);
    }
    /// `remove_worktree(path, force = false)` fails with `Conflict`; `is_dirty(path)` is true.
    pub fn set_dirty(&self, path: &str) {
        self.dirty.lock().unwrap().push(PathBuf::from(path));
    }
    /// What `unpushed_commits(path)` reports (0 when unset).
    /// Commits the worktree at `path` has past `rev`; a pair never set fails as missing.
    pub fn set_commits_past(&self, path: &str, rev: &str, commits: u64) {
        self.past
            .lock()
            .unwrap()
            .insert((PathBuf::from(path), rev.to_string()), commits);
    }
    pub fn set_unpushed(&self, path: &str, commits: u64) {
        self.unpushed
            .lock()
            .unwrap()
            .insert(PathBuf::from(path), commits);
    }
    /// Adds local branch `branch` with `unpushed` commits no remote has and `ahead` commits
    /// beyond the default branch (both 0 for a branch added with `add_branch`).
    /// `rev` has `commits` commits that no ref reaches.
    pub fn set_unreferenced(&self, rev: &str, commits: u64) {
        self.unreferenced
            .lock()
            .unwrap()
            .insert(rev.to_string(), commits);
    }
    /// The commit at the tip of `branch` (`head` when not set).
    pub fn set_branch_head(&self, root: &str, branch: &str, head: &str) {
        self.branch_heads
            .lock()
            .unwrap()
            .insert((PathBuf::from(root), branch.to_string()), head.to_string());
    }
    pub fn set_branch_stats(&self, root: &str, branch: &str, unpushed: u64, ahead: u64) {
        self.add_branch(root, branch);
        self.branch_stats
            .lock()
            .unwrap()
            .insert((PathBuf::from(root), branch.to_string()), (unpushed, ahead));
    }
    /// Whether local branch `branch` exists.
    pub fn has_branch(&self, root: &str, branch: &str) -> bool {
        self.branches
            .lock()
            .unwrap()
            .get(Path::new(root))
            .is_some_and(|l| l.iter().any(|b| b == branch))
    }
    /// What `fetch_pr(root, number, _)` returns. Unset PRs fail with `NotFound`.
    pub fn set_pr_head(&self, root: &str, number: u64, sha: &str) {
        self.pr_heads
            .lock()
            .unwrap()
            .insert((PathBuf::from(root), number), sha.to_string());
    }
    /// The commit branch `branch` of the remote has: `fetch_branch` then finds it.
    pub fn set_remote_head(&self, root: &str, branch: &str, sha: &str) {
        self.remote_heads
            .lock()
            .unwrap()
            .insert((PathBuf::from(root), branch.to_string()), sha.to_string());
    }
    /// `(root, number, base_ref)` of every `fetch_pr` call, in order.
    pub fn fetches(&self) -> Vec<(PathBuf, u64, String)> {
        self.fetches.lock().unwrap().clone()
    }
    /// `(root, prefix)` of every `delete_refs` call, in order.
    pub fn deleted_refs(&self) -> Vec<(PathBuf, String)> {
        self.deleted_refs.lock().unwrap().clone()
    }
    /// Paths given to `remove_empty_dir`, in order.
    pub fn removed_dirs(&self) -> Vec<PathBuf> {
        self.removed_dirs.lock().unwrap().clone()
    }
    /// The most `fetch_pr` / `add_detached_worktree` calls ever in flight at once (they
    /// yield once while in flight, so overlapping callers are caught).
    pub fn max_concurrent_git(&self) -> usize {
        self.git_in_flight.lock().unwrap().1
    }
    fn git_begin(&self) {
        let mut g = self.git_in_flight.lock().unwrap();
        g.0 += 1;
        g.1 = g.1.max(g.0);
    }
    fn git_end(&self) {
        self.git_in_flight.lock().unwrap().0 -= 1;
    }
    /// The next `fetch_pr` fails with `error`.
    pub fn fail_next_fetch(&self, error: PortError) {
        *self.fail_next_fetch.lock().unwrap() = Some(error);
    }
    /// The next `add_detached_worktree` fails with `error` and changes nothing.
    pub fn fail_next_detached(&self, error: PortError) {
        *self.fail_next_detached.lock().unwrap() = Some(error);
    }
    /// The worktree entry at `path` under `root`, if any.
    pub fn worktree(&self, root: &str, path: &Path) -> Option<WorktreeEntry> {
        match self.worktrees.lock().unwrap().get(Path::new(root)) {
            Some(Ok(entries)) => entries.iter().find(|e| e.path == path).cloned(),
            _ => None,
        }
    }
}

#[async_trait]
impl Vcs for FakeVcs {
    async fn discover(&self, path: &Path) -> Result<RepoInfo, PortError> {
        let repos = self.repos.lock().unwrap();
        repos
            .iter()
            .filter(|(dir, _)| path.starts_with(dir))
            .max_by_key(|(dir, _)| dir.components().count())
            .map(|(_, info)| info.clone())
            .ok_or_else(|| {
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("{} is not inside a git repository", path.display()),
                )
            })
    }

    async fn list_worktrees(&self, root: &Path) -> Result<Vec<WorktreeEntry>, PortError> {
        self.worktrees
            .lock()
            .unwrap()
            .get(root)
            .cloned()
            .unwrap_or_else(|| Ok(Vec::new()))
    }

    async fn is_dirty(&self, path: &Path) -> Result<bool, PortError> {
        Ok(self.dirty.lock().unwrap().iter().any(|d| d == path))
    }

    async fn unreferenced_commits(&self, _root: &Path, rev: &str) -> Result<u64, PortError> {
        Ok(self
            .unreferenced
            .lock()
            .unwrap()
            .get(rev)
            .copied()
            .unwrap_or(0))
    }

    async fn commits_past(&self, path: &Path, rev: &str) -> Result<u64, PortError> {
        self.past
            .lock()
            .unwrap()
            .get(&(path.to_path_buf(), rev.to_string()))
            .copied()
            .ok_or_else(|| PortError::new(PortErrorKind::NotFound, format!("{rev} does not exist")))
    }

    /// `"a1"`, or what the test set last.
    async fn snapshot(&self, _: &Path) -> Result<String, PortError> {
        let set = self.snapshot.lock().unwrap().clone();
        Ok(set.unwrap_or_else(|| "a1".into()))
    }

    /// A diff that names both snapshots.
    async fn changes(
        &self,
        _: &Path,
        from: &str,
        to: &str,
        _: usize,
    ) -> Result<vett_core::workflow::prompt::Changes, PortError> {
        Ok(vett_core::workflow::prompt::Changes {
            stat: "1 file changed".into(),
            diff: format!("diff {from}..{to}"),
            truncated: false,
        })
    }

    async fn unpushed_commits(&self, path: &Path) -> Result<u64, PortError> {
        Ok(self
            .unpushed
            .lock()
            .unwrap()
            .get(path)
            .copied()
            .unwrap_or(0))
    }

    async fn branch_exists(&self, root: &Path, branch: &str) -> Result<bool, PortError> {
        Ok(self
            .branches
            .lock()
            .unwrap()
            .get(root)
            .is_some_and(|list| list.iter().any(|b| b == branch)))
    }

    async fn remote_branches(&self, root: &Path, limit: usize) -> Result<Vec<String>, PortError> {
        let mut list = self
            .remote_branches
            .lock()
            .unwrap()
            .get(root)
            .cloned()
            .unwrap_or_default();
        list.truncate(limit);
        Ok(list)
    }

    async fn create_worktree(
        &self,
        root: &Path,
        path: &Path,
        branch: &str,
        base: &str,
    ) -> Result<(), PortError> {
        if let Some(error) = self.fail_next_create.lock().unwrap().take() {
            return Err(error);
        }
        let mut branches = self.branches.lock().unwrap();
        let list = branches.entry(root.to_path_buf()).or_default();
        if list.iter().any(|b| b == branch) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("branch `{branch}` already exists"),
            ));
        }
        let remote_known = base.strip_prefix("refs/remotes/origin/").is_some_and(|b| {
            self.remote_branches
                .lock()
                .unwrap()
                .get(root)
                .is_some_and(|l| l.iter().any(|r| r == b))
        });
        if !remote_known && !list.iter().any(|b| b == base) {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("base `{base}` does not exist"),
            ));
        }
        let mut worktrees = self.worktrees.lock().unwrap();
        let entries = worktrees
            .entry(root.to_path_buf())
            .or_insert_with(|| Ok(Vec::new()))
            .as_mut()
            .map_err(|e| e.clone())?;
        if entries.iter().any(|e| e.path == path) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("{} already exists", path.display()),
            ));
        }
        list.push(branch.to_string());
        self.worktree_bases.lock().unwrap().push(base.to_string());
        entries.push(WorktreeEntry {
            path: path.to_path_buf(),
            branch: Some(branch.to_string()),
            head: "0000000".to_string(),
            detached: false,
            bare: false,
        });
        Ok(())
    }

    async fn remove_worktree(
        &self,
        root: &Path,
        path: &Path,
        force: bool,
    ) -> Result<(), PortError> {
        self.remove_calls
            .lock()
            .unwrap()
            .push((path.to_path_buf(), force));
        if let Some(e) = self.fail_next_remove.lock().unwrap().take() {
            return Err(e);
        }
        if !force && self.dirty.lock().unwrap().iter().any(|d| d == path) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("worktree {} has local changes", path.display()),
            )
            .with_hint("commit or stash the changes, or pass --force to discard them"));
        }
        if let Some(Ok(entries)) = self.worktrees.lock().unwrap().get_mut(root) {
            entries.retain(|e| e.path != path);
        }
        Ok(())
    }

    async fn local_branches(
        &self,
        root: &Path,
        _default: &str,
    ) -> Result<Vec<LocalBranch>, PortError> {
        let names = self
            .branches
            .lock()
            .unwrap()
            .get(root)
            .cloned()
            .unwrap_or_default();
        let stats = self.branch_stats.lock().unwrap();
        Ok(names
            .into_iter()
            .map(|name| {
                let (unpushed, ahead) = stats
                    .get(&(root.to_path_buf(), name.clone()))
                    .copied()
                    .unwrap_or((0, 0));
                let head = self
                    .branch_heads
                    .lock()
                    .unwrap()
                    .get(&(root.to_path_buf(), name.clone()))
                    .cloned()
                    .unwrap_or_else(|| "head".to_string());
                LocalBranch {
                    name,
                    head,
                    unpushed,
                    ahead,
                }
            })
            .collect())
    }

    async fn delete_branch(&self, root: &Path, branch: &str) -> Result<(), PortError> {
        if let Some(e) = self.fail_next_branch_delete.lock().unwrap().take() {
            return Err(e);
        }
        if let Some(list) = self.branches.lock().unwrap().get_mut(root) {
            list.retain(|b| b != branch);
        }
        Ok(())
    }

    async fn is_branch_merged(&self, root: &Path, branch: &str) -> Result<bool, PortError> {
        Ok(!self
            .unmerged_branches
            .lock()
            .unwrap()
            .contains(&(root.to_path_buf(), branch.to_string())))
    }

    async fn has_own_commits(&self, root: &Path, branch: &str) -> Result<bool, PortError> {
        Ok(!self.is_branch_merged(root, branch).await?)
    }

    async fn delete_branch_checked(
        &self,
        root: &Path,
        branch: &str,
        force: bool,
    ) -> Result<(), PortError> {
        if !force
            && self
                .unmerged_branches
                .lock()
                .unwrap()
                .contains(&(root.to_path_buf(), branch.to_string()))
        {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("branch {branch} has unmerged commits"),
            )
            .with_hint("merge it first, or pass --force to delete the unmerged branch"));
        }
        self.delete_branch(root, branch).await
    }

    async fn fetch_pr(
        &self,
        root: &Path,
        _repo: &RepoSlug,
        _id: ReviewId,
        number: u64,
        base_ref: &str,
    ) -> Result<FetchedPr, PortError> {
        self.git_begin();
        let result = self.fetch_pr_inner(root, number, base_ref).await;
        self.git_end();
        result
    }

    async fn fetch_pr_head(
        &self,
        root: &Path,
        _repo: &RepoSlug,
        number: u64,
    ) -> Result<String, PortError> {
        self.git_begin();
        let result = self
            .fetch_pr_inner(root, number, "HEAD")
            .await
            .map(|f| f.head);
        if let Ok(head) = &result {
            let mut branches = self.branches.lock().unwrap();
            let list = branches.entry(root.to_path_buf()).or_default();
            if !list.iter().any(|b| b == head) {
                list.push(head.clone());
            }
        }
        self.git_end();
        result
    }

    async fn fetch_branch(
        &self,
        root: &Path,
        _repo: &RepoSlug,
        branch: &str,
    ) -> Result<(String, String), PortError> {
        let sha = self
            .remote_heads
            .lock()
            .unwrap()
            .get(&(root.to_path_buf(), branch.to_string()))
            .cloned()
            .ok_or_else(|| {
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("couldn't find remote ref {branch}"),
                )
            })?;
        let tracking = format!("refs/remotes/origin/{branch}");
        let mut branches = self.branches.lock().unwrap();
        let list = branches.entry(root.to_path_buf()).or_default();
        if !list.contains(&tracking) {
            list.push(tracking.clone());
        }
        Ok((tracking, sha))
    }

    async fn delete_refs(&self, root: &Path, prefix: &str) -> Result<(), PortError> {
        if !prefix.starts_with("refs/vett/") {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("refuse to delete refs under `{prefix}`"),
            ));
        }
        self.deleted_refs
            .lock()
            .unwrap()
            .push((root.to_path_buf(), prefix.to_string()));
        Ok(())
    }

    async fn remove_empty_dir(&self, path: &Path) -> Result<(), PortError> {
        self.removed_dirs.lock().unwrap().push(path.to_path_buf());
        Ok(())
    }

    async fn merged_since(
        &self,
        root: &Path,
        _repo: &RepoSlug,
        _base: &str,
        branch: &str,
        _since: vett_core::Timestamp,
    ) -> Result<bool, PortError> {
        Ok(self
            .merged
            .lock()
            .unwrap()
            .iter()
            .any(|(r, b)| r == root && b == branch))
    }

    async fn compare(
        &self,
        root: &Path,
        _repo: &RepoSlug,
        _base: &str,
        branch: &str,
        _max_diff: usize,
    ) -> Result<Comparison, PortError> {
        if let Some(c) = self
            .comparisons
            .lock()
            .unwrap()
            .get(&(root.to_path_buf(), branch.to_string()))
        {
            return Ok(c.clone());
        }
        let exists = self
            .branches
            .lock()
            .unwrap()
            .get(root)
            .is_some_and(|b| b.iter().any(|x| x == branch));
        if !exists {
            return Err(PortError::new(
                PortErrorKind::NotFound,
                format!("branch {branch} does not exist"),
            ));
        }
        Ok(Comparison {
            base_rev: "base-sha".to_string(),
            ahead: 0,
            stat: String::new(),
            diff: String::new(),
            diff_truncated: false,
            commits: Vec::new(),
        })
    }

    async fn push_branch(
        &self,
        root: &Path,
        _repo: &RepoSlug,
        branch: &str,
    ) -> Result<String, PortError> {
        if let Some(e) = self.fail_next_push.lock().unwrap().take() {
            return Err(e);
        }
        self.pushes
            .lock()
            .unwrap()
            .push((root.to_path_buf(), branch.to_string()));
        Ok("origin".to_string())
    }

    async fn files_at(
        &self,
        root: &Path,
        _repo: &RepoSlug,
        branch: &str,
        paths: &[&str],
        dirs: &[&str],
        max_bytes: usize,
    ) -> Result<Vec<RepoFile>, PortError> {
        let files = self
            .files
            .lock()
            .unwrap()
            .get(&(root.to_path_buf(), branch.to_string()))
            .cloned()
            .unwrap_or_default();
        Ok(files
            .into_iter()
            .filter(|f| f.content.len() <= max_bytes)
            .filter(|f| {
                paths.contains(&f.path.as_str())
                    || dirs.iter().any(|d| {
                        f.path
                            .strip_prefix(&format!("{d}/"))
                            .is_some_and(|rest| !rest.contains('/'))
                    })
            })
            .collect())
    }

    async fn add_detached_worktree(
        &self,
        root: &Path,
        path: &Path,
        rev: &str,
    ) -> Result<(), PortError> {
        self.git_begin();
        let result = self.add_detached_inner(root, path, rev).await;
        self.git_end();
        result
    }

    async fn worktree_git_status(
        &self,
        root: &Path,
        path: &Path,
        _default_branch: &str,
        _since: Option<vett_core::Timestamp>,
    ) -> Result<WorktreeGitStatus, PortError> {
        if let Some(status) = self.worktree_git_status.lock().unwrap().get(path).cloned() {
            return Ok(status);
        }
        let has_remotes = !self
            .no_remotes
            .lock()
            .unwrap()
            .contains(&root.to_path_buf());
        let unpushed = if has_remotes {
            self.unpushed
                .lock()
                .unwrap()
                .get(path)
                .copied()
                .unwrap_or(0)
        } else {
            0
        };
        let branch = match self.worktrees.lock().unwrap().get(root) {
            Some(Ok(list)) => list
                .iter()
                .find(|w| w.path == path)
                .and_then(|w| w.branch.clone()),
            _ => None,
        };
        let merged_into_default = branch.is_some_and(|b| {
            self.merged
                .lock()
                .unwrap()
                .iter()
                .any(|(r, br)| r == root && *br == b)
        });
        Ok(WorktreeGitStatus {
            has_remotes,
            unpushed,
            merged_into_default,
        })
    }
}

/// Pending once, so another task can run.
async fn yield_once() {
    let mut yielded = false;
    futures::future::poll_fn(|cx| {
        if yielded {
            std::task::Poll::Ready(())
        } else {
            yielded = true;
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }
    })
    .await;
}

impl FakeVcs {
    async fn fetch_pr_inner(
        &self,
        root: &Path,
        number: u64,
        base_ref: &str,
    ) -> Result<FetchedPr, PortError> {
        yield_once().await;
        if base_ref.starts_with('-') {
            return Err(PortError::new(
                PortErrorKind::Invalid,
                format!("`{base_ref}` is not a valid base branch"),
            ));
        }
        self.fetches
            .lock()
            .unwrap()
            .push((root.to_path_buf(), number, base_ref.to_string()));
        if let Some(error) = self.fail_next_fetch.lock().unwrap().take() {
            return Err(error);
        }
        self.pr_heads
            .lock()
            .unwrap()
            .get(&(root.to_path_buf(), number))
            .cloned()
            .map(|head| FetchedPr {
                base: format!("base-of-{head}"),
                head,
            })
            .ok_or_else(|| {
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("couldn't find remote ref refs/pull/{number}/head"),
                )
            })
    }

    async fn add_detached_inner(
        &self,
        root: &Path,
        path: &Path,
        rev: &str,
    ) -> Result<(), PortError> {
        yield_once().await;
        if let Some(error) = self.fail_next_detached.lock().unwrap().take() {
            return Err(error);
        }
        let mut worktrees = self.worktrees.lock().unwrap();
        let entries = worktrees
            .entry(root.to_path_buf())
            .or_insert_with(|| Ok(Vec::new()))
            .as_mut()
            .map_err(|e| e.clone())?;
        if entries.iter().any(|e| e.path == path) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                format!("{} already exists", path.display()),
            ));
        }
        entries.push(WorktreeEntry {
            path: path.to_path_buf(),
            branch: None,
            head: rev.to_string(),
            detached: true,
            bare: false,
        });
        Ok(())
    }
}

#[async_trait]
impl BuildStore for MemStore {
    async fn insert_build(&self, job: &BuildJob) -> Result<(), PortError> {
        let mut builds = self.builds.lock().unwrap();
        if builds.iter().any(|b| b.id == job.id) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                "build id already used",
            ));
        }
        builds.push(job.clone());
        Ok(())
    }

    /// Copies only the changeable fields, like the SQLite `UPDATE`.
    async fn update_build(&self, job: &BuildJob) -> Result<bool, PortError> {
        let mut builds = self.builds.lock().unwrap();
        match builds.iter_mut().find(|b| b.id == job.id) {
            Some(stored) => {
                stored.priority = job.priority;
                stored.state = job.state;
                stored.started_at = job.started_at;
                stored.finished_at = job.finished_at;
                stored.exit_code = job.exit_code;
                stored.reason.clone_from(&job.reason);
                stored.remote_source.clone_from(&job.remote_source);
                stored.fallback.clone_from(&job.fallback);
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn get_build(&self, id: BuildJobId) -> Result<Option<BuildJob>, PortError> {
        Ok(self
            .builds
            .lock()
            .unwrap()
            .iter()
            .find(|b| b.id == id)
            .cloned())
    }

    async fn list_builds(
        &self,
        states: &[BuildState],
        limit: u32,
    ) -> Result<Vec<BuildJob>, PortError> {
        let mut out: Vec<BuildJob> = self
            .builds
            .lock()
            .unwrap()
            .iter()
            .filter(|b| states.is_empty() || states.contains(&b.state))
            .cloned()
            .collect();
        out.sort_by_key(|b| std::cmp::Reverse((b.queued_at, b.id.0)));
        out.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(out)
    }
}

type Running = Vec<(String, futures::channel::oneshot::Sender<BuildOutcome>)>;

/// A `BuildRunner` the test drives: builds run until `finish` or `cancel`.
#[derive(Default)]
pub struct FakeRunner {
    running: Arc<Mutex<Running>>,
    started: Mutex<Vec<String>>,
    fail_next: Mutex<Option<PortError>>,
    /// The logs `reap` was asked about, in order.
    reaped: Mutex<Vec<PathBuf>>,
    cancelled: Arc<Mutex<Vec<String>>>,
}

impl FakeRunner {
    /// Commands of the running builds that were asked to stop, in order.
    pub fn cancelled(&self) -> Vec<String> {
        self.cancelled.lock().unwrap().clone()
    }

    /// The logs whose leftover builds `reap` was asked to stop, in order.
    pub fn reaped(&self) -> Vec<PathBuf> {
        self.reaped.lock().unwrap().clone()
    }

    /// Commands in start order (failed starts are not recorded).
    pub fn started(&self) -> Vec<String> {
        self.started.lock().unwrap().clone()
    }

    /// Ends the oldest running build with this command. Panics if none is running.
    pub fn finish(&self, command: &str, outcome: BuildOutcome) {
        let mut running = self.running.lock().unwrap();
        let index = running
            .iter()
            .position(|(c, _)| c == command)
            .unwrap_or_else(|| panic!("`{command}` is not running"));
        let (_, tx) = running.remove(index);
        let _ = tx.send(outcome);
    }

    /// The next `start` fails with this error.
    pub fn fail_next_start(&self, error: PortError) {
        *self.fail_next.lock().unwrap() = Some(error);
    }
}

#[async_trait]
impl BuildRunner for FakeRunner {
    /// Stops one group per log asked about.
    async fn reap(&self, log: &Path) -> Result<usize, PortError> {
        self.reaped.lock().unwrap().push(log.to_path_buf());
        Ok(1)
    }

    async fn start(
        &self,
        command: &str,
        _cwd: &Path,
        _log: &Path,
    ) -> Result<StartedBuild, PortError> {
        if let Some(error) = self.fail_next.lock().unwrap().take() {
            return Err(error);
        }
        let (tx, rx) = futures::channel::oneshot::channel();
        self.started.lock().unwrap().push(command.to_string());
        self.running.lock().unwrap().push((command.to_string(), tx));
        let running = self.running.clone();
        let cancel_command = command.to_string();
        let cancelled = self.cancelled.clone();
        Ok(StartedBuild {
            // Tests use distinct commands, so the command identifies the build.
            cancel: Box::new(move || {
                let mut running = running.lock().unwrap();
                if let Some(i) = running.iter().position(|(c, _)| *c == cancel_command) {
                    let (_, tx) = running.remove(i);
                    cancelled.lock().unwrap().push(cancel_command.clone());
                    let _ = tx.send(BuildOutcome::Cancelled);
                }
            }),
            done: Box::pin(async move {
                rx.await
                    .unwrap_or_else(|_| BuildOutcome::Error("fake runner dropped".into()))
            }),
        })
    }
}

/// A `RemoteBuildRunner` the test drives, like [`FakeRunner`]. Its staged source is
/// `/remote/<project>/<job>/source`; fetches are recorded.
#[derive(Default)]
pub struct FakeRemoteRunner {
    pub inner: FakeRunner,
    stages: Mutex<Vec<vett_core::ports::RemoteStage>>,
    fetches: Mutex<Vec<(String, PathBuf, Vec<PathBuf>)>>,
    held: Mutex<Option<futures::channel::oneshot::Receiver<()>>>,
}

impl FakeRemoteRunner {
    /// The next `start` is still staging until the returned sender is used (or dropped).
    pub fn hold_next_start(&self) -> futures::channel::oneshot::Sender<()> {
        let (release, held) = futures::channel::oneshot::channel();
        *self.held.lock().unwrap() = Some(held);
        release
    }

    /// Stages of started builds, in start order.
    pub fn stages(&self) -> Vec<vett_core::ports::RemoteStage> {
        self.stages.lock().unwrap().clone()
    }

    pub fn fetches(&self) -> Vec<(String, PathBuf, Vec<PathBuf>)> {
        self.fetches.lock().unwrap().clone()
    }
}

#[async_trait]
impl vett_core::ports::RemoteBuildRunner for FakeRemoteRunner {
    async fn start(
        &self,
        stage: &vett_core::ports::RemoteStage,
    ) -> Result<vett_core::ports::StartedRemoteBuild, PortError> {
        let held = self.held.lock().unwrap().take();
        if let Some(held) = held {
            let _ = held.await;
        }
        let build = self
            .inner
            .start(&stage.command, &stage.source_root, &stage.log)
            .await?;
        self.stages.lock().unwrap().push(stage.clone());
        Ok(vett_core::ports::StartedRemoteBuild {
            build,
            source: format!("/remote/{}/{}/source", stage.project, stage.job),
        })
    }

    async fn fetch_artifacts(
        &self,
        source: &str,
        destination: &Path,
        paths: &[PathBuf],
    ) -> Result<(), PortError> {
        self.fetches.lock().unwrap().push((
            source.to_string(),
            destination.to_path_buf(),
            paths.to_vec(),
        ));
        Ok(())
    }

    /// Recorded in `inner.reaped()`.
    async fn reap(&self, log: &Path) -> Result<usize, PortError> {
        self.inner.reap(log).await
    }
}

pub struct FakeLoad(Mutex<LoadSnapshot>);

impl FakeLoad {
    /// 16 CPUs, load 0.0, 64 GiB free.
    pub fn idle() -> Self {
        Self(Mutex::new(LoadSnapshot {
            cpus: 16,
            load1: 0.0,
            free_mem: 64 * 1024 * 1024 * 1024,
        }))
    }

    pub fn set(&self, snapshot: LoadSnapshot) {
        *self.0.lock().unwrap() = snapshot;
    }
}

impl SystemLoad for FakeLoad {
    fn snapshot(&self) -> LoadSnapshot {
        self.0.lock().unwrap().clone()
    }
}

/// Scripted `Processes`: reports whatever was set, nothing by default.
#[derive(Default)]
pub struct FakeProcesses {
    agents: Mutex<Option<Result<Vec<AgentProcess>, PortError>>>,
}

impl FakeProcesses {
    pub fn set_agents(&self, agents: Vec<AgentProcess>) {
        *self.agents.lock().unwrap() = Some(Ok(agents));
    }
    /// `agents` fails with `error`.
    pub fn fail(&self, error: PortError) {
        *self.agents.lock().unwrap() = Some(Err(error));
    }
}

#[async_trait]
impl Processes for FakeProcesses {
    async fn agents(&self) -> Result<Vec<AgentProcess>, PortError> {
        self.agents
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| Ok(Vec::new()))
    }
}

#[async_trait]
impl ReviewStore for MemStore {
    async fn insert_review(&self, run: &ReviewRun) -> Result<(), PortError> {
        let mut reviews = self.reviews.lock().unwrap();
        if reviews.iter().any(|r| r.id == run.id) {
            return Err(PortError::new(
                PortErrorKind::Conflict,
                "review id already used",
            ));
        }
        reviews.push(run.clone());
        Ok(())
    }

    /// Copies only the changeable fields, like the SQLite `UPDATE`.
    async fn update_review(&self, run: &ReviewRun) -> Result<bool, PortError> {
        let mut reviews = self.reviews.lock().unwrap();
        match reviews.iter_mut().find(|r| r.id == run.id) {
            Some(stored) => {
                stored.state = run.state;
                stored.draft.clone_from(&run.draft);
                stored.reason.clone_from(&run.reason);
                stored.started_at = run.started_at;
                stored.finished_at = run.finished_at;
                stored.posted_at = run.posted_at;
                stored.head_sha.clone_from(&run.head_sha);
                stored.cost_micros = run.cost_micros;
                stored.too_large = run.too_large;
                stored.interruptions = run.interruptions;
                Ok(true)
            }
            None => Ok(false),
        }
    }

    async fn get_review(&self, id: ReviewId) -> Result<Option<ReviewRun>, PortError> {
        Ok(self
            .reviews
            .lock()
            .unwrap()
            .iter()
            .find(|r| r.id == id)
            .cloned())
    }

    async fn delete_review(&self, id: ReviewId) -> Result<bool, PortError> {
        let mut reviews = self.reviews.lock().unwrap();
        let before = reviews.len();
        reviews.retain(|r| r.id != id);
        Ok(reviews.len() < before)
    }

    async fn list_reviews(
        &self,
        states: &[ReviewState],
        limit: u32,
    ) -> Result<Vec<ReviewRun>, PortError> {
        let mut out: Vec<ReviewRun> = self
            .reviews
            .lock()
            .unwrap()
            .iter()
            .filter(|r| states.is_empty() || states.contains(&r.state))
            .cloned()
            .collect();
        out.sort_by_key(|r| std::cmp::Reverse((r.queued_at, r.id.0)));
        out.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(out)
    }
}

/// `(cwd, pr_url, outcome sender)`; the worktree `cwd` is unique per run.
type RunningReviews = Vec<(
    PathBuf,
    String,
    futures::channel::oneshot::Sender<ReviewOutcome>,
)>;

/// A `ReviewAgent` the test drives: reviews run until `finish` or `cancel`. A review is
/// identified by its `pr_url`.
#[derive(Default)]
pub struct FakeReviewAgent {
    running: Arc<Mutex<RunningReviews>>,
    started: Mutex<Vec<ReviewSpec>>,
    fail_next: Mutex<Option<PortError>>,
    /// When set, the next `start` waits for this before it starts.
    gate: Mutex<Option<futures::channel::oneshot::Receiver<()>>>,
    /// Starts waiting at their gate.
    held: AtomicU64,
    /// What each run reports it cost.
    usage: Mutex<Option<vett_core::cost::AgentUsage>>,
    /// The logs `reap` was asked about, in order.
    reaped: Mutex<Vec<PathBuf>>,
}

impl FakeReviewAgent {
    /// Specs in start order (failed starts are not recorded).
    pub fn started(&self) -> Vec<ReviewSpec> {
        self.started.lock().unwrap().clone()
    }

    /// The logs whose leftover agents `reap` was asked to stop, in order.
    pub fn reaped(&self) -> Vec<PathBuf> {
        self.reaped.lock().unwrap().clone()
    }

    /// `pr_url`s of the reviews still running.
    pub fn running(&self) -> Vec<String> {
        self.running
            .lock()
            .unwrap()
            .iter()
            .map(|(_, u, _)| u.clone())
            .collect()
    }

    /// Worktrees (`cwd`) of the reviews still running: unique per run, unlike `pr_url`.
    pub fn running_cwds(&self) -> Vec<PathBuf> {
        self.running
            .lock()
            .unwrap()
            .iter()
            .map(|(c, _, _)| c.clone())
            .collect()
    }

    /// Ends the review running in `cwd`. Panics if none is.
    pub fn finish_run(&self, cwd: &Path, outcome: ReviewOutcome) {
        let mut running = self.running.lock().unwrap();
        let index = running
            .iter()
            .position(|(c, _, _)| c == cwd)
            .unwrap_or_else(|| panic!("no review runs in `{}`", cwd.display()));
        let (_, _, tx) = running.remove(index);
        let _ = tx.send(outcome);
    }

    /// Ends the oldest running review of `pr_url`. Panics if none is running.
    pub fn finish(&self, pr_url: &str, outcome: ReviewOutcome) {
        let mut running = self.running.lock().unwrap();
        let index = running
            .iter()
            .position(|(_, u, _)| u == pr_url)
            .unwrap_or_else(|| panic!("no review of `{pr_url}` is running"));
        let (_, _, tx) = running.remove(index);
        let _ = tx.send(outcome);
    }

    /// Every later run reports this usage (`None`: none).
    pub fn report_usage(&self, usage: Option<vett_core::cost::AgentUsage>) {
        *self.usage.lock().unwrap() = usage;
    }

    /// The next `start` fails with this error.
    pub fn fail_next_start(&self, error: PortError) {
        *self.fail_next.lock().unwrap() = Some(error);
    }

    /// The next `start` waits until the returned sender is used (or dropped).
    pub fn hold_next_start(&self) -> futures::channel::oneshot::Sender<()> {
        let (tx, rx) = futures::channel::oneshot::channel();
        *self.gate.lock().unwrap() = Some(rx);
        tx
    }

    /// How many starts are waiting at a gate.
    pub fn held_starts(&self) -> u64 {
        self.held.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl ReviewAgent for FakeReviewAgent {
    async fn reap(&self, log: &Path) -> Result<usize, PortError> {
        self.reaped.lock().unwrap().push(log.to_path_buf());
        Ok(0)
    }

    async fn start(&self, spec: &ReviewSpec) -> Result<StartedReview, PortError> {
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            self.held.fetch_add(1, Ordering::SeqCst);
            let _ = gate.await;
            self.held.fetch_sub(1, Ordering::SeqCst);
        }
        if let Some(error) = self.fail_next.lock().unwrap().take() {
            return Err(error);
        }
        let (tx, rx) = futures::channel::oneshot::channel();
        self.started.lock().unwrap().push(spec.clone());
        self.running
            .lock()
            .unwrap()
            .push((spec.cwd.clone(), spec.pr_url.clone(), tx));
        let running = self.running.clone();
        let cwd = spec.cwd.clone();
        let usage = vett_core::cost::usage_slot();
        usage
            .lock()
            .unwrap()
            .clone_from(&self.usage.lock().unwrap());
        Ok(StartedReview {
            usage,
            cancel: Box::new(move || {
                let mut running = running.lock().unwrap();
                if let Some(i) = running.iter().position(|(c, _, _)| *c == cwd) {
                    let (_, _, tx) = running.remove(i);
                    let _ = tx.send(ReviewOutcome::Cancelled);
                }
            }),
            done: Box::pin(async move {
                rx.await
                    .unwrap_or_else(|_| ReviewOutcome::Failed("fake agent dropped".into()))
            }),
        })
    }
}

/// Review guides keyed by `(root, relative path)`. `read` accepts a path relative to the root
/// (a leading `./` is ignored) or absolute under it; anything else is `NotFound`, like a
/// missing file. Candidates are every guide added under the root whose path matches the real
/// discovery rule.
#[derive(Default)]
pub struct FakeSelectionFiles {
    files: Mutex<Vec<(PathBuf, String, String)>>,
    fail_next: Mutex<Option<PortError>>,
    profiles: Mutex<BTreeMap<String, Profile>>,
    personas: Mutex<BTreeMap<String, String>>,
    broken_profiles: Mutex<BTreeMap<String, String>>,
    persona_entries: Mutex<Vec<PersonaEntry>>,
}

impl FakeSelectionFiles {
    /// Adds a persona that `personas` lists (reading goes through `add_persona`).
    pub fn add_persona_entry(&self, entry: PersonaEntry) {
        self.persona_entries.lock().unwrap().push(entry);
    }

    /// Adds (or replaces) a profile, found by its name.
    pub fn add_profile(&self, profile: Profile) {
        self.profiles
            .lock()
            .unwrap()
            .insert(profile.name.to_string(), profile);
    }

    /// Makes reading the profile `name` fail as an unparseable file (`message`).
    pub fn break_profile(&self, name: &str, message: &str) {
        self.broken_profiles
            .lock()
            .unwrap()
            .insert(name.to_string(), message.to_string());
    }

    /// Adds (or replaces) the persona text found under `key` (a name or a path).
    pub fn add_persona(&self, key: &str, text: &str) {
        self.personas
            .lock()
            .unwrap()
            .insert(key.to_string(), text.to_string());
    }

    /// Adds (or replaces) the guide at `path` (relative) in the project at `root`.
    pub fn add(&self, root: &str, path: &str, content: &str) {
        let mut files = self.files.lock().unwrap();
        files.retain(|(r, p, _)| !(r == Path::new(root) && p == path));
        files.push((PathBuf::from(root), path.to_string(), content.to_string()));
    }

    pub fn remove(&self, root: &str, path: &str) {
        self.files
            .lock()
            .unwrap()
            .retain(|(r, p, _)| !(r == Path::new(root) && p == path));
    }

    /// The next `read` fails with this error.
    pub fn fail_next_read(&self, error: PortError) {
        *self.fail_next.lock().unwrap() = Some(error);
    }
}

fn is_candidate(path: &str) -> bool {
    if path == ".vett/prompts/review.md" {
        return true;
    }
    path.strip_prefix(".claude/agents/").is_some_and(|name| {
        !name.contains('/')
            && Path::new(name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
            && name.to_ascii_lowercase().contains("review")
    })
}

#[async_trait]
impl SelectionFiles for FakeSelectionFiles {
    async fn candidates(&self, root: &Path) -> Result<Vec<GuideCandidate>, PortError> {
        let mut out: Vec<GuideCandidate> = self
            .files
            .lock()
            .unwrap()
            .iter()
            .filter(|(r, p, _)| r == root && is_candidate(p))
            .map(|(_, p, c)| GuideCandidate {
                path: p.clone(),
                size: c.len() as u64,
            })
            .collect();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(out)
    }

    async fn read(&self, root: &Path, path: &str) -> Result<ReviewGuide, PortError> {
        if let Some(error) = self.fail_next.lock().unwrap().take() {
            return Err(error);
        }
        let relative = match Path::new(path).strip_prefix(root) {
            Ok(rest) => rest.to_string_lossy().into_owned(),
            Err(_) => path.trim_start_matches("./").to_string(),
        };
        self.files
            .lock()
            .unwrap()
            .iter()
            .find(|(r, p, _)| r == root && *p == relative)
            .map(|(_, p, c)| ReviewGuide {
                path: p.clone(),
                content: c.clone(),
            })
            .ok_or_else(|| {
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("no review guide at `{path}`"),
                )
            })
    }

    async fn profiles(&self, _: Option<&Path>) -> Result<Vec<ProfileEntry>, PortError> {
        Ok(Vec::new())
    }

    async fn personas(&self, _: Option<&Path>) -> Result<Vec<PersonaEntry>, PortError> {
        Ok(self.persona_entries.lock().unwrap().clone())
    }

    async fn read_profile(
        &self,
        _: Option<&Path>,
        name: &ProfileName,
    ) -> Result<Profile, PortError> {
        if let Some(message) = self.broken_profiles.lock().unwrap().get(name.as_str()) {
            return Err(PortError::new(PortErrorKind::Invalid, message.clone()));
        }
        self.profiles
            .lock()
            .unwrap()
            .get(name.as_str())
            .cloned()
            .ok_or_else(|| PortError::new(PortErrorKind::NotFound, format!("no profile `{name}`")))
    }

    async fn read_persona(
        &self,
        _: Option<&Path>,
        persona: &PersonaRef,
    ) -> Result<String, PortError> {
        self.personas
            .lock()
            .unwrap()
            .get(&persona.path)
            .cloned()
            .ok_or_else(|| {
                PortError::new(
                    PortErrorKind::NotFound,
                    format!("no persona `{}`", persona.path),
                )
            })
    }
}

/// A `BaseAdvisor` that answers with a set suggestion (default: the context's default
/// branch) or error, and records every context it was asked about.
#[derive(Default)]
pub struct FakeBaseAdvisor {
    /// What each answer reports it cost.
    pub usage: Mutex<Option<vett_core::cost::AgentUsage>>,
    answer: Mutex<Option<Result<BaseSuggestion, PortError>>>,
    asked: Mutex<Vec<BaseContext>>,
    profiles: Mutex<Vec<AgentProfile>>,
}

impl FakeBaseAdvisor {
    /// The profile of every call, in order.
    pub fn profiles(&self) -> Vec<AgentProfile> {
        self.profiles.lock().unwrap().clone()
    }
    pub fn answer(&self, base: &str, reason: &str) {
        *self.answer.lock().unwrap() = Some(Ok(BaseSuggestion {
            base: base.to_string(),
            reason: reason.to_string(),
        }));
    }
    pub fn fail(&self, error: PortError) {
        *self.answer.lock().unwrap() = Some(Err(error));
    }
    pub fn asked(&self) -> Vec<BaseContext> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl BaseAdvisor for FakeBaseAdvisor {
    async fn suggest_base(
        &self,
        ctx: &BaseContext,
        profile: &AgentProfile,
    ) -> Result<vett_core::cost::Metered<BaseSuggestion>, PortError> {
        self.asked.lock().unwrap().push(ctx.clone());
        self.profiles.lock().unwrap().push(profile.clone());
        let usage = self.usage.lock().unwrap().clone();
        self.answer
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| {
                Ok(BaseSuggestion {
                    base: ctx.default_branch.clone(),
                    reason: "the default branch".to_string(),
                })
            })
            .map(|v| vett_core::cost::Metered::new(v, usage))
    }
}

/// A `DraftWriter` that answers with a set draft (default: a title naming what was asked)
/// or error, and records every request, its guidance and profile.
#[derive(Default)]
pub struct FakeDraftWriter {
    /// What each draft reports it cost.
    pub usage: Mutex<Option<vett_core::cost::AgentUsage>>,
    answer: Mutex<Option<Result<Draft, PortError>>>,
    asked: Mutex<Vec<(DraftRequest, Vec<ReviewGuide>, AgentProfile)>>,
}

impl FakeDraftWriter {
    pub fn answer(&self, title: &str, body: &str) {
        *self.answer.lock().unwrap() = Some(Ok(Draft {
            title: title.to_string(),
            body: body.to_string(),
        }));
    }
    pub fn fail(&self, error: PortError) {
        *self.answer.lock().unwrap() = Some(Err(error));
    }
    /// Every request, with its guidance files and profile, in order.
    pub fn asked(&self) -> Vec<(DraftRequest, Vec<ReviewGuide>, AgentProfile)> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl DraftWriter for FakeDraftWriter {
    async fn write_draft(
        &self,
        request: &DraftRequest,
        guidance: &[ReviewGuide],
        profile: &AgentProfile,
    ) -> Result<vett_core::cost::Metered<Draft>, PortError> {
        self.asked
            .lock()
            .unwrap()
            .push((request.clone(), guidance.to_vec(), profile.clone()));
        let usage = self.usage.lock().unwrap().clone();
        self.answer
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| {
                Ok(Draft {
                    title: format!("A generated {}", request.what()),
                    body: "Generated body.".to_string(),
                })
            })
            .map(|v| vett_core::cost::Metered::new(v, usage))
    }
}

/// Records acquires and releases instead of keeping anything awake. Fails acquires while
/// `fail` is set.
#[derive(Default)]
pub struct FakeInhibitor {
    log: Arc<Mutex<Vec<String>>>,
    pub fail: std::sync::atomic::AtomicBool,
}

impl FakeInhibitor {
    /// `acquire <reason>` and `release`, in order.
    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    /// Whether an inhibitor is held now.
    pub fn held(&self) -> bool {
        let log = self.log.lock().unwrap();
        log.iter().filter(|l| l.starts_with("acquire")).count()
            > log.iter().filter(|l| *l == "release").count()
    }
}

struct FakeGuard(Option<Arc<Mutex<Vec<String>>>>);

impl InhibitGuard for FakeGuard {
    fn release(mut self: Box<Self>) {
        if let Some(log) = self.0.take() {
            log.lock().unwrap().push("release".to_string());
        }
    }
}

impl Drop for FakeGuard {
    fn drop(&mut self) {
        if let Some(log) = self.0.take() {
            log.lock().unwrap().push("release".to_string());
        }
    }
}

impl SleepInhibitor for FakeInhibitor {
    fn acquire(&self, reason: &str) -> Result<Box<dyn InhibitGuard>, PortError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(PortError::new(PortErrorKind::Missing, "no inhibitor here"));
        }
        self.log.lock().unwrap().push(format!("acquire {reason}"));
        Ok(Box::new(FakeGuard(Some(self.log.clone()))))
    }
}

/// Records notifications instead of showing them. Fails while `fail` is set.
#[derive(Default)]
pub struct FakeNotifier {
    sent: Mutex<Vec<vett_core::notify::Notification>>,
    pub fail: std::sync::atomic::AtomicBool,
}

impl FakeNotifier {
    /// Every notification sent, in order.
    pub fn sent(&self) -> Vec<vett_core::notify::Notification> {
        self.sent.lock().unwrap().clone()
    }

    /// The titles sent, in order.
    pub fn titles(&self) -> Vec<String> {
        self.sent().into_iter().map(|n| n.title).collect()
    }
}

impl vett_core::ports::Notifier for FakeNotifier {
    fn notify(&self, notification: &vett_core::notify::Notification) -> Result<(), PortError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(PortError::new(PortErrorKind::Missing, "no notifier here"));
        }
        self.sent.lock().unwrap().push(notification.clone());
        Ok(())
    }
}

/// Release tags from memory. Fails while `fail` is set.
#[derive(Default)]
pub struct FakeReleases {
    tags: Mutex<Vec<String>>,
    pub fail: std::sync::atomic::AtomicBool,
    calls: AtomicU64,
}

impl FakeReleases {
    pub fn with_tags(tags: &[&str]) -> Self {
        let r = Self::default();
        r.set(tags);
        r
    }

    pub fn set(&self, tags: &[&str]) {
        *self.tags.lock().unwrap() = tags.iter().map(ToString::to_string).collect();
    }

    /// How many times the tags were read.
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl vett_core::ports::ReleaseSource for FakeReleases {
    async fn release_tags(&self) -> Result<Vec<String>, PortError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(PortError::new(PortErrorKind::Unavailable, "offline"));
        }
        Ok(self.tags.lock().unwrap().clone())
    }
}

#[cfg(test)]
mod project_view_tests {
    use super::*;
    use crate::builders::view;
    use vett_core::forge::BoardRef;
    use vett_core::project_view::ViewLayout;

    #[tokio::test]
    async fn fake_project_views_resolve_by_title_and_fail() {
        let f = FakeForge::default();
        f.link_board("o/a", 7, "Roadmap");
        f.add_views(
            "o/a",
            7,
            vec![view(1, "Bugs", ViewLayout::Table, Some("label:bug"))],
        );
        let r = slug("o/a");
        assert_eq!(
            f.project_views(&r, &BoardRef::Title("roadmap".into()))
                .await
                .unwrap()
                .len(),
            1
        );
        f.fail_views("o/a", PortError::internal("boom"));
        assert!(f.project_views(&r, &BoardRef::Number(7)).await.is_err());
    }
}

type Done<T> = futures::channel::oneshot::Sender<T>;

/// A `StepRunner` the test drives: a step runs until `end` or `stop`.
#[derive(Default)]
pub struct FakeSteps {
    /// Every step started, with its session.
    started: Mutex<Vec<(String, vett_core::workflow::step::Step)>>,
    running: Mutex<HashMap<String, Done<vett_core::workflow::step::StepEnd>>>,
}

impl FakeSteps {
    pub fn started(&self) -> Vec<(String, vett_core::workflow::step::Step)> {
        self.started.lock().unwrap().clone()
    }

    /// The sessions of the steps that run, with the steps' titles.
    pub fn running(&self) -> Vec<(String, String)> {
        // In the order `start` takes them.
        let started = self.started.lock().unwrap();
        let running = self.running.lock().unwrap();
        let ours = started.iter().filter(|(id, _)| running.contains_key(id));
        ours.map(|(id, s)| (id.clone(), s.title.clone())).collect()
    }

    /// Ends the step whose title contains `title` with `answer`, at a cost.
    pub fn end(&self, title: &str, answer: Result<Value, String>, usd: Option<f64>) {
        let running = self.running();
        let found = running.iter().find(|(_, t)| t.contains(title));
        let (id, _) = found.unwrap_or_else(|| panic!("no step `{title}` runs: {running:?}"));
        let usage = usd.map(|usd| vett_core::cost::AgentUsage {
            cost_micros: vett_core::cost::micros(usd),
            ..Default::default()
        });
        self.finish(id, answer, usage);
    }

    fn finish(
        &self,
        id: &str,
        answer: Result<Value, String>,
        usage: Option<vett_core::cost::AgentUsage>,
    ) {
        if let Some(done) = self.running.lock().unwrap().remove(id) {
            let _ = done.send(vett_core::workflow::step::StepEnd {
                answer,
                usage,
                notes: Vec::new(),
            });
        }
    }
}

#[async_trait]
impl vett_core::ports::StepRunner for FakeSteps {
    async fn start(
        &self,
        step: vett_core::workflow::step::Step,
    ) -> Result<vett_core::workflow::step::StartedStep, PortError> {
        let (done, end) = futures::channel::oneshot::channel();
        let mut started = self.started.lock().unwrap();
        let session = format!("s{}", started.len() + 1);
        started.push((session.clone(), step));
        self.running.lock().unwrap().insert(session.clone(), done);
        Ok(vett_core::workflow::step::StartedStep {
            session,
            done: Box::pin(async move { end.await.expect("the test ends every step") }),
        })
    }

    fn stop(&self, session: &str) {
        self.finish(session, Err("it was stopped".into()), None);
    }

    fn latest(&self, session: &str) -> Option<String> {
        Some(format!("> Bash make in {session}"))
    }

    /// claude, which can verify, and codex.
    fn options(&self) -> Vec<vett_core::workflow::AgentOption> {
        let agent = |name: &str, models: &[&str], can_verify| vett_core::workflow::AgentOption {
            name: name.into(),
            title: name.into(),
            installed: true,
            models: models.iter().map(|m| (*m).to_owned()).collect(),
            efforts: vec!["low".into(), "high".into()],
            can_verify,
        };
        vec![
            agent("claude", &["opus", "sonnet"], true),
            agent("codex", &[], false),
        ]
    }
}

/// A `CheckRunner` the test drives: a command runs until `end` or `stop`.
#[derive(Default)]
pub struct FakeChecks {
    #[allow(clippy::type_complexity)]
    running: Mutex<HashMap<String, Done<Result<String, (String, String)>>>>,
}

impl FakeChecks {
    pub fn end(&self, command: &str, end: Result<&str, (&str, &str)>) {
        let done = self.running.lock().unwrap().remove(command);
        let end = end.map(str::to_owned);
        let end = end.map_err(|(out, why)| (out.to_owned(), why.to_owned()));
        let _ = done.expect("it runs").send(end);
    }
}

#[async_trait]
impl vett_core::ports::CheckRunner for FakeChecks {
    async fn start(
        &self,
        check: vett_core::workflow::step::Check,
    ) -> Result<vett_core::workflow::step::StartedCheck, PortError> {
        let (done, end) = futures::channel::oneshot::channel();
        let id = check.command;
        self.running.lock().unwrap().insert(id.clone(), done);
        Ok(vett_core::workflow::step::StartedCheck {
            session: Some(format!("shows {id}")),
            id,
            done: Box::pin(async move { end.await.expect("the test ends every check") }),
        })
    }

    async fn stop(&self, id: &str) {
        if self.running.lock().unwrap().contains_key(id) {
            self.end(id, Err(("", "it was cancelled")));
        }
    }

    async fn latest(&self, id: &str) -> Option<String> {
        Some(format!("test 3 of 7 of {id}"))
    }
}
