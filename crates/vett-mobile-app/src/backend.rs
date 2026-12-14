//! Where the app's data comes from: canned demo data, or a vett daemon.
//!
//! The daemon backend runs `vett-client` on a small tokio runtime and hands
//! replies back as [`Msg`]s over a channel, waking egui to repaint. Today it
//! talks to the local socket (desktop preview); the paired-device transport
//! from the remote-access spec plugs in at [`Client`] later.

use std::sync::mpsc;

use eframe::egui;
use futures::StreamExt;
use vett_api::{
    BuildDto, BuildListParams, BuildLogDto, BuildLogParams, CancelBuildReq, ForgeMetaParams,
    LaunchHow, ListParams, ProjectDto, ReviewListParams, ReviewPrRef, ScopeParams, SessionDto,
    SetPriorityReq, SetTaskStatusReq, StartReviewsRequest, StatusDto, TaskDto, TaskQuery,
    TaskStartReq, TaskStartedDto, routes,
};
use vett_client::{Client, Since};
use vett_mobile::{Action, Effect, Loaded, LogSource, Msg, Resource};

use crate::demo;

pub enum Backend {
    Demo,
    Daemon(Box<Daemon>),
}

impl Backend {
    /// Starts the effect; replies arrive later through [`Backend::poll`]
    /// (demo replies are returned at once).
    pub fn run(&self, effect: Effect) -> Option<Msg> {
        match self {
            Self::Demo => match effect {
                Effect::Fetch(resource) => Some(Msg::Loaded(demo::load(&resource))),
                Effect::Act(action) => Some(Msg::Done(Ok(format!(
                    "{} (demo: nothing changed)",
                    done_text(&action)
                )))),
                Effect::FetchBuildLog { id, offset, .. } => Some(demo::log_chunk(&id, offset)),
                Effect::Reconnect { .. } => Some(Msg::Connected),
                Effect::Exit => None,
            },
            Self::Daemon(daemon) => {
                daemon.run(effect);
                None
            }
        }
    }

    /// Replies that came in since the last frame.
    pub fn poll(&self) -> Vec<Msg> {
        match self {
            Self::Demo => Vec::new(),
            Self::Daemon(daemon) => daemon.rx.try_iter().collect(),
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Demo => "demo data",
            Self::Daemon(_) => "live",
        }
    }
}

pub struct Daemon {
    client: Client,
    rt: tokio::runtime::Runtime,
    /// The task holding the event stream; replaced on reconnect.
    watcher: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    wake: egui::Context,
}

impl Daemon {
    /// Connects in the background: the first reply is `Connected` or
    /// `Disconnected`. Then any daemon event asks for a refresh.
    pub fn start(client: Client, wake: egui::Context) -> std::io::Result<Self> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("vett-mobile-io")
            .enable_all()
            .build()?;
        let (tx, rx) = mpsc::channel();
        let daemon = Self {
            client,
            rt,
            watcher: std::sync::Mutex::new(None),
            tx,
            rx,
            wake,
        };
        daemon.watch(0);
        Ok(daemon)
    }

    /// Replaces the event-stream task with one that connects after `delay_ms`.
    fn watch(&self, delay_ms: u64) {
        let (c, tx, wake) = self.parts();
        let task = self.rt.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            send(&tx, &wake, Msg::Connecting);
            let mut events = match c.events(Since::Now).await {
                Ok(events) => events,
                Err(e) => return send(&tx, &wake, Msg::Disconnected(e.to_string())),
            };
            send(&tx, &wake, Msg::Connected);
            let mut inbox = vett_mobile::inbox::Inbox::default();
            while let Some(event) = events.next().await {
                match event {
                    Ok(event) => {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX));
                        for n in inbox.take(std::slice::from_ref(&event), now).fresh {
                            send(&tx, &wake, Msg::Notified(n));
                        }
                        if event.kind != vett_mobile::inbox::KIND {
                            send(&tx, &wake, Msg::Refresh);
                        }
                    }
                    Err(e) => return send(&tx, &wake, Msg::Disconnected(e.to_string())),
                }
            }
            send(
                &tx,
                &wake,
                Msg::Disconnected("the daemon closed the event stream".into()),
            );
        });
        let mut watcher = self
            .watcher
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(old) = watcher.replace(task) {
            old.abort();
        }
    }

    fn run(&self, effect: Effect) {
        if let Effect::Reconnect { delay_ms } = effect {
            return self.watch(delay_ms);
        }
        let (c, tx, wake) = self.parts();
        self.rt.spawn(async move {
            let reply = match effect {
                Effect::Fetch(resource) => fetch(&c, resource)
                    .await
                    .map_or_else(|e| Msg::Disconnected(e.to_string()), Msg::Loaded),
                // A refused action is not a lost connection: report it, stay connected.
                Effect::Act(action) => Msg::Done(
                    act(&c, &action)
                        .await
                        .map(|()| done_text(&action))
                        .map_err(|e| e.body().message),
                ),
                Effect::FetchBuildLog {
                    id,
                    source,
                    offset,
                    delay_ms,
                } => {
                    tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                    let params = BuildLogParams { offset, max: None };
                    let route = match source {
                        LogSource::Build => routes::build_log(&id),
                        LogSource::Session => routes::session_log(&id),
                    };
                    match c.get_query::<_, BuildLogDto>(&route, &params).await {
                        Ok(chunk) => Msg::LogChunk {
                            id,
                            data: chunk.data,
                            next_offset: chunk.next_offset,
                            finished: chunk.finished,
                        },
                        Err(e) => Msg::Disconnected(e.to_string()),
                    }
                }
                Effect::Reconnect { .. } | Effect::Exit => return,
            };
            send(&tx, &wake, reply);
        });
    }

    fn parts(&self) -> (Client, mpsc::Sender<Msg>, egui::Context) {
        (self.client.clone(), self.tx.clone(), self.wake.clone())
    }
}

