//! The component library for vett packages: reading rows and the list model, view state,
//! widget trees, theme color roles, effects, commands and tab specifications.
//! vett's own packages are built on it, and it is public API for anyone's.
//!
//! Widgets and effects are plain JSON in the shape the TUI and GUI renderers accept. Build
//! them with these helpers and pass the finished value through [`prune`], which drops the
//! `null`s that stand for "not given".
//!
//! Conventions of the first-party views:
//! - A wizard is a view state: `state.mode = "<form id>"` while its form shows; the open key
//!   answers [`open`], `esc` answers [`close`].
//! - A detail pane is `state.detail`, closed by default in the terminal and open on the
//!   desktop (see [`detail_open`]).
//! - An item command acts on the highlighted row (or the selected ones) and is drawn with the
//!   item; a package command is drawn with the tab.

#![allow(
    clippy::needless_pass_by_value,
    reason = "widget builders take owned trees so call sites nest without borrows"
)]

mod action;
mod base;
mod cell;
mod command;
mod draft;
mod group;
mod menu;
mod phone;
mod spec;
mod state;
mod theme;
mod view;
mod widget;

pub use action::{each, typed_number};
pub use base::{create_task, picks_base, task_created};
pub use cell::{empty, num, s, tilde, tone_of, truthy, uri, v};
pub use command::{
    command, copy, highlight, label_edit, notify, open_tab, open_tab_at, open_url, page_commands,
    pass, run_page_command, words,
};
pub use draft::{draft_result, draft_wizard, drafted};
pub use group::{BY_PROJECT, by_project_command, by_project_filter, toggle_by_project};
pub use menu::{choice, filter_menu, group_menu, menu, menu_item, sort_menu};
pub use phone::{EVERYWHERE, Phone, cards, on_phone, phone, selected_instead};
pub use spec::{column, declared_action, field, number_columns, rule};
pub use state::{ViewState, close, detail_open, dismiss, open};
pub use theme::Role;
pub use vett_sdk::protocol::{ActionContext, Command, Param, ParamType};
pub use view::{Model, beside_detail, empty_text, on_one, on_row, on_rows, the_one};
pub use widget::{
    NOTHING_NEEDED, Page, TabPage, TableOpts, badge, block, button, col, component, counts,
    counts_noted, field_spec, fill, filter, form, hints, kv, len, link, list, markdown,
    master_detail, nothing, overlay, page, paged, pair, pct, row, scroll, spacer, span, spans,
    split, table, tabs, text, title, toolbar, with_actions, with_toolbar,
};

use serde_json::Value;

/// Removes every `null` object member, at any depth.
pub fn prune(mut value: Value) -> Value {
    fn walk(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.retain(|_, x| !x.is_null());
                m.values_mut().for_each(walk);
            }
            Value::Array(a) => a.iter_mut().for_each(walk),
            _ => {}
        }
    }
    walk(&mut value);
    value
}

/// `base` with `extra`'s members laid over it (both objects).
pub fn merge(mut base: Value, extra: Value) -> Value {
    if let (Value::Object(b), Value::Object(e)) = (&mut base, extra) {
        b.extend(e);
    }
    base
}
