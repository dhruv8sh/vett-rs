//! The tabs' actions and the functions other packages (and `vett run`) call.

use std::collections::HashSet;

use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::Error;
use vett_ui::{prune, words};

use super::rows::comment_line;
use super::{REQUESTS, RUNS, unknown};

/// The start options a person picked, passed through to `review.start`.
const START_OPTIONS: [&str; 11] = [
    "effort",
    "model",
    "agent",
    "priority",
    "agents",
    "guide",
    "guides",
    "profile",
    "persona",
    "context",
    "force_over_cap",
];

/// Form values arrive as text: `""` is "not given", and `agents` is a number.
fn given(args: &Value) -> Map<String, Value> {
    let mut out: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
    out.retain(|_, v| v != "" && !v.is_null());
    if let Some(Value::String(s)) = out.get("agents") {
        match s.trim().parse::<u32>() {
            Ok(n) => out.insert("agents".into(), n.into()),
            Err(_) => out.remove("agents"),
        };
    }
    out
}

fn start_args(prs: &Value, a: &Map<String, Value>) -> Value {
    let mut out = json!({ "prs": prs });
    for k in START_OPTIONS {
        if let Some(v) = a.get(k) {
            out[k] = v.clone();
        }
    }
    prune(out)
}

fn prs(rows: &[Value]) -> Value {
    rows.iter()
        .map(|r| json!({ "project": r["project"], "number": r["number"] }))
        .collect()
}

/// A space or comma separated list, or the value itself when it is already one.
fn word_list(v: &Value) -> Value {
    match v {
        Value::String(s) => words(s).into(),
        other => other.clone(),
    }
}

fn each(rows: &[Value], f: impl FnMut(&Value) -> Result<Value, Error>) -> Result<Value, Error> {
    rows.iter()
        .map(f)
        .collect::<Result<Vec<_>, _>>()
        .map(Value::Array)
}

/// Posts run `key` only as `row` showed its draft: the daemon refuses when the stored
/// draft differs.
fn post(host: &Host, key: &Value, row: &Value, args: &Value) -> Result<Value, Error> {
    let shown: Value = row["draft_json"]
        .as_str()
        .and_then(|d| serde_json::from_str(d).ok())
        .ok_or_else(|| {
            Error::failed(format!(
                "not posting review of {}: no draft of it was shown; refresh and look again",
                row["pr"].as_str().unwrap_or("this pull request")
            ))
        })?;
    host.primitive(
        "review.post",
        prune(json!({ "key": key, "allow_stale": args["allow_stale"], "expected_draft": shown })),
    )
}

/// Posts the drafted run of each request that has one.
fn post_requests(host: &Host, rows: &[Value], args: &Value) -> Result<Value, Error> {
    let drafted: Vec<Value> = rows
        .iter()
        .filter(|r| r["run"] == "drafted")
        .cloned()
        .collect();
    if drafted.is_empty() {
        return Err(Error::failed(
            "nothing to post: no drafted review on these pull requests",
        ));
    }
    each(&drafted, |r| post(host, &r["run_key"], r, args))
}

fn edit_draft(host: &Host, key: &Value, args: &Value) -> Result<Value, Error> {
    let a = given(args);
    if !key.is_string() {
        return Err(Error::failed("no review run"));
    }
    let run = host.primitive("review.get", json!({ "key": key }))?;
    let draft = if run["draft"].is_object() {
        run["draft"].clone()
    } else {
        json!({ "verdict": "approve", "summary": "", "comments": [] })
    };
    let keep: Option<HashSet<String>> = a.get("include").map(|v| {
        match v {
            Value::String(s) => words(s),
            other => other
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l.as_str().map(str::to_owned))
                .collect(),
        }
        .into_iter()
        .collect()
    });
    let comments: Vec<Value> = draft["comments"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let included = keep
                .as_ref()
                .map_or_else(|| c["included"] != false, |k| k.contains(&comment_line(c)));
            prune(json!({
                "path": c["path"],
                "line": c["line"],
                "side": c["side"],
                "body": c["body"],
                "severity": c["severity"],
                "included": included,
            }))
        })
        .collect();
    // An emptied summary is a choice; a missing one keeps the draft's.
    let summary = match &args["summary"] {
        Value::Null => draft["summary"].clone(),
        s => s.clone(),
    };
    let mut out = json!({
        "key": key,
        "verdict": a.get("verdict").unwrap_or(&draft["verdict"]),
        "summary": summary,
    });
    if !comments.is_empty() {
        out["comments"] = comments.into();
    }
    host.primitive("review.edit_draft", out)
}

