//! Parts of a tab specification.

use serde_json::{Value, json};

use crate::merge;

/// A typed cell: `opts` adds `text`, `values`, `is`, `sortable`, `aliases`.
pub fn field(key: &str, kind: &str, opts: Value) -> Value {
    merge(json!({ "key": key, "kind": kind }), opts)
}

pub fn column(key: &str, title: &str, width: Option<u16>) -> Value {
    crate::prune(json!({ "key": key, "title": title, "width": width }))
}

/// The two columns that say which issue or pull request a row is: its number, which is never
/// cut, and its project, which loses its middle when there is no room.
pub fn number_columns() -> [Value; 2] {
    let mut project = column("project", "project", Some(14));
    project["cut_middle"] = json!(true);
    [column("number", "#", Some(6)), project]
}

/// The first rule whose query matches a row tags it.
pub fn rule(name: &str, label: &str, tone: &str, when: &str) -> Value {
    json!({ "name": name, "label": label, "tone": tone, "when": when })
}

/// An action of a tab: `rows` is `none`, `one`, `many` or `any`; `always_confirm` asks even
/// when the dry run would change nothing destructive.
pub fn declared_action(label: &str, key: &str, rows: &str, always_confirm: bool) -> Value {
    let confirm = always_confirm.then_some("always");
    crate::prune(json!({ "label": label, "key": key, "rows": rows, "confirm": confirm }))
}
