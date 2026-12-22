//! Turning what a model's `source` (and `map`) return into protocol rows.
//!
//! Cells take their field's type: a `time` field's RFC 3339 string becomes a timestamp, a
//! `duration` field's number of milliseconds a duration. `{label, uri}` tables become links
//! and `{text, tone}` tables badges. A row's id is its `key` cell; rows without one, or
//! repeating one, are dropped and reported, because deltas address rows by id.
//!
//! A row's `styles` table is not a cell: it maps column keys to cell styles, each a tone
//! name (`"danger"`) or `{tone?, bold?, dim?, italic?}`.

use std::collections::{BTreeMap, HashSet};

use serde_json::Value as Json;
use vett_protocol::{CellStyle, FieldKind, Row, RowId, Schema, Tone, Value};

/// Rows a refresh may hold. More are cut and reported: a view cannot use them, and the
/// snapshot must stay small enough to send.
pub const MAX_ROWS: usize = 10_000;

/// The rows, and what was wrong with the data.
#[derive(Debug, Default)]
pub struct Built {
    pub rows: Vec<Row>,
    pub warnings: Vec<String>,
}

fn tone(s: &str) -> Tone {
    serde_json::from_value(Json::String(s.to_owned())).unwrap_or_default()
}

/// A cell style from a script: a tone name, or `{tone?, bold?, dim?, italic?}`.
pub fn style(v: &Json) -> Option<CellStyle> {
    let flag =
        |m: &serde_json::Map<String, Json>, k: &str| m.get(k).and_then(Json::as_bool) == Some(true);
    match v {
        Json::String(s) => Some(CellStyle {
            tone: Some(tone(s)),
            ..CellStyle::default()
        }),
        Json::Object(m) => Some(CellStyle {
            tone: m.get("tone").and_then(Json::as_str).map(tone),
            bold: flag(m, "bold"),
            dim: flag(m, "dim"),
            italic: flag(m, "italic"),
        }),
        _ => None,
    }
}

fn styles(v: Option<&Json>) -> BTreeMap<String, CellStyle> {
    let Some(Json::Object(m)) = v else {
        return BTreeMap::new();
    };
    m.iter()
        .filter_map(|(k, v)| style(v).map(|s| (k.clone(), s)))
        .collect()
}

/// A JSON value as a cell of the given field kind (`None` when the cell has no field).
pub fn cell(v: &Json, kind: Option<&FieldKind>) -> Value {
    match (v, kind) {
        (Json::Null, _) => Value::Null,
        (Json::String(s), Some(FieldKind::Time)) => s
            .parse()
            .map_or_else(|_| Value::String(s.clone()), Value::Timestamp),
        (Json::Number(n), Some(FieldKind::Duration)) => {
            n.as_u64().map_or_else(|| num(n), Value::DurationMs)
        }
        (Json::Number(n), Some(FieldKind::Time)) => n
            .as_i64()
            .and_then(|ms| jiff::Timestamp::from_millisecond(ms).ok())
            .map_or_else(|| num(n), Value::Timestamp),
        (Json::Bool(b), _) => Value::Bool(*b),
        (Json::Number(n), _) => num(n),
        (Json::String(s), _) => Value::String(s.clone()),
        (Json::Array(xs), _) => {
            let inner = match kind {
                Some(FieldKind::Tags { .. }) => None,
                k => k,
            };
            Value::List(xs.iter().map(|x| cell(x, inner)).collect())
        }
        (Json::Object(m), _) => {
            let s = |k: &str| m.get(k).and_then(Json::as_str);
            match (s("label"), s("uri"), s("text")) {
                (Some(label), Some(uri), _) if m.len() == 2 => Value::Link {
                    label: label.into(),
                    uri: uri.into(),
                },
                (_, _, Some(text)) if m.len() <= 2 && (m.len() == 1 || m.contains_key("tone")) => {
                    Value::Badge {
                        text: text.into(),
                        tone: s("tone").map(tone).unwrap_or_default(),
                    }
                }
                _ => Value::Map(m.iter().map(|(k, v)| (k.clone(), cell(v, None))).collect()),
            }
        }
    }
}

