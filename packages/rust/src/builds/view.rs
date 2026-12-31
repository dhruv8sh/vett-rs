//! The terminal and desktop views and their keys. Both surfaces share one layout: the
//! desktop adds buttons, the terminal hint lines.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Param, ParamType, Surface, ViewContext};
use vett_ui as ui;

use super::TAB;

pub(super) const RULES: [(&str, &str, &str); 3] = [
    ("failed", "Failed", "danger"),
    ("running", "Running", "warning"),
    ("queued", "Queued", "info"),
];

pub(crate) fn commands() -> Vec<Command> {
    let c = |name, key, short, help, on_item| ui::command(TAB, name, key, short, help, on_item);
    // For the pages `package.ron` adds it to: no key here.
    let mut here = c(
        "build_here",
        "",
        "build",
        "run a build in this directory",
        true,
    )
    .with_param(Param::new("cwd", ParamType::String).required())
    .with_param(Param::new("task", ParamType::String))
    .accepting(&["page:tasks:tasks", "page:git:worktrees"]);
    here.keys.clear();
    vec![
        here,
        c("new", "n", "new", "run a build", false),
        c(
            "inspect",
            "enter",
            "inspect",
            "show or hide the build's details and actions",
            true,
        ),
        c(
            "close",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        c(
            "cancel",
            "c",
            "cancel",
            "cancel the build (asks first)",
            true,
        ),
        c(
            "rerun",
            "R",
            "rerun",
            "run the build again (asks first)",
            true,
        ),
        c(
            "fetch",
            "f",
            "fetch",
            "fetch files from a remote build",
            true,
        ),
        c(
            "terminal",
            "t",
            "terminal",
            "open a terminal in the build's directory (local builds)",
            true,
        ),
        c("copy", "y", "copy", "copy the build's command", true),
        c(
            "go_to_task",
            "V",
            "go to task",
            "show the build's task on the Tasks tab",
            true,
        ),
    ]
}

pub(super) fn state_tone(s: &str) -> Option<&'static str> {
    match s {
        "failed" => Some("danger"),
        "running" => Some("warning"),
        "queued" => Some("info"),
        "succeeded" => Some("success"),
        "cancelled" => Some("muted"),
        _ => None,
    }
}

pub(crate) fn duration(ms: Option<f64>) -> String {
    let Some(ms) = ms else { return String::new() };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a duration in milliseconds"
    )]
    let ms = ms as i64;
    let s = ms / 1000;
    if ms < 1000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{s}.{}s", (ms % 1000) / 100)
    } else if ms < 3_600_000 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    }
}

pub(super) fn active(r: &Value) -> bool {
    matches!(ui::s(&r["state"]).as_str(), "queued" | "running")
}

fn is_local(r: &Value) -> bool {
    ui::s(&r["where"]) == "local"
}

fn terminal(path: &str) -> Value {
    json!({ "launch": { "kind": "terminal", "path": path } })
}

/// The Tasks tab, showing the task the build ran for.
fn task_of(r: &Value) -> Value {
    if ui::empty(&r["task"]) {
        return ui::notify(format!(
            "build {} belongs to no task",
            ui::s(&r["short_id"])
        ));
    }
    ui::open_tab_at("page:tasks:tasks", &format!("id:{}", ui::s(&r["task"])))
}

/// An RFC 3339 time to the second: `2026-12-22 19:54:16 UTC`.
pub(crate) fn clock(at: &str) -> String {
    match (at.get(..10), at.get(11..19)) {
        (Some(day), Some(time)) if at.ends_with('Z') => format!("{day} {time} UTC"),
        _ => at.to_owned(),
    }
}

/// `Build b01 (failed)`.
pub(super) fn heading(r: &Value) -> String {
    format!("Build {} ({})", ui::s(&r["short_id"]), ui::s(&r["state"]))
}

/// The whole command, on as many lines as it needs.
pub(super) fn command_text(r: &Value) -> Value {
    ui::merge(
        ui::text(ui::s(&r["command"]), None),
        json!({ "wrap": true }),
    )
}

/// Everything known of a build but its command.
pub(super) fn facts(r: &Value) -> Value {
    let s = |k: &str| ui::s(&r[k]);
    let state = s("state");
    let shown = if ui::empty(&r["exit_code"]) {
        state.clone()
    } else {
        format!("{state} (exit {})", s("exit_code"))
    };
    let note_tone = if state == "failed" { "danger" } else { "muted" };
    let plain = |label, key: &str| ui::pair(label, s(key), None);
    ui::kv(vec![
        plain("project", "project"),
        plain("task", "task"),
        ui::pair("state", shown, state_tone(&state)),
        plain("on", "where"),
        ui::pair("cwd", ui::tilde(&s("cwd")), None),
        plain("priority", "priority"),
        plain("by", "requested_by"),
        ui::pair("queued", clock(&s("queued")), None),
        ui::pair("started", clock(&s("started")), None),
        ui::pair("finished", clock(&s("finished")), None),
        ui::pair("took", duration(ui::num(&r["took"])), None),
        ui::pair("note", s("note"), Some(note_tone)),
    ])
}

