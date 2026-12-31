//! The frontends' side of the socket. It blocks: async callers use a blocking task.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::{Frame, Info, Reply, Request, Size, Start};

/// How long the daemon may take to answer.
const ANSWER: Duration = Duration::from_secs(10);

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    /// No daemon, or one from before it had sessions.
    #[error(
        "cannot reach the daemon's agent sessions ({0}); restart it with `vett daemon restart`"
    )]
    Unreachable(io::Error),
    #[error("the connection to the daemon broke: {0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Refused(String),
}

/// What tells an agent that it runs inside another one: true of who launches it from there,
/// not of the session.
const NESTED: [&str; 15] = [
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_PERSONS_COREDUMP_FILTER",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
];

/// This process's environment, for a session it starts.
pub fn environment() -> Vec<(OsString, OsString)> {
    let nested = |k: &OsString| NESTED.iter().any(|n| k == n);
    std::env::vars_os().filter(|(k, _)| !nested(k)).collect()
}

/// Asks the daemon about its sessions. One connection per request.
#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
}

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    fn ask(&self, request: &Request) -> Result<(UnixStream, Reply), SessionError> {
        let mut stream = UnixStream::connect(&self.socket).map_err(SessionError::Unreachable)?;
        stream.set_read_timeout(Some(ANSWER))?;
        Frame::message(request)?.write(&mut stream)?;
        let reply = answer(&mut stream)?;
        stream.set_read_timeout(None)?;
        Ok((stream, reply))
    }

    pub fn list(&self) -> Result<Vec<Info>, SessionError> {
        match self.ask(&Request::List)?.1 {
            Reply::Sessions { sessions } => Ok(sessions),
            _ => Err(unexpected()),
        }
    }

    /// Starts a session: what it is, and the program whose `session attach` shows it.
    pub fn start(&self, start: Start) -> Result<(Info, Option<PathBuf>), SessionError> {
        match self.ask(&Request::Start(start))?.1 {
            Reply::Started { session, vett } => Ok((session, vett)),
            _ => Err(unexpected()),
        }
    }

    pub fn stop(&self, id: &str) -> Result<Info, SessionError> {
        match self.ask(&Request::Stop { id: id.to_owned() })?.1 {
            Reply::Stopped { session } => Ok(session),
            _ => Err(unexpected()),
        }
    }

    /// Hands `each` the sessions now and at every change, until it says `false` or the daemon
    /// is gone.
    pub fn watch(&self, mut each: impl FnMut(Vec<Info>) -> bool) -> Result<(), SessionError> {
        let (mut stream, mut reply) = self.ask(&Request::Watch)?;
        loop {
            let Reply::Sessions { sessions } = reply else {
                return Err(unexpected());
            };
            if !each(sessions) {
                return Ok(());
            }
            reply = answer(&mut stream)?;
        }
    }

    /// Attaches a terminal; see [`Request::Attach`].
    pub fn attach(
        &self,
        id: &str,
        size: Option<Size>,
        term: Vec<(String, String)>,
    ) -> Result<Attachment, SessionError> {
        let id = id.to_owned();
        let (stream, reply) = self.ask(&Request::Attach { id, size, term })?;
        let Reply::Attached { session } = reply else {
            return Err(unexpected());
        };
        let status = Arc::new(Mutex::new(None));
        Ok(Attachment {
            session,
            control: Control(Arc::new(Mutex::new(stream.try_clone()?))),
            output: Output {
                stream,
                left: Vec::new(),
                read: 0,
                status: status.clone(),
            },
            status,
        })
    }
}

fn unexpected() -> SessionError {
    SessionError::Refused("the daemon answered something else".into())
}

fn answer(stream: &mut UnixStream) -> Result<Reply, SessionError> {
    match Frame::read(stream)? {
        Some(Frame::Message(m)) => match serde_json::from_slice(&m).map_err(io::Error::other)? {
            Reply::Failed { message } => Err(SessionError::Refused(message)),
            reply => Ok(reply),
        },
        Some(_) => Err(unexpected()),
        None => Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
    }
}

/// An attached terminal: dropping its [`Control`]s and [`Output`] detaches it.
#[derive(Debug)]
pub struct Attachment {
    pub session: Info,
    pub output: Output,
    pub control: Control,
    /// The exit status, once the session ended. Still unset at the end of the output: the
    /// connection broke.
    pub status: Arc<Mutex<Option<i32>>>,
}

/// What the session's program writes, from its screen as it was at attaching.
#[derive(Debug)]
pub struct Output {
    stream: UnixStream,
    left: Vec<u8>,
    read: usize,
    status: Arc<Mutex<Option<i32>>>,
}

impl Read for Output {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.read == self.left.len() {
            match Frame::read(&mut self.stream)? {
                Some(Frame::Output(bytes)) => (self.left, self.read) = (bytes, 0),
                Some(Frame::Exit(code)) => {
                    *self.status.lock().unwrap_or_else(PoisonError::into_inner) = Some(code);
                    return Ok(0);
                }
                Some(_) => {}
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.left.len() - self.read);
        buf[..n].copy_from_slice(&self.left[self.read..self.read + n]);
        self.read += n;
        Ok(n)
    }
}

/// Input and sizes for the session. Written to, it takes input.
#[derive(Debug, Clone)]
pub struct Control(Arc<Mutex<UnixStream>>);

impl Control {
    fn send(&self, frame: &Frame) -> io::Result<()> {
        let mut stream = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        frame.write(&mut *stream)
    }

    pub fn resize(&self, size: Size) -> io::Result<()> {
        self.send(&Frame::Resize(size))
    }

    /// Leaves the session, which goes on.
    pub fn detach(&self) {
        let stream = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = stream.shutdown(Shutdown::Both);
    }
}

impl Write for Control {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.send(&Frame::Input(buf.to_vec()))?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