fn num(n: &serde_json::Number) -> Value {
    n.as_i64().map_or_else(
        || {
            n.as_f64()
                .filter(|f| f.is_finite())
                .map_or(Value::Null, Value::Float)
        },
        Value::Int,
    )
}

fn id_of(v: &Json) -> Option<String> {
    match v {
        Json::String(s) if !s.is_empty() => Some(s.clone()),
        Json::Number(n) => Some(n.to_string()),
        Json::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

/// Builds rows from the source's result: a list of tables.
pub fn build(data: &Json, key: &str, schema: &Schema) -> Result<Built, String> {
    // Luau has one table type: an empty list arrives as an empty object.
    let empty = Vec::new();
    let items = match data {
        Json::Array(items) => items,
        Json::Object(m) if m.is_empty() => &empty,
        _ => {
            return Err(format!(
                "`source` must return a list of rows, not {}",
                type_name(data)
            ));
        }
    };
    let mut out = Built::default();
    let mut seen = HashSet::with_capacity(items.len());
    let (mut missing, mut dup, mut not_table) = (0usize, 0usize, 0usize);
    for item in items.iter().take(MAX_ROWS) {
        let Json::Object(m) = item else {
            not_table += 1;
            continue;
        };
        let Some(id) = m.get(key).and_then(id_of) else {
            missing += 1;
            continue;
        };
        if !seen.insert(id.clone()) {
            dup += 1;
            continue;
        }
        let cells: BTreeMap<String, Value> = m
            .iter()
            .filter(|(k, _)| k.as_str() != "styles")
            .map(|(k, v)| {
                (
                    k.clone(),
                    cell(
                        v,
                        schema.fields.iter().find(|f| &f.key == k).map(|f| &f.kind),
                    ),
                )
            })
            .collect();
        out.rows.push(Row {
            id: RowId(id),
            cells,
            tag: None,
            prompt: None,
            styles: styles(m.get("styles")),
        });
    }
    if not_table > 0 {
        out.warnings
            .push(format!("{not_table} rows are not tables and were dropped"));
    }
    if missing > 0 {
        out.warnings.push(format!(
            "{missing} rows have no `{key}` (the tab's `key`) and were dropped"
        ));
    }
    if dup > 0 {
        out.warnings.push(format!(
            "{dup} rows repeat a `{key}` already seen and were dropped"
        ));
    }
    if items.len() > MAX_ROWS {
        out.warnings.push(format!(
            "{} rows were cut: a tab holds at most {MAX_ROWS}",
            items.len() - MAX_ROWS
        ));
    }
    Ok(out)
}

/// A row as data for Luau (`map`, actions): its cells, plus `id`.
pub fn row_json(row: &Row) -> Json {
    let mut m = serde_json::Map::with_capacity(row.cells.len() + 1);
    for (k, v) in &row.cells {
        m.insert(k.clone(), plain(v));
    }
    m.entry("id")
        .or_insert_with(|| Json::String(row.id.0.clone()));
    Json::Object(m)
}

/// A cell as the plain value a script would have produced.
fn plain(v: &Value) -> Json {
    match v {
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(n) => Json::from(*n),
        Value::Float(f) => serde_json::Number::from_f64(*f).map_or(Json::Null, Json::Number),
        Value::String(s) => Json::String(s.clone()),
        Value::Timestamp(t) => Json::String(t.to_string()),
        Value::DurationMs(d) => Json::from(*d),
        Value::List(xs) => Json::Array(xs.iter().map(plain).collect()),
        Value::Map(m) => Json::Object(m.iter().map(|(k, v)| (k.clone(), plain(v))).collect()),
        Value::Link { label, uri } => serde_json::json!({"label": label, "uri": uri}),
        Value::Badge { text, tone } => serde_json::json!({"text": text, "tone": tone}),
        _ => Json::Null,
    }
}

fn type_name(v: &Json) -> &'static str {
    match v {
        Json::Null => "nil",
        Json::Bool(_) => "a boolean",
        Json::Number(_) => "a number",
        Json::String(_) => "a string",
        Json::Array(_) => "a list",
        Json::Object(_) => "a table",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use vett_protocol::Field;

    fn schema() -> Schema {
        Schema::new(vec![
            Field::new("at", FieldKind::Time),
            Field::new("took", FieldKind::Duration),
            Field::new("labels", FieldKind::Tags { values: None }),
        ])
    }

    #[test]
    fn cells_take_their_field_type() {
        let s = schema();
        let b = build(
            &json!([{"id": 1, "at": "2026-01-02T03:04:05Z", "took": 1500, "labels": ["a"],
                     "link": {"label": "PR", "uri": "https://x"}, "badge": {"text": "ok", "tone": "success"},
                     "f": 1.5, "m": {"a": 1}}]),
            "id",
            &s,
        )
        .unwrap();
        let r = &b.rows[0];
        assert_eq!(r.id.0, "1");
        assert!(matches!(r.cells["at"], Value::Timestamp(_)));
        assert_eq!(r.cells["took"], Value::DurationMs(1500));
        assert_eq!(
            r.cells["labels"],
            Value::List(vec![Value::String("a".into())])
        );
        assert_eq!(
            r.cells["link"],
            Value::Link {
                label: "PR".into(),
                uri: "https://x".into()
            }
        );
        assert_eq!(
            r.cells["badge"],
            Value::Badge {
                text: "ok".into(),
                tone: Tone::Success
            }
        );
        assert_eq!(r.cells["f"], Value::Float(1.5));
        assert!(matches!(r.cells["m"], Value::Map(_)));
        assert_eq!(b.warnings, Vec::<String>::new());
    }

    #[test]
    fn a_rows_styles_are_cell_styles_not_a_cell() {
        let b = build(
            &json!([{"n": 1, "styles": {"t": "danger", "u": {"bold": true, "tone": "info"}, "v": 3}}]),
            "n",
            &schema(),
        )
        .unwrap();
        let r = &b.rows[0];
        assert!(!r.cells.contains_key("styles"));
        assert_eq!(r.styles["t"].tone, Some(Tone::Danger));
        assert!(r.styles["u"].bold && r.styles["u"].tone == Some(Tone::Info));
        assert!(!r.styles.contains_key("v"), "a number is not a style");
    }

    #[test]
    fn bad_rows_are_dropped_and_counted() {
        let b = build(
            &json!([{"id": "a"}, {"id": "a"}, {"x": 1}, 7, {"id": ""}]),
            "id",
            &schema(),
        )
        .unwrap();
        assert_eq!(b.rows.len(), 1);
        assert_eq!(
            b.warnings,
            [
                "1 rows are not tables and were dropped",
                "2 rows have no `id` (the tab's `key`) and were dropped",
                "1 rows repeat a `id` already seen and were dropped"
            ]
        );
        assert_eq!(
            build(&json!({"id": 1}), "id", &schema()).unwrap_err(),
            "`source` must return a list of rows, not a table"
        );
    }

    #[test]
    fn an_empty_table_is_an_empty_list() {
        let b = build(&json!({}), "id", &schema()).unwrap();
        assert_eq!((b.rows.len(), b.warnings.len()), (0, 0));
    }

    #[test]
    fn rows_are_capped() {
        let many: Vec<Json> = (0..MAX_ROWS + 3).map(|i| json!({"id": i})).collect();
        let b = build(&Json::Array(many), "id", &schema()).unwrap();
        assert_eq!(b.rows.len(), MAX_ROWS);
        assert_eq!(
            b.warnings,
            [format!("3 rows were cut: a tab holds at most {MAX_ROWS}")]
        );
    }

    #[test]
    fn row_json_round_trips_through_build() {
        let s = schema();
        let src = json!([{"id": "x", "at": "2026-01-02T03:04:05Z", "took": 9, "labels": ["a", "b"], "n": 2}]);
        let b = build(&src, "id", &s).unwrap();
        let again = build(&Json::Array(vec![row_json(&b.rows[0])]), "id", &s).unwrap();
        assert_eq!(again.rows, b.rows);
    }
}
