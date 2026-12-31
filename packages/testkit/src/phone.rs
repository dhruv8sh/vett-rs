//! What a page on a phone may not do.

use serde_json::Value;

/// Fails when `tree` needs a wide screen, a keyboard or the computer's own screen.
pub(crate) fn check(tree: &Value) {
    match tree {
        Value::Object(m) => {
            match m.get("type").and_then(Value::as_str) {
                Some("table") => panic!("a table on a phone: use `vett_ui::cards`"),
                Some("hints") => panic!("key hints on a phone, which has no keys"),
                Some("split") if m["dir"] == "h" => {
                    panic!("panes side by side on a phone: {tree:#}")
                }
                _ => {}
            }
            // Terminals, editors and agent windows open on the computer.
            assert!(
                m.get("launch").is_none_or(Value::is_null),
                "a phone cannot launch {}",
                m["launch"]
            );
            m.values().for_each(check);
        }
        Value::Array(a) => a.iter().for_each(check),
        _ => {}
    }
}

/// What the button, menu entry or list item called `label` does.
pub(crate) fn effect_of(tree: &Value, label: &str) -> Option<Value> {
    match tree {
        Value::Object(m) => {
            let called = |k: &str| m.get(k).is_some_and(|l| l == label);
            if (called("label") || called("text")) && m.get("effect").is_some_and(|e| !e.is_null())
            {
                return m.get("effect").cloned();
            }
            m.values().find_map(|v| effect_of(v, label))
        }
        Value::Array(a) => a.iter().find_map(|v| effect_of(v, label)),
        _ => None,
    }
}
