//! What goes wrong inside a view. Never fatal to the frontend: show [`ViewError::to_text`]
//! in place of the tab.

use vett_engine::PrimError;

/// A view failed. The tab instance is still usable; the next render may succeed.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ViewError {
    /// A Luau function of the view (`init`, `render` or a key's `run`) failed: an error it
    /// raised, a budget it exceeded (time, instructions, memory), or a value that is not
    /// data.
    #[error("view `{view}` failed in {phase}: {error}")]
    Call {
        /// The view's export name.
        view: String,
        /// `init`, `render` or `key <name>`.
        phase: String,
        /// The host's error.
        error: PrimError,
    },
    /// `render` returned something that is not a widget tree of this surface.
    #[error("view `{view}` rendered an invalid widget tree at `{path}`: {message}")]
    Tree {
        /// The view's export name.
        view: String,
        /// Where in the tree, e.g. `children[2].text`; `.` for the root.
        path: String,
        /// What was wrong there.
        message: String,
    },
    /// A key handler returned effects that do not parse.
    #[error("view `{view}` key `{key}` returned bad effects: {message}")]
    Effects {
        /// The view's export name.
        view: String,
        /// The key pressed.
        key: String,
        /// What was wrong.
        message: String,
    },
}

impl ViewError {
    /// The view this error came from.
    pub fn view(&self) -> &str {
        match self {
            ViewError::Call { view, .. }
            | ViewError::Tree { view, .. }
            | ViewError::Effects { view, .. } => view,
        }
    }

    /// Plain text for showing in place of the tab: a headline, then the details.
    pub fn to_text(&self) -> String {
        match self {
            ViewError::Call { view, phase, error } => {
                format!("view `{view}` failed in {phase}\n\n{error}")
            }
            ViewError::Tree {
                view,
                path,
                message,
            } => format!("view `{view}` rendered an invalid widget tree\n\nat `{path}`: {message}"),
            ViewError::Effects { view, key, message } => {
                format!("view `{view}`: key `{key}` returned bad effects\n\n{message}")
            }
        }
    }
}
