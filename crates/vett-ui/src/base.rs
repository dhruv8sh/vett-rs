//! The base branch of a new task.

use serde_json::{Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;

use crate::prune;

/// In place of a branch: the helper agent picks it.
const AUTO: &str = "auto";

/// `form`, whose `base` field goes to [`create_task`], saying what takes the time while the
/// agent picks.
pub fn picks_base(mut form: Value) -> Value {
    form["submit"]["progress"] = json!({
        "text": "Creating task: asking the agent to choose a base branch…",
        "when": { "base": AUTO },
    });
    form
}

/// `task.create` with `args`. When their `base` is `auto`, the agent picks the branch first,
/// and the answer has its pick and reason as `suggested_base`, as in the CLI.
pub fn create_task(host: &Host, mut args: Value) -> Result<Value, Error> {
    if args["base"].as_str().map(str::trim) != Some(AUTO) {
        return host.primitive("task.create", args);
    }
    let issue = (!args["issue"].is_null()).then(|| json!({ "number": args["issue"] }));
    let picked = host.primitive(
        "task.suggest_base",
        prune(json!({ "project": args["project"], "issue": issue })),
    )?;
    // A dry run asks nobody, so there is no pick to put in its place.
    if picked["dry_run"] != true {
        if !picked["base"].is_string() {
            return Err(Error::failed("the agent picked no base branch"));
        }
        args["base"] = picked["base"].clone();
    }
    let mut task = host.primitive("task.create", args)?;
    if picked["base"].is_string() && task.is_object() {
        task["suggested_base"] = picked;
    }
    Ok(task)
}

/// `task created from release: the linked PR targets it`, or without the pick when the
/// branch was given.
pub fn task_created(task: &Value) -> String {
    let picked = &task["suggested_base"];
    match (picked["base"].as_str(), picked["reason"].as_str()) {
        (Some(base), Some(why)) => format!("task created from {base}: {why}"),
        (Some(base), None) => format!("task created from {base}"),
        _ => "task created".to_owned(),
    }
}
