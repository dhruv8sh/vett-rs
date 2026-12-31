//! The terminal's and the desktop's views, and every surface's keys, details and forms. The
//! two views differ in the hint lines (terminal) and in the toolbar and buttons (desktop).

use serde_json::{Value, json};
use vett_sdk::protocol::{ActionContext, Command, Error, Param, ParamType, Surface, ViewContext};
use vett_ui::{
    Model, Page, TableOpts, ViewState, block, button, close, col, command as cmd, copy, counts,
    detail_open, dismiss, draft_wizard, field_spec, fill, form, kv, len, merge, nothing, notify,
    on_phone, on_row, on_rows, open, open_tab_at, page, pair, prune, s, table, text, the_one,
    title, toolbar, with_toolbar,
};

use crate::model::{PRIORITIES, STATUSES, agent};
use crate::workflow;

const TAB: &str = "tasks";

pub(crate) const RULES: [(&str, &str, &str); 5] = [
    ("needs_you", "Needs you", "warning"),
    ("urgent", "Urgent", "danger"),
    ("blocked", "Blocked", "warning"),
    ("high", "High", "warning"),
    ("stale", "Stale", "muted"),
];

/// Key, command, short name, help.
const ITEM_KEYS: [(&str, &str, &str, &str); 15] = [
    (
        "enter",
        "inspect",
        "inspect",
        "show or hide the task's details",
    ),
    ("l", "launch", "launch", "launch an agent for the task"),
    (
        "L",
        "launch_with",
        "launch with",
        "launch with options: prompt, mode, effort and files",
    ),
    (
        "t",
        "terminal",
        "terminal",
        "open a terminal in the task's worktree",
    ),
    (
        "e",
        "edit",
        "edit",
        "open the task's worktree in the editor",
    ),
    (
        "w",
        "workflow",
        "answer workflow",
        "approve the task's workflow, or answer the step that waits",
    ),
    ("x", "delete", "delete", "delete the task (asks first)"),
    ("A", "abandon", "abandon", "abandon the task"),
    ("+", "raise", "raise", "raise the task's priority"),
    ("-", "lower", "lower", "lower the task's priority"),
    ("S", "status", "status", "set the task's status"),
    (
        "p",
        "open_pr",
        "open PR",
        "open the task's pull request (the agent drafts it; asks first)",
    ),
    (
        "y",
        "copy_branch",
        "copy branch",
        "copy the task's branch name",
    ),
    (
        "V",
        "pr",
        "go to PR",
        "show the task's pull request on the Pull requests tab",
    ),
    (
        "I",
        "issue",
        "go to issue",
        "show the task's issue on the Issues tab",
    ),
];

pub(crate) fn commands() -> Vec<Command> {
    let mut out = vec![
        cmd(
            TAB,
            "close",
            "esc",
            "close",
            "close the open form or detail pane",
            false,
        ),
        cmd(TAB, "new", "n", "new", "create a new task", false),
    ];
    out.extend(ITEM_KEYS.iter().map(|(key, name, short, help)| {
        let mut command = cmd(TAB, name, key, short, help, true);
        // The editor's earlier key.
        if *name == "edit" {
            command.keys.push("c".into());
        }
        command
    }));
    out.extend([from_pr(), from_issue()]);
    out
}

/// For the pages of Github, where `package.ron` adds them: no key here.
fn from_row(name: &str, short: &str, help: &str, accepts: &[&str]) -> Command {
    let mut out = cmd(TAB, name, "", short, help, true)
        .with_param(Param::new("title", ParamType::String).required())
        .with_param(Param::new("project", ParamType::String))
        .accepting(accepts);
    out.keys.clear();
    out
}

fn from_pr() -> Command {
    from_row(
        "new_from_pr",
        "launch task",
        "create a task for this pull request",
        &[
            "page:github:requests",
            "page:github:prs",
            "page:github:stacks",
            "page:github:ci",
        ],
    )
}

fn from_issue() -> Command {
    from_row(
        "new_from_issue",
        "launch task",
        "create a task for this issue or pull request",
        &[
            "page:github:items",
            "page:github:issues",
            "page:github:board",
        ],
    )
}

