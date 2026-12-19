//! The tab-model protocol server: `vett-models.sock`, newline-delimited JSON
//! (`vett_protocol::framing`), same-user peers only.
//!
//! A session starts with `hello`; the server answers `welcome`, the catalogue and the
//! diagnostics. `subscribe` sends the tab's snapshot, then every delta; a subscriber that
//! falls behind gets a fresh snapshot instead of a gap. Actions and confirmations run
//! concurrently and answer by request id. A script reload resends the catalogue and
//! diagnostics and a snapshot for every subscribed tab.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use vett_protocol::framing::{LineDecoder, encode_line};
use vett_protocol::{
    ClientMsg, ErrorCode, PROTOCOL_VERSION, ProtocolError, ServerMsg, SessionId, TabId, Welcome,
};

use crate::scripting::Scripting;

/// The longest message line either side may send.
pub const MAX_LINE: usize = 4 << 20;
/// Messages queued for a slow client before the session is closed.
const OUTBOX: usize = 1024;

/// Binds the socket (replacing a stale one) with owner-only permissions.
pub fn bind(path: &Path) -> std::io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::remove_file(path);
    let l = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(l)
}

/// Accepts sessions until `shutdown` turns true.
pub async fn serve(
    listener: UnixListener,
    scripting: Arc<Scripting>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let uid = rustix::process::getuid().as_raw();
    let mut next = 1u64;
    loop {
        tokio::select! {
            r = listener.accept() => match r {
                Ok((stream, _)) => {
                    match stream.peer_cred() {
                        Ok(c) if c.uid() == uid => {
                            let id = SessionId(format!("s{next}"));
                            next += 1;
                            tokio::spawn(session(stream, scripting.clone(), id, shutdown.clone()));
                        }
                        Ok(c) => tracing::warn!(uid = c.uid(), "rejected model client from another user"),
                        Err(e) => tracing::warn!(%e, "peer credential check failed"),
                    }
                }
                Err(e) => {
                    tracing::warn!(%e, "model socket accept failed");
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
            },
            _ = shutdown.changed() => if *shutdown.borrow() { return },
        }
    }
}

type Out = mpsc::Sender<ServerMsg>;

fn send(out: &Out, msg: ServerMsg) -> bool {
    out.try_send(msg).is_ok()
}

fn error(code: ErrorCode, message: impl Into<String>, tab: Option<TabId>) -> ServerMsg {
    ServerMsg::Error(ProtocolError {
        code,
        message: message.into(),
        tab,
    })
}

/// Forwards a tab's deltas; on lag, sends a fresh snapshot and carries on.
fn forward(scripting: &Arc<Scripting>, tab: TabId, out: Out) -> Option<JoinHandle<()>> {
    let models = scripting.loaded().models.clone();
    let (snap, mut rx) = models.subscribe(&tab).ok()?;
    if !send(&out, ServerMsg::Snapshot(snap)) {
        return None;
    }
    // What the snapshot shows may be old (nobody watched the tab): refresh it now.
    scripting.schedule(tab.clone());
    Some(tokio::spawn(async move {
        loop {
            match rx.recv().await {
                Ok(d) => {
                    if !send(&out, ServerMsg::Delta(d)) {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let Ok((snap, again)) = models.subscribe(&tab) else {
                        return;
                    };
                    rx = again;
                    if !send(&out, ServerMsg::Snapshot(snap)) {
                        return;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => return,
            }
        }
    }))
}

fn hello_messages(scripting: &Scripting, id: SessionId) -> Vec<ServerMsg> {
    vec![
        ServerMsg::Welcome(Welcome {
            version: PROTOCOL_VERSION,
            session: id,
            capabilities: vec!["actions".into(), "confirm".into()],
        }),
        ServerMsg::Catalogue(scripting.loaded().models.catalogue()),
        ServerMsg::Diagnostics {
            diagnostics: scripting.diagnostics(),
        },
    ]
}

async fn session(
    stream: UnixStream,
    scripting: Arc<Scripting>,
    id: SessionId,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) {
    let (mut rd, mut wr) = stream.into_split();
    let (out, mut outbox) = mpsc::channel::<ServerMsg>(OUTBOX);
    let writer = tokio::spawn(async move {
        while let Some(msg) = outbox.recv().await {
            match encode_line(&msg, MAX_LINE) {
                Ok(line) => {
                    if wr.write_all(&line).await.is_err() {
                        return;
                    }
                }
                Err(e) => tracing::error!(error = %e, "model message too large to send"),
            }
        }
    });
    let mut dec = LineDecoder::new(MAX_LINE);
    let mut buf = vec![0u8; 64 << 10];
    let mut greeted = false;
    let mut subs: HashMap<TabId, JoinHandle<()>> = HashMap::new();
    let mut generation = scripting.generation();
    let mut events = scripting.events();
    'session: loop {
        tokio::select! {
            n = rd.read(&mut buf) => {
                let n = match n { Ok(0) | Err(_) => break, Ok(n) => n };
                dec.push(&buf[..n]);
                while let Some(m) = dec.next_msg::<ClientMsg>() {
                    let msg = match m {
                        Ok(m) => m,
                        Err(e) => { send(&out, error(ErrorCode::BadRequest, e.to_string(), None)); continue; }
                    };
                    if !greeted {
                        let ClientMsg::Hello(h) = msg else {
                            send(&out, error(ErrorCode::HandshakeRequired, "send `hello` first", None));
                            continue;
                        };
                        if let Err(e) = h.check() {
                            send(&out, error(ErrorCode::IncompatibleVersion, e.to_string(), None));
                            break 'session;
                        }
                        greeted = true;
                        for m in hello_messages(&scripting, id.clone()) { send(&out, m); }
                        continue;
                    }
                    if !handle(msg, &scripting, &out, &mut subs) { break 'session; }
                }
            }
            r = generation.changed() => {
                if r.is_err() { break; }
                if greeted {
                    send(&out, ServerMsg::Catalogue(scripting.loaded().models.catalogue()));
                    send(&out, ServerMsg::Diagnostics { diagnostics: scripting.diagnostics() });
                    let tabs: Vec<TabId> = subs.keys().cloned().collect();
                    for tab in tabs {
                        if let Some(old) = subs.remove(&tab) { old.abort(); }
                        match forward(&scripting, tab.clone(), out.clone()) {
                            Some(h) => { subs.insert(tab, h); }
                            None => { send(&out, error(ErrorCode::UnknownTab, format!("tab `{tab}` is gone after a reload"), Some(tab))); }
                        }
                    }
                }
            }
            e = events.recv() => match e {
                Ok(m) => if greeted && !send(&out, m) { break },
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = shutdown.changed() => if *shutdown.borrow() { break },
        }
        if out.capacity() == 0 {
            tracing::warn!(session = %id.0, "model client too slow; closing");
            break;
        }
    }
    for (_, h) in subs {
        h.abort();
    }
    drop(out);
    let _ = writer.await;
}

/// Handles one message after the handshake. `false` ends the session.
fn handle(
    msg: ClientMsg,
    scripting: &Arc<Scripting>,
    out: &Out,
    subs: &mut HashMap<TabId, JoinHandle<()>>,
) -> bool {
    match msg {
        ClientMsg::Hello(_) => {
            send(
                out,
                error(ErrorCode::HandshakeRequired, "`hello` came twice", None),
            );
        }
        ClientMsg::Subscribe { tab } | ClientMsg::Resync { tab } => {
            if let Some(old) = subs.remove(&tab) {
                old.abort();
            }
            if let Some(h) = forward(scripting, tab.clone(), out.clone()) {
                subs.insert(tab, h);
            } else {
                let known = scripting.loaded().models.catalogue().tabs;
                let hint = vett_engine::suggest::hint(vett_engine::suggest::suggest(
                    &tab.0,
                    known.iter().map(|t| t.id.0.as_str()),
                ));
                send(
                    out,
                    error(
                        ErrorCode::UnknownTab,
                        format!("no tab `{tab}`{hint}"),
                        Some(tab),
                    ),
                );
            }
        }
        ClientMsg::Refresh { tab } => {
            if scripting.loaded().models.tab(&tab).is_some() {
                scripting.schedule(tab);
            } else {
                send(
                    out,
                    error(ErrorCode::UnknownTab, format!("no tab `{tab}`"), Some(tab)),
                );
            }
        }
        ClientMsg::Unsubscribe { tab } => {
            if let Some(h) = subs.remove(&tab) {
                h.abort();
            }
        }
        ClientMsg::Action(req) => {
            let models = scripting.loaded().models.clone();
            let out = out.clone();
            tokio::spawn(async move {
                let r = models.action(req).await;
                send(&out, ServerMsg::ActionResponse(r));
            });
        }
        ClientMsg::Confirm(c) => {
            let models = scripting.loaded().models.clone();
            let out = out.clone();
            tokio::spawn(async move {
                let r = models.confirm(c).await;
                send(&out, ServerMsg::ActionResponse(r));
            });
        }
        ClientMsg::Ping { nonce } => {
            send(out, ServerMsg::Pong { nonce });
        }
        _ => {
            send(
                out,
                error(ErrorCode::UnknownMessage, "unknown message type", None),
            );
        }
    }
    true
}
