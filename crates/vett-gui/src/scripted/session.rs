//! The model session on a tokio runtime thread, bridged to the egui thread: commands come
//! in on an unbounded channel, frames and effects go out on a std channel, and every send
//! asks egui to repaint. Reconnects with exponential backoff.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use vett_client::Client;
use vett_client::models::{ModelSender, connect};
use vett_protocol::{ClientInfo, ClientMsg, Surface};
use vett_view::{Remote, UiConfig, ViewEvent, ViewHost};

use super::shell::{Command, Frame, HostFactory, Shell, UiEffect};

/// From the session thread to the window.
#[derive(Debug)]
pub enum ToUi {
    Frame(Box<Frame>),
    Effect(UiEffect),
}

/// Something to wake the window (egui's context in the app, a no-op in tests).
pub trait Waker: Send + Sync + 'static {
    fn wake(&self);
}

impl Waker for eframe::egui::Context {
    fn wake(&self) {
        self.request_repaint();
    }
}

/// The window's ends of the bridge.
pub struct Bridge {
    pub commands: UnboundedSender<Command>,
    pub updates: std::sync::mpsc::Receiver<ToUi>,
}

/// The host factory for a real session, called again whenever the daemon reloads its
/// packages: views drawn by the installed packages, over the daemon.
pub fn host_factory(remote: Remote) -> HostFactory {
    Arc::new(move || {
        let remote = remote.clone();
        Box::pin(async move { ViewHost::with_source(Surface::Gui, remote.source().await) })
    })
}

/// The package views' connection and what it reports.
pub type Packages = (Remote, UnboundedReceiver<ViewEvent>);

/// Reads the person's key bindings and theme and applies them.
async fn apply_ui(shell: &mut Shell, client: Option<&Client>) {
    let Some(client) = client else {
        return;
    };
    shell.set_ui(match client.ui().await {
        Ok(dto) => UiConfig::from_dto(&dto),
        Err(e) => UiConfig {
            problems: vec![e.body().message],
            ..UiConfig::default()
        },
    });
}

/// Starts the session thread.
pub fn spawn(
    waker: impl Waker,
    socket: PathBuf,
    factory: HostFactory,
    client: Option<Client>,
    packages: Option<Packages>,
) -> Bridge {
    let (commands, rx) = unbounded_channel();
    let (tx, updates) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("vett-models".into())
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    let f = Frame {
                        status: super::shell::Status::Connecting {
                            attempt: 0,
                            error: Some(format!("cannot start the runtime: {e}")),
                        },
                        ..Frame::default()
                    };
                    let _ = tx.send(ToUi::Frame(Box::new(f)));
                    return;
                }
            };
            rt.block_on(run(
                Out {
                    tx,
                    waker: Arc::new(waker),
                },
                rx,
                socket,
                factory,
                client,
                packages,
            ));
        })
        .ok();
    Bridge { commands, updates }
}

struct Out<W> {
    tx: std::sync::mpsc::Sender<ToUi>,
    waker: Arc<W>,
}

impl<W: Waker> Out<W> {
    /// Sends the shell's effects and a fresh frame. `false` once the window is gone.
    async fn publish(&self, shell: &mut Shell) -> bool {
        let frame = shell.frame().await;
        for e in shell.take_effects() {
            if self.tx.send(ToUi::Effect(e)).is_err() {
                return false;
            }
        }
        let ok = self.tx.send(ToUi::Frame(Box::new(frame))).is_ok();
        self.waker.wake();
        ok
    }
}

async fn flush(shell: &mut Shell, sender: &ModelSender) -> bool {
    for m in shell.take_outbox() {
        let r = match m {
            ClientMsg::Subscribe { tab } => sender.subscribe(tab).await,
            ClientMsg::Unsubscribe { tab } => sender.unsubscribe(tab).await,
            ClientMsg::Resync { tab } => sender.resync(tab).await,
            ClientMsg::Refresh { tab } => sender.refresh(tab).await,
            ClientMsg::Action(a) => sender.action(a).await,
            ClientMsg::Confirm(c) => sender.confirm(c).await,
            ClientMsg::Ping { nonce } => sender.ping(nonce).await,
            _ => Ok(()),
        };
        if r.is_err() {
            return false;
        }
    }
    true
}

