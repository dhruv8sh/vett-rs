//! Form state: typed field values per form `id`, owned by each tab instance.
//!
//! A `form` widget's typing state lives in Rust. Views see the values as `state.forms[id]`
//! (and `model.forms`). Shells call [`TabView::form_set`](crate::TabView::form_set) as the
//! user types and [`TabView::form_submit`](crate::TabView::form_submit) on submit. They
//! should also [`declare`](crate::TabView::form_declare) the fields they render, so values
//! are type-checked against each field's kind and `required` fields are enforced.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

/// A field's kind, as in the `form` widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    /// A string.
    Text,
    /// A string of several lines.
    Area,
    /// A string, shown masked.
    Secret,
    /// One of `options`, a string.
    Select,
    /// A bool.
    Check,
    /// Several of `options`, a list of strings.
    Multi,
}

impl FieldKind {
    fn accepts(self, v: &Json) -> bool {
        match self {
            FieldKind::Text | FieldKind::Area | FieldKind::Secret | FieldKind::Select => {
                v.is_string()
            }
            FieldKind::Check => v.is_boolean(),
            FieldKind::Multi => is_string_list(v),
        }
    }

    fn expected(self) -> &'static str {
        match self {
            FieldKind::Text | FieldKind::Area | FieldKind::Secret | FieldKind::Select => "a string",
            FieldKind::Check => "a boolean",
            FieldKind::Multi => "a list of strings",
        }
    }
}

/// A field as a shell declares it (from the widget's `fields`). Extra widget keys such as
/// `label` and `options` are ignored when deserializing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FormField {
    pub key: String,
    pub kind: FieldKind,
    #[serde(default)]
    pub required: bool,
}

/// A form value that was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FormError {
    /// The value has the wrong type for the field (or for any field).
    #[error("form `{form}` field `{key}`: expected {expected}, got {got}")]
    Type {
        form: String,
        key: String,
        expected: &'static str,
        got: &'static str,
    },
    /// Required fields are empty at submit.
    #[error("form `{form}`: required field{} {} {} empty", if .keys.len() == 1 { "" } else { "s" }, .keys.iter().map(|k| format!("`{k}`")).collect::<Vec<_>>().join(", "), if .keys.len() == 1 { "is" } else { "are" })]
    Required { form: String, keys: Vec<String> },
    /// The submit `args` are neither an object nor null, so field values cannot merge in.
    #[error("form `{form}`: submit args must be an object to merge the field values into")]
    Args { form: String },
}

fn is_string_list(v: &Json) -> bool {
    v.as_array().is_some_and(|a| a.iter().all(Json::is_string))
}

pub(crate) fn kind_name(v: &Json) -> &'static str {
    match v {
        Json::Null => "null",
        Json::Bool(_) => "a boolean",
        Json::Number(_) => "a number",
        Json::String(_) => "a string",
        Json::Array(_) => "a list",
        Json::Object(_) => "an object",
    }
}

fn is_empty(v: Option<&Json>) -> bool {
    match v {
        None | Some(Json::Null | Json::Bool(false)) => true,
        Some(Json::String(s)) => s.is_empty(),
        Some(Json::Array(a)) => a.is_empty(),
        Some(_) => false,
    }
}

#[derive(Debug, Clone, Default)]
struct Form {
    fields: Vec<FormField>,
    values: Map<String, Json>,
}

/// Every form of one instance.
#[derive(Debug, Clone, Default)]
pub(crate) struct Forms {
    forms: BTreeMap<String, Form>,
}

impl Forms {
    pub fn declare(&mut self, id: &str, fields: Vec<FormField>) {
        self.forms.entry(id.to_owned()).or_default().fields = fields;
    }

    /// Sets a value; `null` removes it.
    pub fn set(&mut self, id: &str, key: &str, value: Json) -> Result<(), FormError> {
        let form = self.forms.entry(id.to_owned()).or_default();
        if value.is_null() {
            form.values.remove(key);
            return Ok(());
        }
        let ok = match form.fields.iter().find(|f| f.key == key) {
            Some(f) => {
                if !f.kind.accepts(&value) {
                    return Err(FormError::Type {
                        form: id.to_owned(),
                        key: key.to_owned(),
                        expected: f.kind.expected(),
                        got: kind_name(&value),
                    });
                }
                true
            }
            None => value.is_string() || value.is_boolean() || is_string_list(&value),
        };
        if !ok {
            return Err(FormError::Type {
                form: id.to_owned(),
                key: key.to_owned(),
                expected: "a string, a boolean or a list of strings",
                got: kind_name(&value),
            });
        }
        form.values.insert(key.to_owned(), value);
        Ok(())
    }

    /// Sets several values, all or nothing.
    pub fn set_all(&mut self, id: &str, values: &Map<String, Json>) -> Result<(), FormError> {
        let mut next = self.clone();
        for (k, v) in values {
            next.set(id, k, v.clone())?;
        }
        *self = next;
        Ok(())
    }

