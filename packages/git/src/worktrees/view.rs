//! Both surfaces' views and keys: the worktree table, a detail pane and the removal forms.

use serde_json::{Value, json};
use vett_sdk::protocol::{Command, Error, Surface, ViewContext};
use vett_ui::{
    self as ui, Model, TableOpts, ViewState, block, button, col, command, detail_open, empty, fill,
    len, nothing, on_row, pair, s, text, truthy,
};

use super::TAB;

pub(super) const RULES: [(&str, &str, &str); 4] = [
    ("missing", "Gone", "danger"),
    ("removable", "Removable", "success"),
    ("dirty", "Dirty", "warning"),
    ("unpushed", "Unpushed", "warning"),
];

const IDLE: &str = "is:idle";

pub(crate) fn commands() -> Vec<Command> {
    [
        (
            "inspect",
            "enter",
            "inspect",
            "show or hide the worktree's details",
            true,
        ),
        (
            "close",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        (
            "terminal",
            "t",
            "terminal",
            "open a terminal in the worktree",
            true,
        ),
        (
            "editor",
            "e",
            "edit",
            "open the worktree in the editor",
            true,
        ),
        (
            "agent",
            "l",
            "agent",
            "launch an agent in the worktree (asks if one already runs)",
            true,
        ),
        (
            "remove",
            "x",
            "remove",
            "remove the worktree (asks first; branches kept)",
            true,
        ),
        (
            "prune",
            "X",
            "prune",
            "remove idle non-task and finished-task worktrees (asks first)",
            false,
        ),
        (
            "clean_up",
            "S",
            "clean up",
            "remove the suggested worktrees (asks first)",
            false,
        ),
        (
            "idle",
            "i",
            "idle",
            "show only the worktrees without an agent",
            false,
        ),
        (
            "copy_path",
            "y",
            "copy path",
            "copy the worktree's path",
            true,
        ),
        (
            "go_to_task",
            "V",
            "go to task",
            "show the worktree's task on the Tasks tab",
            true,
        ),
    ]
    .into_iter()
    .map(|(name, key, short, help, on_item)| {
        let mut command = command(TAB, name, key, short, help, on_item);
        // The editor's earlier key.
        if name == "editor" {
            command.keys.push("c".into());
        }
        command
    })
    .collect()
}

pub(super) fn bytes(n: &Value) -> String {
    let Some(mut v) = ui::num(n) else {
        return String::new();
    };
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{v} {}", units[i])
    } else {
        format!("{v:.1} {}", units[i])
    }
}

fn state_text(r: &Value) -> (&'static str, &'static str) {
    if truthy(&r["missing"]) {
        return ("gone", "danger");
    }
    match ui::v(&r["dirty"]).as_bool() {
        Some(true) => ("dirty", "warning"),
        Some(false) => ("clean", "success"),
        None => ("changes unknown", "muted"),
    }
}

/// Everything known of a worktree.
pub(super) fn facts(r: &Value) -> Value {
    let (state, tone) = state_text(r);
    let mut kind = s(&r["kind"]);
    if !empty(&r["task"]) {
        kind = format!("{kind} (task {})", s(&r["task"]));
    }
    let agents = ui::num(&r["agents"]).unwrap_or(0.0);
    let pr = if empty(&r["pr"]) {
        String::new()
    } else {
        format!("PR #{} {}", s(&r["pr"]), s(&r["pr_state"]))
    };
    let unpushed = if ui::num(&r["unpushed"]).unwrap_or(0.0) > 0.0 {
        commits(&r["unpushed"])
    } else {
        String::new()
    };
    ui::kv(vec![
        pair("project", s(&r["project"]), None),
        pair("path", ui::tilde(&s(&r["path"])), None),
        pair("branch", s(&r["branch"]), None),
        pair("kind", kind, None),
        pair("state", state, Some(tone)),
        pair(
            "agents",
            if agents > 0.0 {
                s(&r["agents"])
            } else {
                "none".to_owned()
            },
            (agents > 0.0).then_some("info"),
        ),
        pair("unpushed", unpushed, Some("warning")),
        pair("pr", pr, None),
        pair("size", bytes(&r["size"]), None),
        pair("build", bytes(&r["build_size"]), None),
        pair("status", s(&r["status"]), None),
    ])
}

/// Why it can go, when it can.
pub(super) fn suggestion(r: &Value) -> Option<Value> {
    truthy(&r["removable"]).then(|| {
        let why = format!("✓ Suggested for removal: {}", s(&r["reason"]));
        text(why, Some("success"))
    })
}

