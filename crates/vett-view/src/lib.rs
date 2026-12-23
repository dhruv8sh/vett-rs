//! Frontend tab views.
//!
//! Each frontend (TUI, GUI, later mobile) holds one [`TabView`] per open tab: its copy of
//! the model, the query, project focus, cursor, selection, form values and view state. What
//! a tab looks like comes from a package [`View`] (see [`ViewSource`]); a tab without one
//! is drawn by the surface's [`DefaultView`].
//!
//! # Windowing
//!
//! By default a view sees every filtered row. A frontend that knows its visible height
//! calls [`TabView::set_window_height`]; then [`ViewModel::rows`] holds only the window,
//! `shown` still counts every filtered row, and the window scrolls to keep the cursor
//! visible. This keeps a render's cost bounded by the screen, not the model.
//!
//! # Effects
//!
//! A key handler returns any of `state`, `action` (+ `args`, `rows`, `dry_run`), `query`,
//! `open_tab`, `notify`, `copy`, `open_url`, `form: { id, values }`. See [`Effect`].
//!
//! # Forms
//!
//! A `form` widget's values live in the [`TabView`], per form `id`, and survive deltas.
//! Views read them from [`ViewInput::forms`]. Shells call [`TabView::form_declare`],
//! [`TabView::form_set`] and [`TabView::form_submit`].

mod canvas;
mod components;
mod effect;
mod error;
mod feeds;
mod focus;
mod form;
mod format;
mod host;
mod keymap;
mod model;
mod pages;
mod progress;
pub mod remote;
mod tabkeys;
pub mod testing;
mod ui;
mod view;

pub use canvas::{
    CanvasColor, CanvasOp, CellRun, MAX_CANVAS_COORD, MAX_CANVAS_KEYS, MAX_CANVAS_OPS,
    MAX_CANVAS_TEXT, canvas_keys, canvas_ops,
};
pub use components::{Ask, Components, MIN_REPAINT, Place, Shown};
pub use effect::{EFFECT_KEYS, Effect, Launch};
pub use error::ViewError;
pub use feeds::Feeds;
pub use focus::{Focus, FocusAsk, FocusDialog, FocusItem, FocusStep, GroupChange};
pub use form::{FieldKind as FormFieldKind, FormError, FormField};
pub use format::format_age;
pub use host::{View, ViewFuture, ViewHost, ViewInput, ViewSource};
pub use keymap::{Builtin, KeyMap};
pub use model::{ViewModel, Window, row_json};
pub use pages::{Pages, page_not_shown};
pub use progress::{Progress, in_progress};
pub use remote::{Confirmation, Remote, ViewEvent};
pub use tabkeys::tab_chord;
pub use ui::{Appearance, COLOR_NAMES, GlobalKeys, NO_PACKAGES, Theme, UiConfig};
pub use vett_api::Input;
pub use view::{DEFAULT_PAGE, DefaultView, KeyHelp, KeyText, Move, PROJECT_FIELD, Scope, TabView};
