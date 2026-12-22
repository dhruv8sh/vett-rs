use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::FutureExt;
use futures::future::BoxFuture;
use vett_core::Timestamp;
use vett_core::build::BuildJob;
use vett_core::build::BuildTarget;
use vett_core::build::{BuildLimits, BuildOutcome, BuildPriority, BuildState, LoadSnapshot};
use vett_core::error::{CoreError, CoreResult, PortError, PortErrorKind};
use vett_core::event::{Event, EventKind, NewEvent};
use vett_core::ids::{BuildJobId, ProjectId};
use vett_core::ports::RemoteBuildRunner;
use vett_core::ports::{BuildStore, Store};
use vett_core::project::Project;
use vett_core::services::builds::{BuildService, NewBuild, Pumped, RemoteHost, StagePlan};
use vett_core::services::events::EventLog;
use vett_testkit::builders::build_job;
use vett_testkit::fakes::{
    FakeLoad, FakeRemoteRunner, FakeRunner, FixedClock, MemStore, RecordingPublisher, SeqIds,
};

/// Event store that fails the n-th `build.started` append (1-based; 0 = never).
#[derive(Default)]
struct FlakyEvents {
    inner: MemStore,
    fail_started: AtomicUsize,
    started_seen: AtomicUsize,
}

#[async_trait]
impl Store for FlakyEvents {
    async fn insert_project(&self, project: &Project) -> Result<(), PortError> {
        self.inner.insert_project(project).await
    }
    async fn list_projects(&self) -> Result<Vec<Project>, PortError> {
        self.inner.list_projects().await
    }
    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, PortError> {
        self.inner.get_project(id).await
    }
    async fn delete_project(&self, id: ProjectId) -> Result<bool, PortError> {
        self.inner.delete_project(id).await
    }
    async fn append_event(&self, at: Timestamp, event: &NewEvent) -> Result<Event, PortError> {
        if event.kind == EventKind::BuildStarted {
            let seen = self.started_seen.fetch_add(1, Ordering::SeqCst) + 1;
            if seen == self.fail_started.load(Ordering::SeqCst) {
                return Err(PortError::internal("event log is full"));
            }
        }
        self.inner.append_event(at, event).await
    }
    async fn events_since(&self, after_seq: u64, limit: u32) -> Result<Vec<Event>, PortError> {
        self.inner.events_since(after_seq, limit).await
    }
    async fn settings(
        &self,
        scope: vett_core::settings::Scope,
    ) -> Result<std::collections::BTreeMap<String, serde_json::Value>, PortError> {
        self.inner.settings(scope).await
    }
    async fn set_setting(
        &self,
        scope: vett_core::settings::Scope,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<(), PortError> {
        self.inner.set_setting(scope, key, value).await
    }
    async fn delete_setting(
        &self,
        scope: vett_core::settings::Scope,
        key: &str,
    ) -> Result<bool, PortError> {
        self.inner.delete_setting(scope, key).await
    }
}

/// Build store whose `update_build` fails once for each listed target state.
#[derive(Default)]
struct FlakyBuilds {
    inner: MemStore,
    fail_writes: Mutex<Vec<BuildState>>,
}

impl FlakyBuilds {
    fn fail_writes(&self, states: &[BuildState]) {
        self.fail_writes.lock().unwrap().extend_from_slice(states);
    }
}

#[async_trait]
impl BuildStore for FlakyBuilds {
    async fn insert_build(&self, job: &BuildJob) -> Result<(), PortError> {
        self.inner.insert_build(job).await
    }
    async fn update_build(&self, job: &BuildJob) -> Result<bool, PortError> {
        {
            let mut fail = self.fail_writes.lock().unwrap();
            if let Some(i) = fail.iter().position(|s| *s == job.state) {
                fail.remove(i);
                return Err(PortError::internal("disk is full"));
            }
        }
        self.inner.update_build(job).await
    }
    async fn get_build(&self, id: BuildJobId) -> Result<Option<BuildJob>, PortError> {
        self.inner.get_build(id).await
    }
    async fn list_builds(
        &self,
        states: &[BuildState],
        limit: u32,
    ) -> Result<Vec<BuildJob>, PortError> {
        self.inner.list_builds(states, limit).await
    }
}

struct H {
    store: Arc<FlakyBuilds>,
    event_store: Arc<FlakyEvents>,
    runner: Arc<FakeRunner>,
    load: Arc<FakeLoad>,
    publisher: Arc<RecordingPublisher>,
    builds: Arc<BuildService>,
}

fn harness(max: usize) -> H {
    let store = Arc::new(FlakyBuilds::default());
    let event_store = Arc::new(FlakyEvents::default());
    let runner = Arc::new(FakeRunner::default());
    let load = Arc::new(FakeLoad::idle());
    let clock = Arc::new(FixedClock::default());
    let publisher = Arc::new(RecordingPublisher::default());
    let events = Arc::new(EventLog::new(
        event_store.clone(),
        clock.clone(),
        publisher.clone(),
    ));
    let mut limits = BuildLimits::for_cpus(16);
    limits.max_concurrent = max;
    let builds = Arc::new(BuildService::new(
        store.clone(),
        runner.clone(),
        load.clone(),
        clock,
        Arc::new(SeqIds::default()),
        events,
        PathBuf::from("/logs"),
        limits,
    ));
    H {
        store,
        event_store,
        runner,
        load,
        publisher,
        builds,
    }
}

fn new(command: &str, priority: BuildPriority) -> NewBuild {
    NewBuild {
        project: None,
        task: None,
        command: command.to_string(),
        cwd: PathBuf::from("/src/widget"),
        priority,
        requested_by: "octocat".to_string(),
        target: BuildTarget::Local,
        stage: None,
    }
}

/// A build for remote `host`, staged from `/src/widget` and run in its `app` directory.
fn remote(command: &str, host: &str, priority: BuildPriority) -> NewBuild {
    NewBuild {
        cwd: PathBuf::from("/src/widget/app"),
        target: BuildTarget::Remote {
            host: host.to_string(),
        },
        stage: Some(StagePlan {
            project: "widget".to_string(),
            source_root: PathBuf::from("/src/widget"),
        }),
        ..new(command, priority)
    }
}

struct R {
    h: H,
    boxes: Vec<(String, Arc<FakeRemoteRunner>)>,
}

impl R {
    fn host(&self, name: &str) -> &FakeRemoteRunner {
        &self.boxes.iter().find(|(n, _)| n == name).unwrap().1
    }
}

/// A harness with `local` local slots and the given remotes: (name, slots, `fallback_local`).
fn remote_harness(local: usize, hosts: &[(&str, usize, bool)]) -> R {
    let mut h = harness(local);
    let boxes: Vec<(String, Arc<FakeRemoteRunner>)> = hosts
        .iter()
        .map(|(n, _, _)| (n.to_string(), Arc::new(FakeRemoteRunner::default())))
        .collect();
    let remotes = hosts
        .iter()
        .zip(&boxes)
        .map(|((name, max, fallback), (_, runner))| {
            (
                name.to_string(),
                RemoteHost {
                    runner: runner.clone() as Arc<dyn RemoteBuildRunner>,
                    max_concurrent: *max,
                    fallback_local: *fallback,
                },
            )
        })
        .collect();
    let builds = Arc::into_inner(h.builds).expect("only the harness holds it");
    h.builds = Arc::new(builds.with_remotes(remotes));
    R { h, boxes }
}

fn kinds(h: &H) -> Vec<EventKind> {
    h.publisher.events().iter().map(|e| e.kind).collect()
}

/// Pumps and expects no error.
async fn pump(h: &H) -> Vec<BoxFuture<'static, CoreResult<()>>> {
    let Pumped { started, error } = h.builds.pump().await;
    assert_eq!(error, None);
    started
}

