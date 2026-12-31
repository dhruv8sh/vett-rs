//! What actions share: typed form values and one call per row.

use serde_json::Value;
use vett_sdk::protocol::Error;

/// A whole number typed as `12` or `#12`; `""` and `null` are `null`, a number is itself.
/// Anything else is an error that names `key`: dropped, what was typed would be ignored.
pub fn typed_number(key: &str, value: &Value) -> Result<Value, Error> {
    let Value::String(typed) = value else {
        return Ok(value.clone());
    };
    let trimmed = typed.trim();
    if trimmed.is_empty() {
        return Ok(Value::Null);
    }
    let number: u64 = trimmed
        .strip_prefix('#')
        .unwrap_or(trimmed)
        .parse()
        .map_err(|_| Error::new("bad_request", format!("`{key}`: `{typed}` is not a number")))?;
    Ok(number.into())
}

/// Calls `f` for each of `rows` and answers the list of what it gave. It stops at the first
/// that fails; the error then says which one (`name`) and how many were changed before it.
pub fn each<'a>(
    rows: impl IntoIterator<Item = &'a Value>,
    name: impl Fn(&Value) -> String,
    mut f: impl FnMut(&Value) -> Result<Value, Error>,
) -> Result<Value, Error> {
    let rows: Vec<&Value> = rows.into_iter().collect();
    let mut out = Vec::with_capacity(rows.len());
    for (at, row) in rows.iter().enumerate() {
        match f(row) {
            Ok(value) => out.push(value),
            Err(e) if rows.len() == 1 => return Err(e),
            Err(e) => {
                // A dry run changed nothing.
                let done = out.iter().filter(|v| v["dry_run"] != true).count();
                let left = match rows.len() - at - 1 {
                    0 => String::new(),
                    left => format!(", {left} not tried"),
                };
                let before = if done == 0 {
                    String::new()
                } else {
                    format!(" ({done} of {} were done before it{left})", rows.len())
                };
                let message = format!("{}: {}{before}", name(row), e.message);
                return Err(Error::new(e.code, message));
            }
        }
    }
    Ok(Value::Array(out))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn what_is_not_a_number_is_an_error_and_nothing_is_none() {
        assert_eq!(typed_number("issue", &json!(" #12 ")), Ok(json!(12)));
        assert_eq!(typed_number("issue", &json!(7)), Ok(json!(7)));
        assert_eq!(typed_number("issue", &json!(" ")), Ok(Value::Null));
        assert_eq!(typed_number("issue", &Value::Null), Ok(Value::Null));
        let e = typed_number("issue", &json!("twelve")).unwrap_err();
        assert!(
            e.message.contains("issue") && e.message.contains("twelve"),
            "{e}"
        );
    }

    #[test]
    fn a_failure_says_what_was_already_changed() {
        let rows = [json!("a"), json!("b"), json!("c")];
        let run = |bad: &str, dry: bool| {
            each(&rows, crate::s, |r| {
                if r == bad {
                    Err(Error::new("conflict", "no"))
                } else {
                    Ok(json!({ "dry_run": dry }))
                }
            })
        };
        assert_eq!(run("", false).unwrap().as_array().unwrap().len(), 3);
        let e = run("b", false).unwrap_err();
        assert_eq!(e.code, "conflict");
        assert_eq!(e.message, "b: no (1 of 3 were done before it, 1 not tried)");
        assert_eq!(run("a", false).unwrap_err().message, "a: no");
        assert_eq!(run("b", true).unwrap_err().message, "b: no");
        let one = each(&rows[..1], crate::s, |_| Err(Error::failed("no")));
        assert_eq!(one.unwrap_err().message, "no");
    }
}
