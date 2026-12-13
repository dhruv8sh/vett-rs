//! The bridge to the daemon. `vett-client` runs on tokio; egui repaints on its own thread. A
//! tokio runtime runs on background threads and every reply comes back as a [`Msg`] on a
//! channel, waking the UI with a repaint.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use anyhow::Context as _;
use eframe::egui;
use futures::StreamExt as _;
use vett_api::{
    EventDto, HealthDto, ProjectDto, ReviewDraftDto, ReviewDto, ReviewListParams, TaskDto,
    TaskQuery, routes,
};
use vett_client::{Autostart, Client, Since};
use vett_paths::Paths;

/// What one refresh fetches.
pub struct Snapshot {
    pub health: HealthDto,
    pub projects: Vec<ProjectDto>,
    pub tasks: Vec<TaskDto>,
    pub reviews: Vec<ReviewDto>,
}

pub enum Msg {
    Snapshot(anyhow::Result<Snapshot>),
    Event(EventDto),
    /// A review action ended: the review's id and what to tell the user.
    Done(String, anyhow::Result<String>),
}

pub struct Daemon {
    client: Client,
    rt: tokio::runtime::Runtime,
    tx: mpsc::Sender<Msg>,
    pub rx: mpsc::Receiver<Msg>,
    wake: egui::Context,
    pub socket: PathBuf,
}

impl Daemon {
    pub fn start(wake: egui::Context) -> anyhow::Result<Self> {
        let paths = Paths::resolve().map_err(|e| anyhow::anyhow!("{e}"))?;
        let socket = paths.socket();
        let mut client = Client::new(socket.clone());
        if let Some(program) = vett_binary() {
            client = client.with_autostart(Autostart {
                program,
                log_file: paths.daemon_log(),
                startup_error: paths.startup_error_file(),
                wait: Duration::from_secs(5),
            });
        }
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("vett-gui-io")
            .enable_all()
            .build()
            .context("cannot start the tokio runtime")?;
        let (tx, rx) = mpsc::channel();
        Ok(Self {
            client,
            rt,
            tx,
            rx,
            wake,
            socket,
        })
    }

    fn send(tx: &mpsc::Sender<Msg>, wake: &egui::Context, msg: Msg) -> bool {
        let ok = tx.send(msg).is_ok();
        wake.request_repaint();
        ok
    }

    /// Fetches health, projects and tasks; answers with [`Msg::Snapshot`].
    pub fn refresh(&self) {
        let (c, tx, wake) = (self.client.clone(), self.tx.clone(), self.wake.clone());
        self.rt.spawn(async move {
            let res = async {
                let health: HealthDto = c.get(routes::HEALTH).await.map_err(|e| fmt(&e))?;
                let projects: Vec<ProjectDto> =
                    c.get(routes::PROJECTS).await.map_err(|e| fmt(&e))?;
                let tasks: Vec<TaskDto> = c
                    .get_query(routes::TASKS, &TaskQuery { project: None })
                    .await
                    .map_err(|e| fmt(&e))?;
                let reviews = c
                    .reviews(&ReviewListParams {
                        limit: 200,
                        ..Default::default()
                    })
                    .await
                    .map_err(|e| fmt(&e))?;
                anyhow::Ok(Snapshot {
                    health,
                    projects,
                    tasks,
                    reviews,
                })
            }
            .await;
            Self::send(&tx, &wake, Msg::Snapshot(res));
        });
    }

    /// Posts review `id` to GitHub, refused by the daemon unless its draft is still
    /// `shown`, the one the user saw.
    pub fn post_review(&self, id: String, shown: ReviewDraftDto) {
        let (c, tx, wake) = (self.client.clone(), self.tx.clone(), self.wake.clone());
        self.rt.spawn(async move {
            let res = c
                .post_review_expecting(&id, false, Some(&shown))
                .await
                .map(|r| format!("posted review of {}#{}", r.repo, r.number))
                .map_err(|e| fmt(&e));
            Self::send(&tx, &wake, Msg::Done(id, res));
        });
    }

    /// Cancels a queued review, stops a running one, or discards a drafted one.
    pub fn cancel_review(&self, id: String) {
        let (c, tx, wake) = (self.client.clone(), self.tx.clone(), self.wake.clone());
        self.rt.spawn(async move {
            let res = c
                .cancel_review(&id, Some("cancelled from vett-gui"))
                .await
                .map(|r| format!("{} review of {}#{}", r.state, r.repo, r.number))
                .map_err(|e| fmt(&e));
            Self::send(&tx, &wake, Msg::Done(id, res));
        });
    }

    /// Streams daemon events as [`Msg::Event`], reopening the stream whenever it ends.
    pub fn watch_events(&self) {
        let (c, tx, wake) = (self.client.clone(), self.tx.clone(), self.wake.clone());
        self.rt.spawn(async move {
            let mut after = None;
            loop {
                let since = after.map_or(Since::Now, Since::After);
                if let Ok(mut stream) = c.events(since).await {
                    while let Some(Ok(ev)) = stream.next().await {
                        after = Some(ev.seq);
                        if !Self::send(&tx, &wake, Msg::Event(ev)) {
                            return;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
    }
}

fn fmt(e: &vett_client::ClientError) -> anyhow::Error {
    let b = e.body();
    match b.hint {
        Some(h) => anyhow::anyhow!("{} ({h})", b.message),
        None => anyhow::anyhow!("{}", b.message),
    }
}

/// The `vett` binary beside this one, which can start the daemon.
fn vett_binary() -> Option<PathBuf> {
    let p = std::env::current_exe().ok()?.with_file_name("vett");
    p.is_file().then_some(p)
}
