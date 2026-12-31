//! Agent sessions. The daemon owns them ([`host`]): it runs each agent on a pseudo-terminal
//! and keeps its screen, so closing or crashing a window, the app or the CLI that launched it
//! does not end it. Frontends start, list, watch, stop and attach to sessions over a Unix
//! socket ([`Client`]).
//!
//! A connection carries one [`Request`] and its [`Reply`]. After [`Request::Attach`] it stays
//! open: output and the exit status come one way, input and sizes go the other, and closing it
//! detaches. Everything is in frames: a kind, a length (`u32`, big endian) and that many bytes.

mod client;
#[cfg(feature = "host")]
pub mod host;
mod replies;

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

pub use client::{Attachment, Client, Control, Output, SessionError, environment};
pub use replies::replies;

/// Rows and columns.
pub type Size = (u16, u16);

/// A session to start.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start {
    /// What people call it: its task, or the name of its directory.
    pub title: String,
    #[serde(default)]
    pub task: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    pub cwd: PathBuf,
    /// The program and its arguments.
    pub command: Vec<OsString>,
    /// The whole environment it runs with; see [`environment`].
    pub env: Vec<(OsString, OsString)>,
    /// Pasted into the program's input, once, when it takes pastes. It is not sent: that is
    /// for the person to do.
    #[serde(default)]
    pub paste: Option<String>,
    /// Starts the program without waiting for a terminal to show it.
    #[serde(default)]
    pub at_once: bool,
}

/// How a session is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum State {
    /// Its program starts when the first terminal attaches, or shortly without one.
    Waiting,
    Running {
        pid: u32,
    },
    Ended {
        code: i32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Info {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub task: Option<String>,
    #[serde(default)]
    pub project: Option<String>,
    pub cwd: PathBuf,
    pub command: Vec<String>,
    #[serde(flatten)]
    pub state: State,
    /// Unix seconds.
    pub started_at: u64,
    pub size: Size,
    /// The terminals attached to it.
    pub attached: usize,
}

impl Info {
    pub fn ended(&self) -> bool {
        matches!(self.state, State::Ended { .. })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "ask", rename_all = "snake_case")]
pub enum Request {
    List,
    /// The sessions now, and again whenever they change.
    Watch,
    Start(Start),
    /// `id` may also be a title no other session has.
    Stop {
        id: String,
    },
    Attach {
        id: String,
        /// The terminal's size. Without one it only looks on: it neither sizes the session nor
        /// starts its program, until it sends a size.
        size: Option<Size>,
        /// Variables that describe the terminal (`TERM`), for a program that has not started.
        #[serde(default)]
        term: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum Reply {
    Sessions {
        sessions: Vec<Info>,
    },
    Started {
        session: Info,
        /// The daemon's own program, whose `session attach` speaks to it.
        vett: Option<PathBuf>,
    },
    Stopped {
        session: Info,
    },
    Attached {
        session: Info,
    },
    Failed {
        message: String,
    },
}

/// The longest frame. A prompt may be 120 KiB, and its bytes are written as numbers.
const MAX_FRAME: u32 = 16 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Frame {
    /// A [`Request`] or [`Reply`] as JSON.
    Message(Vec<u8>),
    Output(Vec<u8>),
    Input(Vec<u8>),
    Resize(Size),
    Exit(i32),
}

impl Frame {
    pub(crate) fn message(m: &impl Serialize) -> io::Result<Self> {
        Ok(Self::Message(serde_json::to_vec(m)?))
    }

    pub(crate) fn write(&self, to: &mut impl Write) -> io::Result<()> {
        let small;
        let (kind, body): (u8, &[u8]) = match self {
            Self::Message(b) => (b'm', b),
            Self::Output(b) => (b'o', b),
            Self::Input(b) => (b'i', b),
            Self::Resize((rows, cols)) => {
                small = (u32::from(*rows) << 16 | u32::from(*cols)).to_be_bytes();
                (b'r', &small)
            }
            Self::Exit(code) => {
                small = code.to_be_bytes();
                (b'x', &small)
            }
        };
        let len = u32::try_from(body.len()).ok().filter(|n| *n <= MAX_FRAME);
        let len = len.ok_or_else(|| io::Error::other("the message is too long"))?;
        let mut bytes = Vec::with_capacity(body.len() + 5);
        bytes.push(kind);
        bytes.extend_from_slice(&len.to_be_bytes());
        bytes.extend_from_slice(body);
        to.write_all(&bytes)?;
        to.flush()
    }

    /// The next frame; `None` when the other side closed the connection between two.
    pub(crate) fn read(from: &mut impl Read) -> io::Result<Option<Self>> {
        let mut kind = [0u8; 1];
        loop {
            match from.read(&mut kind) {
                Ok(0) => return Ok(None),
                Ok(_) => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let mut len = [0u8; 4];
        from.read_exact(&mut len)?;
        let len = u32::from_be_bytes(len);
        if len > MAX_FRAME {
            return Err(io::Error::other("the message is too long"));
        }
        let mut body = Vec::new();
        from.take(u64::from(len)).read_to_end(&mut body)?;
        if body.len() != len as usize {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let four = || <[u8; 4]>::try_from(&body[..]).map_err(|_| io::Error::other("a bad frame"));
        Ok(Some(match kind[0] {
            b'm' => Self::Message(body),
            b'o' => Self::Output(body),
            b'i' => Self::Input(body),
            b'r' => {
                let [a, b, c, d] = four()?;
                Self::Resize((u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d])))
            }
            b'x' => Self::Exit(i32::from_be_bytes(four()?)),
            _ => return Err(io::Error::other("an unknown frame")),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_come_back_as_they_were_written() {
        let frames = [
            Frame::Message(b"{}".to_vec()),
            Frame::Output(vec![0, 255, 27]),
            Frame::Input(Vec::new()),
            Frame::Resize((24, 300)),
            Frame::Exit(-1),
        ];
        let mut bytes = Vec::new();
        for f in &frames {
            f.write(&mut bytes).unwrap();
        }
        let mut from = &bytes[..];
        for f in &frames {
            assert_eq!(Frame::read(&mut from).unwrap().as_ref(), Some(f));
        }
        assert_eq!(Frame::read(&mut from).unwrap(), None);
        assert!(Frame::read(&mut &bytes[..4]).is_err(), "cut short");
        assert!(Frame::read(&mut &[b'o', 255, 0, 0, 0][..]).is_err());
    }
}