fn detail(r: Option<&Value>, surface: Surface) -> Value {
    let Some(r) = r else {
        return ui::block(Some("Build"), ui::nothing("no build selected"), None);
    };
    let command = ui::scroll(command_text(r), None, None);
    let mut children = vec![ui::block(Some("command"), command, None), facts(r)];
    let mut sizes = vec![ui::len(5), ui::fill(1)];
    if surface == Surface::Tui {
        let mut hint = if active(r) {
            "c cancel · R run again"
        } else {
            "R run again · f fetch files"
        }
        .to_owned();
        if is_local(r) {
            hint.push_str(" · t terminal");
        }
        if !ui::empty(&r["task"]) {
            hint.push_str(" · V task");
        }
        children.push(ui::text(hint, Some("muted")));
        sizes.push(ui::len(1));
    }
    ui::block(Some(&heading(r)), ui::col(children, sizes), None)
}

/// The form of a new build in `cwd`, with the command that ran there last.
fn new_build(view: &ViewContext, cwd: &str, task: &Value) -> Value {
    let model = ui::Model::of(view);
    let rows = model.rows();
    let last = rows
        .iter()
        .find(|r| !cwd.is_empty() && ui::s(&r["cwd"]) == cwd)
        .or_else(|| rows.first());
    let command = last.map_or_else(|| "cargo build".to_owned(), |r| ui::s(&r["command"]));
    let values = json!({ "command": command, "cwd": cwd, "task": ui::s(task) });
    ui::open(view, "new", values)
}

/// The form of a new build where the highlighted one ran.
pub(super) fn new_beside(view: &ViewContext) -> Value {
    let cwd = ui::Model::of(view).focused().map(|r| ui::s(&r["cwd"]));
    new_build(view, &cwd.unwrap_or_default(), &Value::Null)
}

fn new_form() -> Value {
    let needed = |key, label| ui::field_spec(key, label, "text", json!({ "required": true }));
    ui::block(
        Some("New build"),
        ui::form(
            "new",
            vec![
                needed("command", "command"),
                needed("cwd", "directory"),
                ui::field_spec("task", "task (optional)", "text", json!({})),
            ],
            "Start build",
            "submit",
            None,
        ),
        None,
    )
}

pub(super) fn wizard(view: &ViewContext) -> Option<Value> {
    if ui::ViewState::of(view).mode() == Some("new") {
        return Some(new_form());
    }
    let model = ui::Model::of(view);
    match ui::ViewState::of(view).mode()? {
        "cancel" if model.action_rows().is_empty() => None,
        "cancel" => Some(ui::block(
            Some(&format!(
                "Cancel {}?",
                model.about(|r| format!("build {}", ui::s(&r["short_id"])), "build")
            )),
            ui::form(
                "cancel",
                vec![ui::field_spec(
                    "reason",
                    "reason (optional)",
                    "text",
                    json!({}),
                )],
                "Cancel build",
                "cancel",
                None,
            ),
            Some("warning"),
        )),
        "fetch" => model.target().map(|r| {
            ui::block(
                Some(&format!("Fetch files from build {}", ui::s(&r["short_id"]))),
                ui::form(
                    "fetch",
                    vec![
                        ui::field_spec(
                            "destination",
                            "destination directory",
                            "text",
                            json!({ "value": ui::s(&r["cwd"]), "required": true }),
                        ),
                        ui::field_spec(
                            "paths",
                            "paths (relative to the build's cwd; quote one with spaces)",
                            "text",
                            json!({ "required": true }),
                        ),
                    ],
                    "Fetch files",
                    "fetch",
                    None,
                ),
                None,
            )
        }),
        _ => None,
    }
}

