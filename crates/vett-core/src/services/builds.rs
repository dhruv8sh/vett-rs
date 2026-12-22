//! The machine-wide build queue: admits builds by priority and load, runs them through the
//! `BuildRunner` port, and records how they ended.
//!
//! Lifecycle for the daemon: `recover` once at startup; `submit` + `pump` while serving (spawn
//! every future `pump` returns and call `pump` again when one resolves); on stop, `shutdown`,
//! wait (with a grace period) for `running_count() == 0`, then `cancel_running`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use futures::FutureExt;
use futures::future::BoxFuture;

use crate::build::{
    Admission, BuildJob, BuildLimits, BuildOutcome, BuildPriority, BuildState, BuildTarget,
    StartedBuild, next_admission, queue_order,
};
use crate::error::{CoreError, CoreResult, PortError, PortErrorKind};
use crate::event::{EventKind, NewEvent};
use crate::ids::{BuildJobId, ProjectId, TaskId};
use crate::ports::{
    BuildRunner, BuildStore, Clock, IdGen, RemoteBuildRunner, RemoteStage, StartedRemoteBuild,
    SystemLoad,
};
use crate::services::events::EventLog;

/// More queued builds than this is not a queue any more; `pump` looks at this many.
const QUEUE_WINDOW: u32 = 10_000;
/// `resolve` matches short ids among this many of the newest builds.
const RESOLVE_WINDOW: u32 = 500;
/// Shortest prefix or suffix `resolve` accepts.
const MIN_KEY: usize = 4;

#[derive(Debug, Clone)]
pub struct NewBuild {
    pub project: Option<ProjectId>,
    pub task: Option<TaskId>,
    pub command: String,
    pub cwd: PathBuf,
    pub priority: BuildPriority,
    pub requested_by: String,
    /// Where to run it. A remote target needs `stage`.
    pub target: BuildTarget,
    pub stage: Option<StagePlan>,
}

/// What a remote build copies to its host: `source_root` (a task's worktree or a project's
/// root), which must contain the build's `cwd`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagePlan {
    /// Names the job's directory on the remote.
    pub project: String,
    pub source_root: PathBuf,
}

/// A configured remote host.
pub struct RemoteHost {
    pub runner: Arc<dyn RemoteBuildRunner>,
    /// At least 1.
    pub max_concurrent: usize,
    /// Run locally when the build cannot be started on the host.
    pub fallback_local: bool,
}

/// What one `pump` round did.
///
/// Every future in `started` must be polled to completion (spawned): it drives its build and
/// records the outcome. Dropping one leaves the build running and its slot leaked.
#[must_use = "every started future must be spawned"]
pub struct Pumped {
    /// One per build started this round (also returned when `error` is set). Each resolves
    /// once its build ended and the slot is free. When the outcome could not be recorded, the
    /// build is marked failed with reason `could not record outcome: <error>`; `Err` only when
    /// that also failed (the row may then still say `running`; log it, `recover` fixes it on
    /// the next start).
    pub started: Vec<BoxFuture<'static, CoreResult<()>>>,
    /// Why admission stopped early. The job it concerned was marked failed (best effort);
    /// builds started before it are unaffected. Call `pump` again later to carry on.
    pub error: Option<CoreError>,
}

type Stop = Box<dyn Fn() + Send + Sync>;

/// A running build's stop handle and where it runs.
struct Slot {
    stop: Stop,
    on: BuildTarget,
}

/// What one admission did.
enum Admitted {
    /// Nothing more may start now.
    Nothing,
    /// A build started or a queued one changed; look again.
    Progress,
    /// A remote build whose source must be copied first, without the lock.
    Stage(Box<Staging>),
}

/// A remote build holding its slot while it is staged. Its row still says `queued`.
struct Staging {
    job: BuildJob,
    /// `job` as it will be recorded once it runs.
    started_job: BuildJob,
    host: String,
    stage: RemoteStage,
    /// Set by the slot's stop handle.
    stopped: Arc<AtomicBool>,
}

/// What `pick` chose.
enum Pick {
    Start(BuildJob),
    /// The job's host is not configured: fail it.
    UnknownHost(BuildJob),
}

/// What [`BuildService::recover`] did with the builds a previous daemon left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveredBuilds {
    /// Cancelled with reason `daemon restarted`, newest first; `vett build rerun`
    /// runs one again.
    pub cancelled: Vec<BuildJobId>,
    /// Process groups they left running, stopped.
    pub stopped: usize,
}

