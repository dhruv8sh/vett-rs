//! The connection to the computer: the shared session of `vett-gui`, over TLS, with what a
//! phone needs beside it. A network that vanished without a word is noticed by pings.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Notify, mpsc};
use tokio::time::Instant;
use vett_client::Client;
use vett_client::models::{ModelSender, ModelSession};
use vett_gui::scripted::launch::Launcher;
use vett_gui::scripted::session::{self, Bridge, Connect, Waker, Wiring};
use vett_paths::Paths;
use vett_protocol::{ServerMsg, Surface};
use vett_view::{Launch, NotLaunched, Remote, ViewHost};

use crate::kept::Kept;

/// How often a quiet connection is asked whether it is still there.
const PING_EVERY: Duration = Duration::from_secs(15);
/// How long the answer may take.
const PONG_WITHIN: Duration = Duration::from_secs(8);
/// The same when the person just came back to the app.
const PONG_WITHIN_NOW: Duration = Duration::from_secs(3);

/// `launch` effects: a phone has no terminal of the computer's.
struct OnTheComputer;

impl Launcher for OnTheComputer {
    fn launch(
        &self,
        l: Launch,
    ) -> Pin<Box<dyn Future<Output = Result<String, NotLaunched>> + Send + '_>> {
        let what = match l {
            Launch::Agent(_) => "An agent session",
            Launch::Terminal { .. } => "A terminal",
            Launch::Editor { .. } => "The editor",
        };
        let why = format!("{what} opens on the computer only.");
        Box::pin(std::future::ready(Err(NotLaunched::Failed(why))))
    }
}

/// A running session, and a way to have it look at its connection again.
pub struct Link {
    pub bridge: Bridge,
    check: Arc<Notify>,
    hurry: Arc<Notify>,
}

impl Link {
    /// A link to a session that is only these channels.
    #[cfg(test)]
    pub fn of(bridge: Bridge) -> Self {
        Self {
            bridge,
            check: Arc::default(),
            hurry: Arc::default(),
        }
    }

    /// The person came back to the app: the connection may be long gone.
    pub fn resumed(&self) {
        self.check.notify_one();
        self.hurry.notify_one();
    }
}

/// The session with the computer behind `client`; `kept` is what shows without it.
pub fn paired(client: Client, kept: Arc<Kept>, waker: impl Waker) -> Link {
    let check = Arc::new(Notify::new());
    let (to, again) = (client.clone(), check.clone());
    let connect: Connect = Arc::new(move |info| {
        let (client, check) = (to.clone(), again.clone());
        Box::pin(async move { Ok(watched(client.models(info).await?, check)) })
    });
    start(client, connect, Some(kept), check, waker)
}

/// The session with this machine's own daemon, for the preview.
pub fn local(paths: &Paths, waker: impl Waker) -> Link {
    let socket = paths.models_socket();
    let connect: Connect = Arc::new(move |info| {
        let socket = socket.clone();
        Box::pin(async move { vett_client::models::connect(&socket, info).await })
    });
    let client = Client::new(paths.socket());
    start(client, connect, None, Arc::new(Notify::new()), waker)
}

fn start(
    client: Client,
    connect: Connect,
    kept: Option<Arc<Kept>>,
    check: Arc<Notify>,
    waker: impl Waker,
) -> Link {
    let (remote, events) = Remote::new(client.clone(), Surface::Mobile);
    let hurry = Arc::new(Notify::new());
    let wiring = Wiring {
        surface: Surface::Mobile,
        connect,
        launcher: Arc::new(OnTheComputer),
        keeper: kept.clone().map(|k| k as Arc<dyn session::Keeper>),
        hurry: hurry.clone(),
    };
    let views = remote.clone();
    let factory: vett_gui::scripted::shell::HostFactory = Arc::new(move || {
        let (remote, kept) = (views.clone(), kept.clone());
        Box::pin(async move {
            let source = remote.source().await;
            let source = match kept {
                Some(kept) => kept.views(source),
                None => source,
            };
            ViewHost::with_source(Surface::Mobile, source)
        })
    });
    let packages = Some((remote, events));
    Link {
        bridge: session::spawn_with(waker, wiring, factory, Some(client), packages),
        check,
        hurry,
    }
}

/// `session`, ending when the computer stops answering.
fn watched(mut session: ModelSession, check: Arc<Notify>) -> ModelSession {
    let (tx, rx) = mpsc::channel(1024);
    let messages = std::mem::replace(&mut session.messages, rx);
    tokio::spawn(watch(messages, tx, session.sender.clone(), check));
    session
}

async fn watch(
    mut messages: mpsc::Receiver<ServerMsg>,
    out: mpsc::Sender<ServerMsg>,
    sender: ModelSender,
    check: Arc<Notify>,
) {
    let mut ask = Instant::now() + PING_EVERY;
    // When the answer to the last question is overdue.
    let mut due: Option<Instant> = None;
    loop {
        let patience = tokio::select! {
            m = messages.recv() => {
                let Some(m) = m else { return };
                due = None;
                ask = Instant::now() + PING_EVERY;
                if out.send(m).await.is_err() {
                    return;
                }
                continue;
            }
            () = tokio::time::sleep_until(due.unwrap_or(ask)) => {
                if due.is_some() {
                    return;
                }
                PONG_WITHIN
            }
            () = check.notified() => PONG_WITHIN_NOW,
            () = out.closed() => return,
        };
        let asked = tokio::time::timeout(patience, sender.ping(0)).await;
        if !matches!(asked, Ok(Ok(()))) {
            return;
        }
        due = Some(Instant::now() + patience);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session over a pipe whose other end answers nothing after the handshake.
    async fn silent() -> (ModelSession, tokio::io::DuplexStream) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (near, mut far) = tokio::io::duplex(1 << 16);
        let info = vett_protocol::ClientInfo {
            surface: Surface::Mobile,
            version: "1".into(),
        };
        let open = tokio::spawn(vett_client::models::open(near, info));
        let mut buf = [0u8; 4096];
        assert!(far.read(&mut buf).await.unwrap() > 0, "hello");
        let welcome = vett_protocol::Welcome {
            version: vett_protocol::PROTOCOL_VERSION,
            session: vett_protocol::SessionId("s".into()),
            capabilities: Vec::new(),
        };
        for m in [
            ServerMsg::Welcome(welcome),
            ServerMsg::Catalogue(vett_protocol::Catalogue {
                tabs: Vec::new(),
                rev: 1,
            }),
            ServerMsg::Diagnostics {
                diagnostics: Vec::new(),
            },
        ] {
            let line = vett_protocol::framing::encode_line(&m, 1 << 16).unwrap();
            far.write_all(&line).await.unwrap();
        }
        (open.await.unwrap().unwrap(), far)
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_that_went_silent_ends() {
        let (session, _far) = silent().await;
        let check = Arc::new(Notify::new());
        let mut session = watched(session, check.clone());
        let began = Instant::now();
        assert!(session.messages.recv().await.is_none());
        assert_eq!(began.elapsed().as_secs(), 15 + 8);

        // Sooner when the person comes back to the app.
        let (session, _far) = silent().await;
        let mut session = watched(session, check.clone());
        let began = Instant::now();
        check.notify_one();
        assert!(session.messages.recv().await.is_none());
        assert_eq!(began.elapsed().as_secs(), 3);
    }

    #[tokio::test]
    async fn launches_say_where_they_open() {
        let l = Launch::Terminal { path: "/x".into() };
        let Err(NotLaunched::Failed(why)) = OnTheComputer.launch(l).await else {
            panic!("launched");
        };
        assert_eq!(why, "A terminal opens on the computer only.");
    }
}
