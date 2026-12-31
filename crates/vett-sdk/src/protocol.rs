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
pub const PROTOCOL_VERSION: u32 = 2;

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
    /// A phone, drawn with egui as the desktop is, but narrow, touched and without keys.
    Mobile,
}

/// The area to draw in: cells in the terminal, logical pixels on the desktop and a phone.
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
    /// Draw a component of a page. Answered with [`FrameReply`].
    Frame(Box<FrameRequest>),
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

/// The modifier keys held.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[allow(clippy::struct_excessive_bools, reason = "independent keys")]
pub struct Mods {
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub shift: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ctrl: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub alt: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mac_cmd: bool,
    /// The key of shortcuts: `ctrl`, or `cmd` on a Mac.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub command: bool,
}

/// Input on a component. Places are from its top left, in points or cells.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "on", rename_all = "snake_case")]
pub enum FrameEvent {
    Move {
        x: f32,
        y: f32,
    },
    /// The pointer left the component.
    Leave,
    Button {
        x: f32,
        y: f32,
        /// 1 is the main one, 2 the secondary, 3 the middle.
        button: u8,
        down: bool,
        #[serde(default)]
        mods: Mods,
    },
    /// Turned by points on the desktop, by rows in the terminal; down is negative, as in
    /// egui.
    Wheel {
        dx: f32,
        dy: f32,
        #[serde(default)]
        mods: Mods,
    },
    /// `key` is egui's name on the desktop (`ArrowUp`), and as keys are written in
    /// `keymaps.ron` in the terminal (`up`, `ctrl+s`), where `mods` is empty.
    Key {
        key: String,
        down: bool,
        #[serde(default)]
        repeat: bool,
        #[serde(default)]
        mods: Mods,
    },
    Text {
        text: String,
    },
    Paste {
        text: String,
    },
    Copy,
    Cut,
}

impl FrameEvent {
    /// The modifiers held, where the event says.
    pub fn mods(&self) -> Option<Mods> {
        match self {
            Self::Button { mods, .. } | Self::Wheel { mods, .. } | Self::Key { mods, .. } => {
                Some(*mods)
            }
            _ => None,
        }
    }
}

/// One frame of a component. The package keeps what it needs between frames by `instance`,
/// `tab` and `id`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrameRequest {
    pub tab: String,
    /// The app that shows it.
    pub instance: String,
    /// The component, as the page's tree names it.
    pub id: String,
    pub surface: Surface,
    /// The page. Left out while it is as in the frame before; an answer of `no_view` asks
    /// for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<ViewContext>,
    pub size: Size,
    /// Pixels per point.
    pub scale: f32,
    /// Seconds, on a clock of the app's own.
    pub time: f64,
    /// The keyboard goes to it.
    pub focused: bool,
    /// The number of the picture the app has; 0 for none.
    #[serde(default)]
    pub have: u64,
    #[serde(default)]
    pub events: Vec<FrameEvent>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct FrameReply {
    pub number: u64,
    /// A [`Picture`](crate::drawing::Picture) as text; none when it is the one the app has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub picture: Option<String>,
    /// As a command answers.
    pub effects: Value,
    /// Draw again after this many seconds, though nothing happens.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub repaint_after: Option<f32>,
    /// The pointer over it: `hand`, `text`, ... or nothing.
    pub cursor: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_url: Option<String>,
    /// It is being typed in.
    pub wants_keys: bool,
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

/// A command of a tab. It is also an action others can name as `package:context:name`:
/// see [`Command::context`] and `docs/packages.md`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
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
    /// Shows or hides the highlighted row's details (`state.detail`): a click on a row runs
    /// it. One command of a tab, with a key.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub on_click: bool,
    /// What it applies to, the middle of `package:context:name`. Empty: `row` for an
    /// [`Command::on_item`] command, else `page`. A second tab of a package needs its own
    /// names (`run`, `runs`), and `detail` means the open detail pane.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub context: String,
    /// What a binding or another package may pass it, as the members of its `args`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Param>,
    /// Rows of others it can be run on, as `package:context` or `*:context` or `*`. A row
    /// action reached from elsewhere with none matching is refused.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepts: Vec<String>,
}

impl Command {
    /// The context in effect.
    pub fn context(&self) -> &str {
        match (self.context.as_str(), self.on_item) {
            ("", true) => "row",
            ("", false) => "page",
            (c, _) => c,
        }
    }

    /// Its name in the package's actions, `context:name`.
    pub fn id(&self) -> String {
        format!("{}:{}", self.context(), self.name)
    }

    /// See [`Command::on_click`].
    #[must_use]
    pub fn clicked(mut self) -> Self {
        self.on_click = true;
        self
    }

    #[must_use]
    pub fn in_context(mut self, context: &str) -> Self {
        context.clone_into(&mut self.context);
        self
    }

    #[must_use]
    pub fn with_param(mut self, param: Param) -> Self {
        self.params.push(param);
        self
    }

    #[must_use]
    pub fn accepting(mut self, from: &[&str]) -> Self {
        self.accepts = from.iter().map(|s| (*s).to_owned()).collect();
        self
    }
}

/// The type of a [`Param`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    #[default]
    String,
    Number,
    Integer,
    Boolean,
    /// A list of strings.
    Strings,
}

/// A parameter of an action.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Param {
    pub name: String,
    #[serde(rename = "type", default)]
    pub kind: ParamType,
    #[serde(default)]
    pub required: bool,
    /// Used when a binding leaves it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<Value>,
}

impl Param {
    pub fn new(name: &str, kind: ParamType) -> Self {
        Self {
            name: name.to_owned(),
            kind,
            required: false,
            default: None,
        }
    }

    #[must_use]
    pub fn required(mut self) -> Self {
        self.required = true;
        self
    }

    #[must_use]
    pub fn or(mut self, default: impl Into<Value>) -> Self {
        self.default = Some(default.into());
        self
    }
}

/// Where an action was triggered from, when that is not its own tab: `args.from`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActionContext {
    pub package: String,
    pub tab: String,
    /// The context the binding was pressed in, e.g. `row` or `page`.
    pub context: String,
    /// The highlighted row.
    #[serde(default)]
    pub focused: Option<Value>,
    /// The selected rows, in the order shown.
    #[serde(default)]
    pub selected: Vec<Value>,
    #[serde(default)]
    pub query: String,
    /// The focused projects.
    #[serde(default)]
    pub projects: Vec<String>,
}

impl ActionContext {
    /// The context in a command's `args`.
    pub fn of(args: &Value) -> Option<Self> {
        serde_json::from_value(args.get("from")?.clone()).ok()
    }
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
