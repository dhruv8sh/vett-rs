//! The model session on a tokio runtime thread, bridged to the egui thread: commands come
//! in on an unbounded channel, frames and effects go out on a std channel, and every send
//! asks egui to repaint. Reconnects with exponential backoff. How the daemon is reached, and
//! what else depends on where the window is, comes from [`Wiring`].

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use vett_client::Client;
use vett_client::models::{ModelError, ModelSender, ModelSession, connect};
use vett_protocol::{Catalogue, ClientInfo, ClientMsg, ModelSnapshot, Surface};
use vett_view::{Remote, UiConfig, ViewEvent, ViewHost};

use super::launch::Launcher;
use super::shell::{Command, Frame, HostFactory, Shell, UiEffect};

/// From the session thread to the window.
#[derive(Debug)]
pub enum ToUi {
    Frame(Box<Frame>),
    Effect(UiEffect),
    /// A shell to run, or an agent to show, in the window's terminal.
    Terminal(vett_view::Embedding),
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

/// A session being opened.
pub type Opening = Pin<Box<dyn Future<Output = Result<ModelSession, ModelError>> + Send>>;

/// Opens the model session, again after each one that ended.
pub type Connect = Arc<dyn Fn(ClientInfo) -> Opening + Send + Sync>;

/// Keeps the last pages for when there is no connection.
pub trait Keeper: Send + Sync {
    /// What was kept, if anything.
    fn last(&self) -> Option<(Catalogue, Vec<ModelSnapshot>)>;
    fn keep(&self, catalogue: &Catalogue, pages: &[&ModelSnapshot]);
}

/// What differs between the desktop's window and the phone's.
#[derive(Clone)]
pub struct Wiring {
    pub surface: Surface,
    pub connect: Connect,
    pub launcher: Arc<dyn Launcher>,
    pub keeper: Option<Arc<dyn Keeper>>,
    /// Ends the wait before the next attempt: the network may be back.
    pub hurry: Arc<tokio::sync::Notify>,
}

impl Wiring {
    /// The desktop's: over the daemon's model `socket`.
    fn desktop(socket: PathBuf, launcher: Arc<dyn Launcher>) -> Self {
        Self {
            surface: Surface::Gui,
            connect: Arc::new(move |info| {
                let socket = socket.clone();
                Box::pin(async move { connect(&socket, info).await })
            }),
            launcher,
            keeper: None,
            hurry: Arc::default(),
        }
    }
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

/// Starts the session thread. `scratch`: see [`super::launch::SystemLauncher`].
pub fn spawn(
    waker: impl Waker,
    (socket, scratch): (PathBuf, PathBuf),
    factory: HostFactory,
    client: Option<Client>,
    packages: Option<Packages>,
) -> Bridge {
    let (tx, updates) = std::sync::mpsc::channel();
    let waker = Arc::new(waker);
    let (terminal, wake) = (tx.clone(), waker.clone());
    let embed = move |e| {
        let _ = terminal.send(ToUi::Terminal(e));
        wake.wake();
    };
    let launcher = super::launch::SystemLauncher::new(client.clone(), scratch);
    let wiring = Wiring::desktop(socket, Arc::new(launcher.embedding(Box::new(embed))));
    let commands = start(Out { tx, waker }, wiring, factory, client, packages);
    Bridge { commands, updates }
}

/// [`spawn`] with another way to the daemon.
pub fn spawn_with(
    waker: impl Waker,
    wiring: Wiring,
    factory: HostFactory,
    client: Option<Client>,
    packages: Option<Packages>,
) -> Bridge {
    let (tx, updates) = std::sync::mpsc::channel();
    let waker = Arc::new(waker);
    let commands = start(Out { tx, waker }, wiring, factory, client, packages);
    Bridge { commands, updates }
}

fn start<W: Waker>(
    out: Out<W>,
    wiring: Wiring,
    factory: HostFactory,
    client: Option<Client>,
    packages: Option<Packages>,
) -> UnboundedSender<Command> {
    let (commands, rx) = unbounded_channel();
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
                    let _ = out.tx.send(ToUi::Frame(Box::new(f)));
                    return;
                }
            };
            rt.block_on(run(out, rx, wiring, factory, client, packages));
        })
        .ok();
    commands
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
/// How often the pages are kept while connected ([`Keeper`]).
const KEEP_EVERY: Duration = Duration::from_secs(10);

impl Wiring {
    fn save(&self, shell: &Shell) {
        if let (Some(keeper), Some((catalogue, pages))) = (&self.keeper, shell.kept()) {
            keeper.keep(catalogue, &pages);
        }
    }
}

