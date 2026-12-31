//! How a pull request is merged unless the person picks otherwise: the project's
//! `pr.merge_method` setting, else squash. The forms start on it and the merge train uses it, so
//! that the same pull request is merged the same way from every page.

use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_ui::{Model, s};

pub(crate) const METHODS: [&str; 3] = ["squash", "merge", "rebase"];

/// The method of `project`.
pub(crate) fn of(host: &Host, project: &Value) -> String {
    let configured = project.as_str().and_then(|project| {
        let list = host
            .primitive("setting.list", json!({ "project": project }))
            .inspect_err(|e| eprintln!("pr.merge_method of {project}: {e}"))
            .ok()?;
        let settings = list["settings"].as_array()?;
        let set = settings.iter().find(|s| s["key"] == "pr.merge_method")?;
        let method = set["value"].as_str()?;
        METHODS.contains(&method).then(|| method.to_owned())
    });
    configured.unwrap_or_else(|| METHODS[0].to_owned())
}

/// For a summary's `methods`: that of each project in `rows`.
pub(crate) fn summary(host: &Host, rows: &[Value]) -> Value {
    let projects: BTreeSet<&str> = rows.iter().filter_map(|r| r["project"].as_str()).collect();
    let methods: Map<String, Value> = projects
        .into_iter()
        .map(|p| (p.to_owned(), of(host, &json!(p)).into()))
        .collect();
    Value::Object(methods)
}

/// What the merge form of the row `r` starts on.
pub(crate) fn start(model: Model<'_>, r: &Value) -> String {
    let methods = &model.extras()["methods"];
    methods[s(&r["project"])]
        .as_str()
        .unwrap_or(METHODS[0])
        .to_owned()
}
