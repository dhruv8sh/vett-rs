//! The workflow a task goes through: how it is doing, and answering it.

use std::fmt::Write as _;

use serde_json::{Map, Value, json};
use vett_sdk::Host;
use vett_sdk::protocol::{Error, ViewContext};
use vett_ui::{Model, button, col, field_spec, fill, form, len, merge, prune, s, text};

/// How the newest run of each task is doing; none where the daemon cannot say.
pub(crate) fn runs(host: &Host) -> Vec<Value> {
    let found = host.primitive("workflow.progress", json!({}));
    let mut runs = match found {
        Ok(Value::Array(runs)) => runs,
        _ => Vec::new(),
    };
    runs.retain(|r| r["state"] != "cancelled");
    runs
}

/// By task, for the views.
pub(crate) fn by_task(host: &Host) -> Value {
    let runs = runs(host).into_iter();
    Value::Object(runs.map(|r| (s(&r["task_id"]), r)).collect::<Map<_, _>>())
}

fn steps(run: &Value) -> impl Iterator<Item = &Value> {
    run["steps"].as_array().into_iter().flatten()
}

/// The first step only a person can move on.
fn stuck(run: &Value) -> Option<&Value> {
    let is = |state: &'static str| steps(run).find(move |s| s["state"] == state);
    match run["state"].as_str() {
        Some("running" | "waiting") => is("waiting"),
        Some("failed") => is("failed"),
        _ => None,
    }
}

/// Whether it waits for a person.
pub(crate) fn asks(run: &Value) -> bool {
    matches!(run["state"].as_str(), Some("draft" | "waiting")) || stuck(run).is_some()
}

/// `2/5 Write tests` for the table, with its tone.
pub(crate) fn cell(run: &Value) -> Value {
    let count = format!("{}/{}", s(&run["done"]), steps(run).count());
    let at = |state: &str| {
        steps(run)
            .find(|s| s["state"] == state)
            .map(|n| s(&n["title"]))
    };
    let (text, tone) = match run["state"].as_str() {
        Some("planning") => ("planning".to_owned(), "info"),
        Some("draft") => ("to approve".to_owned(), "warning"),
        Some("running") => {
            let now = at("running")
                .or_else(|| at("verifying"))
                .unwrap_or_default();
            (format!("{count} {now}"), "info")
        }
        Some("waiting") => {
            let on = at("waiting").unwrap_or_default();
            (format!("{count} waits: {on}"), "warning")
        }
        Some("done") => (format!("{count} done"), "success"),
        _ => (format!("{count} failed"), "danger"),
    };
    json!({ "text": text.trim(), "tone": tone })
}

/// The run of the focused task.
pub(crate) fn focused(view: &ViewContext) -> Option<&Value> {
    let model = Model::of(view);
    let run = &model.extras()["workflows"][s(&model.focused()?["id"])];
    run.is_object().then_some(run)
}

fn elapsed(live: &Value) -> String {
    match live["seconds"].as_u64().unwrap_or(0) {
        s @ 0..60 => format!("{s}s"),
        s @ 60..3600 => format!("{}m", s / 60),
        s => format!("{}h {:02}m", s / 3600, s / 60 % 60),
    }
}

/// Each step with how it is doing, and what is said while it runs.
pub(crate) fn detail(run: &Value) -> Value {
    let mut lines = vec![text(
        format!(
            "Workflow: {} · ${:.2}",
            s(&cell(run)["text"]),
            run["cost_usd"].as_f64().unwrap_or(0.0)
        ),
        cell(run)["tone"].as_str(),
    )];
    let live = |of: &Value| {
        let latest = s(&of["latest"]);
        (!latest.is_empty()).then(|| text(format!("    {latest}"), Some("muted")))
    };
    if run["live"].is_object() {
        lines.push(text(
            format!("▶ an agent plans it, {}", elapsed(&run["live"])),
            Some("info"),
        ));
        lines.extend(live(&run["live"]));
    }
    for step in steps(run) {
        let state = step["state"].as_str().unwrap_or("pending");
        let (mark, tone) = match state {
            "passed" if step["by_hand"] == true => ("✓", "warning"),
            "passed" => ("✓", "success"),
            "running" | "verifying" => ("▶", "info"),
            "waiting" => ("?", "warning"),
            "failed" => ("✗", "danger"),
            _ => ("·", "muted"),
        };
        let mut said = format!("{mark} {}", s(&step["title"]));
        if step["live"].is_object() {
            let _ = write!(said, ", {state} for {}", elapsed(&step["live"]));
        }
        if step["by_hand"] == true {
            said.push_str(", passed by you");
        }
        let back = &step["sent_back"];
        if back["rounds"].as_u64().is_some_and(|n| n > 0) {
            let (rounds, times, to) = (s(&back["rounds"]), s(&back["times"]), s(&back["to"]));
            let _ = write!(said, ", sent back to {to} {rounds} of {times}");
        }
        lines.push(text(said, Some(tone)));
        lines.extend(live(&step["live"]));
        if matches!(state, "waiting" | "failed") {
            lines.push(text(format!("    {}", question(step)), None));
        }
    }
    let sizes = lines.iter().map(|_| len(1)).chain([fill(1)]).collect();
    lines.push(text("", None));
    vett_ui::scroll(col(lines, sizes), None, None)
}