async fn projects(client: Option<&Client>) -> Option<Vec<String>> {
    let c = client?;
    let list = c
        .get::<Vec<vett_api::ProjectDto>>(vett_api::routes::PROJECTS)
        .await
        .ok()?;
    Some(list.into_iter().map(|p| p.name).collect())
}

/// Asks the daemon anything, which starts it when it does not run.
async fn start_daemon(client: Option<&Client>) -> Result<(), String> {
    let Some(c) = client else { return Ok(()) };
    let asked = c.get::<serde_json::Value>(vett_api::routes::HEALTH).await;
    asked.map(drop).map_err(|e| e.body().message)
}

#[allow(clippy::too_many_lines, reason = "one select loop")]
async fn run<W: Waker>(
    out: Out<W>,
    mut rx: UnboundedReceiver<Command>,
    wiring: Wiring,
    factory: HostFactory,
    client: Option<Client>,
    packages: Option<Packages>,
) {
    let mut shell = Shell::new(factory, wiring.launcher.clone()).on(wiring.surface.clone());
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
    // A phone cannot start its computer's daemon.
    let mut started = wiring.surface != Surface::Gui;
    let info = ClientInfo {
        surface: wiring.surface.clone(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
    };
    if let Some((catalogue, pages)) = wiring.keeper.as_ref().and_then(|k| k.last()) {
        shell.restore(catalogue, pages).await;
        if !out.publish(&mut shell).await {
            return;
        }
    }
    loop {
        attempt += 1;
        match (wiring.connect)(info.clone()).await {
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
                let mut keep = tokio::time::interval(KEEP_EVERY);
                loop {
                    if !flush(&mut shell, &session.sender).await {
                        break;
                    }
                    tokio::select! {
                        _ = keep.tick(), if wiring.keeper.is_some() => {
                            wiring.save(&shell);
                            continue;
                        }
                        cmd = rx.recv() => match cmd {
                            None => return,
                            Some(c) => shell.command(c).await,
                        },
                        msg = session.messages.recv() => match msg {
                            None => break,
                            Some(m) => shell.server(m).await,
                        },
                        Some(r) = shell.next_launched() => shell.launched(r),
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
                wiring.save(&shell);
                shell.disconnected(0, Some("connection lost".into()));
            }
            // Started once: a daemon the person stops later stays stopped.
            Err(_) if !std::mem::replace(&mut started, true) && client.is_some() => {
                match start_daemon(client.as_ref()).await {
                    Ok(()) => continue,
                    Err(why) => shell.disconnected(attempt, Some(why)),
                }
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
                () = wiring.hurry.notified() => {
                    backoff = BACKOFF_MIN;
                    break;
                }
                Some(event) = events.recv() => {
                    shell.view_event(event).await;
                    if !out.publish(&mut shell).await {
                        return;
                    }
                }
                Some(r) = shell.next_launched() => {
                    shell.launched(r);
                    if !out.publish(&mut shell).await {
                        return;
                    }
                }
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

    struct Asleep;
    impl Waker for Asleep {
        fn wake(&self) {}
    }

    #[test]
    fn a_daemon_that_does_not_run_is_started_once() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str| dir.path().join(name);
        let (program, runs) = (file("vett"), file("runs"));
        // Written by another process: one of this test program's others, started meanwhile,
        // would keep it open for writing, and it could not run.
        let script = "chmod 700 . && printf '#!/bin/sh\\necho run >> %s\\n' $PWD/runs > vett && chmod 700 vett";
        let mut sh = std::process::Command::new("sh");
        let wrote = sh.args(["-c", script]).current_dir(dir.path()).status();
        assert!(wrote.unwrap().success());
        let client = Client::new(file("sock")).with_autostart(vett_client::Autostart {
            program,
            log_file: file("log"),
            startup_error: file("error"),
            wait: Duration::from_millis(200),
        });
        let (remote, events) = vett_view::Remote::new(client.clone(), Surface::Gui);
        let factory = host_factory(remote.clone());
        let places = (file("models"), dir.path().to_owned());
        let views = Some((remote, events));
        let bridge = spawn(Asleep, places, factory, Some(client), views);
        // Three tries to connect.
        for _ in 0..3 {
            let seen = bridge.updates.recv_timeout(Duration::from_secs(20));
            assert!(matches!(seen, Ok(ToUi::Frame(_))), "{seen:?}");
        }
        assert_eq!(std::fs::read_to_string(runs).unwrap(), "run\n");
    }

    #[test]
    fn backoff_doubles_to_a_cap() {
        let mut b = BACKOFF_MIN;
        for _ in 0..20 {
            b = (b * 2).min(BACKOFF_MAX);
        }
        assert_eq!(b, BACKOFF_MAX);
    }
}
