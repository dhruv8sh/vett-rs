//! The scripted shell: tabs defined by Luau packages, rendered from the TUI's widget set.
//!
//! - [`widget::TuiWidget`]: the widget vocabulary views return.
//! - [`render`]: draws a widget tree.
//! - [`shell::ScriptedApp`]: the shell as a state machine (tab bar, query bar, focus,
//!   confirmations, notices, diagnostics).
//! - [`launch`]: runs `launch` effects (terminal windows, the editor, agent sessions).
//! - [`run`]: the terminal and socket loop around it, with reconnects.

pub mod form;
pub mod keys;
pub mod launch;
pub mod render;
pub mod shell;
pub mod widget;

#[cfg(test)]
mod tests;

use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{
    Event, EventStream, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEventKind,
};
use futures::{FutureExt, StreamExt};
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::mpsc;
use vett_api::{ProjectDto, routes};
use vett_client::Client;
use vett_client::models::{ModelSender, connect};
use vett_paths::Paths;
use vett_protocol::{ClientInfo, ClientMsg, ServerMsg, Surface};
use vett_view::ViewHost;

pub use launch::Options;
pub use shell::{HostFactory, Out, ScriptedApp};
pub use widget::{Tone, TuiWidget};

use crate::terminal::TerminalGuard;

const TICK: Duration = Duration::from_millis(250);
const FIRST_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(30);

/// A host factory over the same package sources the daemon loads: first-party, the user's
/// `lua/` directory, and every registered project's `.vett/` that is trusted and unchanged.
pub fn host_factory(client: Client, paths: Paths) -> HostFactory {
    Arc::new(move || {
        let client = client.clone();
        let paths = paths.clone();
        Box::pin(async move {
            let mut b = ViewHost::builder(Surface::Tui)
                .embedded(vett_packages::first_party())
                .user_dir(&paths.lua_dir());
            let projects: Vec<ProjectDto> = client.get(routes::PROJECTS).await.unwrap_or_default();
            if let Ok(trust) = vett_lua::TrustStore::load(paths.trust_file()) {
                for p in &projects {
                    b = b.project(std::path::Path::new(&p.root), &trust);
                }
            }
            b.build().await
        })
    })
}

enum Input {
    Server(ServerMsg),
    Closed,
}

/// Runs the terminal UI until the user quits. Takes over the terminal (raw mode, alternate
/// screen, mouse) and always gives it back, on errors, signals and panics too. Reconnects
/// with backoff when the daemon goes away.
pub async fn run(client: Client, paths: Paths, options: Options) -> anyhow::Result<()> {
    let factory = host_factory(client.clone(), paths.clone());
    let mut app = ScriptedApp::new(factory).await;
    let mut signals = Signals::new()?;
    let mut guard = TerminalGuard::new()?;
    let result = event_loop(
        &mut guard,
        &mut signals,
        &mut app,
        &client,
        &paths,
        &options,
    )
    .await;
    drop(guard);
    result
}

/// Signals that would otherwise kill vett without restoring the terminal. SIGTERM, SIGHUP and
/// SIGQUIT (and a SIGINT sent from outside; Ctrl-C itself is a key in raw mode) end the loop
/// normally, so the terminal guard restores the terminal. While the editor runs on the real
/// terminal, a Ctrl-C there sends SIGINT to vett too: it is swallowed.
struct Signals {
    term: Signal,
    hup: Signal,
    quit: Signal,
    int: Signal,
}

impl Signals {
    fn new() -> std::io::Result<Self> {
        Ok(Self {
            term: signal(SignalKind::terminate())?,
            hup: signal(SignalKind::hangup())?,
            quit: signal(SignalKind::quit())?,
            int: signal(SignalKind::interrupt())?,
        })
    }

    async fn any(&mut self) {
        tokio::select! {
            _ = self.term.recv() => {}
            _ = self.hup.recv() => {}
            _ = self.quit.recv() => {}
            _ = self.int.recv() => {}
        }
    }

    /// Forgets SIGINTs received while a command ran on the terminal (they were meant for it).
    fn drop_interrupts(&mut self) {
        while let Some(Some(())) = self.int.recv().now_or_never() {}
    }
}

/// The mouse wheel scrolls like the arrow keys; other mouse events do nothing.
fn wheel_key(kind: MouseEventKind) -> Option<KeyEvent> {
    let code = match kind {
        MouseEventKind::ScrollUp => KeyCode::Up,
        MouseEventKind::ScrollDown => KeyCode::Down,
        _ => return None,
    };
    Some(KeyEvent::new(code, KeyModifiers::NONE))
}

/// A text setting from the daemon; `None` when unset or the daemon cannot say.
async fn setting(client: &Client, key: &str) -> Option<String> {
    let settings = client.settings(None).await.ok()?;
    settings.get(key)?.as_text().map(str::to_owned)
}

async fn apps(client: &Client) -> launch::Apps {
    launch::Apps {
        editor: setting(client, "apps.editor").await,
        terminal: setting(client, "apps.terminal").await,
    }
}

/// Opens `url` with `apps.browser` (else `xdg-open`/`open`), split into words, no shell.
async fn open_url(client: &Client, url: &str) -> Result<(), String> {
    let browser = setting(client, "apps.browser").await;
    let argv = vett_launch::apps::browser_argv(browser.as_deref(), url)?;
    let program = argv[0].to_string_lossy().into_owned();
    let mut child = tokio::process::Command::new(&argv[0])
        .args(&argv[1..])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| format!("cannot run {program}: {e}"))?;
    match child.wait().await {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(format!("{program} exited with {status}")),
        Err(e) => Err(format!("{program}: {e}")),
    }
}