/// What a step asks, or why it stopped.
fn question(step: &Value) -> String {
    let asks = s(&step["asks"]);
    if asks.trim().is_empty() {
        s(&step["reason"])
    } else {
        asks
    }
}

/// What the person can do for it, on the computer.
pub(crate) fn buttons(view: &ViewContext) -> Vec<Value> {
    let Some(run) = focused(view) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(effect) = answer(view) {
        let label = match stuck(run) {
            Some(step) if step["kind"] == "approval" => format!("Approve: {}…", s(&step["title"])),
            Some(step) => format!("Answer: {}…", s(&step["title"])),
            None if run["held"] == true => "Go on with the workflow".to_owned(),
            None => "Approve workflow".to_owned(),
        };
        out.push(merge(
            button(&label, effect),
            json!({ "variant": "primary" }),
        ));
    }
    if !matches!(run["state"].as_str(), Some("done" | "failed")) {
        out.push(button(
            "Cancel workflow",
            on_run(view, run, "cancel_workflow"),
        ));
    }
    out
}

fn on_run(view: &ViewContext, run: &Value, action: &str) -> Value {
    let row = Model::of(view).focused().map(|r| r["id"].clone());
    json!({ "action": action, "rows": [row], "args": { "run": run["run"] } })
}

/// Opens the popup for the step that waits, or approves the whole; none when nothing waits.
pub(crate) fn answer(view: &ViewContext) -> Option<Value> {
    let run = focused(view)?;
    // Held, no step goes on before the run does.
    if run["state"] == "draft" || run["held"] == true {
        return Some(on_run(view, run, "approve_workflow"));
    }
    stuck(run).map(|_| vett_ui::open(view, "answer", json!({})))
}

/// The popup: what the step asks, and the answers to it.
pub(crate) fn popup(view: &ViewContext) -> Option<Value> {
    let run = focused(view)?;
    let step = stuck(run)?;
    let approval = step["kind"] == "approval";
    let choices: &[&str] = if approval {
        &["approve", "cancel the workflow"]
    } else {
        &["try again", "go on as if it passed", "skip"]
    };
    let options = json!({ "options": choices, "value": choices[0], "required": true });
    let mut fields = vec![field_spec("answer", "answer", "select", options)];
    if !approval {
        fields.push(field_spec(
            "note",
            "note for the next try",
            "text",
            json!({}),
        ));
    }
    let args = json!({ "run": run["run"], "node": step["id"] });
    let form = form("answer", fields, "Answer", "answer_step", Some(args));
    let mut parts = vec![text(question(step), None)];
    let mut sizes = vec![len(4)];
    if approval && step["then"].as_array().is_none_or(Vec::is_empty) {
        let none = "vett runs no command after this: what it asks for is yours to do.";
        parts.push(text(none, Some("muted")));
        sizes.push(len(1));
    }
    let commands = step["then"].as_array().map_or(&[][..], Vec::as_slice);
    if !commands.is_empty() {
        let lines: Vec<String> = commands.iter().map(|c| format!("  {}", s(c))).collect();
        let rows = u16::try_from(lines.len()).unwrap_or(u16::MAX).min(6) + 2;
        let shown = format!("Then vett runs:\n{}", lines.join("\n"));
        parts.push(text(shown, Some("warning")));
        sizes.push(len(rows));
    }
    parts.push(form);
    sizes.push(fill(1));
    let body = col(parts, sizes);
    Some(vett_ui::block(
        Some(&s(&step["title"])),
        body,
        Some("warning"),
    ))
}

pub(crate) fn act(host: &Host, action: &str, a: &Value) -> Result<Value, Error> {
    let what = match (action, a["answer"].as_str()) {
        ("approve_workflow", _) => "approve",
        ("cancel_workflow", _) | (_, Some("cancel the workflow")) => "cancel",
        (_, Some("approve" | "go on as if it passed")) => "pass_node",
        (_, Some("skip")) => "skip_node",
        (_, Some("try again")) => "retry_node",
        _ => return Err(Error::new("bad_request", "no such answer")),
    };
    let advice = (what == "retry_node").then(|| &a["note"]);
    let step = what.ends_with("_node").then(|| &a["node"]);
    host.primitive(
        "workflow.act",
        prune(json!({ "key": a["run"], "do": what, "node": step, "note": advice })),
    )
}