fn forge_edit(host: &Host, name: &str, r: &Value, extra: Value) -> Result<Value, Error> {
    let base = json!({ "repo": r["repo"], "number": r["number"], "kind": "pr" });
    host.primitive(name, prune(vett_ui::merge(base, extra)))
}

pub(crate) fn run(
    host: &Host,
    tab: &str,
    action: &str,
    rows: &[Value],
    args: &Value,
) -> Result<Value, Error> {
    match (tab, action) {
        (REQUESTS, "start") => host.primitive("review.start", start_args(&prs(rows), &given(args))),
        (REQUESTS, "post") => post_requests(host, rows, args),
        // The editor names its run: the cursor may have moved since it opened.
        (REQUESTS, "edit_draft") => edit_draft(host, &args["for"], args),
        (REQUESTS, "milestone") => {
            let milestone = match &args["milestone"] {
                v if v == "" => Value::Null,
                v => v.clone(),
            };
            each(rows, |r| {
                forge_edit(
                    host,
                    "forge.set_milestone",
                    r,
                    json!({ "milestone": milestone }),
                )
            })
        }
        (REQUESTS, "labels") => {
            let edit =
                json!({ "add": word_list(&args["add"]), "remove": word_list(&args["remove"]) });
            each(rows, |r| {
                forge_edit(host, "forge.edit_labels", r, edit.clone())
            })
        }
        (RUNS, "post") => each(rows, |r| post(host, &r["id"], r, args)),
        (RUNS, "cancel") => each(rows, |r| {
            host.primitive(
                "review.cancel",
                prune(json!({ "key": r["id"], "reason": args["reason"] })),
            )
        }),
        (RUNS, "delete") => each(rows, |r| {
            host.primitive("review.delete", json!({ "key": r["id"] }))
        }),
        (RUNS, "edit_draft") => {
            let key = rows.first().map_or(&Value::Null, |r| &r["id"]);
            edit_draft(host, key, args)
        }
        (RUNS, "retry") => {
            let mut a = given(args);
            if !a.contains_key("effort")
                && let Some(effort) = rows.first().map(|r| &r["effort"])
            {
                a.insert("effort".into(), effort.clone());
            }
            host.primitive("review.start", start_args(&prs(rows), &a))
        }
        _ => Err(unknown(format!("no action `{action}` on `{tab}`"))),
    }
}

pub(crate) fn exported(host: &Host, function: &str, args: &Value) -> Result<Value, Error> {
    match function {
        // `vett run start_reviews '{"prs":[{"project":"vett","number":12}]}'`, or
        // `"pending": true`.
        "start_reviews" => {
            let a = args.as_object().cloned().unwrap_or_default();
            let mut req = start_args(&args["prs"], &a);
            for k in ["pending", "older_than_secs", "project"] {
                if let Some(v) = a.get(k).filter(|v| !v.is_null()) {
                    req[k] = v.clone();
                }
            }
            host.primitive("review.start", req)
        }
        // Which review guide a project uses: `{project, path}` or `{project, never: true}`.
        "set_review_guide" => {
            let choice = if args["never"] == true {
                json!({ "mode": "never" })
            } else {
                json!({ "mode": "always", "path": args["path"] })
            };
            host.primitive(
                "review.set_guide",
                prune(json!({ "project": args["project"], "choice": choice })),
            )
        }
        "forget_review_guide" => host.primitive(
            "review.forget_guide",
            prune(json!({ "project": args["project"] })),
        ),
        _ => Err(unknown(format!("no function `{function}`"))),
    }
}