/// The new-task form for the row of another page: a pull request's or an issue's.
fn new_from(view: &ViewContext, args: &Value, issue: bool) -> Value {
    let row = ActionContext::of(args).and_then(|from| from.focused);
    let of = |key: &str| row.as_ref().map(|r| cell(r, key)).unwrap_or_default();
    let project = args["project"]
        .as_str()
        .map_or_else(|| of("project"), str::to_owned);
    let mut values = json!({
        "name": args["title"], "project": project, "priority": "normal", "kind": "dev",
    });
    let issue = issue && of("kind") != "pr";
    // A CI run's number is its own; it says its pull request apart.
    let number = Some(of("number"))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| of("pr"));
    let (its, other) = if issue {
        ("issue", "pr")
    } else {
        ("pr", "issue")
    };
    values[its] = number.into();
    values[other] = "".into();
    values["base"] = if issue {
        "auto".into()
    } else {
        of("base").into()
    };
    open(view, "new_task", values)
}

pub(crate) fn cell(r: &Value, key: &str) -> String {
    s(&r[key])
}

pub(crate) fn is_empty(r: &Value, key: &str) -> bool {
    vett_ui::empty(&r[key])
}

/// The row's prompt (from the rule that tagged it), if any.
fn status_tone(status: &str) -> Option<&'static str> {
    match status {
        "in_progress" | "claimed" => Some("info"),
        "in_review" => Some("warning"),
        "done" => Some("success"),
        "blocked" => Some("danger"),
        "abandoned" => Some("muted"),
        _ => None,
    }
}

fn priority_tone(priority: &str) -> Option<&'static str> {
    match priority {
        "urgent" => Some("danger"),
        "high" => Some("warning"),
        "low" => Some("muted"),
        _ => None,
    }
}

