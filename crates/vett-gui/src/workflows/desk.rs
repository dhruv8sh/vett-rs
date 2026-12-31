//! The daemon's side of the workflows view: asks on a thread of its own, so that the window
//! never waits, and tells what it hears, now and whenever a run or a task changes.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Duration;

use eframe::egui;
use futures::StreamExt;
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use vett_api::workflow::{
    GraphDto, NewRunReq, RUN_CHANGED, RunActionReq, RunProgressDto, RunState, RunsQuery,
    SaveWorkflowReq, SuggestReq, SuggestionDto, WorkflowDto, WorkflowOptionsDto, WorkflowRunDto,
};
use vett_api::{TaskDto, routes};
use vett_client::{Client, ClientError, Since};

/// How soon the daemon is asked again after it went away.
const AGAIN: Duration = Duration::from_secs(2);
/// Changes this close together are read once.
const TOGETHER: Duration = Duration::from_millis(150);
/// How often it is asked what steps are doing while some run.
const LOOK: Duration = Duration::from_secs(1);

/// What the view wants. All but the first four are answered by one [`Told::Done`] or
/// [`Told::Refused`].
#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    /// Everything shown, again.
    Refresh,
    /// What steps of this project, or of any for an empty name, can be given to.
    Options(String),
    /// An agent makes a workflow from a prompt, or improves one; [`Told::Suggested`] or [`Told::NotSuggested`].
    Suggest(SuggestReq),
    /// Stops that agent; nothing is told.
    StopSuggesting,
    /// Saves a new workflow, or the one with this id.
    Save(Option<String>, SaveWorkflowReq),
    Delete(String),
    /// A run of the task with this id.
    New(String, NewRunReq),
    Act(String, RunActionReq),
    /// Starts a draft, with this graph if it was changed.
    Approve {
        run: String,
        graph: Option<GraphDto>,
        cost_cap_usd: Option<f64>,
    },
}

/// What came of an [`Ask`].
#[derive(Debug, Clone, PartialEq)]
pub enum Done {
    Saved(WorkflowDto),
    Deleted(String),
    Run(Box<WorkflowRunDto>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    Workflows(Vec<WorkflowDto>),
    Runs(Vec<WorkflowRunDto>),
    Tasks(Vec<TaskDto>),
    Progress(Vec<RunProgressDto>),
    Options(String, WorkflowOptionsDto),
    /// Why the agents and profiles are not known.
    NoOptions(String),
    Suggested(SuggestionDto),
    NotSuggested(String),
    Done(Done),
    Refused(String),
    /// The daemon could not say what there is.
    Away(String),
}

/// The view's ends of the thread.
pub struct Desk {
    pub asks: UnboundedSender<Ask>,
    pub told: Receiver<Told>,
}

impl Desk {
    /// `client` should not start a daemon: this one asks for as long as the window is open.
    pub fn open(client: Client, wake: egui::Context) -> std::io::Result<Self> {
        let (asks, rx) = unbounded_channel();
        let (tx, told) = channel();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let thread = std::thread::Builder::new().name("vett-gui-workflows".into());
        thread.spawn(move || {
            let out = Out {
                client,
                tx,
                wake,
                runs: Arc::default(),
                tasks: Arc::default(),
                work: Arc::default(),
            };
            rt.block_on(serve(out, rx));
        })?;
        Ok(Self { asks, told })
    }
}

#[derive(Clone)]
struct Out {
    client: Client,
    tx: Sender<Told>,
    wake: egui::Context,
    /// The runs, or the tasks, are to be read again.
    runs: Arc<Notify>,
    tasks: Arc<Notify>,
    /// Some run is at work.
    work: Arc<Notify>,
}

/// What people read when the daemon cannot do something.
fn said(e: &ClientError) -> String {
    if matches!(e, ClientError::DaemonOlder(_)) {
        return "The running daemon is older than this window and has no workflows. Restart it \
                with `vett daemon restart`."
            .to_owned();
    }
    let body = e.body();
    match body.hint {
        Some(hint) => format!("{} ({hint})", body.message),
        None => body.message,
    }
}

impl Out {
    fn tell(&self, t: Told) {
        // Sent to no one once the window is gone, which also ends `serve`.
        let _ = self.tx.send(t);
        self.wake.request_repaint();
    }

    fn list<T>(&self, got: Result<T, ClientError>, told: impl FnOnce(T) -> Told) {
        self.tell(match got {
            Ok(list) => told(list),
            Err(e) => Told::Away(said(&e)),
        });
    }

