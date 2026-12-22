//! The wire protocol between vett (the host) and a package.
//!
//! One JSON [`Message`] per line, both directions, over the package's stdin and stdout.
//! stderr is the package's log. Both sides may send requests; each numbers its own, so an
//! id is only unique per direction.

use std::io::{self, BufRead, Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Bumped on any incompatible change. The host refuses a package that answers `init` with
/// another version.
pub const PROTOCOL_VERSION: u32 = 1;

/// The largest message either side accepts.
pub const MAX_MESSAGE: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Request {
        id: u64,
        /// For a request a package makes while serving one of the host's: that request's
        /// id, so the host applies its initiator, dry-run and call depth.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent: Option<u64>,
        #[serde(flatten)]
        call: Call,
    },
    Response {
        id: u64,
        #[serde(flatten)]
        result: Outcome,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ok(Value),
    Err(Error),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Error {
    /// A stable identifier: `bad_request`, `unknown_method`, `denied`, `failed`, ...
    pub code: String,
    pub message: String,
}

impl Error {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }

    pub fn failed(message: impl Into<String>) -> Self {
        Self::new("failed", message)
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Tui,
    Gui,
}

/// The area to draw in: cells in the terminal, logical pixels on the desktop.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Size {
    pub width: f32,
    pub height: f32,
}

/// What a view call is about. Views keep no state in the package: `state` comes with every
/// call, so one process serves any number of frontends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ViewContext {
    pub tab: String,
    pub surface: Surface,
    pub size: Size,
    /// The tab's filtered rows and list state (`rows`, `cursor`, `selected`, `focused`, ...).
    pub model: Value,
    pub state: Value,
}

/// Every request, both directions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", content = "params", rename_all = "snake_case")]
pub enum Call {
    // Host to package.
    /// The first request. Answered with [`Declaration`].
    Init {
        protocol: u32,
        /// The package's `config.ron`, as JSON; `null` without one.
        config: Value,
    },
    /// Produce a tab's rows: answered with an array of objects.
    Source {
        tab: String,
    },
    /// Data beside a tab's rows (totals, queues), asked after [`Call::Source`] with the
    /// rows it produced. Answered with any value, `null` for none.
    Summary {
        tab: String,
        rows: Vec<Value>,
    },
    Action {
        tab: String,
        action: String,
        rows: Vec<Value>,
        args: Value,
        dry_run: bool,
    },
    /// Answered with a widget tree.
    Render(ViewContext),
    /// A key bound to `command` (see the keymap), answered with an effects object.
    Command {
        command: String,
        args: Value,
        view: ViewContext,
    },
    /// How an action the view started ended: `{ action, ok, value?, error? }`. Answered
    /// with an effects object (close a form, refresh, ...).
    ActionResult {
        view: ViewContext,
        result: Value,
    },
    /// Input on a canvas widget, answered with an effects object.
    Input {
        view: ViewContext,
        input: Input,
    },
    /// An exported function, called by another package or vett itself.
    Invoke {
        function: String,
        args: Value,
    },
    /// A daemon event the package subscribed to.
    Event {
        kind: String,
        payload: Value,
    },
    Shutdown,

    // Package to host.
    /// A vett primitive (`review.post`, `forge.set_milestone`, ...), capability checked.
    Primitive {
        name: String,
        args: Value,
    },
    /// Another package's exported function: `package.function`.
    Call {
        function: String,
        args: Value,
    },
    /// Show `tab` and run its `command` with `args`.
    Open {
        tab: String,
        command: Option<String>,
        args: Value,
    },
    /// The tab's drawing or data changed: ask again.
    Invalidate {
        tab: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Input {
    Key { key: String },
    Click { x: f32, y: f32, button: u8 },
    Scroll { x: f32, y: f32, delta: f32 },
}

/// What a package offers, from `init`. Its permissions and exported function names are in
/// `package.ron`, which the host reads without running the binary.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Declaration {
    pub protocol: u32,
    /// Tab id to tab specification (title, fields, columns, rules, actions, ...).
    #[serde(default)]
    pub tabs: serde_json::Map<String, Value>,
    /// Commands a key can be bound to, with their default keys.
    #[serde(default)]
    pub commands: Vec<Command>,
    /// Event kinds to receive; a trailing `*` matches a prefix.
    #[serde(default)]
    pub events: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub tab: String,
    pub name: String,
    #[serde(default)]
    pub keys: Vec<String>,
    /// One or two words, for the hint bar.
    pub short: String,
    /// The full description, for the help screen.
    pub help: String,
    /// Acts on the highlighted row rather than the tab as a whole.
    #[serde(default)]
    pub on_item: bool,
}

/// Writes one message and flushes.
pub fn write_message(w: &mut impl Write, m: &Message) -> io::Result<()> {
    let mut line = serde_json::to_vec(m)?;
    if line.len() as u64 >= MAX_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too large",
        ));
    }
    line.push(b'\n');
    w.write_all(&line)?;
    w.flush()
}

/// Reads one message; `None` at end of stream.
pub fn read_message(r: &mut impl BufRead) -> io::Result<Option<Message>> {
    let mut line = Vec::new();
    r.by_ref().take(MAX_MESSAGE).read_until(b'\n', &mut line)?;
    if line.is_empty() {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message truncated or too large",
        ));
    }
    Ok(Some(serde_json::from_slice(&line)?))
}