/// What the highlighted build can do (desktop and phone buttons).
pub(super) fn actions(view: &ViewContext) -> Option<Value> {
    let r = ui::Model::of(view).focused()?;
    let does = |name: &str| command(name, &Value::Null, view).unwrap_or_default();
    let mut items = Vec::new();
    if active(r) {
        let label = match ui::Model::of(view).selected().len() {
            0 | 1 => "Cancel build…".to_owned(),
            n => format!("Cancel {n} selected…"),
        };
        items.push(ui::button(&label, does("cancel")));
    }
    items.push(ui::merge(
        ui::button("Run again", json!({ "action": "rerun", "rows": [r["id"]] })),
        json!({ "variant": "primary" }),
    ));
    if !is_local(r) && ui::s(&r["state"]) == "succeeded" {
        // The form is for one build, and would fetch from the selected ones.
        let fetch = if ui::selected_instead(view) > 0 {
            ui::notify("other builds are selected: press them long to clear that first")
        } else {
            does("fetch")
        };
        items.push(ui::button("Fetch files…", fetch));
    }
    // It opens on the computer.
    if !ui::on_phone(view) && is_local(r) && !ui::empty(&r["cwd"]) {
        items.push(ui::button("Terminal", terminal(&ui::s(&r["cwd"]))));
    }
    items.push(ui::button("Copy command", ui::copy(&ui::s(&r["command"]))));
    if !ui::empty(&r["task"]) {
        items.push(ui::button("Go to task", task_of(r)));
    }
    ui::toolbar(items)
}

pub(crate) fn render(view: &ViewContext) -> Value {
    if ui::on_phone(view) {
        return super::mobile::render(view);
    }
    let model = ui::Model::of(view);
    let gui = view.surface == Surface::Gui;
    let table = ui::table(
        &ui::empty_text(
            model,
            "no builds yet: `vett build run -- <command>` queues one",
        ),
        ui::TableOpts {
            align: gui.then_some("left"),
            columns: ui::beside_detail(view, ui::detail_open(view), &["state", "command"]),
            ..ui::TableOpts::default()
        },
    );
    let page = ui::page(ui::Page {
        item_hints: (!gui).then(|| model.focused().is_some()),
        header: Some(ui::counts_noted(model, &RULES)),
        main: ui::block(Some(&ui::title(model, model.query())), table, None),
        actions: gui.then(|| actions(view)).flatten(),
        detail: ui::detail_open(view).then(|| detail(model.focused(), view.surface)),
        wizard: wizard(view),
        ..ui::Page::default()
    });
    let new = || {
        ui::merge(
            ui::button("New build…", new_beside(view)),
            json!({ "variant": "primary" }),
        )
    };
    let top = gui.then(|| ui::toolbar(vec![new()])).flatten();
    ui::prune(ui::with_toolbar(top, page))
}

pub(crate) fn command(name: &str, args: &Value, view: &ViewContext) -> Result<Value, Error> {
    let model = ui::Model::of(view);
    let out = match name {
        "build_here" => new_build(view, &ui::s(&args["cwd"]), &args["task"]),
        "new" => new_beside(view),
        "inspect" => ui::ViewState::of(view).set(json!({ "detail": !ui::detail_open(view) })),
        "close" => ui::dismiss(view, ui::detail_open(view)),
        "cancel" => ui::on_rows(view, "build", |r| {
            if r.is_null() || active(r) {
                ui::open(view, "cancel", json!({ "reason": "" }))
            } else {
                ui::notify(format!(
                    "build {} already {}",
                    ui::s(&r["short_id"]),
                    ui::s(&r["state"])
                ))
            }
        }),
        "rerun" if model.focused().is_none() && model.selected().is_empty() => {
            ui::notify("nothing selected")
        }
        "rerun" => json!({ "action": "rerun" }),
        "fetch" => ui::on_one(view, "build", |r| {
            let (short, state) = (ui::s(&r["short_id"]), ui::s(&r["state"]));
            if is_local(r) {
                ui::notify(format!(
                    "build {short} ran locally; its files are already here"
                ))
            } else if state != "succeeded" {
                ui::notify(format!(
                    "build {short} is {state}; only a succeeded remote build can be fetched from"
                ))
            } else {
                let values = json!({ "destination": ui::s(&r["cwd"]), "paths": "" });
                ui::open(view, "fetch", values)
            }
        }),
        "terminal" => ui::on_row(view, "build", |r| {
            if !is_local(r) || ui::empty(&r["cwd"]) {
                ui::notify(format!("build {} did not run here", ui::s(&r["short_id"])))
            } else {
                terminal(&ui::s(&r["cwd"]))
            }
        }),
        "copy" => ui::on_row(view, "build", |r| ui::copy(&ui::s(&r["command"]))),
        "go_to_task" => ui::on_row(view, "build", task_of),
        _ => {
            return Err(Error::new("unknown_method", format!("no command `{name}`")));
        }
    };
    Ok(ui::prune(out))
}

#[cfg(test)]
mod tests {
    use super::duration;

    #[test]
    fn durations_read_at_their_scale() {
        for (ms, shown) in [
            (250.0, "250ms"),
            (1_500.0, "1.5s"),
            (83_000.0, "1m 23s"),
            (3_720_000.0, "1h 02m"),
        ] {
            assert_eq!(duration(Some(ms)), shown);
        }
        assert_eq!(duration(None), "");
    }
}
