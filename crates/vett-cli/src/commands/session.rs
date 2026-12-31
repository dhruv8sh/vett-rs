//! `vett session`: the agents running in the daemon, and showing one in this terminal.

use std::io::{IsTerminal, Read, Write};

use tokio::signal::unix::{SignalKind, signal};
use vett_api::{ErrorBody, ErrorCode, HealthDto, routes};
use vett_session::{Attachment, Control, Info, SessionError, State};

use super::CmdResult;
use crate::cli::SessionCommand;
use crate::ctx::Ctx;
use crate::output;

/// What `ctrl+\` sends: as ever, and under the kitty keyboard protocol.
const DETACH: [&[u8]; 2] = [b"\x1c", b"\x1b[92;5u"];

/// Undoes what the session's program may have set in this terminal.
const RESTORE: &str = "\x1b[<u\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1004l\x1b[?1006l\
    \x1b[?2004l\x1b[?1049l\x1b[?1l\x1b>\x1b[0 q\x1b[?25h\x1b[m\r\n";

pub async fn run(ctx: &Ctx, command: SessionCommand) -> CmdResult {
    match command {
        SessionCommand::List => list(ctx).await,
        SessionCommand::Attach { session } => attach(ctx, session).await,
        SessionCommand::Stop { session } => {
            let sessions = ctx.client.sessions();
            let stopped = blocking(move || sessions.stop(&session)).await?;
            if ctx.json {
                output::print_json(&stopped);
            } else {
                out!("Stopped {} ({})", stopped.title, stopped.id);
            }
            Ok(())
        }
    }
}

async fn blocking<T: Send + 'static>(
    ask: impl FnOnce() -> Result<T, SessionError> + Send + 'static,
) -> Result<T, ErrorBody> {
    tokio::task::spawn_blocking(ask)
        .await
        .map_err(|e| ErrorBody::internal(e.to_string()))?
        .map_err(|e| {
            let code = match e {
                SessionError::Refused(_) => ErrorCode::NotFound,
                _ => ErrorCode::Unavailable,
            };
            ErrorBody::new(code, e.to_string())
        })
}

async fn list(ctx: &Ctx) -> CmdResult {
    // Starts the daemon when none runs, as every listing does.
    let _: HealthDto = ctx.client.get(routes::HEALTH).await?;
    let sessions = ctx.client.sessions();
    let list = blocking(move || sessions.list()).await?;
    if ctx.json {
        output::print_json(&list);
        return Ok(());
    }
    if list.is_empty() {
        out!("No agent sessions.");
        return Ok(());
    }
    let mut t = output::table(&["ID", "TASK", "STATE", "TERMINALS", "DIRECTORY"]);
    for s in &list {
        t.add_row([
            s.id.clone(),
            s.title.clone(),
            state(s),
            s.attached.to_string(),
            s.cwd.display().to_string(),
        ]);
    }
    out!("{t}");
    Ok(())
}

fn state(s: &Info) -> String {
    match s.state {
        State::Waiting => "starting".into(),
        State::Running { .. } => "running".into(),
        State::Ended { code } => format!("ended ({code})"),
    }
}

/// What ended showing the session.
enum End {
    /// The person left it, or this terminal closed.
    Detached,
    /// The output ended: the program did, or the daemon.
    Output,
}

async fn attach(ctx: &Ctx, id: String) -> CmdResult {
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        return Err(ErrorBody::new(
            ErrorCode::Usage,
            "`vett session attach` shows the session in a terminal, and this is none",
        ));
    }
    let size = || crossterm::terminal::size().map_or((24, 80), |(cols, rows)| (rows, cols));
    let about = ["TERM", "COLORTERM", "TERM_PROGRAM", "TERM_PROGRAM_VERSION"];
    let term = about.map(|k| std::env::var(k).ok().map(|v| (k.to_owned(), v)));
    let term = term.into_iter().flatten().collect();
    let sessions = ctx.client.sessions();
    let first = size();
    let attachment = blocking(move || sessions.attach(&id, Some(first), term)).await?;
    let Attachment {
        session,
        output,
        control,
        status,
    } = attachment;

    let raw = |e: std::io::Error| ErrorBody::internal(format!("cannot use this terminal: {e}"));
    let mut resized = signal(SignalKind::window_change()).map_err(raw)?;
    let mut closed = signal(SignalKind::hangup()).map_err(raw)?;
    let mut ended = signal(SignalKind::terminate()).map_err(raw)?;
    crossterm::terminal::enable_raw_mode().map_err(raw)?;
    let (done, mut over) = tokio::sync::mpsc::unbounded_channel();
    let shown = done.clone();
    // Both block, and neither is waited for at the end.
    std::thread::spawn(move || {
        show(output);
        let _ = shown.send(End::Output);
    });
    let typed = control.clone();
    std::thread::spawn(move || {
        pass_on(typed);
        let _ = done.send(End::Detached);
    });
    let end = loop {
        tokio::select! {
            end = over.recv() => break end.unwrap_or(End::Detached),
            _ = resized.recv() => {
                let _ = control.resize(size());
            }
            _ = closed.recv() => break End::Detached,
            _ = ended.recv() => break End::Detached,
        }
    };
    control.detach();
    let mut out = std::io::stdout();
    let _ = out.write_all(RESTORE.as_bytes()).and_then(|()| out.flush());
    let _ = crossterm::terminal::disable_raw_mode();

    let status = status.lock().ok().and_then(|s| *s);
    match (end, status) {
        (_, Some(code)) => {
            output::set_exit_code(u8::try_from(code).unwrap_or(1));
            Ok(())
        }
        (End::Detached, None) => {
            let (title, id) = (session.title, session.id);
            // The terminal may be gone.
            let said = format!("{title} goes on: `vett session attach {id}` shows it again\n");
            let _ = out.write_all(said.as_bytes());
            Ok(())
        }
        (End::Output, None) => Err(ErrorBody::new(
            ErrorCode::Unavailable,
            format!("the daemon ended, and {} with it", session.title),
        )),
    }
}

/// Writes the session's output here, until it ends.
fn show(mut from: impl Read) {
    let mut out = std::io::stdout();
    let mut buf = [0u8; 16 << 10];
    while let Ok(n) = from.read(&mut buf) {
        if n == 0 || out.write_all(&buf[..n]).and_then(|()| out.flush()).is_err() {
            break;
        }
    }
}

/// Passes on what is typed, until `ctrl+\` or the end of the input.
fn pass_on(mut to: Control) {
    let mut from = std::io::stdin();
    let mut buf = [0u8; 4096];
    while let Ok(n) = from.read(&mut buf) {
        let typed = &buf[..n];
        if typed.is_empty() || DETACH.contains(&typed) || to.write_all(typed).is_err() {
            break;
        }
    }
}