#[tokio::test]
async fn second_build_waits_for_the_slot() {
    let h = harness(1);
    let a = h
        .builds
        .submit(new("make a", BuildPriority::Interactive))
        .await
        .unwrap();
    let b = h
        .builds
        .submit(new("make b", BuildPriority::Interactive))
        .await
        .unwrap();
    assert_eq!(a.log, PathBuf::from(format!("/logs/{}.log", a.id)));

    let running = pump(&h).await;
    assert_eq!(running.len(), 1);
    assert_eq!(h.runner.started(), vec!["make a"]);
    assert_eq!(h.builds.get(a.id).await.unwrap().state, BuildState::Running);
    assert_eq!(h.builds.get(b.id).await.unwrap().state, BuildState::Queued);
    assert_eq!(
        h.builds.wait_reason().as_deref(),
        Some("all 1 build slots are busy")
    );
    assert_eq!(
        (
            h.builds.running_count().await,
            h.builds.queued_count().await.unwrap()
        ),
        (1, 1)
    );
    assert!(pump(&h).await.is_empty(), "the slot is still taken");

    let task = tokio::spawn(running.into_iter().next().unwrap());
    h.runner.finish("make a", BuildOutcome::Exited(0));
    task.await.unwrap().unwrap();
    let a = h.builds.get(a.id).await.unwrap();
    assert_eq!(a.state, BuildState::Succeeded);
    assert_eq!(a.exit_code, Some(0));
    assert!(a.finished_at.is_some());
    assert_eq!(h.builds.running_count().await, 0);

    let second = pump(&h).await;
    assert_eq!(second.len(), 1);
    assert_eq!(h.runner.started(), vec!["make a", "make b"]);
    assert_eq!(h.builds.get(b.id).await.unwrap().state, BuildState::Running);
    assert_eq!(h.builds.wait_reason(), None);

    let task = tokio::spawn(second.into_iter().next().unwrap());
    h.runner.finish("make b", BuildOutcome::Exited(3));
    task.await.unwrap().unwrap();
    let b = h.builds.get(b.id).await.unwrap();
    assert_eq!((b.state, b.exit_code), (BuildState::Failed, Some(3)));
    assert_eq!(
        kinds(&h),
        vec![
            EventKind::BuildQueued,
            EventKind::BuildQueued,
            EventKind::BuildStarted,
            EventKind::BuildSucceeded,
            EventKind::BuildStarted,
            EventKind::BuildFailed,
        ]
    );
}

#[tokio::test]
async fn interactive_builds_jump_the_queue() {
    let h = harness(1);
    h.builds
        .submit(new("background", BuildPriority::Background))
        .await
        .unwrap();
    h.builds
        .submit(new("interactive", BuildPriority::Interactive))
        .await
        .unwrap();
    pump(&h).await;
    assert_eq!(h.runner.started(), vec!["interactive"]);
}

