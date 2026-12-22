//! Frontend tab views.
//!
//! Each frontend (TUI, GUI, later mobile) runs tab views locally. A view is Luau inside the
//! same packages the daemon loads, exported per surface:
//!
//! ```luau
//! views = { ["items.tui"] = require("./tui"), ["items.gui"] = require("./gui") }
//! ```
//!
//! A view is a table: `init(tab_info) -> state` (optional), `render(model, state) -> widget
//! tree` (required) and `keys = { [key] = { help, run = function(model, state) return
//! effects end } }` (optional). The state is also at `model.state`. Any key name works,
//! including ones containing `.`.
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
//! `open_tab`, `notify`, `copy`, `open_url`, `form = { id, values }`. See [`Effect`].
//!
//! # Forms
//!
//! A `form` widget's values live in Rust, per instance and form `id`, and survive deltas.
//! Views read them as `state.forms[id]` (also `model.forms`). Shells call
//! [`TabView::form_declare`], [`TabView::form_set`] and [`TabView::form_submit`].
//!
//! # Power
//!
//! The view host has only the [`prims`] registry (`view.now`, `view.format_age`): no daemon
//! primitive is reachable from a view. Actions go to the daemon as [`Effect::Action`].

mod effect;
mod error;
mod form;
mod host;
mod keymap;
mod model;
pub mod prims;
mod tabkeys;
mod view;

pub use effect::{EFFECT_KEYS, Effect, Launch};
pub use error::ViewError;
pub use form::{FieldKind as FormFieldKind, FormError, FormField};
pub use host::{ViewHost, ViewHostBuilder};
pub use keymap::{Builtin, KeyMap};
pub use model::{ViewModel, Window, row_json};
pub use prims::format_age;
pub use tabkeys::tab_chord;
pub use view::{DEFAULT_PAGE, DefaultView, KeyHelp, Move, PROJECT_FIELD, Scope, TabView};