const BACKOFF_MIN: Duration = Duration::from_millis(250);
const BACKOFF_MAX: Duration = Duration::from_secs(10);

async fn projects(client: Option<&Client>) -> Option<Vec<String>> {
    let c = client?;
    let list = c
        .get::<Vec<vett_api::ProjectDto>>(vett_api::routes::PROJECTS)
        .await
        .ok()?;
    Some(list.into_iter().map(|p| p.name).collect())
}

async fn run<W: Waker>(
    out: Out<W>,
    mut rx: UnboundedReceiver<Command>,
    socket: PathBuf,
    factory: HostFactory,
    client: Option<Client>,
    packages: Option<Packages>,
) {
    let launcher = Arc::new(super::launch::SystemLauncher::new(client.clone()));
    let mut shell = Shell::new(factory, launcher);
    // Without package views the channel is closed from the start and never selected.
    let (remote, mut events) = match packages {
        Some((remote, events)) => (Some(remote), events),
        None => (None, unbounded_channel().1),
    };
    if let Some(r) = &remote {
        shell.set_remote(r.clone());
        let waker = out.waker.clone();
        r.components().on_change(move || waker.wake());
    }
    let mut follower: Option<tokio::task::JoinHandle<()>> = None;
    let mut backoff = BACKOFF_MIN;
    let mut attempt = 0u32;
    let info = ClientInfo {
        surface: Surface::Gui,
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    loop {
        attempt += 1;
        match connect(&socket, info.clone()).await {
            Ok(mut session) => {
                backoff = BACKOFF_MIN;
                attempt = 0;
                if let Some(p) = projects(client.as_ref()).await {
                    shell.set_projects(p);
                }
                apply_ui(&mut shell, client.as_ref()).await;
                if let Some(r) = &remote
                    && let Some(old) = follower.replace(tokio::spawn(r.clone().follow()))
                {
                    old.abort();
                }
                shell
                    .connected(session.catalogue, session.diagnostics)
                    .await;
                if !out.publish(&mut shell).await {
                    return;
                }
                loop {
                    if !flush(&mut shell, &session.sender).await {
                        break;
                    }
                    tokio::select! {
                        cmd = rx.recv() => match cmd {
                            None => return,
                            Some(c) => shell.command(c).await,
                        },
                        msg = session.messages.recv() => match msg {
                            None => break,
                            Some(m) => shell.server(m).await,
                        },
                        Some(event) = events.recv() => {
                            if matches!(event, ViewEvent::Changed) {
                                apply_ui(&mut shell, client.as_ref()).await;
                            }
                            shell.view_event(event).await;
                        }
                    }
                    // Coalesce whatever else is waiting into one frame.
                    while let Ok(c) = rx.try_recv() {
                        shell.command(c).await;
                    }
                    while let Ok(m) = session.messages.try_recv() {
                        shell.server(m).await;
                    }
                    if !flush(&mut shell, &session.sender).await {
                        break;
                    }
                    if !out.publish(&mut shell).await {
                        return;
                    }
                }
                shell.disconnected(0, Some("connection lost".into()));
            }
            Err(e) => shell.disconnected(attempt, Some(e.to_string())),
        }
        if !out.publish(&mut shell).await {
            return;
        }
        // Wait out the backoff, still taking commands so the window stays live.
        let wake = tokio::time::sleep(backoff);
        tokio::pin!(wake);
        loop {
            tokio::select! {
                () = &mut wake => break,
                cmd = rx.recv() => match cmd {
                    None => return,
                    Some(c) => {
                        shell.command(c).await;
                        if !out.publish(&mut shell).await {
                            return;
                        }
                    }
                },
            }
        }
        backoff = (backoff * 2).min(BACKOFF_MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_to_a_cap() {
        let mut b = BACKOFF_MIN;
        for _ in 0..20 {
            b = (b * 2).min(BACKOFF_MAX);
        }
        assert_eq!(b, BACKOFF_MAX);
    }
}