/// What to tell the user once `action` worked.
fn done_text(action: &Action) -> String {
    match action {
        Action::PostReview { .. } => "Review posted".into(),
        Action::CancelReview { .. } => "Review cancelled".into(),
        Action::CancelBuild { .. } => "Build cancelled".into(),
        Action::RerunBuild { .. } => "Build queued again".into(),
        Action::SetTaskPriority { priority, .. } => format!("Priority set to {priority}"),
        Action::SetTaskStatus { status, .. } => format!("Marked {}", status.replace('_', " ")),
        Action::StartReview { number, .. } => format!("Review of #{number} queued"),
        Action::LaunchAgent {
            background: true, ..
        } => "Agent running in the background".into(),
        Action::LaunchAgent { .. } => "Agent session opened on your computer".into(),
    }
}

async fn act(c: &Client, action: &Action) -> Result<(), vett_client::ClientError> {
    const WHY: &str = "from the vett phone app";
    match action {
        Action::PostReview { id, shown } => {
            c.post_review_expecting(id, false, Some(shown)).await?;
        }
        Action::CancelReview { id } => {
            c.cancel_review(id, Some(WHY)).await?;
        }
        Action::CancelBuild { id } => {
            let req = CancelBuildReq {
                reason: Some(WHY.into()),
            };
            c.post::<_, BuildDto>(&routes::build_cancel(id), &req)
                .await?;
        }
        Action::RerunBuild { id } => {
            let old: BuildDto = c.get(&routes::build(id)).await?;
            let req = vett_api::SubmitBuildReq::again(&old, None);
            c.post::<_, BuildDto>(routes::BUILDS, &req).await?;
        }
        Action::SetTaskPriority { id, priority } => {
            let req = SetPriorityReq {
                priority: priority.clone(),
            };
            c.put::<_, TaskDto>(&routes::task_priority(id), &req)
                .await?;
        }
        Action::SetTaskStatus { id, status } => {
            let req = SetTaskStatusReq {
                status: status.clone(),
            };
            c.put::<_, TaskDto>(&routes::task_status(id), &req).await?;
        }
        Action::StartReview { repo, number } => {
            let req = StartReviewsRequest {
                prs: vec![ReviewPrRef {
                    project: repo.clone(),
                    number: *number,
                }],
                ..StartReviewsRequest::default()
            };
            c.start_reviews(&req).await?;
        }
        Action::LaunchAgent {
            task_id,
            prompt,
            background,
        } => {
            let req = TaskStartReq {
                prompt: prompt.clone(),
                how: if *background {
                    LaunchHow::Background
                } else {
                    LaunchHow::Window
                },
            };
            c.post::<_, TaskStartedDto>(&routes::task_launch(task_id), &req)
                .await?;
        }
    }
    Ok(())
}

