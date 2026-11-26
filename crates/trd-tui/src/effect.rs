//! What [`update`](crate::app::update) asks the runtime to do. Effects are plain data, so
//! tests can assert on them; [`runtime`](crate::runtime) executes them.

use crate::msg::Resource;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Fetch a resource; answered with `Msg::Loaded` or `Msg::FetchFailed`.
    Fetch(Resource),
    /// Read a build log from `offset`; answered with `Msg::BuildLog` or `Msg::BuildLogFailed`.
    FetchBuildLog { id: String, offset: u64 },
    /// Answered with `Msg::Done(Done::BuildCancelled)` or `Msg::Failed`.
    CancelBuild { id: String },
    /// Open in the browser (`xdg-open`/`open`, detached); failures come back as `Msg::Failed`.
    OpenUrl(String),
    /// Leave the alternate screen and raw mode, run `program args...` on the real terminal,
    /// then restore the TUI. Answered with `Msg::Resumed { tag, .. }`.
    Suspend {
        program: String,
        args: Vec<String>,
        tag: String,
    },
    /// Write `initial` to a temporary file named `*{suffix}`, open it in `$VISUAL`/`$EDITOR`
    /// (default `vi`) with the TUI suspended, and read it back. Answered with
    /// `Msg::Edited { tag, .. }`.
    Edit {
        initial: String,
        suffix: String,
        tag: String,
    },
}