#[tokio::test]
async fn load_guard_holds_back_only_the_second_build() {
    let h = harness(4);
    h.load.set(LoadSnapshot {
        cpus: 4,
        load1: 10.0,
        free_mem: 64 << 30,
    });
    h.builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    h.builds
        .submit(new("b", BuildPriority::Interactive))
        .await
        .unwrap();
    assert_eq!(pump(&h).await.len(), 1, "nothing running: load ignored");
    assert!(
        h.builds
            .wait_reason()
            .unwrap()
            .starts_with("system load 10.0")
    );
}

#[tokio::test]
async fn failures_are_recorded_with_reasons() {
    let h = harness(4);
    let exit = h
        .builds
        .submit(new("exit", BuildPriority::Interactive))
        .await
        .unwrap();
    let sig = h
        .builds
        .submit(new("sig", BuildPriority::Interactive))
        .await
        .unwrap();
    let futures = pump(&h).await;
    let handles: Vec<_> = futures.into_iter().map(tokio::spawn).collect();
    h.runner.finish("exit", BuildOutcome::Exited(2));
    h.runner.finish("sig", BuildOutcome::Signalled(9));
    for handle in handles {
        handle.await.unwrap().unwrap();
    }
    let exit = h.builds.get(exit.id).await.unwrap();
    assert_eq!((exit.state, exit.exit_code), (BuildState::Failed, Some(2)));
    let sig = h.builds.get(sig.id).await.unwrap();
    assert_eq!(sig.state, BuildState::Failed);
    assert_eq!(sig.reason.as_deref(), Some("killed by signal 9"));

    h.runner
        .fail_next_start(PortError::internal("cannot start sh"));
    let broken = h
        .builds
        .submit(new("broken", BuildPriority::Interactive))
        .await
        .unwrap();
    let next = h
        .builds
        .submit(new("next", BuildPriority::Interactive))
        .await
        .unwrap();
    // A start failure stops this round (controller ruling 2); the next pump carries on.
    let Pumped { started, error } = h.builds.pump().await;
    assert!(started.is_empty());
    assert_eq!(error.unwrap().to_string(), "cannot start sh");
    let broken = h.builds.get(broken.id).await.unwrap();
    assert_eq!(broken.state, BuildState::Failed);
    assert_eq!(broken.reason.as_deref(), Some("cannot start sh"));
    assert_eq!(broken.started_at, None);
    assert!(broken.finished_at.is_some());
    assert_eq!(
        h.builds.get(next.id).await.unwrap().state,
        BuildState::Queued
    );
    assert_eq!(pump(&h).await.len(), 1);
    assert_eq!(
        h.builds.get(next.id).await.unwrap().state,
        BuildState::Running
    );
}

#[tokio::test]
async fn a_failure_mid_pump_keeps_the_builds_already_started() {
    let h = harness(4);
    h.event_store.fail_started.store(2, Ordering::SeqCst);
    let a = h
        .builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    let b = h
        .builds
        .submit(new("b", BuildPriority::Interactive))
        .await
        .unwrap();
    let c = h
        .builds
        .submit(new("c", BuildPriority::Interactive))
        .await
        .unwrap();

    let Pumped { started, error } = h.builds.pump().await;
    assert!(error.is_some(), "the failed emit is reported");
    assert_eq!(
        started.len(),
        2,
        "a's future, and b's so b's stop is awaited"
    );
    assert_eq!(h.runner.started(), vec!["a", "b"]);
    assert_eq!(
        h.builds.get(c.id).await.unwrap().state,
        BuildState::Queued,
        "admission stopped for this round"
    );
    let b_now = h.builds.get(b.id).await.unwrap();
    assert_eq!(b_now.state, BuildState::Failed);
    assert!(b_now.reason.unwrap().contains("event log is full"));

    let handles: Vec<_> = started.into_iter().map(tokio::spawn).collect();
    h.runner.finish("a", BuildOutcome::Exited(0));
    for handle in handles {
        handle.await.unwrap().unwrap();
    }
    assert_eq!(
        h.builds.get(a.id).await.unwrap().state,
        BuildState::Succeeded
    );
    assert_eq!(
        h.builds.get(b.id).await.unwrap().state,
        BuildState::Failed,
        "b stays failed after its cancelled run ends"
    );
    assert_eq!(h.builds.running_count().await, 0, "no slot leaked");
    assert_eq!(pump(&h).await.len(), 1, "c runs next round");
}