/// The projects a new task can go to: the focused ones, then every project in the rows,
/// then the other registered ones.
fn projects(model: Model<'_>) -> Vec<String> {
    let focused = model.0["focus"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(str::to_owned));
    let mut out: Vec<String> = Vec::new();
    let registered = model.extras()["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|p| p.as_str().map(str::to_owned));
    let rows = model.rows().iter().map(|r| cell(r, "project"));
    for p in focused.chain(rows).chain(registered) {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    }
    out
}

pub(crate) fn detail(view: &ViewContext) -> Value {
    let Some(r) = Model::of(view).focused() else {
        return block(Some("Task"), nothing("no task selected"), None);
    };
    let worktree = if is_empty(r, "worktree") {
        "(none yet: created on launch)".into()
    } else {
        cell(r, "worktree")
    };
    let status = cell(r, "status");
    let number = |key| {
        if is_empty(r, key) {
            String::new()
        } else {
            format!("#{}", cell(r, key))
        }
    };
    let mut children = vec![kv(vec![
        pair("project", cell(r, "project"), None),
        pair("task", cell(r, "name"), None),
        // What the command line calls it.
        pair("id", cell(r, "slug"), None),
        pair("status", status.clone(), status_tone(&status)),
        pair(
            "kind",
            format!(
                "{} · priority {} {}",
                cell(r, "kind"),
                cell(r, "priority"),
                cell(r, "marks")
            ),
            priority_tone(&cell(r, "priority")),
        ),
        pair(
            "branch",
            format!("{} (base {})", cell(r, "branch"), cell(r, "base")),
            None,
        ),
        pair("worktree", worktree, None),
        pair("pr", number("pr"), None),
        pair("issue", number("issue"), None),
        pair("owner", cell(r, "owner"), None),
        pair("repo", cell(r, "repo"), None),
    ])];
    let mut sizes = vec![fill(1)];
    if let Some(run) = workflow::focused(view) {
        children.push(workflow::detail(run));
        sizes.push(fill(1));
    }
    if status == "abandoned" && !on_phone(view) {
        children.push(text("abandoned: x deletes it", Some("muted")));
        sizes.push(len(1));
    } else if view.surface == Surface::Tui {
        children.push(text(
            "l launch · L launch… · t terminal · e editor · p open PR · V go to PR · I go to issue · x delete · A abandon",
            Some("muted"),
        ));
        sizes.push(len(2));
    }
    block(
        Some(&format!("Task: {}", cell(r, "name"))),
        col(children, sizes),
        None,
    )
}

/// Whether a form is about the open detail: a selection made on a phone is out of sight behind
/// it.
fn of_detail(view: &ViewContext) -> bool {
    on_phone(view) && detail_open(view)
}

/// The one task a form is about, or why there is none.
fn target(view: &ViewContext) -> Result<&Value, String> {
    match Model::of(view).focused() {
        Some(r) if of_detail(view) => Ok(r),
        _ => the_one(view, "task"),
    }
}

/// The wizard showing a drafted pull request.
pub(crate) const CONFIRM: &str = "pr_confirm";

/// The open wizard's form, if any.
#[allow(clippy::too_many_lines, reason = "one arm per case")]
fn wizard(view: &ViewContext) -> Option<Value> {
    let model = Model::of(view);
    let state = ViewState::of(view);
    let mode = state.mode()?;
    let select = |key: &str, label: &str, opts: Value| field_spec(key, label, "select", opts);
    let input = |key: &str, label: &str, opts: Value| field_spec(key, label, "text", opts);
    let check = |key: &str, label: &str, value: bool| {
        field_spec(key, label, "check", json!({ "value": value }))
    };
    let none = || json!({});
    if mode == "new_task" {
        let projects = projects(model);
        // A select submits only a value it was given.
        let first = projects.first().cloned();
        let fields = vec![
            input("name", "name", json!({ "required": true })),
            select(
                "project",
                "project",
                json!({ "options": projects, "value": first, "required": true }),
            ),
            select(
                "kind",
                "kind",
                json!({ "options": ["dev", "review", "triage", "custom"] }),
            ),
            select(
                "priority",
                "priority",
                json!({ "options": PRIORITIES, "value": "normal" }),
            ),
            input(
                "base",
                "base (empty: default branch, auto: the agent picks)",
                none(),
            ),
            input("issue", "issue #", none()),
            input("pr", "pull request #", none()),
        ];
        let form = vett_ui::picks_base(form("new_task", fields, "Create task", "create", None));
        return Some(block(Some("New task"), form, None));
    }
    // Several share no values to start from, and only their status is set together.
    let r = match target(view) {
        Ok(r) => r,
        Err(_) if mode == "status" && !model.action_rows().is_empty() => &Value::Null,
        Err(_) => return None,
    };
    let name = if of_detail(view) {
        cell(r, "name")
    } else {
        model.about(|r| cell(r, "name"), "task")
    };
    let args = of_detail(view).then(|| json!({ "key": r["id"] }));
    let boxed = |heading: String, fields, label, action, tone| {
        block(
            Some(&heading),
            form(mode, fields, label, action, args.clone()),
            tone,
        )
    };
    Some(match mode {
        // The agent's window opens on the computer.
        "launch" | "answer" if on_phone(view) => return None,
        "answer" => return workflow::popup(view),
        "launch" => boxed(
            format!("Launch {name}"),
            vec![
                input("prompt", "prompt (after the task's issue)", none()),
                select(
                    "mode",
                    "mode (empty: the project's setting)",
                    json!({ "options": ["", "plan", "default", "edit", "auto"] }),
                ),
                select(
                    "effort",
                    "effort",
                    json!({ "options": ["", "low", "medium", "high", "xhigh", "max"] }),
                ),
                input("model", "model", none()),
                input("mentions", "files (@path, space separated)", none()),
                select(
                    "terminal",
                    "terminal (empty: apps.terminal)",
                    json!({ "options": [
                        "", "kitty", "alacritty", "foot", "wezterm", "ghostty", "konsole",
                        "gnome-terminal", "xterm",
                    ] }),
                ),
            ],
            "Launch agent",
            "launch",
            None,
        ),
        "delete" => boxed(
            format!("Delete {name}?"),
            vec![
                check("remove_worktree", "remove its worktree", true),
                check(
                    "delete_branch",
                    "delete its branch even if it has commits (merged, or with force)",
                    false,
                ),
                check("force", "force (discard uncommitted work)", false),
            ],
            "Delete task",
            "delete",
            Some("danger"),
        ),
        "status" => boxed(
            format!("Status of {name}"),
            vec![select(
                "status",
                "status",
                json!({
                    "options": STATUSES,
                    "value": cell(r, "status"),
                    "required": true,
                }),
            )],
            "Set status",
            "status",
            None,
        ),
        "open_pr" => boxed(
            format!("Open a pull request for {name}"),
            vec![
                input("title", "title (empty: the agent drafts it)", none()),
                input("base", "base", json!({ "value": cell(r, "base") })),
                check("draft", "draft", false),
                input("milestone", "milestone", none()),
            ],
            "Open pull request",
            "open_pr",
            None,
        ),
        _ => return None,
    })
}

/// The form that shows, if any.
pub(crate) fn open_form(view: &ViewContext) -> Option<Value> {
    draft_wizard(
        view,
        CONFIRM,
        "The drafted pull request",
        "Open pull request",
        "open_pr",
    )
    .or_else(|| wizard(view))
}

pub(crate) fn delete_wizard(view: &ViewContext) -> Value {
    open(
        view,
        "delete",
        json!({ "remove_worktree": true, "delete_branch": false, "force": false }),
    )
}

/// What the effects of the command `name` are now.
fn command_effect(name: &str, view: &ViewContext) -> Value {
    command(name, &Value::Null, view).unwrap_or_default()
}

/// What the highlighted task can do (desktop).
fn actions(view: &ViewContext) -> Option<Value> {
    let r = Model::of(view).focused()?;
    let runs =
        |label: &str, action: &str| button(label, json!({ "action": action, "rows": [r["id"]] }));
    let mut items = workflow::buttons(view);
    if !is_empty(r, "worktree") {
        let path = cell(r, "worktree");
        items.push(button(
            "Launch agent",
            json!({ "launch": agent(r, &Value::Null) }),
        ));
        items.push(button(
            "Terminal",
            json!({ "launch": { "kind": "terminal", "path": path } }),
        ));
        items.push(button(
            "Editor",
            json!({ "launch": { "kind": "editor", "path": path } }),
        ));
    }
    if !is_empty(r, "pr") {
        items.push(button("Go to pull request", pull_request(r)));
    }
    if !is_empty(r, "issue") {
        items.push(button("Go to issue", issue(r)));
    }
    items.push(runs("Raise priority", "raise"));
    items.push(runs("Lower priority", "lower"));
    items.push(runs("Abandon task", "abandon"));
    items.push(button("Delete task…", command_effect("delete", view)));
    toolbar(items)
}

pub(crate) fn render(view: &ViewContext) -> Value {
    let model = Model::of(view);
    let gui = view.surface == Surface::Gui;
    let opts = TableOpts {
        align: gui.then_some("left"),
        columns: vett_ui::beside_detail(view, detail_open(view), &["name", "status", "workflow"]),
        // The badge and the state column say what the tags would.
        show_tags: Some(false),
        ..TableOpts::default()
    };
    let body = page(Page {
        header: Some(counts(model, &RULES)),
        main: block(
            Some(&title(model, model.query())),
            table(&vett_ui::empty_text(model, "no tasks: n creates one"), opts),
            None,
        ),
        detail: detail_open(view).then(|| detail(view)),
        actions: gui.then(|| actions(view)).flatten(),
        wizard: open_form(view),
        item_hints: (!gui).then(|| model.focused().is_some()),
        ..Page::default()
    });
    let top = gui
        .then(|| {
            let new = button("New task…", new_task(view));
            let new = merge(new, json!({ "variant": "primary" }));
            toolbar(vec![new])
        })
        .flatten();
    prune(with_toolbar(top, body))
}

// ---------------------------------------------------------------- keys

/// Starts the agent the launch form asked for, now that its submit is done.
pub(crate) fn launched(view: &ViewContext, result: &Value) -> Option<Value> {
    let agent = &result["value"]["start"];
    (!on_phone(view) && result["ok"] == true && result["action"] == "launch" && agent.is_object())
        .then(|| json!({ "launch": agent, "state": close(view)["state"] }))
}

/// The Pull requests tab, showing the task's pull request.
pub(crate) fn pull_request(r: &Value) -> Value {
    if is_empty(r, "pr") {
        return notify(format!(
            "{} has no pull request: p opens one",
            cell(r, "name")
        ));
    }
    let query = format!("repo:{} number:{}", cell(r, "repo"), cell(r, "pr"));
    open_tab_at("page:github:prs", &query)
}

/// The Issues tab, showing the task's issue.
pub(crate) fn issue(r: &Value) -> Value {
    if is_empty(r, "issue") {
        return notify(format!("{} has no issue", cell(r, "name")));
    }
    let query = format!("repo:{} number:{}", cell(r, "repo"), cell(r, "issue"));
    open_tab_at("page:github:issues", &query)
}

/// The form of a new task, or what is missing for one.
pub(crate) fn new_task(view: &ViewContext) -> Value {
    let model = Model::of(view);
    // Unset, the form starts on the first project.
    let project = model.0["focus"][0]
        .as_str()
        .map(str::to_owned)
        .or_else(|| model.focused().map(|r| cell(r, "project")));
    if model.extras()["projects"] == json!([]) {
        return notify(
            "no projects yet: add one on the Project List tab, or `vett project add <path>`",
        );
    }
    open(
        view,
        "new_task",
        // What was typed for another task is not for this one.
        json!({
            "name": "", "project": project, "priority": "normal", "kind": "dev",
            "base": "", "issue": "", "pr": "",
        }),
    )
}

/// The status form, starting on the task's own; several selected share none.
pub(crate) fn status_form(view: &ViewContext) -> Value {
    let opens = |r: &Value| open(view, "status", json!({ "status": cell(r, "status") }));
    match target(view) {
        Ok(r) => opens(r),
        Err(_) => on_rows(view, "task", opens),
    }
}

/// The launch form, empty.
fn launch_form(view: &ViewContext) -> Value {
    let empty = json!({
        "prompt": "", "mode": "", "effort": "", "model": "", "mentions": "", "terminal": "",
    });
    open(view, "launch", empty)
}

/// The form of a pull request for `r`.
pub(crate) fn pr_form(view: &ViewContext, r: &Value) -> Value {
    open(
        view,
        "open_pr",
        json!({ "title": "", "base": cell(r, "base"), "draft": false, "milestone": "" }),
    )
}

/// `then(path)` if the highlighted task has a worktree.
fn in_worktree(view: &ViewContext, then: impl FnOnce(String) -> Value) -> Value {
    on_row(view, "task", |r| {
        if is_empty(r, "worktree") {
            notify(format!("{} has no worktree", cell(r, "name")))
        } else {
            then(cell(r, "worktree"))
        }
    })
}

/// Runs model action `action` on the action rows.
fn action_key(view: &ViewContext, action: &str) -> Value {
    let model = Model::of(view);
    if model.focused().is_none() && model.selected().is_empty() {
        return notify("nothing selected");
    }
    json!({ "action": action })
}

pub(crate) fn command(name: &str, args: &Value, view: &ViewContext) -> Result<Value, Error> {
    let state = ViewState::of(view);
    let on_task = |f: &dyn Fn(&Value) -> Value| on_row(view, "task", f);
    // A form acts on the selected one.
    let on_target = |f: &dyn Fn(&Value) -> Value| target(view).map_or_else(notify, f);
    if on_phone(view) && matches!(name, "launch" | "launch_with" | "terminal" | "edit") {
        return Ok(notify("that opens a window on the computer"));
    }
    if on_phone(view) && name == "workflow" {
        return Ok(notify("a workflow is answered on the computer"));
    }
    Ok(prune(match name {
        "inspect" => state.set(json!({ "detail": !detail_open(view) })),
        "close" => dismiss(view, detail_open(view)),
        "new" => new_task(view),
        "new_from_pr" => new_from(view, args, false),
        "new_from_issue" => new_from(view, args, true),
        "launch" => on_task(&|focused| {
            let launching = state.mode() == Some("launch");
            // The open form names whom it launches.
            let r = match target(view) {
                Err(why) if launching => return notify(why),
                Ok(r) if launching => r,
                _ => focused,
            };
            let values = if launching {
                state.form("launch").clone()
            } else {
                Value::Null
            };
            if is_empty(r, "worktree") {
                return notify(format!("{} has no worktree", cell(r, "name")));
            }
            let mut out = json!({ "launch": agent(r, &values) });
            if launching {
                out["state"] = close(view)["state"].clone();
            }
            out
        }),
        "launch_with" => on_target(&|_| launch_form(view)),
        "terminal" => in_worktree(
            view,
            |path| json!({ "launch": { "kind": "terminal", "path": path } }),
        ),
        "edit" => in_worktree(
            view,
            |path| json!({ "launch": { "kind": "editor", "path": path } }),
        ),
        "workflow" => {
            workflow::answer(view).unwrap_or_else(|| notify("no workflow waits for you here"))
        }
        "delete" => on_target(&|_| delete_wizard(view)),
        "abandon" => on_task(&|r| json!({ "action": "abandon", "rows": [r["id"]] })),
        "raise" | "lower" => action_key(view, name),
        "status" => status_form(view),
        "open_pr" => on_target(&|r| {
            if is_empty(r, "pr") {
                pr_form(view, r)
            } else {
                notify(format!(
                    "{} already has PR #{}",
                    cell(r, "name"),
                    cell(r, "pr")
                ))
            }
        }),
        "copy_branch" => on_task(&|r| copy(&cell(r, "branch"))),
        "pr" => on_task(&pull_request),
        "issue" => on_task(&issue),
        other => {
            return Err(Error::new(
                "unknown_method",
                format!("no command `{other}`"),
            ));
        }
    }))
}