async fn fetch(c: &Client, resource: Resource) -> Result<Loaded, vett_client::ClientError> {
    Ok(match resource {
        Resource::Status => Loaded::Status(Box::new(c.get::<StatusDto>(routes::STATUS).await?)),
        Resource::Projects => Loaded::Projects(c.get::<Vec<ProjectDto>>(routes::PROJECTS).await?),
        Resource::Tasks { project_id } => Loaded::Tasks(
            c.get_query::<_, Vec<TaskDto>>(
                routes::TASKS,
                &TaskQuery {
                    project: Some(project_id),
                },
            )
            .await?,
        ),
        Resource::Prs { repo } => Loaded::Prs(
            c.prs(&ListParams {
                projects: Some(repo),
                limit: 100,
                ..ListParams::default()
            })
            .await?
            .items,
        ),
        Resource::Reviews { repo } => Loaded::Reviews(
            c.reviews(&ReviewListParams {
                projects: Some(repo),
                limit: 100,
                ..ReviewListParams::default()
            })
            .await?,
        ),
        Resource::Builds { project_id } => Loaded::Builds(
            c.get_query::<_, Vec<BuildDto>>(
                routes::BUILDS,
                &BuildListParams {
                    all: true,
                    limit: 50,
                    project: Some(project_id),
                },
            )
            .await?,
        ),
        Resource::Milestones { repo } => Loaded::Milestones(
            c.milestones(&ForgeMetaParams {
                repo: Some(repo),
                ..ForgeMetaParams::default()
            })
            .await?
            .items,
        ),
        Resource::Worktrees { repo } => Loaded::Worktrees(
            c.worktree_map(&ScopeParams {
                projects: Some(repo),
                ..ScopeParams::default()
            })
            .await?
            .items,
        ),
        Resource::Settings { project_id } => {
            Loaded::Settings(Box::new(c.settings(Some(&project_id)).await?))
        }
        Resource::Sessions => Loaded::Sessions(c.get::<Vec<SessionDto>>(routes::SESSIONS).await?),
    })
}

