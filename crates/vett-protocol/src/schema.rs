//! What a tab's rows offer to queries: typed fields. A tab model declares them; `vett-query`
//! checks and runs queries against them, on every surface alike.

use serde::{Deserialize, Serialize};

/// The type of a field, which decides how `key:value` and `key:>value` compare.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FieldKind {
    /// Case-insensitive equality; comparisons order as text.
    Text,
    /// Numbers (`#12`, `$3.50` and `1.5k` read as numbers too).
    Number,
    /// `true`/`false`/`yes`/`no`; also reachable as `is:<key>`.
    Bool,
    /// Instants. Values are dates (`2026-01-31`), RFC 3339 times, or ages (`7d`, `12h`, `2w`
    /// meaning that long ago). `key:2026-01-31` matches that whole day.
    Time,
    /// Durations: `90s`, `30m`, `2h`, `1d`, or milliseconds.
    Duration,
    /// One of a closed set of values; anything else is a validation error.
    Enum {
        /// The allowed values.
        values: Vec<String>,
        /// Whether `is:<value>` also matches (like `is:open` for a `state` field).
        #[serde(default)]
        is: bool,
    },
    /// A list of labels: `key:value` matches when any element equals it. `values`, when
    /// given, closes the set.
    Tags {
        /// The allowed labels; `None` allows any.
        #[serde(default)]
        values: Option<Vec<String>>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
/// One queryable field of a tab's rows.
pub struct Field {
    /// The row cell this field reads, and its query key.
    pub key: String,
    /// Its type.
    #[serde(flatten)]
    pub kind: FieldKind,
    /// Other keys that mean the same field (`author` and `by`).
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Free text searches this field.
    #[serde(default)]
    pub text: bool,
    /// `sort:<key>` is allowed.
    #[serde(default = "yes")]
    pub sortable: bool,
}

fn yes() -> bool {
    true
}

/// A query key: a letter or digit, then letters, digits, `_`, `-` or `.`.
pub fn is_key(k: &str) -> bool {
    k.starts_with(char::is_alphanumeric)
        && k.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.'))
}

impl Field {
    /// A sortable field that free text does not search.
    pub fn new(key: impl Into<String>, kind: FieldKind) -> Field {
        Field {
            key: key.into(),
            kind,
            aliases: Vec::new(),
            text: false,
            sortable: true,
        }
    }

    /// Makes free text search this field.
    #[must_use]
    pub fn text(mut self) -> Field {
        self.text = true;
        self
    }

    /// Adds another key for this field.
    #[must_use]
    pub fn alias(mut self, a: impl Into<String>) -> Field {
        self.aliases.push(a.into());
        self
    }

    /// Forbids `sort:` on this field.
    #[must_use]
    pub fn unsortable(mut self) -> Field {
        self.sortable = false;
        self
    }

    /// The closed set of values, if the field has one.
    pub fn closed_values(&self) -> Option<&[String]> {
        match &self.kind {
            FieldKind::Enum { values, .. } => Some(values),
            FieldKind::Tags { values } => values.as_deref(),
            _ => None,
        }
    }
}

/// The fields of a model's rows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, vett_engine::LuauType)]
pub struct Schema {
    /// The fields, in display order.
    pub fields: Vec<Field>,
}

impl Schema {
    /// A schema of these fields.
    pub fn new(fields: Vec<Field>) -> Schema {
        Schema { fields }
    }

    /// Whether it has no fields.
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }

    /// The field a query key names (its key or an alias, case-insensitive).
    pub fn field(&self, key: &str) -> Option<&Field> {
        self.fields.iter().find(|f| {
            f.key.eq_ignore_ascii_case(key) || f.aliases.iter().any(|a| a.eq_ignore_ascii_case(key))
        })
    }

    /// Every key and alias, for suggestions.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.fields.iter().flat_map(|f| {
            std::iter::once(f.key.as_str()).chain(f.aliases.iter().map(String::as_str))
        })
    }

    /// Every value `is:` accepts: boolean field keys and values of `is` enums.
    pub fn is_values(&self) -> Vec<&str> {
        let mut v: Vec<&str> = Vec::new();
        for f in &self.fields {
            match &f.kind {
                FieldKind::Bool => v.push(&f.key),
                FieldKind::Enum { values, is: true } => v.extend(values.iter().map(String::as_str)),
                _ => {}
            }
        }
        v
    }

    /// Checks the schema itself: unique keys and aliases, non-empty closed sets, keys that
    /// do not clash with the reserved `sort`, `is` and `no`.
    pub fn check(&self) -> Result<(), String> {
        let mut seen = std::collections::HashSet::new();
        for f in &self.fields {
            for k in std::iter::once(&f.key).chain(&f.aliases) {
                let low = k.to_ascii_lowercase();
                if ["sort", "is", "no"].contains(&low.as_str()) {
                    return Err(format!("field key `{k}` is reserved"));
                }
                if !is_key(k) {
                    return Err(format!(
                        "field key `{k}` must start with a letter or digit and hold only letters, digits, `_`, `-` and `.`"
                    ));
                }
                if !seen.insert(low) {
                    return Err(format!("field key `{k}` is used twice"));
                }
            }
            if f.closed_values().is_some_and(<[String]>::is_empty) {
                return Err(format!("field `{}` has an empty set of values", f.key));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> Schema {
        Schema::new(vec![
            Field::new(
                "state",
                FieldKind::Enum {
                    values: vec!["open".into(), "closed".into()],
                    is: true,
                },
            ),
            Field::new("draft", FieldKind::Bool),
            Field::new("author", FieldKind::Text).alias("by").text(),
        ])
    }

    #[test]
    fn lookup_by_key_and_alias() {
        let s = schema();
        assert_eq!(s.field("BY").unwrap().key, "author");
        assert!(s.field("nope").is_none());
        assert_eq!(
            s.keys().collect::<Vec<_>>(),
            ["state", "draft", "author", "by"]
        );
        assert_eq!(s.is_values(), ["open", "closed", "draft"]);
    }

    #[test]
    fn check_rejects_bad_schemas() {
        assert!(schema().check().is_ok());
        let dup = Schema::new(vec![
            Field::new("a", FieldKind::Text),
            Field::new("b", FieldKind::Text).alias("A"),
        ]);
        assert_eq!(dup.check().unwrap_err(), "field key `A` is used twice");
        assert!(
            Schema::new(vec![Field::new("sort", FieldKind::Text)])
                .check()
                .is_err()
        );
        assert!(
            Schema::new(vec![Field::new("a b", FieldKind::Text)])
                .check()
                .is_err()
        );
        assert!(
            Schema::new(vec![Field::new(
                "e",
                FieldKind::Enum {
                    values: vec![],
                    is: false
                }
            )])
            .check()
            .is_err()
        );
    }

    #[test]
    fn serde_shape_is_flat() {
        let f = Field::new(
            "state",
            FieldKind::Enum {
                values: vec!["open".into()],
                is: true,
            },
        );
        let v = serde_json::to_value(&f).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"key":"state","kind":"enum","values":["open"],"is":true,"aliases":[],"text":false,"sortable":true})
        );
        let back: Field =
            serde_json::from_value(serde_json::json!({"key":"n","kind":"number"})).unwrap();
        assert_eq!(back, Field::new("n", FieldKind::Number));
    }
}
