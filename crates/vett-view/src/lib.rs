//! Frontend tab views.
//!
//! Each frontend (TUI, GUI, later mobile) runs tab views locally. A view is Luau inside the
//! same packages the daemon loads, exported per surface:
//!
//! ```luau
//! views = { ["items-tui"] = require("./tui") }   -- "<tab>.<surface>" once allowed
//! ```
//!
//! A view is a table: `init(tab_info) -> state` (optional), `render(model) -> widget tree`
//! (required) and `keys = { [key] = { help, run = function(model) return effects end } }`
//! (optional).
//!
//! # Calling conventions
//!
//! The host passes exactly one argument to an export function, so `render`, `init` and key
//! handlers receive one table. For render and keys it is the model, with the view state at
//! `model.state`. When the host gains multi-argument calls the second argument will be the
//! state too, so `function(model, state) state = state or model.state ... end` works with
//! both.
//!
//! # The model
//!
//! `{ tab, title, columns, rows, total, shown, rule_counts, error, query, query_problems,
//! focus, cursor, cursor_row, window, selected, focused, state }`. `rows` are filtered by
//! the instance's query and the frontend's project focus, sorted by the query; each is its
//! cells plus `id`, `tag` and `prompt`. Indices are 1-based.
//!
//! # Windowing
//!
//! By default every filtered row goes to Luau. A frontend that knows its visible height
//! calls [`TabView::set_window_height`]; then `rows` holds only the window
//! (`window = { first, count, height }`, `first` 1-based into the filtered rows), `shown`
//! still counts every filtered row, `cursor` is absolute and `cursor_row` is the cursor's
//! index into `rows`. The window scrolls to keep the cursor visible. This keeps a render's
//! cost bounded by the screen, not the model.
//!
//! # Effects
//!
//! A key handler returns any of `state`, `action` (+ `args`, `rows`, `dry_run`), `query`,
//! `open_tab`, `notify`, `copy`, `open_url`. See [`Effect`].
//!
//! # Power
//!
//! The view host has only the [`prims`] registry (`view.now`, `view.format_age`): no daemon
//! primitive is reachable from a view. Actions go to the daemon as [`Effect::Action`].

mod effect;
mod error;
mod host;
mod keymap;
mod model;
pub mod prims;
mod view;

pub use effect::{EFFECT_KEYS, Effect};
pub use error::ViewError;
pub use host::{ViewHost, ViewHostBuilder};
pub use keymap::{Builtin, KeyMap};
pub use model::{ViewModel, Window, row_json};
pub use prims::format_age;
pub use view::{DEFAULT_PAGE, DefaultView, KeyHelp, Move, PROJECT_FIELD, TabView};
