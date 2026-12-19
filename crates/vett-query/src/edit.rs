//! Changing a query's text: filter chips toggle `key:value`, sort menus set `sort:`. Other
//! tokens keep their original text (including quotes) and order.

use crate::syntax::tokens;

fn quoted(key: &str, value: &str) -> String {
    if value.contains(char::is_whitespace) || value.contains('"') || value.is_empty() {
        format!("{key}:\"{}\"", value.replace('"', ""))
    } else {
        format!("{key}:{value}")
    }
}

fn is_key_value(token: &str, key: &str, value: Option<&str>) -> bool {
    token.split_once(':').is_some_and(|(k, v)| {
        k.eq_ignore_ascii_case(key) && value.is_none_or(|want| v.eq_ignore_ascii_case(want))
    })
}

/// The tokens of `text` as they were written, quotes included.
fn raw(text: &str) -> impl Iterator<Item = (&str, String)> {
    tokens(text)
        .into_iter()
        .map(move |t| (&text[t.span.clone()], t.text))
}

/// Whether `text` has a non-negated `key:value`.
pub fn has(text: &str, key: &str, value: &str) -> bool {
    tokens(text)
        .iter()
        .any(|t| is_key_value(&t.text, key, Some(value)))
}

/// Removes `key:value` when `text` has it, else appends it.
pub fn toggle(text: &str, key: &str, value: &str) -> String {
    let mut found = false;
    let mut kept: Vec<String> = Vec::new();
    for (src, t) in raw(text) {
        if is_key_value(&t, key, Some(value)) {
            found = true;
        } else {
            kept.push(src.to_owned());
        }
    }
    if !found {
        kept.push(quoted(key, value));
    }
    kept.join(" ")
}

/// Replaces every `key:` term with `key:value`, or removes them when `value` is `None`.
pub fn set(text: &str, key: &str, value: Option<&str>) -> String {
    let mut kept: Vec<String> = raw(text)
        .filter(|(_, t)| !is_key_value(t, key, None))
        .map(|(s, _)| s.to_owned())
        .collect();
    if let Some(v) = value {
        kept.push(quoted(key, v));
    }
    kept.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggle_adds_and_removes_keeping_the_rest() {
        let t = toggle(r#"fix "two words" is:open"#, "label", "in progress");
        assert_eq!(t, r#"fix "two words" is:open label:"in progress""#);
        assert!(has(&t, "label", "IN PROGRESS"));
        assert_eq!(
            toggle(&t, "LABEL", "in progress"),
            r#"fix "two words" is:open"#
        );
    }

    #[test]
    fn set_replaces_every_occurrence() {
        assert_eq!(
            set("sort:a x sort:b", "sort", Some("c-asc")),
            "x sort:c-asc"
        );
        assert_eq!(set("sort:a x", "sort", None), "x");
        assert_eq!(set("", "sort", Some("")), "sort:\"\"");
    }

    #[test]
    fn negated_terms_are_not_the_positive_one() {
        assert!(!has("-label:wip", "label", "wip"));
        assert_eq!(toggle("-label:wip", "label", "wip"), "-label:wip label:wip");
    }
}
