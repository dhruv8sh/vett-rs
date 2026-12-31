//! The tasks that work on an issue, and the way to them.

use std::collections::HashMap;

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Command;
use vett_ui::{button, command, empty, field, notify, open_tab_at, s, v};

/// The names of the tasks of each issue, by `owner/name#12`.
pub(crate) struct Tasks(HashMap<String, Vec<String>>);

impl Tasks {
    /// None when they cannot be read: the rows then say less.
    pub(crate) fn load(host: &Host) -> Self {
        let tasks = host.primitive("task.list", json!({})).unwrap_or_default();
        let mut of: HashMap<String, Vec<String>> = HashMap::new();
        for t in tasks.as_array().into_iter().flatten() {
            if let (Some(repo), Some(issue)) = (t["repo"].as_str(), t["issue"].as_u64()) {
                let names = of.entry(format!("{repo}#{issue}")).or_default();
                names.push(s(&t["slug"]));
            }
        }
        Self(of)
    }

    /// The row's `task`.
    pub(crate) fn of(&self, repo: &str, number: &Value) -> Option<&[String]> {
        let names = self.0.get(&format!("{repo}#{number}"))?;
        Some(names)
    }
}

pub(crate) fn declared() -> Value {
    field("task", "tags", json!({}))
}

pub(crate) fn key(tab: &str) -> Command {
    let help = "show the tasks that work on the issue on the Tasks tab";
    command(tab, "task", "V", "go to task", help, true)
}

/// The Tasks tab with the tasks of the issue `r`.
pub(crate) fn show(r: &Value) -> Value {
    let number = s(&r["number"]);
    if empty(&r["task"]) {
        return notify(format!("#{number} has no task"));
    }
    let query = format!("repo:{} issue:{number}", s(&r["repo"]));
    open_tab_at("page:tasks:tasks", &query)
}

/// The button to them, if there are any.
pub(crate) fn go(r: &Value) -> Option<Value> {
    let label = match v(&r["task"]).as_array().map_or(0, Vec::len) {
        0 => return None,
        1 => "Go to task".to_owned(),
        n => format!("Go to {n} tasks"),
    };
    Some(button(&label, show(r)))
}