fn detail(surface: Surface, r: Option<&Value>) -> Value {
    let Some(r) = r else {
        return block(Some("Worktree"), nothing("no worktree selected"), None);
    };
    let mut children = vec![facts(r)];
    let mut sizes = vec![fill(1)];
    if let Some(why) = suggestion(r) {
        children.push(why);
        sizes.push(len(1));
    }
    if surface == Surface::Tui {
        let help = if truthy(&r["missing"]) {
            "x clean up"
        } else {
            "t terminal · l launch · e editor · x remove · y copy path · V task"
        };
        children.push(text(help, Some("muted")));
        sizes.push(len(1));
    }
    block(
        Some(&format!("Worktree: {}", s(&r["project"]))),
        col(children, sizes),
        None,
    )
}

fn check(key: &str, label: &str) -> Value {
    ui::field_spec(key, label, "check", json!({ "value": false }))
}

/// `1 commit`, `3 commits`.
pub(super) fn commits(n: &Value) -> String {
    let n = s(n);
    format!("{n} commit{}", if n == "1" { "" } else { "s" })
}

/// What removing does, by what is selected.
pub(super) fn remove_label(model: Model<'_>) -> String {
    match model.action_rows().len() {
        n if n > 1 => format!("Remove {n} worktrees"),
        _ if model.target().is_some_and(|r| truthy(&r["missing"])) => "Clean up".to_owned(),
        _ => "Remove worktree".to_owned(),
    }
}

pub(super) fn wizard(view: &ViewContext, model: Model<'_>, state: &ViewState) -> Option<Value> {
    // A clean-up stays within the focused projects; removing chosen rows needs no limit.
    let focus = ui::v(&view.model["focus"]);
    let focus: Vec<String> = focus
        .as_array()
        .map(|a| a.iter().map(s).collect())
        .unwrap_or_default();
    let (within, limit) = if focus.is_empty() {
        (String::new(), None)
    } else {
        (
            format!(" in {}", focus.join(", ")),
            Some(json!({ "projects": focus })),
        )
    };
    let confirm = |title: String, id: &str, label: &str, fields, tone| {
        let args = if id == "remove" { None } else { limit.clone() };
        block(
            Some(&title),
            ui::form(id, fields, label, id, args),
            Some(tone),
        )
    };
    match state.mode()? {
        "remove" => {
            let n = model.action_rows().len();
            if n == 0 {
                return None;
            }
            // What is selected is what goes, whatever is highlighted.
            let r = model.target().unwrap_or(&Value::Null);
            let title = if n > 1 {
                format!("Remove {n} worktrees?")
            } else if r.is_null() {
                "Remove the selected worktree?".to_owned()
            } else if truthy(&r["missing"]) {
                format!("Clean up {}?", ui::tilde(&s(&r["path"])))
            } else {
                format!("Remove {}?", ui::tilde(&s(&r["path"])))
            };
            Some(confirm(
                title,
                "remove",
                &remove_label(model),
                vec![
                    check("delete_branch", "delete the branch too"),
                    check("force", "force (discard local changes)"),
                ],
                "danger",
            ))
        }
        "prune" => Some(confirm(
            format!("Remove idle non-task and finished-task worktrees{within}?"),
            "prune",
            "Remove worktrees",
            vec![check("delete_branch", "delete their branches too")],
            "warning",
        )),
        "prune_suggested" => Some(confirm(
            match model.rule_count("removable") {
                1 => {
                    format!("Remove the suggested worktree{within} (clean, pushed, merged, idle)?")
                }
                n => format!(
                    "Remove the {n} suggested worktrees{within} (clean, pushed, merged, idle)?"
                ),
            },
            "prune_suggested",
            "Remove worktrees",
            vec![check("delete_branch", "delete their branches too")],
            "warning",
        )),
        _ => None,
    }
}

pub(crate) fn render(view: &ViewContext) -> Value {
    if ui::on_phone(view) {
        return super::mobile::render(view);
    }
    let state = ViewState::of(view);
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let mut extra = Vec::new();
    match model.query() {
        "" => {}
        IDLE => extra.push("idle only".to_owned()),
        q => extra.push(q.to_owned()),
    }
    let removable = model.rule_count("removable");
    if removable > 0 {
        extra.push(format!("{removable} removable"));
    }
    let table = ui::table(
        &vett_ui::empty_text(
            model,
            "no worktrees: register a project on the Project List tab",
        ),
        TableOpts {
            align: gui.then_some("left"),
            columns: vett_ui::beside_detail(view, detail_open(view), &["project", "branch"]),
            // The badges of `status` say it.
            show_tags: Some(false),
            tint: Some(false),
        },
    );
    let page = ui::page(ui::Page {
        item_hints: (!gui).then(|| model.focused().is_some()),
        header: Some(ui::counts(model, &RULES)),
        main: block(Some(&ui::title(model, &extra.join(" · "))), table, None),
        actions: if gui { actions(view) } else { None },
        detail: detail_open(view).then(|| detail(view.surface, model.focused())),
        wizard: wizard(view, model, &state),
        ..ui::Page::default()
    });
    ui::prune(ui::with_toolbar(
        gui.then(|| ui::toolbar(page_actions(view))).flatten(),
        page,
    ))
}

