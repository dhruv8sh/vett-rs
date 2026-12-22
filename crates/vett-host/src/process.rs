//! One running package process: JSON lines over its stdin and stdout, stderr to its log.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use vett_sdk::protocol::{Call, Error, MAX_MESSAGE, Message, Outcome};

use crate::context::Context;

/// How many requests one package may have waiting on vett at once.
const MAX_INBOUND: usize = 64;
/// Requests in a row that may time out before the process is considered wedged.
const MAX_TIMEOUTS: u32 = 3;
/// A package's log is rotated (keeping one old copy) past this size.
const MAX_LOG: u64 = 4 * 1024 * 1024;

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What answers a package's own requests.
#[async_trait::async_trait]
pub(crate) trait Inbound: Send + Sync {
    /// `context` is that of the request the package is serving, `None` when it names none
    /// that is still running.
    async fn handle(&self, context: Option<Context>, call: Call) -> Result<Value, Error>;
}

struct Pending {
    reply: oneshot::Sender<Outcome>,
    context: Context,
}

pub(crate) struct Conn {
    out: mpsc::Sender<Message>,
    /// `None` once the connection is gone.
    pending: Mutex<Option<HashMap<u64, Pending>>>,
    next: AtomicU64,
    timeouts: AtomicU32,
    /// Why the connection must be torn down.
    broken: watch::Sender<Option<String>>,
}

/// Forgets a request that nobody waits for any more (answered, timed out or cancelled).
struct Forget<'a>(&'a Conn, u64);

impl Drop for Forget<'_> {
    fn drop(&mut self) {
        if let Some(p) = lock(&self.0.pending).as_mut() {
            p.remove(&self.1);
        }
    }
}

fn gone() -> Error {
    Error::new("closed", "the package stopped while serving the request")
}

impl Conn {
    pub(crate) async fn request(
        &self,
        call: Call,
        context: Context,
        timeout: Duration,
    ) -> Result<Value, Error> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        match lock(&self.pending).as_mut() {
            Some(p) => p.insert(id, Pending { reply: tx, context }),
            None => return Err(gone()),
        };
        let _forget = Forget(self, id);
        let message = Message::Request {
            id,
            parent: None,
            call,
        };
        let answered = async {
            self.out.send(message).await.map_err(|_| gone())?;
            rx.await.map_err(|_| gone())
        };
        if let Ok(outcome) = tokio::time::timeout(timeout, answered).await {
            self.timeouts.store(0, Ordering::Relaxed);
            match outcome? {
                Outcome::Ok(v) => Ok(v),
                Outcome::Err(e) => Err(e),
            }
        } else {
            if self.timeouts.fetch_add(1, Ordering::Relaxed) + 1 >= MAX_TIMEOUTS {
                self.fail("it stopped answering");
            }
            Err(Error::new(
                "timeout",
                format!("the package did not answer within {timeout:?}"),
            ))
        }
    }

    /// Asks the supervisor to kill the process.
    pub(crate) fn fail(&self, why: impl Into<String>) {
        self.broken.send_if_modified(|b| {
            let first = b.is_none();
            if first {
                *b = Some(why.into());
            }
            first
        });
    }

    /// Resolves, with the reason, once the connection must be torn down.
    pub(crate) async fn broken(&self) -> String {
        let mut rx = self.broken.subscribe();
        match rx.wait_for(Option::is_some).await {
            Ok(why) => why.clone().unwrap_or_default(),
            Err(_) => String::new(),
        }
    }

    /// Fails every waiting request.
    pub(crate) fn close(&self) {
        lock(&self.pending).take();
    }
}

/// The process and its connection. Dropping it kills the process group.
pub(crate) struct Process {
    pub child: Child,
    pub conn: Arc<Conn>,
    group: Option<rustix::process::Pid>,
}

impl Process {
    /// Kills the package and whatever it started.
    pub(crate) fn kill(&mut self) {
        if let Some(group) = self.group.take() {
            let _ = rustix::process::kill_process_group(group, rustix::process::Signal::KILL);
        }
        let _ = self.child.start_kill();
        self.conn.close();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.kill();
    }
}

