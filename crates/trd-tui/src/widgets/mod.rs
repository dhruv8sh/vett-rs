//! Reusable building blocks for views.
//!
//! - [`selection::ListSelection`]: cursor + checked keys of a list, [`selection::Nav`] moves.
//! - [`table::SelectableTable`]: a table drawing a cursor and optional checkboxes.
//! - [`modal`]: [`modal::ConfirmDialog`], [`modal::Notice`], [`modal::Picker`] and [`modal::render_modal`].

pub mod modal;
pub mod selection;
pub mod table;

pub use modal::{ChecklistItem, ChecklistPicker, ConfirmDialog, Notice, Picker, Scroll};
pub use selection::{ListSelection, Nav};
pub use table::{SelectableTable, TableRow};