    async fn read_runs(&self) {
        let all = RunsQuery::default();
        let runs = self.client.workflow_runs(&all).await;
        if runs.iter().flatten().any(|r| at_work(r.state)) {
            self.work.notify_one();
        }
        self.list(runs, Told::Runs);
    }

    async fn read_tasks(&self) {
        self.list(self.client.get(routes::TASKS).await, Told::Tasks);
    }

    async fn done(&self, ask: Ask) -> Result<Done, ClientError> {
        let c = &self.client;
        let run = |r| Done::Run(Box::new(r));
        Ok(match ask {
            Ask::Save(Some(id), w) => Done::Saved(c.save_workflow(&id, &w).await?),
            Ask::Save(None, w) => Done::Saved(c.create_workflow(&w).await?),
            Ask::Delete(id) => Done::Deleted(c.delete_workflow(&id).await?.id),
            Ask::New(task, req) => run(c.new_workflow_run(&task, None, &req).await?),
            Ask::Act(id, action) => run(c.act_on_workflow_run(&id, &action).await?),
            Ask::Approve {
                run: id,
                graph,
                cost_cap_usd,
            } => {
                let approve = RunActionReq::Approve {
                    graph,
                    cost_cap_usd,
                };
                run(c.act_on_workflow_run(&id, &approve).await?)
            }
            Ask::Refresh | Ask::Options(_) | Ask::Suggest(_) | Ask::StopSuggesting => {
                unreachable!("answered by `answer` or `serve`")
            }
        })
    }

    async fn answer(self, ask: Ask) {
        match ask {
            Ask::Refresh => {
                self.runs.notify_one();
                self.tasks.notify_one();
                self.list(self.client.workflows().await, Told::Workflows);
            }
            Ask::Options(project) => {
                // Without them everything can still be typed.
                let of = Some(project.clone()).filter(|p| !p.is_empty());
                let got = self.client.workflow_options(of).await;
                self.tell(match got {
                    Ok(options) => Told::Options(project, options),
                    Err(e) => Told::NoOptions(said(&e)),
                });
            }
            Ask::Suggest(req) => {
                let got = self.client.suggest_workflow(&req).await;
                self.tell(match got {
                    Ok(found) => Told::Suggested(found),
                    Err(e) => Told::NotSuggested(said(&e)),
                });
            }
            ask => {
                let told = match self.done(ask).await {
                    Ok(done) => Told::Done(done),
                    Err(e) => Told::Refused(said(&e)),
                };
                self.tell(told);
            }
        }
    }

    /// Hears of changes. After a time without the daemon everything may have changed.
    async fn follow(self) {
        loop {
            if let Ok(mut events) = self.client.events(Since::Now).await {
                self.clone().answer(Ask::Refresh).await;
                while let Some(Ok(e)) = events.next().await {
                    if e.kind == RUN_CHANGED {
                        self.runs.notify_one();
                    } else if e.kind.starts_with("task.") {
                        self.tasks.notify_one();
                    }
                }
            }
            tokio::time::sleep(AGAIN).await;
        }
    }
}

fn at_work(s: RunState) -> bool {
    matches!(s, RunState::Planning | RunState::Running)
}

async fn serve(out: Out, mut asks: UnboundedReceiver<Ask>) {
    tokio::spawn(out.clone().follow());
    let runs = out.clone();
    tokio::spawn(async move {
        loop {
            runs.runs.notified().await;
            runs.read_runs().await;
            tokio::time::sleep(TOGETHER).await;
        }
    });
    let tasks = out.clone();
    tokio::spawn(async move {
        loop {
            tasks.tasks.notified().await;
            tasks.read_tasks().await;
            tokio::time::sleep(TOGETHER).await;
        }
    });
    let looks = out.clone();
    tokio::spawn(async move {
        loop {
            looks.work.notified().await;
            // An older daemon cannot say, and one that is gone is noticed elsewhere.
            while let Ok(now) = looks.client.workflow_progress().await {
                let more = now.iter().any(|r| at_work(r.state));
                looks.tell(Told::Progress(now));
                if !more {
                    break;
                }
                tokio::time::sleep(LOOK).await;
            }
        }
    });
    // Until the window is gone.
    let mut suggesting: Option<tokio::task::JoinHandle<()>> = None;
    while let Some(ask) = asks.recv().await {
        // Dropping the request is what stops the agent.
        let suggest = matches!(ask, Ask::Suggest(_));
        if (suggest || ask == Ask::StopSuggesting)
            && let Some(old) = suggesting.take()
        {
            old.abort();
        }
        if ask == Ask::StopSuggesting {
            continue;
        }
        let answering = tokio::spawn(out.clone().answer(ask));
        if suggest {
            suggesting = Some(answering);
        }
    }
}