    pub fn values(&self, id: &str) -> Map<String, Json> {
        self.forms
            .get(id)
            .map(|f| f.values.clone())
            .unwrap_or_default()
    }

    pub fn clear(&mut self, id: &str) {
        if let Some(f) = self.forms.get_mut(id) {
            f.values.clear();
        }
    }

    /// The submit args: field values, with `args` laid over them.
    pub fn submit_args(&self, id: &str, args: Json) -> Result<Json, FormError> {
        let form = self.forms.get(id);
        let missing: Vec<String> = form
            .map(|f| {
                f.fields
                    .iter()
                    .filter(|d| d.required && is_empty(f.values.get(&d.key)))
                    .map(|d| d.key.clone())
                    .collect()
            })
            .unwrap_or_default();
        if !missing.is_empty() {
            return Err(FormError::Required {
                form: id.to_owned(),
                keys: missing,
            });
        }
        let mut out = form.map(|f| f.values.clone()).unwrap_or_default();
        match args {
            Json::Null => {}
            Json::Object(m) => out.extend(m),
            _ => {
                return Err(FormError::Args {
                    form: id.to_owned(),
                });
            }
        }
        Ok(Json::Object(out))
    }

    /// `{ <id>: values }`, as views receive it.
    pub fn to_json(&self) -> Json {
        Json::Object(
            self.forms
                .iter()
                .map(|(id, f)| (id.clone(), Json::Object(f.values.clone())))
                .collect(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn declared() -> Forms {
        let mut f = Forms::default();
        f.declare(
            "new",
            serde_json::from_value(json!([
                { "key": "title", "label": "Title", "kind": "text", "required": true },
                { "key": "token", "kind": "secret" },
                { "key": "env", "kind": "select", "options": ["a", "b"] },
                { "key": "draft", "kind": "check" },
                { "key": "labels", "kind": "multi", "required": true },
            ]))
            .unwrap(),
        );
        f
    }

    #[test]
    fn values_are_typed_by_kind() {
        let mut f = declared();
        f.set("new", "title", json!("x")).unwrap();
        f.set("new", "token", json!("s")).unwrap();
        f.set("new", "env", json!("a")).unwrap();
        f.set("new", "draft", json!(true)).unwrap();
        f.set("new", "labels", json!(["bug"])).unwrap();
        let e = f.set("new", "draft", json!("yes")).unwrap_err();
        assert_eq!(
            e.to_string(),
            "form `new` field `draft`: expected a boolean, got a string"
        );
        assert!(f.set("new", "labels", json!([1])).is_err());
        assert!(f.set("new", "title", json!(3)).is_err());
        assert_eq!(f.values("new")["draft"], json!(true));
    }

    #[test]
    fn undeclared_fields_take_any_form_value() {
        let mut f = Forms::default();
        f.set("f", "a", json!("x")).unwrap();
        f.set("f", "b", json!(false)).unwrap();
        f.set("f", "c", json!(["x"])).unwrap();
        assert!(f.set("f", "d", json!(1)).is_err());
        assert!(f.set("f", "d", json!({})).is_err());
        f.set("f", "a", Json::Null).unwrap();
        assert!(!f.values("f").contains_key("a"));
    }

    #[test]
    fn set_all_is_atomic() {
        let mut f = declared();
        let bad = json!({ "title": "t", "draft": 1 });
        assert!(f.set_all("new", bad.as_object().unwrap()).is_err());
        assert!(f.values("new").is_empty());
    }

    #[test]
    fn required_fields_are_enforced() {
        let mut f = declared();
        let e = f.submit_args("new", Json::Null).unwrap_err();
        assert_eq!(
            e.to_string(),
            "form `new`: required fields `title`, `labels` are empty"
        );
        f.set("new", "title", json!("")).unwrap();
        f.set("new", "labels", json!(["x"])).unwrap();
        let e = f.submit_args("new", Json::Null).unwrap_err();
        assert_eq!(e.to_string(), "form `new`: required field `title` is empty");
        f.set("new", "title", json!("t")).unwrap();
        assert!(f.submit_args("new", Json::Null).is_ok());
    }

    #[test]
    fn explicit_args_win_over_field_values() {
        let mut f = Forms::default();
        f.set("f", "a", json!("field")).unwrap();
        f.set("f", "b", json!("field")).unwrap();
        let out = f.submit_args("f", json!({ "b": "arg", "c": 1 })).unwrap();
        assert_eq!(out, json!({ "a": "field", "b": "arg", "c": 1 }));
        assert!(matches!(
            f.submit_args("f", json!(3)),
            Err(FormError::Args { .. })
        ));
        assert_eq!(
            Forms::default().submit_args("none", Json::Null).unwrap(),
            json!({})
        );
    }

    #[test]
    fn clear_keeps_declarations() {
        let mut f = declared();
        f.set("new", "title", json!("t")).unwrap();
        f.clear("new");
        assert!(f.values("new").is_empty());
        assert!(f.set("new", "draft", json!("x")).is_err(), "still typed");
        assert_eq!(f.to_json(), json!({ "new": {} }));
    }
}
