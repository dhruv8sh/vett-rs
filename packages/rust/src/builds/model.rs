//! The tab specification, its rows, actions and exported function.

use jiff::Timestamp;
use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui as ui;

pub(crate) fn tab() -> Value {
    let f = |key, kind| ui::field(key, kind, json!({}));
    let text = |key| ui::field(key, "text", json!({ "text": true }));
    json!({
        "title": "Builds",
        "icon": "build",
        "shortcut": "b",
        "position": 40,
        "key": "id",
        "fields": [
            f("short_id", "text"),
            ui::field("state", "enum", json!({
                "values": ["queued", "running", "succeeded", "failed", "cancelled"],
                "is": true,
            })),
            f("active", "bool"),
            text("project"),
            f("task", "text"),
            text("command"),
            f("cwd", "text"),
            text("where"),
            f("priority", "text"),
            ui::field("requested_by", "text", json!({ "aliases": ["by"] })),
            f("exit_code", "number"),
            f("queued", "time"),
            f("started", "time"),
            f("finished", "time"),
            ui::field("when", "time", json!({ "aliases": ["age"] })),
            f("took", "duration"),
            text("note"),
        ],
        "columns": [
            ui::column("short_id", "id", Some(8)),
            ui::column("state", "state", Some(12)),
            ui::column("project", "project", Some(14)),
            ui::column("where", "where", Some(12)),
            ui::column("command", "command", None),
            ui::column("when", "age", Some(5)),
            ui::column("note", "note", None),
        ],
        "rules": [
            ui::rule("failed", "Failed", "danger", "is:failed"),
            ui::rule("running", "Running", "warning", "is:running"),
            ui::rule("queued", "Queued", "info", "is:queued"),
        ],
        "actions": {
            "submit": ui::declared_action("Start build", "n", "none", false),
            "cancel": ui::declared_action("Cancel build", "c", "many", false),
            "rerun": ui::declared_action("Run again", "R", "many", true),
            "fetch": ui::declared_action("Fetch files", "f", "one", false),
        },
        "refresh_on": ["build.*"],
    })
}

/// The first of `keys` that `b` holds.
fn first(b: &Value, keys: &[&str]) -> Value {
    keys.iter()
        .map(|k| &b[*k])
        .find(|v| !v.is_null())
        .cloned()
        .unwrap_or(Value::Null)
}

fn millis(t: &Value) -> Option<i64> {
    Some(t.as_str()?.parse::<Timestamp>().ok()?.as_millisecond())
}

fn row(b: &Value) -> Value {
    let took = match (millis(&b["started_at"]), millis(&b["finished_at"])) {
        (Some(s), Some(f)) if f >= s => Some(f - s),
        _ => None,
    };
    let state = &b["state"];
    // Where the build runs: its remote, else local.
    let place = match first(b, &["ran_on", "target"]) {
        Value::Null => json!("local"),
        v => v,
    };
    ui::prune(json!({
        "id": b["id"],
        "short_id": b["short_id"],
        "state": state,
        "active": state == "queued" || state == "running",
        "project": b["project"],
        "task": b["task"],
        "command": b["command"],
        "cwd": b["cwd"],
        "where": place,
        "priority": b["priority"],
        "requested_by": b["requested_by"],
        "exit_code": b["exit_code"],
        "queued": b["queued_at"],
        "started": b["started_at"],
        "finished": b["finished_at"],
        "when": first(b, &["finished_at", "started_at", "queued_at"]),
        "took": took,
        // Why it waits, why it fell back, or why it ended.
        "note": first(b, &["waiting", "fallback", "reason"]),
    }))
}

pub(crate) fn source(host: &Host) -> Result<Vec<Value>, Error> {
    let list = host.primitive("build.list", json!({ "all": true, "limit": 200 }))?;
    Ok(list.as_array().into_iter().flatten().map(row).collect())
}

/// `args[key]` when it is a non-empty value.
fn given(args: &Value, key: &str) -> Value {
    match &args[key] {
        Value::String(s) if s.is_empty() => Value::Null,
        v => v.clone(),
    }
}

/// The arguments of `build.submit` taken from `from`'s `keys`.
fn pick(from: &Value, keys: &[&str]) -> Value {
    let m: Map<String, Value> = keys
        .iter()
        .filter(|k| !from[**k].is_null())
        .map(|k| ((*k).to_owned(), from[*k].clone()))
        .collect();
    Value::Object(m)
}

pub(crate) fn action(
    host: &Host,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
    match action {
        "submit" => {
            let mut given = pick(args, &["command", "cwd", "task"]);
            if let Some(given) = given.as_object_mut() {
                given.retain(|_, v| v != "");
            }
            host.primitive("build.submit", given)
        }
        "cancel" => {
            let reason = given(args, "reason");
            rows.iter()
                .map(|r| {
                    let call = ui::prune(json!({ "key": r["id"], "reason": reason }));
                    host.primitive("build.cancel", call)
                })
                .collect::<Result<Vec<_>, _>>()
                .map(Value::Array)
        }
        "rerun" => rows
            .iter()
            .map(|r| {
                host.primitive(
                    "build.submit",
                    pick(r, &["command", "cwd", "priority", "task"]),
                )
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        "fetch" => {
            let r = rows
                .first()
                .ok_or_else(|| Error::new("bad_request", "no build to fetch from"))?;
            let paths = match &args["paths"] {
                Value::String(s) => json!(ui::words(s)),
                v => v.clone(),
            };
            host.primitive(
                "build.fetch",
                ui::prune(json!({
                    "key": r["id"],
                    "destination": args["destination"],
                    "paths": paths,
                })),
            )
        }
        _ => Err(Error::new(
            "unknown_method",
            format!("no action `{action}`"),
        )),
    }
}

/// `vett run submit_build '{"command":"cargo test","cwd":"/src/app"}'`.
pub(crate) fn invoke(host: &Host, function: &str, args: &Value) -> Result<Value, Error> {
    if function != "submit_build" {
        return Err(Error::new(
            "unknown_method",
            format!("no function `{function}`"),
        ));
    }
    host.primitive(
        "build.submit",
        pick(
            args,
            &["command", "cwd", "priority", "task", "remote", "local"],
        ),
    )
}