#[tokio::test]
async fn cancel_queued_running_and_finished() {
    let h = harness(1);
    let a = h
        .builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    let b = h
        .builds
        .submit(new("b", BuildPriority::Interactive))
        .await
        .unwrap();
    let running = pump(&h).await;

    let b = h
        .builds
        .cancel(b.id, "cancelled by octocat".into())
        .await
        .unwrap();
    assert_eq!(b.state, BuildState::Cancelled);
    assert_eq!(b.reason.as_deref(), Some("cancelled by octocat"));
    assert!(b.finished_at.is_some());

    let task = tokio::spawn(running.into_iter().next().unwrap());
    let pending = h.builds.cancel(a.id, "interrupted".into()).await.unwrap();
    assert_eq!(
        pending.state,
        BuildState::Running,
        "the runner records the end"
    );
    task.await.unwrap().unwrap();
    let a = h.builds.get(a.id).await.unwrap();
    assert_eq!(a.state, BuildState::Cancelled);
    assert_eq!(a.reason.as_deref(), Some("interrupted"));
    assert_eq!(h.builds.running_count().await, 0);

    assert!(matches!(
        h.builds.cancel(a.id, "again".into()).await.unwrap_err(),
        CoreError::InvalidTransition { .. }
    ));
    assert_eq!(
        kinds(&h)[2..],
        [
            EventKind::BuildStarted,
            EventKind::BuildCancelled,
            EventKind::BuildCancelled
        ]
    );
}

#[tokio::test]
async fn recover_stops_a_remote_build_on_its_host_and_locally() {
    let r = remote_harness(1, &[("a", 1, false), ("b", 1, false)]);
    let mut on_a = build_job(1, "remote", "2026-11-26T11:00:00Z");
    on_a.state = BuildState::Running;
    on_a.target = BuildTarget::Remote { host: "a".into() };
    // Fell back to a local run: nothing on `b`.
    let mut fell_back = build_job(2, "fell back", "2026-11-26T11:00:01Z");
    fell_back.state = BuildState::Running;
    fell_back.target = BuildTarget::Remote { host: "b".into() };
    fell_back.fallback = Some("b unreachable".into());
    for job in [&on_a, &fell_back] {
        r.h.store.insert_build(job).await.unwrap();
    }
    let recovered = r.h.builds.recover().await.unwrap();
    assert_eq!(recovered.cancelled.len(), 2);
    assert_eq!(r.host("a").inner.reaped(), vec![on_a.log.clone()]);
    assert_eq!(r.host("b").inner.reaped(), Vec::<PathBuf>::new());
    // The local `ssh` (or the fallback build) is the local runner's.
    let mut local = r.h.runner.reaped();
    local.sort();
    assert_eq!(local, vec![on_a.log.clone(), fell_back.log.clone()]);
    assert_eq!(recovered.stopped, 3);
}

#[tokio::test]
async fn recover_cancels_leftover_builds() {
    let h = harness(1);
    let mut running = build_job(1, "was running", "2026-11-26T11:00:00Z");
    running.state = BuildState::Running;
    let queued = build_job(2, "was queued", "2026-11-26T11:00:01Z");
    let mut done = build_job(3, "was done", "2026-11-26T11:00:02Z");
    done.state = BuildState::Succeeded;
    for job in [&running, &queued, &done] {
        h.store.insert_build(job).await.unwrap();
    }
    let recovered = h.builds.recover().await.unwrap();
    assert_eq!(recovered.cancelled, vec![queued.id, running.id]);
    // Only the running build had processes to stop.
    assert_eq!(recovered.stopped, 1);
    assert_eq!(h.runner.reaped(), vec![running.log.clone()]);
    for id in [running.id, queued.id] {
        let job = h.builds.get(id).await.unwrap();
        assert_eq!(job.state, BuildState::Cancelled);
        assert_eq!(job.reason.as_deref(), Some("daemon restarted"));
        assert!(job.finished_at.is_some());
    }
    assert_eq!(
        h.builds.get(done.id).await.unwrap().state,
        BuildState::Succeeded
    );
    assert!(pump(&h).await.is_empty(), "nothing is restarted");
    assert_eq!(h.runner.started(), Vec::<String>::new());
    assert_eq!(
        h.builds
            .list(&[BuildState::Queued, BuildState::Running], 100)
            .await
            .unwrap(),
        vec![]
    );
    assert_eq!(
        kinds(&h),
        vec![EventKind::BuildCancelled, EventKind::BuildCancelled]
    );
}

#[tokio::test]
async fn shutdown_cancels_queued_then_running_on_request() {
    let h = harness(1);
    let a = h
        .builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    let b = h
        .builds
        .submit(new("b", BuildPriority::Interactive))
        .await
        .unwrap();
    let task = tokio::spawn(pump(&h).await.into_iter().next().unwrap());
    h.builds.shutdown().await.unwrap();
    let b = h.builds.get(b.id).await.unwrap();
    assert_eq!(b.state, BuildState::Cancelled);
    assert_eq!(b.reason.as_deref(), Some("daemon stopped"));
    assert_eq!(
        h.builds.get(a.id).await.unwrap().state,
        BuildState::Running,
        "shutdown leaves running builds alone"
    );
    assert_eq!(h.builds.running_count().await, 1);

    assert_eq!(
        h.builds
            .cancel_running("daemon stopped".into())
            .await
            .unwrap(),
        1
    );
    task.await.unwrap().unwrap();
    let a = h.builds.get(a.id).await.unwrap();
    assert_eq!(a.state, BuildState::Cancelled);
    assert_eq!(a.reason.as_deref(), Some("daemon stopped"));
    assert_eq!(h.builds.running_count().await, 0);
    assert_eq!(h.builds.cancel_running("again".into()).await.unwrap(), 0);
}

