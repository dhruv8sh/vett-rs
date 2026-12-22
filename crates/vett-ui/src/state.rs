//! View state: it travels with every call, so the package keeps none.

use serde_json::{Map, Value, json};
use vett_sdk::protocol::{Surface, ViewContext};

use crate::cell;

/// The view state of one call, as an object.
#[derive(Debug, Clone, Default)]
pub struct ViewState {
    state: Map<String, Value>,
    forms: Value,
}

impl ViewState {
    pub fn of(view: &ViewContext) -> Self {
        let mut state = view.state.as_object().cloned().unwrap_or_default();
        let forms = state
            .remove("forms")
            .unwrap_or_else(|| view.model["forms"].clone());
        Self { state, forms }
    }

    pub fn get(&self, key: &str) -> &Value {
        self.state.get(key).unwrap_or(&Value::Null)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).as_str()
    }

    pub fn bool(&self, key: &str) -> Option<bool> {
        self.get(key).as_bool()
    }

    /// A whole number (which may have crossed as a float).
    pub fn int(&self, key: &str) -> Option<i64> {
        let v = self.get(key);
        #[allow(clippy::cast_possible_truncation, reason = "a small index")]
        v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
    }

    /// The open wizard.
    pub fn mode(&self) -> Option<&str> {
        self.str("mode")
    }

    /// The values typed so far in form `id`.
    pub fn form(&self, id: &str) -> &Value {
        &self.forms[id]
    }

    /// This state with `patch` (an object) laid over it and `clear`'s keys removed. A
    /// `null` in `patch` removes its key.
    pub fn with(&self, patch: Value, clear: &[&str]) -> Value {
        let mut out = self.state.clone();
        if let Value::Object(p) = patch {
            out.extend(p);
        }
        out.retain(|k, v| !v.is_null() && !clear.contains(&k.as_str()));
        Value::Object(out)
    }

    /// The effect that changes the state by `patch`.
    pub fn set(&self, patch: Value) -> Value {
        json!({ "state": self.with(patch, &[]) })
    }
}

/// Whether the detail pane is open: as the state says, else open on the desktop only.
pub fn detail_open(view: &ViewContext) -> bool {
    ViewState::of(view)
        .bool("detail")
        .unwrap_or(view.surface == Surface::Gui)
}

/// Opens wizard `id`: shows its form, prefilled with `values` (strings, booleans, string
/// lists and numbers; anything else is left empty).
pub fn open(view: &ViewContext, id: &str, values: Value) -> Value {
    let values: Map<String, Value> = match values {
        Value::Object(m) => m
            .into_iter()
            .filter_map(|(k, v)| match v {
                Value::String(_) | Value::Bool(_) | Value::Array(_) => Some((k, v)),
                Value::Number(_) => Some((k, Value::String(cell::s(&v)))),
                _ => None,
            })
            .collect(),
        _ => Map::new(),
    };
    json!({
        "state": ViewState::of(view).with(json!({ "mode": id }), &[]),
        "form": { "id": id, "values": values },
    })
}

/// `esc`: closes the wizard or the detail pane (`detail`: whether it shows). With neither,
/// the key passes on, so the built-in clears the selection.
pub fn dismiss(view: &ViewContext, detail: bool) -> Value {
    if detail || ViewState::of(view).mode().is_some() {
        close(view)
    } else {
        crate::pass()
    }
}

/// Closes any wizard and the detail pane.
pub fn close(view: &ViewContext) -> Value {
    json!({ "state": ViewState::of(view).with(json!({ "detail": false }), &["mode", "ctx"]) })
}

#[cfg(test)]
mod dismiss_tests {
    use super::*;

    #[test]
    fn esc_passes_on_only_when_there_is_nothing_to_close() {
        let mut view: ViewContext =
            serde_json::from_value(json!({ "tab": "t", "surface": "tui", "size": { "width": 80, "height": 24 }, "model": {}, "state": {} })).expect("a view");
        assert_eq!(dismiss(&view, false), crate::pass());
        assert_eq!(dismiss(&view, true)["state"]["detail"], false);
        view.state = json!({ "mode": "new" });
        assert_eq!(dismiss(&view, false)["state"]["mode"], Value::Null);
    }
}
