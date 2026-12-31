//! Saved workflows, and running tasks through them: carries out what
//! [`crate::workflow::schedule`] decides.
//!
//! Every change of a run is made under one lock, from what is stored, and stored before what
//! it starts is started. What runs is a [`Job`]; its end may give more jobs. Whoever gets jobs
//! must poll each to its end, on a task of its own.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures::future::{BoxFuture, Either, select};
use serde_json::json;

use super::ci::CiService;
use super::costs::CostService;
use super::events::EventLog;
use super::selection::SelectionService;
use super::settings::SettingsService;
use super::tasks::TaskService;
use super::workflow_brief::Sources;
use crate::Timestamp;
use crate::cost::{AgentUsage, usd};
use crate::error::{CoreError, CoreResult};
use crate::event::{EventKind, NewEvent};
use crate::ids::{ProjectId, TaskId, WorkflowId, WorkflowRunId};
use crate::ports::{CheckRunner, Clock, Forge, IdGen, StepRunner, Store, Vcs, WorkflowStore};
use crate::project::Project;
use crate::selection::{ProfileName, SelectionRequest, WorkKind};
use crate::settings::AgentClass;
use crate::task::{Task, task_note};
use crate::workflow::plan::{About, Brief, Plan};
use crate::workflow::prompt::{self, Background, Changes};
use crate::workflow::schedule::{self, Action, Start};
use crate::workflow::step::{Check, Role, Step, StepEnd};
use crate::workflow::{
    Assignment, Graph, Node, NodeKind, NodeState, Options, RunState, Workflow, WorkflowRun, before,
    cut, describe, plan, unavailable,
};

/// The most of a diff a verifier is given; it can read the files for the rest.
const MAX_DIFF: usize = 200_000;
/// The most of what a step says that is kept.
const MAX_SUMMARY: usize = 20_000;
/// The most of the task's issue that agents get.
const MAX_ISSUE: usize = 30_000;
/// Planning again when the answer cannot be used.
const PLANS: usize = 2;
const BYPASS: &str = "bypassPermissions";

/// Work under way. It resolves to what starts after it.
pub type Job = BoxFuture<'static, Vec<Next>>;
/// A [`Job`] in a box of its own, so that the type can hold itself.
pub struct Next(pub Job);

/// What the service works with.
pub struct Deps {
    pub store: Arc<dyn WorkflowStore>,
    pub projects: Arc<dyn Store>,
    pub tasks: Arc<TaskService>,
    pub steps: Arc<dyn StepRunner>,
    pub checks: Arc<dyn CheckRunner>,
    pub ci: Arc<CiService>,
    pub forge: Arc<dyn Forge>,
    pub vcs: Arc<dyn Vcs>,
    pub settings: Arc<SettingsService>,
    pub selection: Arc<SelectionService>,
    pub costs: Arc<CostService>,
    pub events: Arc<EventLog>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
}

/// What a new run goes through; with neither `workflow` nor `graph`, what an agent suggests.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewRun {
    pub workflow: Option<WorkflowId>,
    pub graph: Option<Graph>,
    pub wish: Option<String>,
}

/// What an agent is to make a workflow of.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Wish {
    /// It is for the tasks of this project; unset: of any.
    pub project: Option<ProjectId>,
    /// It is for this task alone.
    pub task: Option<Task>,
    pub prompt: String,
    /// The workflow to improve.
    pub now: Option<Graph>,
    /// What was asked before, oldest first.
    pub earlier: Vec<String>,
}

/// A workflow an agent suggests, which nobody saved yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Suggestion {
    pub plan: Plan,
    /// `None`: not fully known.
    pub cost_usd: Option<f64>,
}

/// What stops the work for a node.
#[derive(Debug, Clone)]
enum Handle {
    Session(String),
    Check(String),
}

/// What runs for a node.
#[derive(Debug, Clone)]
struct Work {
    since: Timestamp,
    /// None: it is being started.
    handle: Option<Handle>,
}

/// The nodes something runs for; the planner's is called "".
type Live = HashMap<(WorkflowRunId, String), Work>;

/// What someone who looks on sees of a node's work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Doing {
    pub seconds: u64,
    /// The last line it printed.
    pub latest: Option<String>,
}

pub struct WorkflowService {
    d: Deps,
    /// Held from reading a run to storing it.
    write: futures::lock::Mutex<()>,
    live: Mutex<Live>,
}

/// Who does a step, resolved.
struct Cast {
    agent: String,
    model: Option<String>,
    effort: Option<String>,
    permission_mode: Option<String>,
    persona: Option<String>,
    files: Vec<crate::review::ReviewGuide>,
}

