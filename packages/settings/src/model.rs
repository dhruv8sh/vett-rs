//! The tab specification, its rows and actions.

use serde_json::{Value, json};
use vett_pkg_ui as ui;
use vett_sdk::Host;
use vett_sdk::protocol::Error;

pub(crate) fn tab() -> Value {
    let f = |key, kind| ui::field(key, kind, json!({}));
    let text = |key| ui::field(key, "text", json!({ "text": true }));
    let sources = |key| {
        ui::field(
            key,
            "enum",
            json!({ "values": ["system", "global", "project"] }),
        )
    };
    json!({
        "title": "Settings",
        "icon": "settings",
        "shortcut": ",",
        "position": 100,
        "key": "id",
        "fields": [
            f("project", "text"),
            text("scope"),
            text("key"),
            text("section"),
            f("kind", "text"),
            text("value"),
            sources("source"),
            f("inherited", "text"),
            sources("inherited_source"),
            f("default", "text"),
            f("choices", "tags"),
            f("set", "bool"),
            f("changed", "bool"),
            ui::field("description", "text", json!({ "text": true, "sortable": false })),
        ],
        "columns": [
            ui::column("section", "section", Some(12)),
            ui::column("key", "setting", None),
            ui::column("value", "value", None),
            ui::column("source", "from", Some(10)),
            ui::column("scope", "scope", Some(12)),
        ],
        "rules": [ui::rule("changed", "Changed", "info", "is:changed")],
        "actions": {
            "set": ui::declared_action("Set", "enter", "one", false),
            "reset": ui::declared_action("Reset to inherited", "x", "one", false),
        },
        "refresh_on": ["project.*"],
    })
}

/// A setting's value as text; a list is comma separated.
fn show(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(show).collect::<Vec<_>>().join(", "),
        // `Display` writes a whole float without a fraction.
        Value::Number(n) if n.is_f64() => n.as_f64().map(|f| f.to_string()).unwrap_or_default(),
        v => v.to_string(),
    }
}

fn add(rows: &mut Vec<Value>, list: &Value, project: Option<&str>) {
    let scope = project.unwrap_or("global");
    for s in list["settings"].as_array().into_iter().flatten() {
        let own = if project.is_some() {
            "project"
        } else {
            "global"
        };
        let choices = Some(&s["choices"]).filter(|c| c.as_array().is_some_and(|a| !a.is_empty()));
        rows.push(ui::prune(json!({
            "id": format!("{scope}:{}", s["key"].as_str().unwrap_or_default()),
            "project": project,
            "scope": scope,
            "key": s["key"],
            "section": s["section"],
            "kind": s["kind"],
            "value": show(&s["value"]),
            "source": s["source"],
            "inherited": show(&s["inherited"]),
            "inherited_source": s["inherited_source"],
            "default": show(&s["default"]),
            "choices": choices,
            // Set in this scope itself, not inherited.
            "set": s["source"] == own,
            "changed": show(&s["value"]) != show(&s["default"]),
            "description": s["description"],
        })));
    }
}

pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let mut rows = Vec::new();
    add(&mut rows, &host.primitive("setting.list", json!({}))?, None);
    let projects = host.primitive("project.list", json!({}))?;
    for name in projects
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p["name"].as_str())
    {
        let list = host.primitive("setting.list", json!({ "project": name }))?;
        add(&mut rows, &list, Some(name));
    }
    Ok(rows)
}

/// A value typed into a form (text) as the setting's kind takes it: `true`/`false` (or
/// on/off) for a bool, a number for an int, a list for files and names.
fn coerce(kind: &str, v: &Value) -> Value {
    let Value::String(s) = v else {
        return v.clone();
    };
    match kind {
        "bool" => match s.to_ascii_lowercase().as_str() {
            "true" | "on" | "yes" => json!(true),
            "false" | "off" | "no" => json!(false),
            _ => v.clone(),
        },
        "int" => {
            let t = s.trim();
            if let Ok(n) = t.parse::<i64>() {
                json!(n)
            } else {
                match t.parse::<f64>() {
                    Ok(f) if f.is_finite() => json!(f),
                    _ => v.clone(),
                }
            }
        }
        "files" | "names" => json!(
            ui::words(s)
                .iter()
                .map(|w| w.strip_prefix('@').unwrap_or(w).to_owned())
                .collect::<Vec<_>>()
        ),
        _ => v.clone(),
    }
}

pub(crate) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
    let name = match action {
        "set" => "setting.set",
        "reset" => "setting.unset",
        _ => {
            return Err(Error::new(
                "unknown_method",
                format!("no action `{action}`"),
            ));
        }
    };
    let r = rows
        .first()
        .ok_or_else(|| Error::new("bad_request", "no setting selected"))?;
    let mut call = json!({ "key": r["key"], "project": r["project"] });
    if action == "set" {
        call["value"] = coerce(&ui::s(&r["kind"]), &args["value"]);
    }
    host.primitive(name, ui::prune(call))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_text_becomes_the_settings_kind() {
        assert_eq!(coerce("bool", &json!("On")), json!(true));
        assert_eq!(coerce("bool", &json!("no")), json!(false));
        assert_eq!(coerce("bool", &json!("maybe")), json!("maybe"));
        assert_eq!(coerce("int", &json!(" 12 ")), json!(12));
        assert_eq!(coerce("int", &json!("x")), json!("x"));
        assert_eq!(coerce("names", &json!("@a, b")), json!(["a", "b"]));
        assert_eq!(coerce("files", &json!("")), json!([]));
        assert_eq!(coerce("text", &json!("on")), json!("on"));
        assert_eq!(coerce("bool", &json!(true)), json!(true));
    }

    #[test]
    fn values_show_as_text() {
        assert_eq!(show(&json!(true)), "true");
        assert_eq!(show(&json!(5.0)), "5");
        assert_eq!(show(&json!(["a", "b"])), "a, b");
        assert_eq!(show(&Value::Null), "");
    }
}
