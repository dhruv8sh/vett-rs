//! A `button`'s effect table, checked like a key handler's.
//!
//! vett-view parses handler output internally and does not expose its parser, so this
//! mirrors its rules for the effects a shell can run: the same keys ([`EFFECT_KEYS`]),
//! the same suggestions for typos, the same type checks. `state` and `form` change a view's
//! own state, which only vett-view can do; a button asking for them is refused with a hint.

use serde_json::{Map, Value as Json};
use vett_engine::suggest::{hint, suggest};
use vett_protocol::RowId;
use vett_view::{EFFECT_KEYS, Effect};

fn kind(v: &Json) -> &'static str {
    match v {
        Json::Null => "nil",
        Json::Bool(_) => "a boolean",
        Json::Number(_) => "a number",
        Json::String(_) => "a string",
        Json::Array(_) => "a list",
        Json::Object(_) => "a table",
    }
}

fn text(m: &Map<String, Json>, k: &str) -> Result<Option<String>, String> {
    match m.get(k) {
        None | Some(Json::Null) => Ok(None),
        Some(Json::String(s)) => Ok(Some(s.clone())),
        Some(other) => Err(format!("`{k}` must be a string, got {}", kind(other))),
    }
}

/// Parses a button's `effect`. `default_rows` gives an action's rows when it names none.
pub fn parse(v: &Json, default_rows: impl FnOnce() -> Vec<RowId>) -> Result<Vec<Effect>, String> {
    let m = match v {
        Json::Null => return Ok(Vec::new()),
        Json::Array(a) if a.is_empty() => return Ok(Vec::new()),
        Json::Object(m) => m,
        other => {
            return Err(format!(
                "a button's effect must be a table of effects, got {}",
                kind(other)
            ));
        }
    };
    for k in m.keys() {
        if !EFFECT_KEYS.contains(&k.as_str()) {
            return Err(format!(
                "unknown effect `{k}`{}; effects are {}",
                hint(suggest(k, EFFECT_KEYS.iter().copied())),
                EFFECT_KEYS.join(", ")
            ));
        }
        if k == "state" || k == "form" {
            return Err(format!(
                "a button cannot set `{k}`; bind a key for that, or run an action"
            ));
        }
    }
    let mut out = Vec::new();
    let action = text(m, "action")?;
    if action.is_none() {
        for k in ["args", "rows", "dry_run"] {
            if m.get(k).is_some_and(|v| !v.is_null()) {
                return Err(format!("`{k}` is only allowed together with `action`"));
            }
        }
    }
    if let Some(action) = action {
        let rows = match m.get("rows") {
            None | Some(Json::Null) => default_rows(),
            Some(Json::Array(a)) => a
                .iter()
                .map(|r| match r {
                    Json::String(s) => Ok(RowId(s.clone())),
                    other => Err(format!(
                        "`rows` must list row ids (strings), got {}",
                        kind(other)
                    )),
                })
                .collect::<Result<_, _>>()?,
            Some(other) => {
                return Err(format!(
                    "`rows` must be a list of row ids, got {}",
                    kind(other)
                ));
            }
        };
        let dry_run = match m.get("dry_run") {
            None | Some(Json::Null) => false,
            Some(Json::Bool(b)) => *b,
            Some(other) => return Err(format!("`dry_run` must be a boolean, got {}", kind(other))),
        };
        out.push(Effect::Action {
            action,
            rows,
            args: m.get("args").cloned().unwrap_or(Json::Null),
            dry_run,
        });
    }
    if let Some(q) = text(m, "query")? {
        out.push(Effect::Query(q));
    }
    if let Some(t) = text(m, "open_tab")? {
        out.push(Effect::OpenTab(t));
    }
    if let Some(t) = text(m, "notify")? {
        out.push(Effect::Notify(t));
    }
    if let Some(t) = text(m, "copy")? {
        out.push(Effect::Copy(t));
    }
    if let Some(t) = text(m, "open_url")? {
        out.push(Effect::OpenUrl(t));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn p(v: &Json) -> Result<Vec<Effect>, String> {
        parse(v, || vec![RowId::from("focused")])
    }

    #[test]
    fn effects_parse() {
        assert_eq!(p(&json!(null)).unwrap(), vec![]);
        assert_eq!(
            p(&json!({ "action": "merge", "copy": "c" })).unwrap(),
            vec![
                Effect::Action {
                    action: "merge".into(),
                    rows: vec!["focused".into()],
                    args: Json::Null,
                    dry_run: false
                },
                Effect::Copy("c".into())
            ]
        );
        assert_eq!(
            p(&json!({ "open_url": "https://x", "open_tab": "prs" })).unwrap(),
            vec![
                Effect::OpenTab("prs".into()),
                Effect::OpenUrl("https://x".into())
            ]
        );
    }

    #[test]
    fn errors_are_helpful() {
        let e = p(&json!({ "open_tabb": "x" })).unwrap_err();
        assert!(e.contains("did you mean `open_tab`?"), "{e}");
        assert!(
            p(&json!({ "state": {} }))
                .unwrap_err()
                .contains("cannot set `state`")
        );
        assert!(
            p(&json!({ "copy": 1 }))
                .unwrap_err()
                .contains("must be a string")
        );
        assert!(
            p(&json!({ "rows": [] }))
                .unwrap_err()
                .contains("only allowed")
        );
        assert!(p(&json!("x")).unwrap_err().contains("table of effects"));
        assert!(
            p(&json!({ "action": "a", "rows": [1] }))
                .unwrap_err()
                .contains("row ids")
        );
    }
}