pub(super) fn remove_form(view: &ViewContext) -> Value {
    ui::open(
        view,
        "remove",
        json!({ "delete_branch": false, "force": false }),
    )
}

fn prune_form(view: &ViewContext, id: &str) -> Value {
    ui::open(view, id, json!({ "delete_branch": false }))
}

/// The form that removes the suggested worktrees, or that there are none.
fn suggested_form(view: &ViewContext) -> Value {
    if Model::of(view).rule_count("removable") == 0 {
        return ui::notify("no worktree is suggested for removal");
    }
    prune_form(view, "prune_suggested")
}

fn idle_query(model: Model<'_>) -> &'static str {
    if model.query() == IDLE { "" } else { IDLE }
}

/// The tab's own actions, above the page (desktop, phone).
pub(super) fn page_actions(view: &ViewContext) -> Vec<Value> {
    let model = Model::of(view);
    vec![
        vett_ui::filter(
            "Idle",
            model.query() == IDLE,
            json!({ "query": idle_query(model) }),
        ),
        button("Remove idle…", prune_form(view, "prune")),
        button("Remove suggested…", suggested_form(view)),
    ]
}

/// The Tasks tab, showing the worktree's task.
pub(super) fn task_of(r: &Value) -> Value {
    if empty(&r["task"]) {
        return ui::notify(format!("no task uses {}", s(&r["path"])));
    }
    ui::open_tab_at("page:tasks:tasks", &format!("slug:{}", s(&r["task"])))
}

/// What the highlighted worktree can do (desktop).
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let mut buttons = Vec::new();
    if !truthy(&r["missing"]) {
        let path = s(&r["path"]);
        buttons.push(ui::merge(
            button("Launch agent", launch_agent(view, r)),
            json!({ "variant": "primary" }),
        ));
        for (label, kind) in [("Terminal", "terminal"), ("Editor", "editor")] {
            buttons.push(button(
                label,
                json!({ "launch": { "kind": kind, "path": path } }),
            ));
        }
    }
    if !empty(&r["task"]) {
        buttons.push(button("Go to task", task_of(r)));
    }
    buttons.push(button(
        &format!("{}…", remove_label(Model::of(view))),
        remove_form(view),
    ));
    ui::toolbar(buttons)
}

/// `f(row)` for a highlighted worktree that is still on disk.
fn present(view: &ViewContext, f: impl FnOnce(&Value) -> Value) -> Value {
    on_row(view, "worktree", |r| {
        if truthy(&r["missing"]) {
            return ui::notify(format!("the worktree is missing: {}", s(&r["path"])));
        }
        f(r)
    })
}

fn launch_agent(view: &ViewContext, r: &Value) -> Value {
    let state = ViewState::of(view);
    let path = s(&r["path"]);
    if ui::num(&r["agents"]).unwrap_or(0.0) > 0.0 && state.str("confirm_launch") != Some(&path) {
        return json!({
            "state": state.with(json!({ "confirm_launch": path }), &[]),
            "notify": format!("an agent already runs in {path}: launch again for another"),
        });
    }
    let mut launch = json!({ "kind": "agent", "path": path });
    if !empty(&r["task"]) {
        launch["task"] = json!(s(&r["task"]));
        launch["project"] = json!(s(&r["project"]));
    }
    json!({ "launch": launch, "state": state.with(json!({}), &["confirm_launch"]) })
}

/// What a removal did. On a phone it also goes back to the list: the detail would go on to
/// the worktree that took the removed one's place.
pub(crate) fn said(view: &ViewContext, result: &Value) -> Value {
    let said = super::model::said(result);
    if ui::on_phone(view) && !said["notify"].is_null() {
        return ui::merge(said, ui::close(view));
    }
    said
}

pub(crate) fn run_command(name: &str, view: &ViewContext) -> Result<Value, Error> {
    let effects = match name {
        "inspect" => ViewState::of(view).set(json!({ "detail": !detail_open(view) })),
        "close" => ui::dismiss(view, detail_open(view)),
        "terminal" | "editor" => present(
            view,
            |r| json!({ "launch": { "kind": name, "path": s(&r["path"]) } }),
        ),
        "agent" => present(view, |r| launch_agent(view, r)),
        "remove" => ui::on_rows(view, "worktree", |_| remove_form(view)),
        "prune" => prune_form(view, "prune"),
        "clean_up" => suggested_form(view),
        "idle" => json!({ "query": idle_query(Model::of(view)) }),
        "copy_path" => on_row(view, "worktree", |r| ui::copy(&s(&r["path"]))),
        "go_to_task" => on_row(view, "worktree", task_of),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    };
    Ok(ui::prune(effects))
}
