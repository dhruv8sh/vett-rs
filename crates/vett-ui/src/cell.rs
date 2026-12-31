//! Cells as views see them: `{"type": "<kind>", "value": <payload>}`. Plain JSON values
//! (an action's rows) read the same way, so one set of helpers serves both.

use serde_json::Value;

fn typed(cell: &Value) -> Option<(&str, Option<&Value>)> {
    let m = cell.as_object()?;
    Some((m.get("type")?.as_str()?, m.get("value")))
}

/// A cell's plain value: a link is its label, a badge its text, a list a list of plain
/// values, an empty cell `null`.
pub fn v(cell: &Value) -> Value {
    let Some((kind, value)) = typed(cell) else {
        return cell.clone();
    };
    let value = value.unwrap_or(&Value::Null);
    match kind {
        "null" => Value::Null,
        "link" => value["label"].clone(),
        "badge" => value["text"].clone(),
        "list" => Value::Array(value.as_array().into_iter().flatten().map(v).collect()),
        _ => value.clone(),
    }
}

/// A cell as text (`""` when empty).
pub fn s(cell: &Value) -> String {
    text_of(&v(cell))
}

fn text_of(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => if *b { "yes" } else { "no" }.to_owned(),
        Value::String(s) => s.clone(),
        Value::Number(n) => match (n.as_i64(), n.as_u64(), n.as_f64()) {
            (Some(i), _, _) => i.to_string(),
            (_, Some(u), _) => u.to_string(),
            // `Display` writes a whole float without a fraction.
            (_, _, Some(f)) => f.to_string(),
            _ => n.to_string(),
        },
        Value::Array(a) => a.iter().map(text_of).collect::<Vec<_>>().join(", "),
        Value::Object(_) => value.to_string(),
    }
}

/// `path` for showing: under the home directory it starts with `~`. The app does the same with
/// its own home, which on a phone is not the computer's.
pub fn tilde(path: &str) -> String {
    under(path, &std::env::var("HOME").unwrap_or_default())
}

fn under(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some(rest) if !home.is_empty() && (rest.is_empty() || rest.starts_with('/')) => {
            format!("~{rest}")
        }
        _ => path.to_owned(),
    }
}

/// A cell as a number.
pub fn num(cell: &Value) -> Option<f64> {
    v(cell).as_f64()
}

/// Whether a cell holds something other than nothing and `false`.
pub fn truthy(cell: &Value) -> bool {
    !matches!(v(cell), Value::Null | Value::Bool(false))
}

/// A cell's link target, if it is a link.
pub fn uri(cell: &Value) -> Option<String> {
    match typed(cell)? {
        ("link", Some(value)) => value["uri"].as_str().map(str::to_owned),
        _ => None,
    }
}

/// A badge cell's tone (`neutral` has none).
pub fn tone_of(cell: &Value) -> Option<&str> {
    match typed(cell)? {
        ("badge", Some(value)) => value["tone"].as_str().filter(|t| *t != "neutral"),
        _ => None,
    }
}

/// Whether a cell is empty (nothing, `""` or an empty list).
pub fn empty(cell: &Value) -> bool {
    match v(cell) {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_a_path_under_home_is_shortened() {
        assert_eq!(under("/home/me/src/a", "/home/me/"), "~/src/a");
        assert_eq!(under("/home/me", "/home/me"), "~");
        assert_eq!(under("/home/me2/a", "/home/me"), "/home/me2/a");
        assert_eq!(under("/w/a", ""), "/w/a");
    }

    #[test]
    fn typed_and_plain_cells_read_alike() {
        assert_eq!(s(&json!({"type": "int", "value": 5})), "5");
        assert_eq!(s(&json!(5.0)), "5");
        assert_eq!(s(&json!(1.5)), "1.5");
        assert_eq!(s(&json!({"type": "bool", "value": true})), "yes");
        let list = json!({"type": "list", "value": [{"type": "string", "value": "a"}]});
        assert_eq!(s(&list), "a");
        assert_eq!(s(&json!(["a", "b"])), "a, b");
        assert!(empty(&json!({"type": "null"})));
        assert!(empty(&Value::Null));
        let link = json!({"type": "link", "value": {"label": "l", "uri": "u"}});
        assert_eq!((s(&link).as_str(), uri(&link).as_deref()), ("l", Some("u")));
        let badge = json!({"type": "badge", "value": {"text": "t", "tone": "danger"}});
        assert_eq!(tone_of(&badge), Some("danger"));
    }
}