pub struct BuildService {
    store: Arc<dyn BuildStore>,
    runner: Arc<dyn BuildRunner>,
    load: Arc<dyn SystemLoad>,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdGen>,
    events: Arc<EventLog>,
    log_dir: PathBuf,
    limits: BuildLimits,
    /// Running builds' stop handles. Held while submitting, admitting, cancelling and
    /// finishing, so those never interleave; released while a remote build is staged.
    running: futures::lock::Mutex<HashMap<BuildJobId, Slot>>,
    remotes: HashMap<String, RemoteHost>,
    /// Queued remote builds' stages. Kept in memory only: queued builds do not survive a
    /// restart (`recover`).
    stages: Mutex<HashMap<BuildJobId, RemoteStage>>,
    /// Set by `shutdown`: no new submissions, nothing new starts.
    closed: AtomicBool,
    wait_reason: Mutex<Option<String>>,
}

impl BuildService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<dyn BuildStore>,
        runner: Arc<dyn BuildRunner>,
        load: Arc<dyn SystemLoad>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGen>,
        events: Arc<EventLog>,
        log_dir: PathBuf,
        limits: BuildLimits,
    ) -> Self {
        Self {
            store,
            runner,
            load,
            clock,
            ids,
            events,
            log_dir,
            limits,
            running: futures::lock::Mutex::new(HashMap::new()),
            remotes: HashMap::new(),
            stages: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
            wait_reason: Mutex::new(None),
        }
    }

    /// Adds the configured remote hosts, by name.
    #[must_use]
    pub fn with_remotes(mut self, remotes: HashMap<String, RemoteHost>) -> Self {
        self.remotes = remotes;
        self
    }

    /// Names of the configured remote hosts, sorted.
    pub fn remote_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self.remotes.keys().cloned().collect();
        names.sort();
        names
    }

    /// The staging a remote build needs. `Invalid` for an unknown host, a missing stage plan,
    /// or a `cwd` outside the staged tree.
    fn plan_stage(&self, new: &NewBuild) -> CoreResult<Option<(PathBuf, StagePlan)>> {
        let BuildTarget::Remote { host } = &new.target else {
            return Ok(None);
        };
        if !self.remotes.contains_key(host) {
            let known = self.remote_names();
            return Err(CoreError::Invalid {
                message: format!("no remote named `{host}` is configured"),
                hint: Some(if known.is_empty() {
                    "add a `[remote.NAME]` table to the daemon's config.toml".to_string()
                } else {
                    format!("configured remotes: {}", known.join(", "))
                }),
            });
        }
        let Some(plan) = new.stage.clone() else {
            return Err(CoreError::Invalid {
                message: "a remote build must run inside a registered project or task".to_string(),
                hint: Some("run it from a project's clone or a task's worktree".to_string()),
            });
        };
        let Ok(rel) = new.cwd.strip_prefix(&plan.source_root) else {
            return Err(CoreError::Invalid {
                message: format!(
                    "{} is outside {}, the tree a remote build copies",
                    new.cwd.display(),
                    plan.source_root.display()
                ),
                hint: Some("run it from inside the project or task".to_string()),
            });
        };
        Ok(Some((rel.to_path_buf(), plan)))
    }

    /// Queues a build and emits `build.queued`. `Invalid` for an empty command; a
    /// `PortErrorKind::Unavailable` port error after `shutdown`.
    pub async fn submit(&self, new: NewBuild) -> CoreResult<BuildJob> {
        if new.command.trim().is_empty() {
            return Err(CoreError::Invalid {
                message: "the build command is empty".to_string(),
                hint: Some(
                    "pass the command after `--`, e.g. `vett build run -- make`".to_string(),
                ),
            });
        }
        // Holding the lock orders this against `shutdown` closing the queue.
        let _running = self.running.lock().await;
        if self.is_closed() {
            return Err(
                PortError::new(PortErrorKind::Unavailable, "the daemon is stopping")
                    .with_hint("try again once it has restarted")
                    .into(),
            );
        }
        let staged = self.plan_stage(&new)?;
        let id = BuildJobId(self.ids.new_uuid());
        let job = BuildJob {
            id,
            project: new.project,
            task: new.task,
            command: new.command,
            cwd: new.cwd,
            priority: new.priority,
            state: BuildState::Queued,
            requested_by: new.requested_by,
            queued_at: self.clock.now(),
            started_at: None,
            finished_at: None,
            exit_code: None,
            reason: None,
            log: self.log_dir.join(format!("{id}.log")),
            target: new.target,
            remote_source: None,
            fallback: None,
        };
        self.store.insert_build(&job).await?;
        if let Some((rel_cwd, plan)) = staged {
            self.stages_lock().insert(
                id,
                RemoteStage {
                    job: id,
                    project: plan.project,
                    source_root: plan.source_root,
                    rel_cwd,
                    command: job.command.clone(),
                    log: job.log.clone(),
                },
            );
        }
        self.emit(EventKind::BuildQueued, &job).await?;
        Ok(job)
    }

    /// Starts every build the admission policy allows now. See [`Pumped`]: each returned
    /// future must be spawned; it resolves once its build ended and the outcome was recorded.
    /// After `shutdown` nothing starts.
    pub async fn pump(self: &Arc<Self>) -> Pumped {
        let mut started = Vec::new();
        let error = loop {
            let mut running = self.running.lock().await;
            if self.is_closed() {
                break None;
            }
            let admitted = match self.admit_one(&mut running, &mut started).await {
                Ok(Admitted::Stage(staging)) => {
                    // Copying the source takes as long as the network does.
                    drop(running);
                    self.start_remote(*staging, &mut started).await
                }
                Ok(admitted) => Ok(!matches!(admitted, Admitted::Nothing)),
                Err(e) => Err(e),
            };
            match admitted {
                Ok(true) => {}
                Ok(false) => break None,
                Err(e) => {
                    // Whatever the queue was waiting for is unknown until the next round.
                    self.set_wait_reason(None);
                    break Some(e);
                }
            }
        };
        Pumped { started, error }
    }

    /// Picks the build to start next: the head of each target's queue (by where it will
    /// run), in queue order, the first whose target has room. Records why the others wait.
    fn pick(&self, queued: &mut [BuildJob], running: &HashMap<BuildJobId, Slot>) -> Option<Pick> {
        queue_order(queued);
        let load = self.load.snapshot();
        let mut seen = HashSet::new();
        let mut reasons = Vec::new();
        for job in queued.iter() {
            let on = job.ran_on();
            if !seen.insert(on.clone()) {
                continue;
            }
            let busy = running.values().filter(|s| s.on == on).count();
            match &on {
                BuildTarget::Local => {
                    match next_admission(std::slice::from_ref(job), busy, &self.limits, &load) {
                        Admission::Start(_) => return Some(Pick::Start(job.clone())),
                        Admission::Wait(reason) => reasons.push(reason),
                        Admission::Idle => {}
                    }
                }
                BuildTarget::Remote { host } => match self.remotes.get(host) {
                    None => return Some(Pick::UnknownHost(job.clone())),
                    Some(h) if busy >= h.max_concurrent => {
                        reasons.push(format!("{host}: all {} slots are busy", h.max_concurrent));
                    }
                    Some(_) => return Some(Pick::Start(job.clone())),
                },
            }
        }
        self.set_wait_reason((!reasons.is_empty()).then(|| reasons.join("; ")));
        None
    }

    /// Starts the next admitted build, or reserves its slot when it must be staged first.
    async fn admit_one(
        self: &Arc<Self>,
        running: &mut HashMap<BuildJobId, Slot>,
        started: &mut Vec<BoxFuture<'static, CoreResult<()>>>,
    ) -> CoreResult<Admitted> {
        let mut queued = self
            .store
            .list_builds(&[BuildState::Queued], QUEUE_WINDOW)
            .await?;
        // A row being staged, or whose `running` write failed, still says queued; never
        // start it twice.
        queued.retain(|j| !running.contains_key(&j.id));
        let mut job = match self.pick(&mut queued, running) {
            None => return Ok(Admitted::Nothing),
            Some(Pick::UnknownHost(mut job)) => {
                self.stages_lock().remove(&job.id);
                let reason = format!("`{}` is not a configured remote", job.target);
                self.record_failure(&mut job, reason).await?;
                return Ok(Admitted::Progress);
            }
            Some(Pick::Start(job)) => job,
        };
        let id = job.id;
        let on = job.ran_on();
        let mut started_job = job.clone();
        started_job.start(self.clock.now())?;

        match &on {
            BuildTarget::Local => {
                match self.runner.start(&job.command, &job.cwd, &job.log).await {
                    Ok(build) => {
                        self.track(running, started, started_job, build).await?;
                    }
                    Err(e) => {
                        // Best effort: the start error is what the caller needs to see.
                        let _ = self.record_failure(&mut job, e.message.clone()).await;
                        return Err(e.into());
                    }
                }
            }
            BuildTarget::Remote { host } => {
                let Some(stage) = self.stages_lock().remove(&id) else {
                    let reason = format!(
                        "could not start on `{host}`: its staging plan was lost; submit it again"
                    );
                    self.record_failure(&mut job, reason).await?;
                    return Ok(Admitted::Progress);
                };
                let host = host.clone();
                let stopped = Arc::new(AtomicBool::new(false));
                let flag = stopped.clone();
                let stop: Stop = Box::new(move || flag.store(true, Ordering::SeqCst));
                running.insert(id, Slot { stop, on });
                return Ok(Admitted::Stage(Box::new(Staging {
                    job,
                    started_job,
                    host,
                    stage,
                    stopped,
                })));
            }
        }
        Ok(Admitted::Progress)
    }

    /// Stages and starts a remote build, holding its slot but not the lock, so the service
    /// keeps serving meanwhile. `Ok(true)`: look for the next build.
    async fn start_remote(
        self: &Arc<Self>,
        staging: Staging,
        started: &mut Vec<BoxFuture<'static, CoreResult<()>>>,
    ) -> CoreResult<bool> {
        let Staging {
            mut job,
            mut started_job,
            host,
            stage,
            stopped,
        } = staging;
        let id = job.id;
        let result = self.remotes[&host].runner.start(&stage).await;

        let mut running = self.running.lock().await;
        // Cancelled, or the daemon began to stop, while the source was copied.
        let state = self.get(id).await.map(|j| j.state);
        let unwanted = stopped.load(Ordering::SeqCst)
            || self.is_closed()
            || !matches!(state, Ok(BuildState::Queued));
        if unwanted {
            if matches!(state, Ok(BuildState::Queued)) {
                job.cancel(self.clock.now(), Some("daemon stopped".to_string()))?;
                self.record(EventKind::BuildCancelled, &job).await?;
            }
            match result {
                // The future must still be driven for the stop to reach the host; it frees
                // the slot.
                Ok(StartedRemoteBuild { build, .. }) => {
                    let StartedBuild { cancel, done } = build;
                    cancel();
                    running.insert(
                        id,
                        Slot {
                            stop: cancel,
                            on: BuildTarget::Remote { host },
                        },
                    );
                    started.push(self.watch(id, done));
                }
                Err(_) => {
                    running.remove(&id);
                }
            }
            return Ok(true);
        }
        match result {
            Ok(StartedRemoteBuild { build, source }) => {
                started_job.remote_source = Some(source);
                self.track(&mut running, started, started_job, build)
                    .await?;
            }
            // Nothing started on the host, so running it locally is safe. It happens once:
            // from now on the job runs (and queues) as a local build.
            Err(e) if self.remotes[&host].fallback_local => {
                running.remove(&id);
                job.fallback = Some(format!(
                    "could not start on `{host}` ({}); ran locally instead",
                    e.message
                ));
                // Staged again should the row not be saved.
                if let Err(e) = self.save(&job).await {
                    self.stages_lock().insert(id, stage);
                    return Err(e);
                }
            }
            Err(e) => {
                running.remove(&id);
                let reason = format!("could not start on `{host}`: {}", e.message);
                self.record_failure(&mut job, reason).await?;
            }
        }
        Ok(true)
    }

    /// Tracks a build that runs now and records that it does.
    async fn track(
        self: &Arc<Self>,
        running: &mut HashMap<BuildJobId, Slot>,
        started: &mut Vec<BoxFuture<'static, CoreResult<()>>>,
        mut started_job: BuildJob,
        build: StartedBuild,
    ) -> CoreResult<()> {
        let StartedBuild { cancel, done } = build;
        let id = started_job.id;
        let on = started_job.ran_on();
        // From here the build runs: it is tracked and its future returned whatever happens.
        running.insert(id, Slot { stop: cancel, on });
        started.push(self.watch(id, done));

        if let Err(e) = self.record(EventKind::BuildStarted, &started_job).await {
            // A build the records do not show as running must not run: stop it, mark it
            // failed. Its future then frees the slot.
            if let Some(slot) = running.get(&id) {
                (slot.stop)();
            }
            let _ = self
                .record_failure(&mut started_job, format!("could not record the start: {e}"))
                .await;
            return Err(e);
        }
        Ok(())
    }

    /// Waits for the build to end, then records the outcome.
    fn watch(
        self: &Arc<Self>,
        id: BuildJobId,
        done: BoxFuture<'static, BuildOutcome>,
    ) -> BoxFuture<'static, CoreResult<()>> {
        let this = Arc::clone(self);
        async move {
            let outcome = done.await;
            this.finish(id, outcome).await
        }
        .boxed()
    }

    async fn finish(&self, id: BuildJobId, outcome: BuildOutcome) -> CoreResult<()> {
        let mut running = self.running.lock().await;
        running.remove(&id);
        let mut job = self.get(id).await?;
        let now = self.clock.now();
        match job.state {
            // Its `running` write failed and so did marking it failed: record it failed now,
            // so the next `pump` cannot start it again.
            BuildState::Queued => {
                return self
                    .record_failure(
                        &mut job,
                        "the build ran but its start was not recorded".to_string(),
                    )
                    .await;
            }
            // Already marked failed because its start was not recorded.
            state if state.is_finished() => return Ok(()),
            _ => {}
        }
        let mut ended = job.clone();
        ended.finish(now, &outcome)?;
        if let Err(e) = self.save(&ended).await {
            // A row left `running` would keep `vett build run` waiting forever.
            job.fail(now, format!("could not record outcome: {e}"))?;
            return self.record(EventKind::BuildFailed, &job).await;
        }
        let kind = match ended.state {
            BuildState::Succeeded => EventKind::BuildSucceeded,
            BuildState::Cancelled => EventKind::BuildCancelled,
            _ => EventKind::BuildFailed,
        };
        self.emit(kind, &ended).await
    }

    /// Queued: cancelled now. Running: asks the runner to stop and keeps `reason` for the
    /// outcome, which the build's future records. Finished: `InvalidTransition`.
    pub async fn cancel(&self, id: BuildJobId, reason: String) -> CoreResult<BuildJob> {
        let running = self.running.lock().await;
        let mut job = self.get(id).await?;
        if let (BuildState::Running, Some(slot)) = (job.state, running.get(&id)) {
            (slot.stop)();
            job.reason = Some(reason);
            self.save(&job).await?;
        } else {
            // Queued, finished (refused by `cancel`), or a `running` row no process belongs to.
            job.cancel(self.clock.now(), Some(reason))?;
            self.stages_lock().remove(&id);
            self.record(EventKind::BuildCancelled, &job).await?;
        }
        Ok(job)
    }

    /// Marks every `queued` or `running` row `cancelled` with reason `daemon restarted`,
    /// first stopping the process groups a `running` one left behind (they outlive a daemon
    /// killed with SIGKILL): on its remote host, if any, and locally. Builds are not idempotent: they are not run again on their own.
    /// Call once at startup, before `pump`.
    pub async fn recover(&self) -> CoreResult<RecoveredBuilds> {
        let running = self.running.lock().await;
        let now = self.clock.now();
        let mut recovered = RecoveredBuilds::default();
        loop {
            let leftover: Vec<BuildJob> = self
                .store
                .list_builds(&[BuildState::Queued, BuildState::Running], QUEUE_WINDOW)
                .await?
                .into_iter()
                .filter(|j| !running.contains_key(&j.id))
                .collect();
            if leftover.is_empty() {
                break;
            }
            for mut job in leftover {
                if job.state == BuildState::Running {
                    // Best effort: the row is cancelled either way. A remote build's group on
                    // its host first, then the local processes (a remote build's `ssh`).
                    if let BuildTarget::Remote { host } = job.ran_on()
                        && let Some(remote) = self.remotes.get(&host)
                    {
                        recovered.stopped += remote.runner.reap(&job.log).await.unwrap_or(0);
                    }
                    recovered.stopped += self.runner.reap(&job.log).await.unwrap_or(0);
                }
                job.cancel(now, Some("daemon restarted".to_string()))?;
                self.record(EventKind::BuildCancelled, &job).await?;
                recovered.cancelled.push(job.id);
            }
        }
        // A build recorded as ended may still run on its host, when the kill never got
        // there: its runner kept the record. Without one, `reap` does nothing.
        for job in self
            .store
            .list_builds(&[BuildState::Cancelled, BuildState::Failed], RESOLVE_WINDOW)
            .await?
        {
            if let BuildTarget::Remote { host } = job.ran_on()
                && let Some(remote) = self.remotes.get(&host)
                && !recovered.cancelled.contains(&job.id)
            {
                recovered.stopped += remote.runner.reap(&job.log).await.unwrap_or(0);
            }
        }
        Ok(recovered)
    }

    /// Closes the queue: later `submit`s are refused as unavailable and `pump` starts nothing.
    /// Cancels queued builds (reason `daemon stopped`); running builds are left alone — see
    /// `cancel_running`.
    pub async fn shutdown(&self) -> CoreResult<()> {
        {
            let _running = self.running.lock().await;
            self.closed.store(true, Ordering::SeqCst);
        }
        let queued = self
            .store
            .list_builds(&[BuildState::Queued], QUEUE_WINDOW)
            .await?;
        for job in queued {
            match self.cancel(job.id, "daemon stopped".to_string()).await {
                // Ended meanwhile.
                Ok(_) | Err(CoreError::InvalidTransition { .. }) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Asks every running build to stop, keeping `reason` for its outcome. Returns how many
    /// were asked. Every build is asked even when recording a reason fails; the first such
    /// error is returned.
    pub async fn cancel_running(&self, reason: String) -> CoreResult<usize> {
        let running = self.running.lock().await;
        let mut first_error = None;
        for (id, slot) in running.iter() {
            (slot.stop)();
            if let Err(e) = self.keep_reason(*id, &reason).await {
                first_error.get_or_insert(e);
            }
        }
        match first_error {
            Some(e) => Err(e),
            None => Ok(running.len()),
        }
    }

    async fn keep_reason(&self, id: BuildJobId, reason: &str) -> CoreResult<()> {
        let mut job = self.get(id).await?;
        if job.state == BuildState::Running {
            job.reason = Some(reason.to_string());
            self.save(&job).await?;
        }
        Ok(())
    }

    /// Builds started by this service whose outcome is not recorded yet.
    pub async fn running_count(&self) -> usize {
        self.running.lock().await.len()
    }

    pub async fn queued_count(&self) -> CoreResult<usize> {
        Ok(self
            .store
            .list_builds(&[BuildState::Queued], QUEUE_WINDOW)
            .await?
            .len())
    }

    /// Copies `paths` (relative to the build's source tree) from a successful remote build into
    /// the existing absolute directory `destination`. Returns the build and the normalized
    /// paths. `Invalid` for a build that ran locally (or fell back), has not succeeded, whose
    /// host is no longer configured, or for unsafe paths.
    pub async fn fetch(
        &self,
        id: BuildJobId,
        destination: &std::path::Path,
        paths: &[String],
    ) -> CoreResult<(BuildJob, Vec<PathBuf>)> {
        let invalid = |message: String, hint: &str| CoreError::Invalid {
            message,
            hint: Some(hint.to_string()),
        };
        let job = self.get(id).await?;
        let BuildTarget::Remote { host } = job.ran_on() else {
            return Err(invalid(
                format!("build {} ran locally; its files are already here", job.id),
                "fetch only from builds that ran on a remote",
            ));
        };
        if job.state != BuildState::Succeeded {
            return Err(invalid(
                format!("build {} is {}, not succeeded", job.id, job.state.as_str()),
                "fetch only from a build that succeeded",
            ));
        }
        let (Some(source), Some(remote)) = (&job.remote_source, self.remotes.get(&host)) else {
            return Err(invalid(
                format!(
                    "remote `{host}` of build {} is not configured any more",
                    job.id
                ),
                "add it back to the daemon's config.toml",
            ));
        };
        if !destination.is_absolute() {
            return Err(invalid(
                format!("destination {} is not absolute", destination.display()),
                "pass an absolute directory",
            ));
        }
        if paths.is_empty() {
            return Err(invalid(
                "name at least one path to fetch".to_string(),
                "e.g. `vett build fetch ID --destination out target/release/app`",
            ));
        }
        let paths = paths
            .iter()
            .map(|p| crate::build::validate_artifact_path(p))
            .collect::<CoreResult<Vec<_>>>()?;
        remote
            .runner
            .fetch_artifacts(source, destination, &paths)
            .await?;
        Ok((job, paths))
    }

    /// Per configured host, sorted by name: (name, running, queued). Queued counts only builds
    /// still bound for that host (not ones that fell back).
    pub async fn host_counts(&self) -> CoreResult<Vec<(String, usize, usize)>> {
        let queued = self
            .store
            .list_builds(&[BuildState::Queued], QUEUE_WINDOW)
            .await?;
        let running = self.running.lock().await;
        Ok(self
            .remote_names()
            .into_iter()
            .map(|name| {
                let here = |t: &BuildTarget| t.host() == Some(name.as_str());
                let r = running.values().filter(|s| here(&s.on)).count();
                // One being staged holds its slot and counts as running.
                let q = queued
                    .iter()
                    .filter(|j| here(&j.ran_on()) && !running.contains_key(&j.id))
                    .count();
                (name, r, q)
            })
            .collect())
    }

    /// Why the head of the queue is not running, as of the last `pump`; `the daemon is
    /// stopping` after `shutdown`.
    pub fn wait_reason(&self) -> Option<String> {
        if self.is_closed() {
            return Some("the daemon is stopping".to_string());
        }
        self.wait_reason
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub async fn get(&self, id: BuildJobId) -> CoreResult<BuildJob> {
        self.store
            .get_build(id)
            .await?
            .ok_or_else(|| CoreError::NotFound {
                what: format!("build {id}"),
            })
    }

    /// Newest first; every state when `states` is empty.
    pub async fn list(&self, states: &[BuildState], limit: u32) -> CoreResult<Vec<BuildJob>> {
        Ok(self.store.list_builds(states, limit).await?)
    }

    /// A full build id, or a unique prefix or suffix (at least four characters) of the
    /// hyphenated id of one of the 500 newest builds. `UUIDv7` ids made close together share
    /// their leading characters, so the short form shown to users is the last eight.
    pub async fn resolve(&self, key: &str) -> CoreResult<BuildJob> {
        if let Ok(id) = key.parse::<BuildJobId>() {
            return self.get(id).await;
        }
        if key.len() < MIN_KEY {
            return Err(CoreError::Invalid {
                message: format!("build id `{key}` is too short"),
                hint: Some("use at least 4 characters from the start or end of the id".to_string()),
            });
        }
        let needle = key.to_ascii_lowercase();
        let matches: Vec<BuildJob> = self
            .store
            .list_builds(&[], RESOLVE_WINDOW)
            .await?
            .into_iter()
            .filter(|j| {
                let id = j.id.to_string();
                id.starts_with(&needle) || id.ends_with(&needle)
            })
            .collect();
        match matches.len() {
            0 => Err(CoreError::NotFound {
                what: format!("build `{key}`"),
            }),
            1 => Ok(matches.into_iter().next().expect("one match")),
            n => Err(CoreError::Invalid {
                message: format!("{n} builds match `{key}`"),
                hint: Some("use more characters of the id".to_string()),
            }),
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn stages_lock(&self) -> std::sync::MutexGuard<'_, HashMap<BuildJobId, RemoteStage>> {
        self.stages.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set_wait_reason(&self, reason: Option<String>) {
        *self
            .wait_reason
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = reason;
    }

    /// Marks a build that could not run (or could not be tracked) failed, and emits it.
    async fn record_failure(&self, job: &mut BuildJob, reason: String) -> CoreResult<()> {
        job.fail(self.clock.now(), reason)?;
        self.record(EventKind::BuildFailed, job).await
    }

    /// Saves the job's changeable fields, then emits `kind` with the job as payload.
    async fn record(&self, kind: EventKind, job: &BuildJob) -> CoreResult<()> {
        self.save(job).await?;
        self.emit(kind, job).await
    }

    async fn save(&self, job: &BuildJob) -> CoreResult<()> {
        if self.store.update_build(job).await? {
            Ok(())
        } else {
            Err(CoreError::NotFound {
                what: format!("build {}", job.id),
            })
        }
    }

    async fn emit(&self, kind: EventKind, job: &BuildJob) -> CoreResult<()> {
        let payload = serde_json::to_value(job)
            .map_err(|e| PortError::internal(format!("serializing build: {e}")))?;
        self.events
            .emit(NewEvent {
                kind,
                project: job.project,
                payload,
            })
            .await?;
        Ok(())
    }
}