#[tokio::test]
async fn after_shutdown_nothing_new_starts_but_running_builds_finish() {
    let h = harness(1);
    let a = h
        .builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    let running = pump(&h).await;
    h.builds.shutdown().await.unwrap();

    let err = h
        .builds
        .submit(new("late", BuildPriority::Interactive))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, CoreError::Port(p) if p.kind == PortErrorKind::Unavailable),
        "{err:?}"
    );
    assert_eq!(h.builds.queued_count().await.unwrap(), 0);

    // A row queued behind the service's back (e.g. by a racing writer) is not started either.
    h.store
        .insert_build(&build_job(99, "sneaky", "2026-11-26T11:00:00Z"))
        .await
        .unwrap();
    let Pumped { started, error } = h.builds.pump().await;
    assert!(started.is_empty());
    assert_eq!(error, None);

    let task = tokio::spawn(running.into_iter().next().unwrap());
    h.runner.finish("a", BuildOutcome::Exited(0));
    task.await.unwrap().unwrap();
    assert_eq!(
        h.builds.get(a.id).await.unwrap().state,
        BuildState::Succeeded
    );
    assert_eq!(h.runner.started(), vec!["a"]);
}

#[tokio::test]
async fn resolve_by_prefix_and_reject_empty_commands() {
    let h = harness(1);
    let a = h
        .builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    let full = a.id.to_string();
    assert_eq!(h.builds.resolve(&full).await.unwrap().id, a.id);
    // SeqIds ids differ only in the last digit; while `a` is the only build, a prefix is unique.
    assert_eq!(
        h.builds.resolve(&full[..full.len() - 1]).await.unwrap().id,
        a.id
    );
    h.builds
        .submit(new("b", BuildPriority::Interactive))
        .await
        .unwrap();
    assert!(matches!(
        h.builds.resolve(&full[..8]).await.unwrap_err(),
        CoreError::Invalid { .. }
    ));
    assert!(matches!(
        h.builds.resolve("abc").await.unwrap_err(),
        CoreError::Invalid { .. }
    ));
    assert!(matches!(
        h.builds.resolve("ffffffff").await.unwrap_err(),
        CoreError::NotFound { .. }
    ));
    assert!(matches!(
        h.builds
            .submit(new("   ", BuildPriority::Interactive))
            .await
            .unwrap_err(),
        CoreError::Invalid { .. }
    ));
}

#[tokio::test]
async fn resolve_by_suffix_when_prefixes_collide() {
    // Like UUIDv7 ids made in the same minute, SeqIds ids share their leading characters.
    let h = harness(1);
    let mut jobs = Vec::new();
    for c in ["a", "b", "c"] {
        jobs.push(
            h.builds
                .submit(new(c, BuildPriority::Interactive))
                .await
                .unwrap(),
        );
    }
    let ids: Vec<String> = jobs.iter().map(|j| j.id.to_string()).collect();
    assert!(ids.iter().all(|id| id[..8] == ids[0][..8]));
    for job in &jobs {
        let id = job.id.to_string();
        let short = &id[id.len() - 8..];
        assert_eq!(h.builds.resolve(short).await.unwrap().id, job.id, "{short}");
    }
    // Every id ends in "0000000x", so a 4-char suffix of zeros matches all three.
    assert!(matches!(
        h.builds.resolve("0000").await.unwrap_err(),
        CoreError::Invalid { .. }
    ));
}

#[tokio::test]
async fn an_outcome_that_cannot_be_recorded_marks_the_build_failed() {
    let h = harness(1);
    let a = h
        .builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    let task = tokio::spawn(pump(&h).await.into_iter().next().unwrap());
    h.store.fail_writes(&[BuildState::Succeeded]);
    h.runner.finish("a", BuildOutcome::Exited(0));
    task.await.unwrap().unwrap();
    let a = h.builds.get(a.id).await.unwrap();
    assert_eq!(a.state, BuildState::Failed);
    assert_eq!(
        a.reason.as_deref(),
        Some("could not record outcome: disk is full")
    );
    assert_eq!(h.builds.running_count().await, 0);
    assert_eq!(kinds(&h).last(), Some(&EventKind::BuildFailed));
}

#[tokio::test]
async fn when_no_outcome_can_be_recorded_the_future_reports_it() {
    let h = harness(1);
    let a = h
        .builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    let task = tokio::spawn(pump(&h).await.into_iter().next().unwrap());
    h.store
        .fail_writes(&[BuildState::Succeeded, BuildState::Failed]);
    h.runner.finish("a", BuildOutcome::Exited(0));
    let err = task.await.unwrap().unwrap_err();
    assert_eq!(err.to_string(), "disk is full");
    assert_eq!(h.builds.get(a.id).await.unwrap().state, BuildState::Running);
    assert_eq!(h.builds.running_count().await, 0, "the slot is freed");
}