pub(crate) async fn spawn(
    program: &Path,
    name: &str,
    dir: &Path,
    log: &Path,
    inbound: Arc<dyn Inbound>,
) -> io::Result<Process> {
    let mut command = Command::new(program);
    command
        .current_dir(dir)
        .env("VETT_PACKAGE", name)
        .env("VETT_PACKAGE_DIR", dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    // A binary just written can be briefly "busy" while another thread's fork holds it.
    let mut tries = 0;
    let mut child = loop {
        match command.spawn() {
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && tries < 20 => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            other => break other?,
        }
    };
    let group = child
        .id()
        .and_then(|id| i32::try_from(id).ok())
        .and_then(rustix::process::Pid::from_raw);
    let (Some(stdin), Some(stdout), Some(stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(io::Error::other("the package's pipes are missing"));
    };
    let (out, queued) = mpsc::channel(64);
    let conn = Arc::new(Conn {
        out,
        pending: Mutex::new(Some(HashMap::new())),
        next: AtomicU64::new(1),
        timeouts: AtomicU32::new(0),
        broken: watch::channel(None).0,
    });
    tokio::spawn(write(stdin, queued, Arc::downgrade(&conn)));
    tokio::spawn(read(stdout, conn.clone(), inbound));
    tokio::spawn(keep_log(stderr, log.to_path_buf()));
    Ok(Process { child, conn, group })
}

async fn write(
    mut stdin: ChildStdin,
    mut queued: mpsc::Receiver<Message>,
    conn: std::sync::Weak<Conn>,
) {
    // Ends when the connection is dropped, which closes the package's stdin.
    while let Some(message) = queued.recv().await {
        let line = match serde_json::to_vec(&message) {
            Ok(mut line) if (line.len() as u64) < MAX_MESSAGE => {
                line.push(b'\n');
                line
            }
            _ => {
                let Some(conn) = conn.upgrade() else { return };
                match message {
                    // The waiting caller learns why; the package gets an error instead.
                    Message::Request { id, .. } => {
                        if let Some(p) = lock(&conn.pending).as_mut().and_then(|p| p.remove(&id)) {
                            let _ = p.reply.send(Outcome::Err(too_large()));
                        }
                    }
                    Message::Response { id, .. } => {
                        let _ = conn.out.try_send(Message::Response {
                            id,
                            result: Outcome::Err(too_large()),
                        });
                    }
                }
                continue;
            }
        };
        if let Err(e) = async { stdin.write_all(&line).await }.await {
            if let Some(conn) = conn.upgrade() {
                conn.fail(format!("cannot write to it: {e}"));
            }
            return;
        }
    }
}

fn too_large() -> Error {
    Error::new(
        "too_large",
        "the message is larger than the protocol allows",
    )
}

async fn read(stdout: ChildStdout, conn: Arc<Conn>, inbound: Arc<dyn Inbound>) {
    let mut input = BufReader::new(stdout);
    let slots = Arc::new(Semaphore::new(MAX_INBOUND));
    let mut line = Vec::new();
    let why = loop {
        line.clear();
        match (&mut input)
            .take(MAX_MESSAGE)
            .read_until(b'\n', &mut line)
            .await
        {
            Ok(0) => break "it closed its output".to_owned(),
            Ok(_) if line.last() != Some(&b'\n') => {
                break "it sent a truncated or oversized message".to_owned();
            }
            Ok(_) => {}
            Err(e) => break format!("cannot read from it: {e}"),
        }
        match serde_json::from_slice::<Message>(&line) {
            Ok(Message::Response { id, result }) => {
                let waiting = lock(&conn.pending).as_mut().and_then(|p| p.remove(&id));
                if let Some(p) = waiting {
                    let _ = p.reply.send(result);
                }
            }
            Ok(Message::Request { id, parent, call }) => {
                let context = parent.and_then(|parent| {
                    lock(&conn.pending)
                        .as_ref()
                        .and_then(|p| p.get(&parent).map(|p| p.context.clone()))
                });
                let permit = slots.clone().try_acquire_owned();
                let inbound = inbound.clone();
                let out = conn.out.clone();
                // Never awaited here: a nested request needs this loop to read on.
                tokio::spawn(async move {
                    let result = match permit {
                        Ok(_permit) => inbound.handle(context, call).await,
                        Err(_) => Err(Error::new("busy", "too many requests to vett at once")),
                    };
                    let result = match result {
                        Ok(v) => Outcome::Ok(v),
                        Err(e) => Outcome::Err(e),
                    };
                    // Fails only when the package is gone.
                    let _ = out.send(Message::Response { id, result }).await;
                });
            }
            Err(e) => break format!("it sent something that is not a message: {e}"),
        }
    };
    conn.fail(why);
    conn.close();
}

async fn keep_log(mut stderr: ChildStderr, path: std::path::PathBuf) {
    let open = || async {
        tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .await
    };
    let mut file = open().await.ok();
    let mut size = tokio::fs::metadata(&path).await.map_or(0, |m| m.len());
    let mut buf = vec![0; 8 * 1024];
    loop {
        let n = match stderr.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if size > MAX_LOG {
            drop(file.take());
            let _ = tokio::fs::rename(&path, path.with_extension("log.1")).await;
            file = open().await.ok();
            size = 0;
        }
        // Keep draining even without a log, so the package never blocks on stderr.
        if let Some(f) = &mut file
            && f.write_all(&buf[..n]).await.is_ok()
            && f.flush().await.is_ok()
        {
            size += n as u64;
        }
    }
}