async fn projects(client: &Client) -> Vec<String> {
    client
        .get::<Vec<ProjectDto>>(routes::PROJECTS)
        .await
        .map(|ps| ps.into_iter().map(|p| p.name).collect())
        .unwrap_or_default()
}

#[allow(clippy::too_many_lines, reason = "one select loop")]
async fn event_loop(
    guard: &mut TerminalGuard,
    signals: &mut Signals,
    app: &mut ScriptedApp,
    client: &Client,
    paths: &Paths,
    options: &Options,
) -> anyhow::Result<()> {
    let mut keys = EventStream::new();
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (tx, mut rx) = mpsc::channel::<Input>(1024);
    let mut sender: Option<ModelSender> = None;
    let mut backoff = FIRST_BACKOFF;
    let mut retry_at = tokio::time::Instant::now();
    app.set_projects(projects(client).await);
    loop {
        // The draw learns the table height; feed it back and redraw once if it changed.
        let mut learned = render::Drawn::default();
        guard.terminal.draw(|f| learned = app.draw(f))?;
        if app.set_table_height(learned.table_height).await {
            guard.terminal.draw(|f| {
                let _ = app.draw(f);
            })?;
        }
        let outs = tokio::select! {
            input = keys.next() => match input {
                Some(Ok(Event::Key(k))) if k.kind != KeyEventKind::Release => app.key(k).await,
                Some(Ok(Event::Mouse(m))) => match wheel_key(m.kind) {
                    Some(k) => app.key(k).await,
                    None => Vec::new(),
                },
                // A resize (and the like) just redraws: the loop draws every turn.
                Some(Ok(_)) => Vec::new(),
                Some(Err(e)) => return Err(anyhow::anyhow!("cannot read the terminal: {e}")),
                None => return Ok(()),
            },
            Some(input) = rx.recv() => match input {
                Input::Server(m) => app.server(m).await,
                Input::Closed => {
                    sender = None;
                    app.disconnect();
                    retry_at = tokio::time::Instant::now() + backoff;
                    Vec::new()
                }
            },
            () = tokio::time::sleep_until(retry_at), if sender.is_none() => {
                let info = ClientInfo { surface: Surface::Tui, version: env!("CARGO_PKG_VERSION").into() };
                if let Ok(mut s) = connect(&paths.models_socket(), info).await {
                    backoff = FIRST_BACKOFF;
                    sender = Some(s.sender.clone());
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        while let Some(m) = s.messages.recv().await {
                            if tx.send(Input::Server(m)).await.is_err() {
                                return;
                            }
                        }
                        let _ = tx.send(Input::Closed).await;
                    });
                    app.set_projects(projects(client).await);
                    app.connect(s.catalogue, s.diagnostics).await
                } else {
                    retry_at = tokio::time::Instant::now() + backoff;
                    backoff = (backoff * 2).min(MAX_BACKOFF);
                    Vec::new()
                }
            },
            _ = tick.tick() => {
                app.tick(std::time::Instant::now());
                Vec::new()
            }
            () = signals.any() => return Ok(()),
        };
        for out in outs {
            match out {
                Out::Quit => return Ok(()),
                Out::Send(m) => {
                    if let Some(s) = &sender
                        && send(s, m).await.is_err()
                    {
                        app.disconnect();
                        sender = None;
                        retry_at = tokio::time::Instant::now() + backoff;
                    }
                }
                Out::Copy(text) => copy_osc52(&text),
                Out::OpenUrl(url) => {
                    let client = client.clone();
                    tokio::spawn(async move {
                        let _ = open_url(&client, &url).await;
                    });
                }
                Out::Launch(l) => {
                    let apps = apps(client).await;
                    let result = if matches!(l, vett_view::Launch::Editor { .. }) {
                        // The key reader must not compete with the editor for stdin.
                        drop(keys);
                        let r = launch::run(&l, &apps, options, &launch::System, &mut *guard);
                        signals.drop_interrupts();
                        keys = EventStream::new();
                        r?
                    } else {
                        launch::run(&l, &apps, options, &launch::System, &mut *guard)?
                    };
                    app.launched(result);
                }
            }
        }
        if app.quit() {
            return Ok(());
        }
    }
}

async fn send(s: &ModelSender, m: ClientMsg) -> Result<(), vett_client::models::ModelError> {
    match m {
        ClientMsg::Subscribe { tab } => s.subscribe(tab).await,
        ClientMsg::Unsubscribe { tab } => s.unsubscribe(tab).await,
        ClientMsg::Resync { tab } => s.resync(tab).await,
        ClientMsg::Refresh { tab } => s.refresh(tab).await,
        ClientMsg::Action(a) => s.action(a).await,
        ClientMsg::Confirm(c) => s.confirm(c).await,
        _ => Ok(()),
    }
}

/// Puts `text` on the clipboard through the terminal (OSC 52), which works over SSH too.
fn copy_osc52(text: &str) {
    let mut out = std::io::stdout();
    let _ = write!(out, "\x1b]52;c;{}\x07", base64(text.as_bytes()));
    let _ = out.flush();
}

/// Standard base64 with padding.
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(char::from(T[((n >> (18 - 6 * i)) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}