#[tokio::test]
async fn a_build_whose_start_was_never_recorded_is_not_started_again() {
    let h = harness(1);
    let a = h
        .builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    // The `running` write fails, and so does marking the build failed.
    h.store
        .fail_writes(&[BuildState::Running, BuildState::Failed]);
    let Pumped { started, error } = h.builds.pump().await;
    assert!(error.is_some());
    assert_eq!(
        h.builds.wait_reason(),
        None,
        "no stale reason after an error"
    );
    assert_eq!(h.builds.get(a.id).await.unwrap().state, BuildState::Queued);
    for future in started {
        // The build was stopped; its future records the row as failed.
        tokio::spawn(future).await.unwrap().unwrap();
    }
    let a = h.builds.get(a.id).await.unwrap();
    assert_eq!(a.state, BuildState::Failed);
    assert!(a.reason.unwrap().contains("start was not recorded"));
    assert!(pump(&h).await.is_empty(), "never started twice");
    assert_eq!(h.runner.started(), vec!["a"]);
}

#[tokio::test]
async fn wait_reason_says_the_daemon_is_stopping() {
    let h = harness(1);
    h.builds
        .submit(new("a", BuildPriority::Interactive))
        .await
        .unwrap();
    h.builds
        .submit(new("b", BuildPriority::Interactive))
        .await
        .unwrap();
    let _running = pump(&h).await;
    assert_eq!(
        h.builds.wait_reason().as_deref(),
        Some("all 1 build slots are busy")
    );
    h.builds.shutdown().await.unwrap();
    assert_eq!(
        h.builds.wait_reason().as_deref(),
        Some("the daemon is stopping")
    );
    assert!(pump(&h).await.is_empty());
    assert_eq!(
        h.builds.wait_reason().as_deref(),
        Some("the daemon is stopping")
    );
}

#[tokio::test]
async fn remote_builds_stage_the_source_and_keep_their_cwd() {
    let r = remote_harness(1, &[("buildbox", 1, false)]);
    let job =
        r.h.builds
            .submit(remote("make r", "buildbox", BuildPriority::Interactive))
            .await
            .unwrap();
    assert_eq!(job.target.to_string(), "remote:buildbox");
    let running = pump(&r.h).await;
    assert_eq!(running.len(), 1);
    assert!(r.h.runner.started().is_empty(), "nothing ran locally");
    let stages = r.host("buildbox").stages();
    assert_eq!(stages.len(), 1);
    assert_eq!(stages[0].job, job.id);
    assert_eq!(stages[0].project, "widget");
    assert_eq!(stages[0].source_root, PathBuf::from("/src/widget"));
    assert_eq!(stages[0].rel_cwd, PathBuf::from("app"));
    assert_eq!(stages[0].log, job.log);
    let started = r.h.builds.get(job.id).await.unwrap();
    assert_eq!(started.state, BuildState::Running);
    assert_eq!(
        started.remote_source,
        Some(format!("/remote/widget/{}/source", job.id))
    );

    let task = tokio::spawn(running.into_iter().next().unwrap());
    r.host("buildbox")
        .inner
        .finish("make r", BuildOutcome::Exited(0));
    task.await.unwrap().unwrap();
    assert_eq!(
        r.h.builds.get(job.id).await.unwrap().state,
        BuildState::Succeeded
    );
}

#[tokio::test]
async fn a_remote_build_needs_a_known_host_and_a_stage() {
    let r = remote_harness(1, &[("buildbox", 1, false)]);
    let err =
        r.h.builds
            .submit(remote("make x", "elsewhere", BuildPriority::Interactive))
            .await
            .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    let mut no_stage = remote("make y", "buildbox", BuildPriority::Interactive);
    no_stage.stage = None;
    let err = r.h.builds.submit(no_stage).await.unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    let mut outside = remote("make z", "buildbox", BuildPriority::Interactive);
    outside.cwd = PathBuf::from("/elsewhere");
    let err = r.h.builds.submit(outside).await.unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");
    assert_eq!(r.h.builds.queued_count().await.unwrap(), 0);
}