fn not_found(what: String) -> CoreError {
    CoreError::NotFound { what }
}

fn said(e: impl Into<CoreError>) -> String {
    match e.into() {
        CoreError::Port(e) => match e.hint {
            Some(hint) => format!("{} ({hint})", e.message),
            None => e.message,
        },
        e => e.to_string(),
    }
}

/// What a call cost, if the agent says: tokens alone are no price.
fn price(usage: Option<&AgentUsage>) -> Option<f64> {
    usage.map(|u| u.cost_micros).filter(|m| *m > 0).map(usd)
}

impl WorkflowService {
    pub fn new(d: Deps) -> Arc<Self> {
        Arc::new(Self {
            d,
            write: futures::lock::Mutex::new(()),
            live: Mutex::default(),
        })
    }

    fn live(&self) -> MutexGuard<'_, Live> {
        self.live.lock().unwrap_or_else(PoisonError::into_inner)
    }

    // Saved workflows.

    pub async fn workflows(&self) -> CoreResult<Vec<Workflow>> {
        Ok(self.d.store.list_workflows().await?)
    }

    pub async fn workflow(&self, id: WorkflowId) -> CoreResult<Workflow> {
        let found = self.d.store.get_workflow(id).await?;
        found.ok_or_else(|| not_found(format!("workflow {id}")))
    }

    /// Saves a workflow: a new one, or in place of `id`.
    pub async fn save(
        &self,
        id: Option<WorkflowId>,
        name: &str,
        description: String,
        graph: Graph,
    ) -> CoreResult<Workflow> {
        let name = name.trim();
        if name.is_empty() || name.chars().any(char::is_control) || name.len() > 200 {
            return Err(CoreError::Invalid {
                message: "a workflow needs a name of one line".into(),
                hint: None,
            });
        }
        schedule::check(&graph)?;
        let id = match id {
            Some(id) => self.workflow(id).await?.id,
            None => WorkflowId(self.d.ids.new_uuid()),
        };
        let workflow = Workflow {
            id,
            name: name.to_owned(),
            description,
            graph,
            updated_at: self.d.clock.now(),
        };
        self.d.store.save_workflow(&workflow).await?;
        Ok(workflow)
    }

    /// Deletes a workflow and returns it. Its runs stay.
    pub async fn delete(&self, id: WorkflowId) -> CoreResult<Workflow> {
        let workflow = self.workflow(id).await?;
        self.d.store.delete_workflow(id).await?;
        Ok(workflow)
    }

    /// What steps can be given to; the profiles are those of `project`.
    pub async fn options(&self, project: Option<ProjectId>) -> CoreResult<Options> {
        let profiles = match project {
            Some(p) => self.d.selection.catalog(p).await?.0,
            None => Vec::new(),
        };
        let usable = profiles
            .into_iter()
            .filter(|p| !p.shadowed && p.error.is_none());
        Ok(Options {
            agents: self.d.steps.options(),
            profiles: usable.map(|p| p.name.to_string()).collect(),
        })
    }

    // Runs.

    pub async fn runs(
        &self,
        project: Option<ProjectId>,
        task: Option<TaskId>,
    ) -> CoreResult<Vec<WorkflowRun>> {
        Ok(self.d.store.list_runs(project, task).await?)
    }

    pub async fn run(&self, id: WorkflowRunId) -> CoreResult<WorkflowRun> {
        let found = self.d.store.get_run(id).await?;
        found.ok_or_else(|| not_found(format!("workflow run {id}")))
    }

    /// Makes a draft for `task`, or starts an agent that suggests one.
    pub async fn create(
        self: &Arc<Self>,
        task: &Task,
        new: NewRun,
    ) -> CoreResult<(WorkflowRun, Vec<Next>)> {
        let project = self.project(task.project).await?;
        let (graph, workflow) = match (new.graph, new.workflow) {
            (Some(graph), from) => (Some(graph), from),
            (None, Some(id)) => (Some(self.workflow(id).await?.graph), Some(id)),
            (None, None) => (None, None),
        };
        if let Some(graph) = &graph {
            schedule::check(graph)?;
        } else {
            self.d.costs.gate(Some(project.id), false).await?;
        }
        let now = self.d.clock.now();
        let state = match graph {
            Some(_) => RunState::Draft,
            None => RunState::Planning,
        };
        let run = WorkflowRun {
            id: WorkflowRunId(self.d.ids.new_uuid()),
            task: task.id,
            task_slug: task.slug.clone(),
            project: project.id,
            project_name: project.name.clone(),
            workflow: workflow.map(|id| id.to_string()),
            state,
            graph: graph.unwrap_or_default(),
            nodes: BTreeMap::new(),
            why: None,
            reason: None,
            planning_session: None,
            cost_usd: 0.0,
            cost_unknown: false,
            cost_cap_usd: None,
            hold: None,
            created_at: now,
            updated_at: now,
        };
        let _write = self.write.lock().await;
        self.store(&run).await?;
        let mut jobs = Vec::new();
        if state == RunState::Planning {
            self.begins(run.id, String::new());
            let (me, run, task) = (self.clone(), run.clone(), task.clone());
            jobs.push(Next(Box::pin(async move {
                me.plan(run, project, task, new.wish).await
            })));
        }
        Ok((run, jobs))
    }

    /// Does what a person asks of a run.
    pub async fn act(
        self: &Arc<Self>,
        id: WorkflowRunId,
        action: Action,
    ) -> CoreResult<(WorkflowRun, Vec<Next>)> {
        if let Action::Approve { graph, .. } = &action {
            let run = self.run(id).await?;
            let options = self.options(Some(run.project)).await?;
            let wrong = unavailable(graph.as_ref().unwrap_or(&run.graph), &options);
            if !wrong.is_empty() {
                return Err(CoreError::Invalid {
                    message: describe(&wrong),
                    hint: Some("change these steps before you approve it".into()),
                });
            }
            let others = self.runs(None, Some(run.task)).await?;
            let busy = |r: &&WorkflowRun| {
                r.id != id && matches!(r.state, RunState::Running | RunState::Waiting)
            };
            if let Some(other) = others.iter().find(busy) {
                return Err(CoreError::Conflict {
                    message: format!("another run of `{}` is not finished", run.task_slug),
                    hint: Some(format!("vett workflow cancel {}", other.id)),
                });
            }
        }
        let cancel = action == Action::Cancel;
        let done = self.change(id, |run| schedule::act(run, action)).await?;
        if cancel {
            let handles: Vec<Handle> = {
                let live = self.live();
                let ours = live.iter().filter(|((run, _), _)| *run == id);
                ours.filter_map(|(_, w)| w.handle.clone()).collect()
            };
            for handle in handles {
                self.stop(&handle).await;
            }
        }
        Ok(done)
    }

    /// Puts the runs a previous daemon left in a person's hands. How many there were.
    pub async fn recover(&self) -> CoreResult<usize> {
        let _write = self.write.lock().await;
        let mut found = 0;
        for mut run in self.runs(None, None).await? {
            let was = run.clone();
            if schedule::interrupted(&mut run) {
                self.store(&run).await?;
                self.tell(&was, &run).await;
                found += 1;
            }
        }
        Ok(found)
    }

    async fn project(&self, id: ProjectId) -> CoreResult<Project> {
        let found = self.d.projects.get_project(id).await?;
        found.ok_or_else(|| not_found(format!("project {id}")))
    }

    fn begins(&self, run: WorkflowRunId, node: String) {
        let since = self.d.clock.now();
        let work = Work {
            since,
            handle: None,
        };
        self.live().insert((run, node), work);
    }

    /// What is done for a run right now, by node; the planner's is called "".
    pub async fn doing(&self, id: WorkflowRunId) -> BTreeMap<String, Doing> {
        let ours: Vec<(String, Work)> = {
            let live = self.live();
            let ours = live.iter().filter(|((run, _), _)| *run == id);
            ours.map(|((_, node), w)| (node.clone(), w.clone()))
                .collect()
        };
        let now = self.d.clock.now().as_second();
        let mut out = BTreeMap::new();
        for (node, work) in ours {
            let latest = match &work.handle {
                Some(Handle::Session(id)) => self.d.steps.latest(id),
                Some(Handle::Check(id)) => self.d.checks.latest(id).await,
                None => None,
            };
            let seconds = u64::try_from(now - work.since.as_second()).unwrap_or(0);
            out.insert(node, Doing { seconds, latest });
        }
        out
    }

    /// Says that a run came to where a person should know, if this change brought it there.
    async fn tell(&self, was: &WorkflowRun, run: &WorkflowRun) {
        let waits = |r: &WorkflowRun, n: &Node| r.node_state(&n.id) == NodeState::Waiting;
        let mut new = run.graph.nodes.iter();
        let new = new.find(|n| waits(run, n) && !waits(was, n));
        let settled = matches!(
            run.state,
            RunState::Draft | RunState::Waiting | RunState::Failed | RunState::Done
        );
        if new.is_none() && (!settled || run.state == was.state) {
            return;
        }
        let says = match new {
            Some(n) if n.kind == NodeKind::Approval && !n.goal.trim().is_empty() => n.goal.clone(),
            Some(n) => {
                let why = run.nodes.get(&n.id).and_then(|n| n.reason.clone());
                format!("{}: {}", n.title, why.unwrap_or_default())
            }
            None if matches!(run.state, RunState::Failed | RunState::Waiting) => {
                run.reason.clone().unwrap_or_default()
            }
            None => format!(
                "{} steps, ${:.2} so far",
                run.graph.nodes.len(),
                run.cost_usd
            ),
        };
        // One that waits while others still run waits all the same.
        let state = if new.is_some() {
            RunState::Waiting
        } else {
            run.state
        };
        let settled = NewEvent {
            kind: EventKind::WorkflowRunSettled,
            project: Some(run.project),
            payload: json!({ "run": run.id, "task": run.task_slug, "state": state, "says": says }),
        };
        let _ = self.d.events.emit(settled).await;
    }

    async fn stop(&self, handle: &Handle) {
        match handle {
            Handle::Session(id) => self.d.steps.stop(id),
            Handle::Check(id) => self.d.checks.stop(id).await,
        }
    }

    /// Stores the run and says that it changed. `write` must be held.
    async fn store(&self, run: &WorkflowRun) -> CoreResult<()> {
        let mut run = run.clone();
        run.updated_at = self.d.clock.now();
        self.d.store.save_run(&run).await?;
        let changed = NewEvent {
            kind: EventKind::WorkflowRunChanged,
            project: Some(run.project),
            payload: json!({ "run": run.id }),
        };
        // It is stored: that nobody hears of it is no reason to fail.
        let _ = self.d.events.emit(changed).await;
        Ok(())
    }

    /// Changes a run, and starts what follows.
    async fn change(
        self: &Arc<Self>,
        id: WorkflowRunId,
        change: impl FnOnce(&mut WorkflowRun) -> CoreResult<()> + Send,
    ) -> CoreResult<(WorkflowRun, Vec<Next>)> {
        let _write = self.write.lock().await;
        let mut run = self.run(id).await?;
        let was = run.clone();
        change(&mut run)?;
        if run.state.approved()
            && run.hold.is_none()
            && let Err(e) = self.d.costs.gate(Some(run.project), false).await
        {
            run.hold = Some(e.to_string());
        }
        let live: BTreeSet<String> = {
            let live = self.live();
            let ours = live.keys().filter(|(r, _)| *r == id);
            ours.map(|(_, node)| node.clone()).collect()
        };
        let started = schedule::next(&mut run, &live);
        self.store(&run).await?;
        self.tell(&was, &run).await;
        let mut jobs = Vec::new();
        for start in started {
            let (Start::Author(node) | Start::Verifier(node) | Start::Check(node)) = &start;
            self.begins(id, node.clone());
            let (me, run) = (self.clone(), run.clone());
            jobs.push(Next(me.work(run, start)));
        }
        Ok((run, jobs))
    }

    /// Notes how the work for a node ended.
    async fn finish(
        self: &Arc<Self>,
        id: WorkflowRunId,
        node: &str,
        change: impl FnOnce(&mut WorkflowRun) + Send,
    ) -> Vec<Next> {
        self.live().remove(&(id, node.to_owned()));
        let done = self.change(id, |run| {
            change(run);
            Ok(())
        });
        // Not stored, it is found and put right when the daemon starts again.
        done.await.map(|(_, jobs)| jobs).unwrap_or_default()
    }

    /// Remembers what stops the work for `node`, and stops it if the run no longer wants it.
    async fn started(
        &self,
        id: WorkflowRunId,
        node: &str,
        handle: Handle,
        wanted: impl FnOnce(&mut WorkflowRun) -> bool + Send,
    ) {
        {
            let mut live = self.live();
            if let Some(work) = live.get_mut(&(id, node.to_owned())) {
                work.handle = Some(handle.clone());
            }
        }
        let _write = self.write.lock().await;
        if let Ok(mut run) = self.run(id).await
            && wanted(&mut run)
        {
            let _ = self.store(&run).await;
        } else {
            self.stop(&handle).await;
        }
    }

    /// Boxed: what it starts when it ends is work again.
    fn work(self: Arc<Self>, run: WorkflowRun, start: Start) -> Job {
        Box::pin(async move { self.do_work(run, start).await })
    }

    async fn do_work(self: Arc<Self>, run: WorkflowRun, start: Start) -> Vec<Next> {
        match start {
            Start::Author(id) => {
                let end = self.author(&run, &id).await;
                let (end, usage) = self.metered(&run, &id, AgentClass::Launch, end).await;
                let report = end.and_then(|end| {
                    let mut report = prompt::read_report(&end.answer?)?;
                    for note in &end.notes {
                        report.summary.push_str("\n\n");
                        report.summary.push_str(note);
                    }
                    report.summary = cut(&report.summary, MAX_SUMMARY, false);
                    Ok(report)
                });
                self.finish(run.id, &id, |run| {
                    usage.apply(run, Some(&id));
                    schedule::authored(run, &id, report);
                })
                .await
            }
            Start::Verifier(id) => {
                let end = self.verifier(&run, &id).await;
                let (end, usage) = self.metered(&run, &id, AgentClass::Review, end).await;
                let judgement = end.and_then(|end| prompt::read_judgement(&end.answer?));
                self.finish(run.id, &id, |run| {
                    usage.apply(run, Some(&id));
                    schedule::verified(run, &id, judgement);
                })
                .await
            }
            Start::Check(id) => {
                let end = self.check(&run, &id).await;
                self.finish(run.id, &id, |run| match end {
                    Ok(end) => schedule::checked(run, &id, end),
                    Err(why) => schedule::unchecked(run, &id, why),
                })
                .await
            }
        }
    }

    /// Records what a call cost, for the project's totals and for the run.
    async fn metered(
        &self,
        run: &WorkflowRun,
        node: &str,
        class: AgentClass,
        end: Result<StepEnd, String>,
    ) -> (Result<StepEnd, String>, Usage) {
        let Ok(end) = end else {
            return (end, Usage::None); // It never ran.
        };
        let reference = format!("workflow:{}/{node}", run.task_slug);
        self.d
            .costs
            .record_quietly(Some(run.project), class, &reference, end.usage.as_ref())
            .await;
        let usage = Usage::Of(price(end.usage.as_ref()));
        (Ok(end), usage)
    }

    /// Runs `step` in a session that `node` of `run` gets.
    async fn call(
        &self,
        id: WorkflowRunId,
        node: &str,
        step: Step,
        wanted: impl FnOnce(&mut WorkflowRun, String) -> bool + Send,
    ) -> Result<StepEnd, String> {
        let started = self.d.steps.start(step).await.map_err(said)?;
        let session = started.session.clone();
        let handle = Handle::Session(started.session);
        self.started(id, node, handle, |run| wanted(run, session))
            .await;
        Ok(started.done.await)
    }

    async fn node_of(&self, run: &WorkflowRun, id: &str) -> Result<(Node, Task), String> {
        let node = run.graph.node(id).ok_or("the step is gone")?.clone();
        let task = self.d.tasks.get(run.task).await.map_err(said)?;
        Ok((node, task))
    }

    async fn author(&self, run: &WorkflowRun, id: &str) -> Result<StepEnd, String> {
        let (node, task) = self.node_of(run, id).await?;
        let cast = self.cast(run.project, node.run_by.as_ref()).await?;
        let permission_mode = match cast.permission_mode.as_deref() {
            // Its person approved a step that writes.
            None | Some("default") => Some("acceptEdits".to_owned()),
            Some("plan") if node.writes => {
                return Err(
                    "the project launches agents in plan mode, in which they change nothing: set \
                     `agent.launch.permission_mode` to let them work"
                        .into(),
                );
            }
            Some(mode) => Some(mode.to_owned()),
        };
        let state = run.nodes.get(id);
        if node.writes && state.is_none_or(|n| n.before.is_none()) {
            let before = self.d.vcs.snapshot(&task.worktree).await.map_err(said)?;
            let _write = self.write.lock().await;
            let mut now = self.run(run.id).await.map_err(said)?;
            now.node_mut(id).before = Some(before);
            self.store(&now).await.map_err(said)?;
        }
        let did = |need: &String| {
            let title = run.graph.node(need)?.title.clone();
            let summary = run.nodes.get(need)?.attempts.last()?.summary.clone();
            (!summary.is_empty()).then_some((title, summary))
        };
        let changes = match &node.redo {
            Some(redo) => self.changed(run, id, &redo.step, &task).await?,
            None => None,
        };
        // The last attempt is this one.
        let last = state.and_then(|n| n.attempts.iter().rev().nth(1));
        let with = Background {
            task: task_note(&task),
            persona: cast.persona,
            files: cast.files,
            before: node.needs.iter().filter_map(did).collect(),
            last: last.map(|a| (a.summary.clone(), a.findings.clone())),
            changes,
            note: state.and_then(|n| n.note.clone()),
            issue: self.issue(&task).await,
        };
        let step = Step {
            agent: cast.agent,
            role: Role::Author {
                writes: node.writes,
            },
            title: format!("{}: {}", task.slug, node.title),
            task: task.slug.clone(),
            project: run.project_name.clone(),
            cwd: task.worktree.clone(),
            prompt: prompt::author(&node, &with),
            schema: prompt::author_schema(node.redo.is_some()),
            model: cast.model,
            effort: cast.effort,
            permission_mode,
        };
        self.call(run.id, id, step, |run, session| {
            let node = run.node_mut(id);
            if let Some(attempt) = node.attempts.last_mut() {
                attempt.session = Some(session);
            }
            node.state == NodeState::Running
        })
        .await
    }

    /// The task's issue, for agents: a saved workflow's goals cannot say what it is about.
    async fn issue(&self, task: &Task) -> Option<String> {
        match self.d.tasks.issue_context(task).await {
            Ok(text) => text.map(|t| cut(&t, MAX_ISSUE, false)),
            Err(e) => Some(format!("The task's issue could not be read: {e}")),
        }
    }

    /// Whether anything runs for a run: it would end with the daemon.
    pub fn at_work(&self) -> bool {
        !self.live().is_empty()
    }

    /// What the steps from `from` up to `id` changed so far; `None`: none of them writes.
    async fn changed(
        &self,
        run: &WorkflowRun,
        id: &str,
        from: &str,
        task: &Task,
    ) -> Result<Option<Changes>, String> {
        let earlier = before(&run.graph, id);
        let within = |n: &&Node| {
            let after = n.id == from || before(&run.graph, &n.id).contains(from);
            n.writes && after && earlier.contains(n.id.as_str())
        };
        // The first of them to run has the fewest steps before it.
        let writers = run.graph.nodes.iter().filter(within);
        let first = writers
            .filter_map(|n| {
                let files = run.nodes.get(&n.id)?.before.clone()?;
                Some((before(&run.graph, &n.id).len(), files))
            })
            .min();
        let Some((_, then)) = first else {
            return Ok(None);
        };
        let vcs = &self.d.vcs;
        let now = vcs.snapshot(&task.worktree).await.map_err(said)?;
        let changes = vcs.changes(&task.worktree, &then, &now, MAX_DIFF);
        Ok(Some(changes.await.map_err(said)?))
    }

    async fn verifier(&self, run: &WorkflowRun, id: &str) -> Result<StepEnd, String> {
        let (node, task) = self.node_of(run, id).await?;
        let state = run.nodes.get(id);
        let (changes, report) = if node.writes {
            let before = state.and_then(|n| n.before.as_deref());
            let before = before.ok_or("vett does not know what the files were before it")?;
            let vcs = &self.d.vcs;
            let now = vcs.snapshot(&task.worktree).await.map_err(said)?;
            let changes = vcs.changes(&task.worktree, before, &now, MAX_DIFF);
            (changes.await.map_err(said)?, None)
        } else {
            let last = state.and_then(|n| n.attempts.last());
            let report = last.map(|a| a.summary.clone()).unwrap_or_default();
            (Changes::default(), Some(report))
        };
        let assigned = node.verify_by.clone().unwrap_or_default();
        let usual = self
            .d
            .settings
            .profile(Some(run.project), AgentClass::Review)
            .await
            .map_err(said)?;
        let agent = assigned
            .agent
            .clone()
            .unwrap_or_else(|| usual.agent.clone());
        let (mut model, mut effort) = (assigned.model.clone(), assigned.effort.clone());
        if assigned.profile.is_some() {
            let cast = self.cast(run.project, Some(&assigned)).await?;
            (model, effort) = (cast.model, cast.effort);
        } else if agent == usual.agent {
            model = model.or(usual.model);
            effort = effort.or(usual.effort);
        }
        let step = Step {
            agent,
            role: Role::Verifier,
            title: format!("{}: verify {}", task.slug, node.title),
            task: task.slug.clone(),
            project: run.project_name.clone(),
            cwd: task.worktree.clone(),
            prompt: prompt::verifier(&node, &changes, report.as_deref(), self.issue(&task).await),
            schema: prompt::verifier_schema(),
            model,
            effort,
            permission_mode: None,
        };
        self.call(run.id, id, step, |run, session| {
            let node = run.node_mut(id);
            if let Some(attempt) = node.attempts.last_mut() {
                attempt.verifier_session = Some(session);
            }
            node.state == NodeState::Verifying
        })
        .await
    }

    async fn check(
        &self,
        run: &WorkflowRun,
        id: &str,
    ) -> Result<Result<String, (String, String)>, String> {
        let (node, task) = self.node_of(run, id).await?;
        let check = Check {
            project: run.project,
            task: run.task,
            title: format!("{}: {}", task.slug, node.title),
            task_slug: task.slug,
            project_name: run.project_name.clone(),
            command: node.command.unwrap_or_default(),
            waits: node.waits,
            cwd: task.worktree,
        };
        let started = self.d.checks.start(check).await.map_err(said)?;
        let (handle, session) = (Handle::Check(started.id), started.session);
        self.started(run.id, id, handle, |run| {
            if let Some(attempt) = run.node_mut(id).attempts.last_mut() {
                attempt.session = session;
            }
            run.node_state(id) == NodeState::Running
        })
        .await;
        Ok(started.done.await)
    }

    /// Who does a step of `project` by `assigned`, the rest from the project's settings.
    async fn cast(
        &self,
        project: ProjectId,
        assigned: Option<&Assignment>,
    ) -> Result<Cast, String> {
        let a = assigned.cloned().unwrap_or_default();
        let usual = self.d.settings.profile(Some(project), AgentClass::Launch);
        let usual = usual.await.map_err(said)?;
        let profile = a.profile.as_deref().map(str::parse::<ProfileName>);
        let req = SelectionRequest {
            profile: profile.transpose().map_err(|e| e.clone())?,
            model: a.model.clone(),
            effort: a.effort.clone(),
            ..SelectionRequest::default()
        };
        let found = self.d.selection.prepare(project, WorkKind::Task, &req);
        let found = found.await.map_err(said)?;
        let mut cast = Cast {
            agent: a.agent.unwrap_or_else(|| usual.agent.clone()),
            model: found.selection.model,
            effort: found.selection.effort,
            permission_mode: found.selection.permission_mode,
            persona: found.persona_text,
            files: found.context_files,
        };
        if cast.agent != usual.agent && req.profile.is_none() {
            // The settings' are the other agent's.
            (cast.model, cast.effort) = (a.model, a.effort);
        }
        // A suggested profile may not lift the permissions; the project's settings may.
        if req.profile.is_some() && cast.permission_mode.as_deref() == Some(BYPASS) {
            cast.permission_mode = usual.permission_mode;
        }
        Ok(cast)
    }

    async fn plan(
        self: Arc<Self>,
        run: WorkflowRun,
        project: Project,
        task: Task,
        wish: Option<String>,
    ) -> Vec<Next> {
        let mut spent = Vec::new();
        let planned = self.planned(&run, &project, &task, wish, &mut spent).await;
        self.finish(run.id, "", |run| {
            for usage in &spent {
                usage.apply(run, None);
            }
            if run.state != RunState::Planning {
                return;
            }
            match planned {
                Ok(Plan { graph, why, .. }) => {
                    run.graph = graph;
                    run.why = Some(why).filter(|w| !w.trim().is_empty());
                    run.state = RunState::Draft;
                    run.reason = run
                        .cost_unknown
                        .then(|| "What the plan cost is not known: the agent did not say.".into());
                }
                Err(why) => {
                    run.state = RunState::Failed;
                    run.reason = Some(format!("no plan: {why}"));
                }
            }
        })
        .await
    }

    async fn planned(
        &self,
        run: &WorkflowRun,
        project: &Project,
        task: &Task,
        wish: Option<String>,
        spent: &mut Vec<Usage>,
    ) -> Result<Plan, String> {
        let options = self.options(Some(project.id)).await.map_err(said)?;
        let by = self
            .d
            .settings
            .profile(Some(project.id), AgentClass::Planning);
        let by = by.await.map_err(said)?;
        let brief = self.sources().brief(project, task, wish).await;
        let mut wrong: Option<String> = None;
        for _ in 0..PLANS {
            let step = Step {
                agent: by.agent.clone(),
                role: Role::Planner,
                title: format!("{}: plan", task.slug),
                task: task.slug.clone(),
                project: project.name.clone(),
                cwd: task.worktree.clone(),
                prompt: plan::prompt(&brief, &options, wrong.as_deref()),
                schema: plan::schema(&options),
                model: by.model.clone(),
                effort: by.effort.clone(),
                permission_mode: None,
            };
            let end = self.call(run.id, "", step, |run, session| {
                run.planning_session = Some(session);
                run.state == RunState::Planning
            });
            let end = end.await;
            let (end, usage) = self.metered(run, "plan", AgentClass::Planning, end).await;
            spent.push(usage);
            // Not an answer to correct: asking again would only cost again.
            match plan::read(end?.answer?, &options, &brief) {
                Ok(plan) => return Ok(plan),
                Err(why) => wrong = Some(why),
            }
            if self.run(run.id).await.map_err(said)?.state != RunState::Planning {
                return Err("cancelled".into());
            }
        }
        Err(unusable(wrong))
    }

    fn sources(&self) -> Sources<'_> {
        Sources {
            tasks: &self.d.tasks,
            ci: &self.d.ci,
            forge: &self.d.forge,
            vcs: &self.d.vcs,
            store: &self.d.store,
        }
    }

    /// What the agent is told of `wish`, and what it can choose from.
    async fn wished(&self, wish: Wish, known: Option<&Project>) -> CoreResult<(Brief, Options)> {
        let mut brief = match (&wish.task, known) {
            (Some(task), Some(p)) => self.sources().brief(p, task, None).await,
            _ => Brief {
                about: About::Any {
                    project: known.is_some(),
                },
                ..Brief::default()
            },
        };
        // Saved workflows are for all projects: none of this one's profiles.
        let of = wish.task.as_ref().map(|t| t.project);
        let options = self.options(of).await?;
        brief.wish = Some(wish.prompt);
        brief.earlier = wish.earlier;
        brief.now = wish.now.map(|mut graph| {
            graph.nodes.iter_mut().for_each(|n| n.at = None);
            graph
        });
        Ok((brief, options))
    }

    /// Has an agent make a workflow from a prompt, or improve one. Nothing is saved. `gone`:
    /// resolves when nobody waits for it any more, which stops the agent. Must be polled to its
    /// end.
    pub async fn suggest(
        &self,
        wish: Wish,
        mut gone: BoxFuture<'static, ()>,
    ) -> CoreResult<Suggestion> {
        let refuse = |message: String| CoreError::Invalid {
            message,
            hint: None,
        };
        if wish.prompt.trim().is_empty() {
            return Err(refuse("say what the workflow is for".into()));
        }
        let task = wish.task.clone();
        let project = task.as_ref().map(|t| t.project).or(wish.project);
        self.d.costs.gate(project, false).await?;
        let known = match project {
            Some(id) => Some(self.project(id).await?),
            None => None,
        };
        let (brief, options) = self.wished(wish, known.as_ref()).await?;
        let settings = &self.d.settings;
        let by = settings.profile(project, AgentClass::Planning).await?;
        let (title, cwd) = match (&task, &known) {
            (Some(t), _) => (format!("{}: plan", t.slug), t.worktree.clone()),
            (None, Some(p)) => ("plan a workflow".into(), p.root.clone()),
            (None, None) => ("plan a workflow".into(), PathBuf::new()),
        };
        let mut cost = Some(0.0);
        let mut wrong: Option<String> = None;
        for _ in 0..PLANS {
            let step = Step {
                agent: by.agent.clone(),
                role: Role::Planner,
                title: title.clone(),
                task: task.as_ref().map(|t| t.slug.clone()).unwrap_or_default(),
                project: known.as_ref().map(|p| p.name.clone()).unwrap_or_default(),
                cwd: cwd.clone(),
                prompt: plan::prompt(&brief, &options, wrong.as_deref()),
                schema: plan::schema(&options),
                model: by.model.clone(),
                effort: by.effort.clone(),
                permission_mode: None,
            };
            let started = self.d.steps.start(step).await?;
            let (end, stopped) = match select(started.done, &mut gone).await {
                Either::Left((end, _)) => (end, false),
                Either::Right(((), done)) => {
                    self.d.steps.stop(&started.session);
                    (done.await, true)
                }
            };
            let usage = end.usage.as_ref();
            let costs = &self.d.costs;
            costs
                .record_quietly(project, AgentClass::Planning, "workflow:suggest", usage)
                .await;
            cost = cost.zip(price(usage)).map(|(a, b)| a + b);
            if stopped {
                return Err(refuse("it was stopped".into()));
            }
            let answer = end
                .answer
                .map_err(|why| refuse(format!("no plan: {why}")))?;
            match plan::read(answer, &options, &brief) {
                Ok(plan) => {
                    return Ok(Suggestion {
                        plan,
                        cost_usd: cost,
                    });
                }
                Err(why) => wrong = Some(why),
            }
        }
        Err(refuse(unusable(wrong)))
    }
}

fn unusable(wrong: Option<String>) -> String {
    format!(
        "the suggestion cannot be used, also not after a second try: {}",
        wrong.unwrap_or_default()
    )
}

/// What a call adds to a run's cost.
enum Usage {
    None,
    /// `None`: it did not say.
    Of(Option<f64>),
}

impl Usage {
    fn apply(&self, run: &mut WorkflowRun, node: Option<&str>) {
        if let Self::Of(usd) = self {
            run.add_cost(node, *usd);
        }
    }
}
