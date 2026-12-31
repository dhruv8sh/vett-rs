//! The list model a view call carries.

use serde_json::Value;
use vett_sdk::protocol::{Surface, ViewContext};

use crate::command::notify;
use crate::phone::on_phone;

/// The model of a [`ViewContext`]: the filtered rows and the list state.
#[derive(Debug, Clone, Copy)]
pub struct Model<'a>(pub &'a Value);

impl<'a> Model<'a> {
    pub fn of(view: &'a ViewContext) -> Self {
        Model(&view.model)
    }

    /// The highlighted row.
    pub fn focused(self) -> Option<&'a Value> {
        Some(&self.0["focused"]).filter(|r| r.is_object())
    }

    /// The highlighted row's id.
    pub fn focused_id(self) -> Option<&'a str> {
        self.focused()?["id"].as_str()
    }

    /// The rows shown.
    pub fn rows(self) -> &'a [Value] {
        self.0["rows"].as_array().map_or(&[], Vec::as_slice)
    }

    /// The shown row with `id`.
    pub fn row(self, id: &str) -> Option<&'a Value> {
        self.focused()
            .into_iter()
            .chain(self.rows())
            .find(|r| r["id"].as_str() == Some(id))
    }

    /// The selected rows' ids.
    pub fn selected(self) -> Vec<String> {
        self.0["selected"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    }

    /// The rows an action takes: the selection, else the highlighted row.
    pub fn action_rows(self) -> Vec<String> {
        let selected = self.selected();
        if selected.is_empty() {
            return self.focused_id().map(str::to_owned).into_iter().collect();
        }
        selected
    }

    /// The one row a form acts on, as long as it is shown: the selected one, else the
    /// highlighted one. `None` with several selected, and when the selected one is not among
    /// the rows shown. A form's title and prefill come from this row, not from
    /// [`Model::focused`], which a selection makes a different one.
    pub fn target(self) -> Option<&'a Value> {
        match self.selected().as_slice() {
            [] => self.focused(),
            [id] => self.row(id),
            _ => None,
        }
    }

    /// What a form acts on, for its title: `one(row)`, or `3 selected issues` (`noun` is
    /// `issue`).
    pub fn about(self, one: impl FnOnce(&Value) -> String, noun: &str) -> String {
        match (self.target(), self.action_rows().len()) {
            (Some(row), _) => one(row),
            (None, 1) => format!("the selected {noun}"),
            (None, n) => format!("{n} selected {noun}s"),
        }
    }

    pub fn title(self) -> &'a str {
        self.0["title"].as_str().unwrap_or("")
    }

    /// Rows passing the query and focus.
    pub fn shown(self) -> u64 {
        self.0["shown"].as_u64().unwrap_or(0)
    }

    /// Rows in the model.
    pub fn total(self) -> u64 {
        self.0["total"].as_u64().unwrap_or(0)
    }

    pub fn query(self) -> &'a str {
        self.0["query"].as_str().unwrap_or("")
    }

    /// How many rows rule `name` tags.
    pub fn rule_count(self, name: &str) -> u64 {
        self.0["rule_counts"][name].as_u64().unwrap_or(0)
    }

    /// No refresh has arrived yet: the rows are not known, not empty.
    pub fn loading(self) -> bool {
        self.0["loading"].as_bool().unwrap_or(false)
    }

    /// The last refresh failed: missing rows do not mean there are none.
    pub fn failed(self) -> bool {
        !self.0["error"].is_null()
    }

    /// The tab's summary data (`null` without one).
    pub fn extras(self) -> &'a Value {
        &self.0["extras"]
    }
}

/// A table's empty text: `none` (which says what to do next) when the tab has no rows, but
/// that nothing matches when it has rows the query or the focused projects hide.
pub fn empty_text(model: Model<'_>, none: &str) -> String {
    if model.total() > 0 {
        "nothing matches the query or the focused projects".to_owned()
    } else {
        none.to_owned()
    }
}

/// The columns of a table with a `detail` pane beside it: on a narrow terminal only
/// `keys`, which say which row is which (the detail shows the rest). `None`: all of them.
pub fn beside_detail(view: &ViewContext, detail: bool, keys: &[&str]) -> Option<Vec<String>> {
    (detail && view.surface == Surface::Tui && view.size.width < 120.0)
        .then(|| keys.iter().map(|k| (*k).to_owned()).collect())
}

/// `f(row)` for the highlighted row, or a notice that there is no `what`.
pub fn on_row(view: &ViewContext, what: &str, f: impl FnOnce(&Value) -> Value) -> Value {
    match Model::of(view).focused() {
        Some(row) => f(row),
        None => notify(format!("no {what} selected")),
    }
}

/// The row a form for one `what` is about ([`Model::target`]), or why there is none.
pub fn the_one<'a>(view: &'a ViewContext, what: &str) -> Result<&'a Value, String> {
    let model = Model::of(view);
    let clear = if on_phone(view) {
        "hold each in the list to deselect it"
    } else {
        "esc clears the selection"
    };
    model
        .target()
        .ok_or_else(|| match model.action_rows().len() {
            0 => format!("no {what} selected"),
            1 => format!("the selected {what} is not on the screen: go to it, or {clear}"),
            n => format!("this takes one {what} and {n} are selected: {clear}"),
        })
}

/// `f(row)` for the one row a form acts on, or a notice why there is none ([`the_one`]).
pub fn on_one(view: &ViewContext, what: &str, f: impl FnOnce(&Value) -> Value) -> Value {
    the_one(view, what).map_or_else(notify, f)
}

/// `f(row)` to open a form that acts on every selected row: `row` is the one it acts on, or
/// `null` when those are several, which share no values to start from.
pub fn on_rows(view: &ViewContext, what: &str, f: impl FnOnce(&Value) -> Value) -> Value {
    let model = Model::of(view);
    if model.action_rows().is_empty() {
        return notify(format!("no {what} selected"));
    }
    f(model.target().unwrap_or(&Value::Null))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_filtered_out_table_does_not_claim_to_be_empty() {
        let none = json!({ "total": 0 });
        let hidden = json!({ "total": 3 });
        assert_eq!(empty_text(Model(&none), "n creates one"), "n creates one");
        assert!(empty_text(Model(&hidden), "n creates one").starts_with("nothing matches"));
    }

    #[test]
    fn a_form_is_about_the_selected_row_and_not_the_highlighted_one() {
        let model = |selected: Value| {
            json!({
                "focused": { "id": "a" }, "rows": [{ "id": "a" }, { "id": "b" }],
                "selected": selected,
            })
        };
        let about = |m: &Value| Model(m).about(|r| crate::s(&r["id"]), "issue");
        assert_eq!(about(&model(json!([]))), "a");
        assert_eq!(about(&model(json!(["b"]))), "b");
        assert_eq!(about(&model(json!(["a", "b"]))), "2 selected issues");
        assert_eq!(about(&model(json!(["hidden"]))), "the selected issue");
        assert!(Model(&model(json!(["hidden"]))).target().is_none());
    }
}