#[tokio::test]
async fn hosts_and_local_have_independent_slots() {
    let r = remote_harness(1, &[("a", 1, false), ("b", 2, false)]);
    let b = &r.h.builds;
    for (cmd, host) in [
        ("a1", "a"),
        ("a2", "a"),
        ("b1", "b"),
        ("b2", "b"),
        ("b3", "b"),
    ] {
        b.submit(remote(cmd, host, BuildPriority::Interactive))
            .await
            .unwrap();
    }
    b.submit(new("l1", BuildPriority::Interactive))
        .await
        .unwrap();
    b.submit(new("l2", BuildPriority::Interactive))
        .await
        .unwrap();

    let running = pump(&r.h).await;
    assert_eq!(
        running.len(),
        4,
        "a1, b1, b2 and l1 start; a2, b3 and l2 wait"
    );
    assert_eq!(r.host("a").inner.started(), vec!["a1"]);
    assert_eq!(r.host("b").inner.started(), vec!["b1", "b2"]);
    assert_eq!(r.h.runner.started(), vec!["l1"]);
    let reason = b.wait_reason().unwrap();
    for part in [
        "all 1 build slots are busy",
        "a: all 1 slots are busy",
        "b: all 2 slots are busy",
    ] {
        assert!(reason.contains(part), "{reason:?} lacks {part:?}");
    }
    let counts = b.host_counts().await.unwrap();
    assert_eq!(
        counts,
        vec![("a".to_string(), 1, 1), ("b".to_string(), 2, 1),]
    );

    // Freeing a slot on `b` starts only `b3`.
    let tasks: Vec<_> = running.into_iter().map(tokio::spawn).collect();
    r.host("b").inner.finish("b1", BuildOutcome::Exited(0));
    let more = loop {
        let more = pump(&r.h).await;
        if !more.is_empty() {
            break more;
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(more.len(), 1);
    assert_eq!(r.host("b").inner.started(), vec!["b1", "b2", "b3"]);
    assert_eq!(r.host("a").inner.started(), vec!["a1"]);
    drop(tasks);
}

#[tokio::test]
async fn a_host_queue_is_fifo_within_priority() {
    let r = remote_harness(1, &[("a", 1, false)]);
    let b = &r.h.builds;
    b.submit(remote("first", "a", BuildPriority::Background))
        .await
        .unwrap();
    b.submit(remote("urgent", "a", BuildPriority::Interactive))
        .await
        .unwrap();
    b.submit(remote("second", "a", BuildPriority::Interactive))
        .await
        .unwrap();
    let running = pump(&r.h).await;
    assert_eq!(r.host("a").inner.started(), vec!["urgent"]);
    let task = tokio::spawn(running.into_iter().next().unwrap());
    r.host("a").inner.finish("urgent", BuildOutcome::Exited(0));
    task.await.unwrap().unwrap();
    let running = pump(&r.h).await;
    assert_eq!(r.host("a").inner.started(), vec!["urgent", "second"]);
    drop(running);
}

#[tokio::test]
async fn a_failed_remote_start_falls_back_once_when_allowed() {
    let r = remote_harness(1, &[("a", 1, true)]);
    let b = &r.h.builds;
    let job = b
        .submit(remote("make f", "a", BuildPriority::Interactive))
        .await
        .unwrap();
    r.host("a").inner.fail_next_start(PortError::new(
        PortErrorKind::Unavailable,
        "ssh: connect to host a: refused",
    ));
    let running = pump(&r.h).await;
    assert_eq!(running.len(), 1);
    assert_eq!(r.h.runner.started(), vec!["make f"], "it ran locally");
    let got = b.get(job.id).await.unwrap();
    assert_eq!(got.state, BuildState::Running);
    assert_eq!(
        got.target.to_string(),
        "remote:a",
        "the target never changes"
    );
    assert_eq!(got.ran_on(), BuildTarget::Local);
    let warning = got.fallback.unwrap();
    assert!(
        warning.contains("ssh: connect to host a: refused"),
        "{warning}"
    );
    assert_eq!(got.remote_source, None);

    // Its outcome is the local outcome; nothing retries it remotely.
    let task = tokio::spawn(running.into_iter().next().unwrap());
    r.h.runner.finish("make f", BuildOutcome::Exited(2));
    task.await.unwrap().unwrap();
    assert_eq!(b.get(job.id).await.unwrap().state, BuildState::Failed);
    assert!(pump(&r.h).await.is_empty());
    assert_eq!(r.host("a").inner.started(), Vec::<String>::new());
}

#[tokio::test]
async fn a_failed_remote_start_fails_the_build_without_fallback() {
    let r = remote_harness(1, &[("a", 1, false), ("b", 1, false)]);
    let b = &r.h.builds;
    let ja = b
        .submit(remote("on a", "a", BuildPriority::Interactive))
        .await
        .unwrap();
    b.submit(remote("on b", "b", BuildPriority::Interactive))
        .await
        .unwrap();
    r.host("a")
        .inner
        .fail_next_start(PortError::new(PortErrorKind::Unavailable, "rsync failed"));
    let running = pump(&r.h).await;
    assert_eq!(running.len(), 1, "the other host still starts");
    assert_eq!(r.host("b").inner.started(), vec!["on b"]);
    assert!(r.h.runner.started().is_empty(), "no fallback");
    let failed = b.get(ja.id).await.unwrap();
    assert_eq!(failed.state, BuildState::Failed);
    assert!(failed.reason.unwrap().contains("rsync failed"));
    assert_eq!(failed.fallback, None);
}

#[tokio::test]
async fn a_remote_command_that_exits_or_is_cancelled_never_falls_back() {
    let r = remote_harness(1, &[("a", 2, true)]);
    let b = &r.h.builds;
    let exits = b
        .submit(remote("exits", "a", BuildPriority::Interactive))
        .await
        .unwrap();
    let cancelled = b
        .submit(remote("cancelled", "a", BuildPriority::Interactive))
        .await
        .unwrap();
    let tasks: Vec<_> = pump(&r.h).await.into_iter().map(tokio::spawn).collect();
    r.host("a").inner.finish("exits", BuildOutcome::Exited(1));
    b.cancel(cancelled.id, "interrupted".into()).await.unwrap();
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    assert!(pump(&r.h).await.is_empty());
    assert_eq!(r.h.runner.started(), Vec::<String>::new());
    let e = b.get(exits.id).await.unwrap();
    let c = b.get(cancelled.id).await.unwrap();
    assert_eq!((e.state, e.fallback), (BuildState::Failed, None));
    assert_eq!((c.state, c.fallback), (BuildState::Cancelled, None));
}

#[tokio::test]
async fn fetch_needs_a_successful_remote_build() {
    let r = remote_harness(1, &[("a", 2, true)]);
    let b = &r.h.builds;
    let ok = b
        .submit(remote("ok", "a", BuildPriority::Interactive))
        .await
        .unwrap();
    let bad = b
        .submit(remote("bad", "a", BuildPriority::Interactive))
        .await
        .unwrap();
    let local = b
        .submit(new("local", BuildPriority::Interactive))
        .await
        .unwrap();
    let tasks: Vec<_> = pump(&r.h).await.into_iter().map(tokio::spawn).collect();

    // Still running.
    let err = b
        .fetch(ok.id, Path::new("/out"), &["dist".into()])
        .await
        .unwrap_err();
    assert!(matches!(err, CoreError::Invalid { .. }), "{err:?}");

    r.host("a").inner.finish("ok", BuildOutcome::Exited(0));
    r.host("a").inner.finish("bad", BuildOutcome::Exited(1));
    r.h.runner.finish("local", BuildOutcome::Exited(0));
    for t in tasks {
        t.await.unwrap().unwrap();
    }

    let (job, paths) = b
        .fetch(
            ok.id,
            Path::new("/out"),
            &["dist/app".into(), "./README".into()],
        )
        .await
        .unwrap();
    assert_eq!(job.id, ok.id);
    assert_eq!(
        paths,
        vec![PathBuf::from("dist/app"), PathBuf::from("README")]
    );
    assert_eq!(
        r.host("a").fetches(),
        vec![(
            format!("/remote/widget/{}/source", ok.id),
            PathBuf::from("/out"),
            paths
        )]
    );

    for (id, dest, paths) in [
        (bad.id, "/out", vec!["dist".to_string()]),
        (local.id, "/out", vec!["dist".to_string()]),
        (ok.id, "relative", vec!["dist".to_string()]),
        (ok.id, "/out", vec![]),
        (ok.id, "/out", vec!["../etc".to_string()]),
    ] {
        let err = b.fetch(id, Path::new(dest), &paths).await.unwrap_err();
        assert!(
            matches!(err, CoreError::Invalid { .. }),
            "{dest} {paths:?}: {err:?}"
        );
    }
    assert_eq!(
        r.host("a").fetches().len(),
        1,
        "refused fetches never reach the host"
    );
}

#[tokio::test]
async fn staging_a_remote_build_does_not_hold_up_the_service() {
    let r = remote_harness(1, &[("big", 1, false)]);
    let staging =
        r.h.builds
            .submit(remote("make r", "big", BuildPriority::Interactive))
            .await
            .unwrap();
    let release = r.host("big").hold_next_start();
    let mut first = r.h.builds.pump().boxed();
    assert!((&mut first).now_or_never().is_none(), "still staging");

    let local =
        r.h.builds
            .submit(new("make l", BuildPriority::Interactive))
            .now_or_never()
            .expect("submit blocked behind staging")
            .unwrap();
    let other = pump(&r.h)
        .now_or_never()
        .expect("pump blocked behind staging");
    assert_eq!(other.len(), 1);
    assert_eq!(r.h.runner.started(), vec!["make l"]);
    assert_eq!(
        r.h.builds
            .running_count()
            .now_or_never()
            .expect("status blocked behind staging"),
        2
    );
    assert_eq!(
        r.h.builds.host_counts().await.unwrap(),
        vec![("big".to_string(), 1, 0)]
    );

    release.send(()).unwrap();
    assert_eq!(first.await.started.len(), 1);
    assert_eq!(r.host("big").stages().len(), 1);
    let states = [staging.id, local.id];
    for id in states {
        assert_eq!(r.h.builds.get(id).await.unwrap().state, BuildState::Running);
    }
}

#[tokio::test]
async fn a_build_cancelled_or_shut_down_while_staging_is_stopped_once_started() {
    for shutdown in [false, true] {
        let r = remote_harness(1, &[("big", 1, false)]);
        let job =
            r.h.builds
                .submit(remote("make r", "big", BuildPriority::Interactive))
                .await
                .unwrap();
        let release = r.host("big").hold_next_start();
        let mut first = r.h.builds.pump().boxed();
        assert!((&mut first).now_or_never().is_none(), "still staging");
        if shutdown {
            r.h.builds
                .shutdown()
                .now_or_never()
                .expect("shutdown blocked")
                .unwrap();
        } else {
            r.h.builds
                .cancel(job.id, "changed my mind".into())
                .now_or_never()
                .expect("cancel blocked")
                .unwrap();
        }
        release.send(()).unwrap();
        for done in first.await.started {
            done.await.unwrap();
        }
        assert_eq!(r.host("big").inner.cancelled(), vec!["make r"]);
        assert_eq!(
            r.h.builds.get(job.id).await.unwrap().state,
            BuildState::Cancelled
        );
        assert_eq!(r.h.builds.running_count().await, 0);
    }
}

#[tokio::test]
async fn recover_retries_a_kill_that_never_reached_its_host() {
    let r = remote_harness(1, &[("big", 1, false)]);
    let job =
        r.h.builds
            .submit(remote("make r", "big", BuildPriority::Interactive))
            .await
            .unwrap();
    let mut started = pump(&r.h).await;
    r.h.builds
        .cancel_running("daemon stopped".into())
        .await
        .unwrap();
    started.remove(0).await.unwrap();

    r.h.builds.recover().await.unwrap();
    assert_eq!(r.host("big").inner.reaped(), vec![job.log]);
}
