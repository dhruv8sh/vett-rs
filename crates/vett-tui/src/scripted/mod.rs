//! The scripted shell: tabs defined by Luau packages, rendered from the TUI's widget set.
//!
//! - [`widget::TuiWidget`]: the widget vocabulary views return.
//! - [`render`]: draws a widget tree.
//! - [`shell::ScriptedApp`]: the shell as a state machine (tab bar, query bar, focus,
//!   confirmations, notices, diagnostics).
//! - [`run_scripted`]: the terminal and socket loop around it, with reconnects.

pub mod form;
pub mod keys;
pub mod render;
pub mod shell;
pub mod widget;

#[cfg(test)]
mod tests;

use std::io::Write as _;
use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{Event, EventStream, KeyEventKind};
use futures::StreamExt;
use tokio::sync::mpsc;
use vett_api::{ProjectDto, routes};
use vett_client::Client;
use vett_client::models::{ModelSender, connect};
use vett_paths::Paths;
use vett_protocol::{ClientInfo, ClientMsg, ServerMsg, Surface};
use vett_view::ViewHost;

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

/// Runs the scripted shell until the user quits. Takes over the terminal and always gives
/// it back. Reconnects with backoff when the daemon goes away.
pub async fn run_scripted(client: Client, paths: Paths) -> anyhow::Result<()> {
    let factory = host_factory(client.clone(), paths.clone());
    let mut app = ScriptedApp::new(factory).await;
    let mut guard = TerminalGuard::new()?;
    let result = event_loop(&mut guard, &mut app, &client, &paths).await;
    drop(guard);
    result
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
    app: &mut ScriptedApp,
    client: &Client,
    paths: &Paths,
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
                        let _ = crate::runtime::open_url(&client, &url).await;
                    });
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