fn send(tx: &mpsc::Sender<Msg>, wake: &egui::Context, msg: Msg) {
    let _ = tx.send(msg);
    wake.request_repaint();
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use axum::routing::get;
    use axum::{Json, Router};

    use super::*;

    const EVENT: &str = "id: 1\nevent: task.updated\ndata: {\"seq\":1,\"at\":\"t\",\"kind\":\"task.updated\",\"project\":null,\"payload\":{}}\n\n";

    fn project() -> ProjectDto {
        ProjectDto {
            id: "p1".into(),
            name: "vett-rs".into(),
            root: "/r".into(),
            repo: "o/vett-rs".into(),
            default_branch: "main".into(),
            registered_at: "t".into(),
        }
    }

    /// A fake daemon on a socket in a private temp dir, on its own runtime.
    fn fake_daemon(rt: &tokio::runtime::Runtime) -> (tempfile::TempDir, PathBuf) {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.path().join("d.sock");
        let app = Router::new()
            .route(routes::PROJECTS, get(|| async { Json(vec![project()]) }))
            .route(
                routes::EVENTS,
                get(|| async { ([("content-type", "text/event-stream")], EVENT) }),
            );
        let listener = rt
            .block_on(async { tokio::net::UnixListener::bind(&socket) })
            .unwrap();
        rt.spawn(async move { axum::serve(listener, app).await.unwrap() });
        (dir, socket)
    }

    /// Waits up to 5s for replies until `done` says enough arrived.
    fn collect(daemon: &Daemon, done: impl Fn(&[Msg]) -> bool) -> Vec<Msg> {
        let start = Instant::now();
        let mut got = Vec::new();
        while !done(&got) && start.elapsed() < Duration::from_secs(5) {
            if let Ok(msg) = daemon.rx.recv_timeout(Duration::from_millis(50)) {
                got.push(msg);
            }
        }
        got
    }

    #[test]
    fn connects_refreshes_on_events_and_fetches_projects() {
        let server = tokio::runtime::Runtime::new().unwrap();
        let (_dir, socket) = fake_daemon(&server);
        let daemon = Daemon::start(Client::new(socket), egui::Context::default()).unwrap();

        let got = collect(&daemon, |m| m.contains(&Msg::Refresh));
        assert_eq!(got[..2], [Msg::Connecting, Msg::Connected], "{got:?}");
        assert!(got.contains(&Msg::Refresh), "{got:?}");

        daemon.run(Effect::Fetch(Resource::Projects));
        let got = collect(&daemon, |m| {
            m.iter()
                .any(|m| matches!(m, Msg::Loaded(Loaded::Projects(_))))
        });
        assert!(
            got.contains(&Msg::Loaded(Loaded::Projects(vec![project()]))),
            "{got:?}"
        );
    }

    #[test]
    fn a_missing_daemon_reports_disconnected() {
        let dir = tempfile::tempdir().unwrap();
        let client = Client::new(dir.path().join("none.sock"));
        let daemon = Daemon::start(client, egui::Context::default()).unwrap();
        let got = collect(&daemon, |m| m.len() >= 2);
        assert!(
            matches!(got[..], [Msg::Connecting, Msg::Disconnected(_)]),
            "{got:?}"
        );
    }

    #[test]
    fn reconnect_finds_a_daemon_that_came_up_later() {
        let dir = tempfile::tempdir().unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let socket = dir.path().join("d.sock");
        let daemon = Daemon::start(Client::new(&socket), egui::Context::default()).unwrap();
        let got = collect(&daemon, |m| {
            m.iter().any(|m| matches!(m, Msg::Disconnected(_)))
        });
        assert!(
            got.iter().any(|m| matches!(m, Msg::Disconnected(_))),
            "{got:?}"
        );

        let server = tokio::runtime::Runtime::new().unwrap();
        let listener = server
            .block_on(async { tokio::net::UnixListener::bind(&socket) })
            .unwrap();
        let app = Router::new().route(
            routes::EVENTS,
            get(|| async { ([("content-type", "text/event-stream")], EVENT) }),
        );
        server.spawn(async move { axum::serve(listener, app).await.unwrap() });

        daemon.run(Effect::Reconnect { delay_ms: 10 });
        let got = collect(&daemon, |m| m.contains(&Msg::Connected));
        assert!(got.contains(&Msg::Connected), "{got:?}");
    }

    #[test]
    fn launching_and_reviewing_reach_the_daemons_routes() {
        use axum::routing::post;
        use std::sync::{Arc, Mutex};

        let seen: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
        let (a, b) = (seen.clone(), seen.clone());
        let started = serde_json::json!({"how": "background"});
        let app = Router::new()
            .route(
                routes::TASK_LAUNCH,
                post(
                    move |axum::extract::Path(key): axum::extract::Path<String>,
                          Json(body): Json<serde_json::Value>| {
                        let started = started.clone();
                        async move {
                            a.lock().unwrap().push((format!("launch {key}"), body));
                            Json(started)
                        }
                    },
                ),
            )
            .route(
                routes::REVIEWS_START,
                post(move |Json(body): Json<serde_json::Value>| async move {
                    b.lock().unwrap().push(("review".into(), body));
                    Json(Vec::<serde_json::Value>::new())
                }),
            )
            .route(
                routes::EVENTS,
                get(|| async { ([("content-type", "text/event-stream")], EVENT) }),
            );
        let server = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let socket = dir.path().join("d.sock");
        let listener = server
            .block_on(async { tokio::net::UnixListener::bind(&socket) })
            .unwrap();
        server.spawn(async move { axum::serve(listener, app).await.unwrap() });
        let daemon = Daemon::start(Client::new(&socket), egui::Context::default()).unwrap();

        let done = |m: &[Msg]| m.iter().any(|m| matches!(m, Msg::Done(_)));
        daemon.run(Effect::Act(Action::LaunchAgent {
            task_id: "t1".into(),
            prompt: "fix it".into(),
            background: true,
        }));
        let got = collect(&daemon, done);
        assert!(
            got.contains(&Msg::Done(Ok("Agent running in the background".into()))),
            "{got:?}"
        );
        daemon.run(Effect::Act(Action::StartReview {
            repo: "o/vett-rs".into(),
            number: 7,
        }));
        let got = collect(&daemon, done);
        assert!(
            got.contains(&Msg::Done(Ok("Review of #7 queued".into()))),
            "{got:?}"
        );

        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0, "launch t1");
        assert_eq!(
            seen[0].1,
            serde_json::json!({"prompt": "fix it", "how": "background"})
        );
        assert_eq!(seen[1].0, "review");
        assert_eq!(
            seen[1].1["prs"],
            serde_json::json!([{"project": "o/vett-rs", "number": 7}])
        );
    }
}
