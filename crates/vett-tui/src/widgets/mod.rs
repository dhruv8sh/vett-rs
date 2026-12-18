//! Reusable building blocks for views.
//!
//! - [`selection::ListSelection`]: cursor + checked keys of a list, [`selection::Nav`] moves.
//! - [`table::SelectableTable`]: a table drawing a cursor and optional checkboxes.
//! - [`modal`]: [`modal::ConfirmDialog`], [`modal::Notice`], [`modal::Picker`] and their [`modal::Button`]s.
//! - [`input::InputDialog`]: a dialog of labelled [`input::TextField`]s.
//! - [`textarea::TextArea`]: a multi-line text editor.
//! - [`filter::Filter`]: a list pane's `/` filter.
//! - [`hits::HitMap`]: what the last frame drew where, for mouse clicks and hover.
//! - [`who::Who`]: the Who and Context rows of the start dialogs.

pub mod filter;
pub mod hits;
pub mod input;
pub mod modal;
pub mod selection;
pub mod table;
pub mod textarea;
pub mod who;

pub use filter::{Filter, FilterKey};
pub use hits::{Hit, HitMap, Hover, LogPane, ModalHit, PaneId};
pub use input::{InputDialog, InputKey, TextField};
pub use modal::{ChecklistItem, ChecklistPicker, ConfirmDialog, Notice, Picker, Scroll};
pub use selection::{ListSelection, Nav};
pub use table::{SelectableTable, TableRow};
pub use textarea::{TextArea, TextAreaError};
