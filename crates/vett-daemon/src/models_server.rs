//! The tab-model protocol server: `vett-models.sock`, newline-delimited JSON
//! (`vett_protocol::framing`), same-user peers only.
//!
//! A session starts with `hello`; the server answers `welcome`, the catalogue and the
//! diagnostics. `subscribe` sends the tab's snapshot, then every delta; a subscriber that
//! falls behind gets a fresh snapshot instead of a gap. Until the tab was fetched for this
//! session its snapshot is empty, at revision 0 (loading): what an earlier session left may
//! be long out of date. Once it was, its rows stay while it is fetched again. Actions and confirmations run
//! concurrently and answer by request id. The catalogue is that of the surface `hello` named:
//! `mobile.ron` arranges a phone's. A package reload resends the catalogue and
//! diagnostics and a snapshot for every subscribed tab.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UnixListener;
use tokio::sync::{broadcast, mpsc};
use tokio::task::JoinHandle;
use vett_engine::Reach;
use vett_protocol::framing::{LineDecoder, encode_line};
use vett_protocol::{
    ClientMsg, ErrorCode, ModelSnapshot, PROTOCOL_VERSION, ProtocolError, ServerMsg, SessionId,
    Surface, TabId, Welcome,
};

use crate::packages::PackageRuntime;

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
    runtime: Arc<PackageRuntime>,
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
                            tokio::spawn(session(stream, runtime.clone(), id, Reach::Everything, shutdown.clone()));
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

/// The tabs fetched since a session began, whose rows it may show.
#[derive(Clone, Default)]
struct Fetched(Arc<Mutex<HashSet<TabId>>>);

impl Fetched {
    fn has(&self, tab: &TabId) -> bool {
        let tabs = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        tabs.contains(tab)
    }

    fn add(&self, tab: TabId) {
        let mut tabs = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        tabs.insert(tab);
    }
}

/// Forwards a tab's deltas; on lag, sends a fresh snapshot and carries on. A tab not in
/// `fetched` is loading until its next refresh ends, well or not.
fn forward(
    runtime: &Arc<PackageRuntime>,
    tab: TabId,
    out: Out,
    fetched: Fetched,
) -> Option<JoinHandle<()>> {
    let models = runtime.loaded().models.clone();
    let (snap, mut rx) = models.subscribe(&tab).ok()?;
    let wait = !fetched.has(&tab);
    let first = if wait {
        ModelSnapshot {
            columns: snap.columns,
            ..ModelSnapshot::empty(tab.clone())
        }
    } else {
        snap
    };
    if !send(&out, ServerMsg::Snapshot(first)) {
        return None;
    }
    // What the snapshot shows may be old (nobody watched the tab): refresh it now.
    runtime.schedule(tab.clone());
    Some(tokio::spawn(async move {
        if wait {
            // Every refresh publishes one delta, also when nothing changed or it failed.
            if let Err(broadcast::error::RecvError::Closed) = rx.recv().await {
                return;
            }
            let Ok((snap, again)) = models.subscribe(&tab) else {
                return;
            };
            rx = again;
            fetched.add(tab.clone());
            if !send(&out, ServerMsg::Snapshot(snap)) {
                return;
            }
        }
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

fn hello_messages(runtime: &PackageRuntime, id: SessionId, surface: &Surface) -> Vec<ServerMsg> {
    vec![
        ServerMsg::Welcome(Welcome {
            version: PROTOCOL_VERSION,
            session: id,
            capabilities: vec!["actions".into(), "confirm".into()],
        }),
        ServerMsg::Catalogue(runtime.loaded().models.catalogue_for(surface)),
        ServerMsg::Diagnostics {
            diagnostics: runtime.diagnostics(),
        },
    ]
}

/// One client's session on `stream`. With less than [`Reach::Everything`] (a paired
/// device's) its actions are held to that, and the daemon's own events stay here.
pub(crate) async fn session<S>(
    stream: S,
    runtime: Arc<PackageRuntime>,
    id: SessionId,
    reach: Reach,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) where
    S: AsyncRead + AsyncWrite + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(stream);
    let (out, mut outbox) = mpsc::channel::<ServerMsg>(OUTBOX);
    let writer = tokio::spawn(async move {
        while let Some(msg) = outbox.recv().await {
            match encode_line(&msg, MAX_LINE) {
                Ok(line) => {
                    let sent = wr.write_all(&line).await;
                    // Over TLS a written line may still sit in a buffer.
                    if sent.is_err() || wr.flush().await.is_err() {
                        return;
                    }
                }
                Err(e) => tracing::error!(error = %e, "model message too large to send"),
            }
        }
    });
    let mut dec = LineDecoder::new(MAX_LINE);
    let mut buf = vec![0u8; 64 << 10];
    // Whose session it is, once it said so.
    let mut surface: Option<Surface> = None;
    let mut subs: HashMap<TabId, JoinHandle<()>> = HashMap::new();
    let fetched = Fetched::default();
    let mut generation = runtime.generation();
    let mut events = runtime.events();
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
                    let Some(surface) = &surface else {
                        let ClientMsg::Hello(h) = msg else {
                            send(&out, error(ErrorCode::HandshakeRequired, "send `hello` first", None));
                            continue;
                        };
                        if let Err(e) = h.check() {
                            send(&out, error(ErrorCode::IncompatibleVersion, e.to_string(), None));
                            break 'session;
                        }
                        for m in hello_messages(&runtime, id.clone(), &h.client.surface) { send(&out, m); }
                        surface = Some(h.client.surface);
                        continue;
                    };
                    if !handle(msg, &runtime, (surface, reach), &out, (&mut subs, &fetched)) { break 'session; }
                }
            }
            r = generation.changed() => {
                if r.is_err() { break; }
                if let Some(surface) = &surface {
                    send(&out, ServerMsg::Catalogue(runtime.loaded().models.catalogue_for(surface)));
                    send(&out, ServerMsg::Diagnostics { diagnostics: runtime.diagnostics() });
                    let tabs: Vec<TabId> = subs.keys().cloned().collect();
                    for tab in tabs {
                        if let Some(old) = subs.remove(&tab) { old.abort(); }
                        match forward(&runtime, tab.clone(), out.clone(), fetched.clone()) {
                            Some(h) => { subs.insert(tab, h); }
                            None => { send(&out, error(ErrorCode::UnknownTab, format!("tab `{tab}` is gone after a reload"), Some(tab))); }
                        }
                    }
                }
            }
            e = events.recv() => match e {
                Ok(m) => if surface.is_some() && reach == Reach::Everything && !send(&out, m) { break },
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
    runtime: &Arc<PackageRuntime>,
    (surface, reach): (&Surface, Reach),
    out: &Out,
    (subs, fetched): (&mut HashMap<TabId, JoinHandle<()>>, &Fetched),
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
            if let Some(h) = forward(runtime, tab.clone(), out.clone(), fetched.clone()) {
                subs.insert(tab, h);
            } else {
                let known = runtime.loaded().models.catalogue_for(surface).tabs;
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
            if runtime.loaded().models.tab(&tab).is_some() {
                runtime.schedule(tab);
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
            let models = runtime.loaded().models.clone();
            let out = out.clone();
            tokio::spawn(async move {
                let r = models.action_within(req, reach).await;
                send(&out, ServerMsg::ActionResponse(r));
            });
        }
        ClientMsg::Confirm(c) => {
            let models = runtime.loaded().models.clone();
            let out = out.clone();
            tokio::spawn(async move {
                let r = models.confirm_within(c, reach).await;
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
